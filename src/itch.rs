// SPDX-License-Identifier: GPL-3.0-or-later

//! itch.io through butler's JSON-RPC daemon, spoken over its standard input and output.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    artwork::permitted_url,
    backends::{confirm, helper},
    epic::{
        Account, Game, Operation, Status, check_umu, plain_description, single_line, state_root,
    },
};

#[cfg(test)]
mod tests;

/// The install location Jeton registers with butler.
const LOCATION: &str = "jeton";
const PAGE: u64 = 50;

#[derive(Clone)]
pub struct Itch {
    root: PathBuf,
}

#[derive(Deserialize, Serialize)]
struct Profile {
    id: i64,
    username: String,
}

#[derive(Deserialize, Serialize)]
struct Owned {
    game_id: i64,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    linux: bool,
}

/// A download butler has queued, kept so it can resume after a pause.
#[derive(Clone, Deserialize, Serialize)]
struct Pending {
    id: String,
    staging: PathBuf,
    folder: Option<PathBuf>,
    update: bool,
}

struct Cave {
    id: String,
    folder: PathBuf,
    size: u64,
    linux: bool,
}

impl Itch {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            root: state_root()?.join("itch"),
        })
    }

    pub fn account(&self) -> Account {
        match self.profile() {
            Some(profile) => Account::Saved(Some(single_line(&profile.username))),
            None => Account::SignedOut,
        }
    }

    pub fn cached(&self) -> io::Result<Vec<Game>> {
        let owned: Vec<Owned> = self.read("library.json")?;
        if owned.is_empty() || self.profile().is_none() {
            return Ok(library(owned, &HashMap::new(), &HashSet::new()));
        }
        let caves = caves(&mut self.butler()?)?;
        let updates: HashSet<i64> = self.read("updates.json")?;
        Ok(library(owned, &caves, &updates))
    }

    pub fn sync(&self) -> io::Result<Vec<Game>> {
        let profile = self
            .profile()
            .ok_or_else(|| io::Error::other("Sign in to itch.io from Settings first."))?;
        let mut butler = self.butler()?;
        let mut owned = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({
                "profileId": profile.id,
                "limit": PAGE,
                "fresh": cursor.is_none(),
            });
            if let Some(cursor) = &cursor {
                params["cursor"] = json!(cursor);
            }
            let page = butler.call("Fetch.ProfileOwnedKeys", params)?;
            for key in page["items"].as_array().into_iter().flatten() {
                if let Some(game) = owned_game(&key["game"])
                    && seen.insert(game.game_id)
                {
                    owned.push(game);
                }
            }
            let next = page["nextCursor"]
                .as_str()
                .filter(|next| !next.is_empty())
                .map(str::to_owned);
            if next.is_none() {
                break;
            }
            if next == cursor {
                return Err(io::Error::other(
                    "itch.io returned a repeated library page.",
                ));
            }
            cursor = next;
        }
        self.write("library.json", &owned)?;
        let caves = caves(&mut butler)?;
        let mut updates: HashSet<i64> = self.read("updates.json")?;
        if caves.is_empty() {
            updates.clear();
        } else {
            let ids: Vec<_> = caves.values().map(|cave| cave.id.clone()).collect();
            if let Ok(result) = butler.call("CheckUpdate", json!({ "caveIds": ids })) {
                updates = updated_games(&result);
            }
        }
        self.write("updates.json", &updates)?;
        Ok(library(owned, &caves, &updates))
    }

    pub fn run(&self, operation: &Operation) -> io::Result<()> {
        match operation {
            Operation::Login => self.login(),
            Operation::Install(_) | Operation::Update(_) => {
                Err(io::Error::other("Use the download worker."))
            }
            Operation::Uninstall(id) => {
                let game = game_id(id)?;
                let mut butler = self.butler()?;
                let cave = caves(&mut butler)?.remove(&game).ok_or_else(|| {
                    io::Error::other("No itch.io installation of this game was found.")
                })?;
                if confirm(&format!(
                    "Delete the game files in {}?",
                    cave.folder.display()
                ))? {
                    butler.call("Uninstall.Perform", json!({ "caveId": cave.id }))?;
                }
                Ok(())
            }
            Operation::Play(id) => self.play(id),
        }
    }

    /// Downloads run as `jeton --itch-transfer`, which reports progress like the other helpers.
    pub fn transfer(&self, id: &str, update: bool) -> io::Result<Command> {
        game_id(id)?;
        if self.profile().is_none() {
            return Err(io::Error::other("Sign in to itch.io from Settings first."));
        }
        let mut command = Command::new(std::env::current_exe()?);
        command.args(["--itch-transfer", id]);
        if update {
            command.arg("--update");
        }
        Ok(command)
    }

    /// The download size of the build Jeton would install. itch.io reports the size of the
    /// upload's archive, not the space it takes once unpacked.
    pub fn size(&self, id: &str) -> io::Result<crate::sizes::Size> {
        let game = game_id(id)?;
        if self.profile().is_none() {
            return Err(io::Error::other("Sign in to itch.io from Settings first."));
        }
        upload_size(&mut self.butler()?, game)
    }

    pub(crate) fn prefix(&self, id: &str) -> PathBuf {
        self.root.join("prefixes").join(id)
    }

    /// Installs or updates one game, printing progress for the download worker.
    pub fn perform_transfer(&self, id: &str, update: bool) -> io::Result<()> {
        let game = game_id(id)?;
        let profile = self
            .profile()
            .ok_or_else(|| io::Error::other("Sign in to itch.io from Settings first."))?;
        let mut butler = self.butler()?;
        // A paused or interrupted download carries on from butler's staging folder.
        let mut pending: HashMap<i64, Pending> = self.read("pending.json")?;
        let resumable = pending
            .get(&game)
            .filter(|job| {
                job.update == update && job.staging.join("operate-context.json").is_file()
            })
            .cloned();
        let job = match resumable {
            Some(job) => job,
            None => {
                let queued = if update {
                    let cave = caves(&mut butler)?.remove(&game).ok_or_else(|| {
                        io::Error::other("Install this itch.io game before updating it.")
                    })?;
                    let result = butler.call("CheckUpdate", json!({ "caveIds": [cave.id] }))?;
                    let Some(choice) = best_choice(&result) else {
                        self.clear_update(game)?;
                        println!("This itch.io game is up to date.");
                        return Ok(());
                    };
                    let mut params = json!({
                        "caveId": cave.id,
                        "reason": "update",
                        "upload": choice["upload"],
                        "profileId": profile.id,
                    });
                    if !choice["build"].is_null() {
                        params["build"] = choice["build"].clone();
                    }
                    butler.call("Install.Queue", params)?
                } else {
                    let folder = install_root()?;
                    fs::DirBuilder::new().recursive(true).create(&folder)?;
                    butler.call(
                        "Install.Locations.Add",
                        json!({ "id": LOCATION, "path": folder }),
                    )?;
                    let details =
                        butler.call("Fetch.Game", json!({ "gameId": game, "fresh": true }))?;
                    let uploads = butler.call(
                        "Fetch.GameUploads",
                        json!({ "gameId": game, "compatible": false, "fresh": true }),
                    )?;
                    let upload = pick_upload(&uploads).ok_or_else(|| {
                        io::Error::other("This itch.io game has no Linux or Windows download.")
                    })?;
                    butler.call(
                        "Install.Queue",
                        json!({
                            "game": details["game"],
                            "upload": upload,
                            "installLocationId": LOCATION,
                            "reason": "install",
                            "profileId": profile.id,
                        }),
                    )?
                };
                let (Some(id), Some(staging)) =
                    (queued["id"].as_str(), queued["stagingFolder"].as_str())
                else {
                    return Err(io::Error::other("butler did not queue the download."));
                };
                let job = Pending {
                    id: id.to_owned(),
                    staging: staging.into(),
                    folder: queued["installFolder"].as_str().map(PathBuf::from),
                    update,
                };
                pending.insert(game, job.clone());
                self.write("pending.json", &pending)?;
                job
            }
        };
        let mut limit = crate::launch::Settings::load().download_limit();
        butler.call("Network.SetBandwidthThrottle", throttle(limit))?;
        let mut checked = Instant::now();
        let mut total = None;
        let mut last = None;
        butler.call_with(
            "Install.Perform",
            json!({ "id": job.id, "stagingFolder": job.staging }),
            |method, params| {
                match method {
                    "TaskStarted" => {
                        total = params["totalSize"].as_u64().filter(|size| *size > 0);
                        if params["type"] == "install" {
                            println!("= Installing");
                        }
                    }
                    "Progress" => {
                        if let Some(line) = progress_line(params, total)
                            && last.as_ref() != Some(&line)
                        {
                            println!("{line}");
                            last = Some(line);
                        }
                    }
                    _ => {}
                }
                // A speed limit changed in Settings applies to the running download.
                if checked.elapsed() < Duration::from_secs(1) {
                    return None;
                }
                checked = Instant::now();
                let now = crate::launch::Settings::load().download_limit();
                (now != limit).then(|| {
                    limit = now;
                    ("Network.SetBandwidthThrottle", throttle(limit))
                })
            },
        )?;
        pending.remove(&game);
        self.write("pending.json", &pending)?;
        // The installed build is the newest, so an earlier update mark no longer applies.
        self.clear_update(game)
    }

    /// Removes a cancelled download's staging folder, and a new install's partial game folder.
    pub fn discard(&self, id: &str, update: bool) -> io::Result<()> {
        let game = game_id(id)?;
        let mut pending: HashMap<i64, Pending> = self.read("pending.json")?;
        let Some(job) = pending.remove(&game) else {
            return Ok(());
        };
        let root = install_root()?;
        let inside = |folder: &Path| {
            folder.is_absolute()
                && folder.starts_with(&root)
                && folder != root
                && !folder.is_symlink()
                && folder.is_dir()
        };
        if inside(&job.staging) {
            fs::remove_dir_all(&job.staging)?;
        }
        if !update && let Some(folder) = job.folder.filter(|folder| inside(folder)) {
            fs::remove_dir_all(folder)?;
        }
        self.write("pending.json", &pending)
    }

    fn clear_update(&self, game: i64) -> io::Result<()> {
        let mut updates: HashSet<i64> = self.read("updates.json")?;
        if updates.remove(&game) {
            self.write("updates.json", &updates)?;
        }
        Ok(())
    }

    fn login(&self) -> io::Result<()> {
        eprintln!(
            "Create an itch.io API key for Jeton at https://itch.io/user/settings/api-keys\n\
             Jeton gives the key to its bundled butler, which keeps it in Jeton's itch.io folder."
        );
        let key = rpassword::prompt_password("Paste the itch.io API key (hidden): ")?;
        let key = key.trim();
        if key.is_empty() || key.len() > 128 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(io::Error::other(
                "That does not look like an itch.io API key.",
            ));
        }
        let result = self
            .butler()?
            .call("Profile.LoginWithAPIKey", json!({ "apiKey": key }))?;
        let profile = &result["profile"];
        let (Some(id), Some(username)) =
            (profile["id"].as_i64(), profile["user"]["username"].as_str())
        else {
            return Err(io::Error::other("itch.io did not return an account."));
        };
        self.write(
            "profile.json",
            &Profile {
                id,
                username: single_line(username),
            },
        )?;
        eprintln!("Signed in to itch.io as {}.", single_line(username));
        Ok(())
    }

    fn play(&self, id: &str) -> io::Result<()> {
        let game = game_id(id)?;
        let options = crate::launch::Options::load("itchio", id)?;
        let mut butler = self.butler()?;
        let cave = caves(&mut butler)?
            .remove(&game)
            .ok_or_else(|| io::Error::other("No itch.io installation of this game was found."))?;
        if !cave.folder.is_dir() {
            return Err(io::Error::other("The itch.io game folder is missing."));
        }
        let targets = butler.call("Launch.GetTargets", json!({ "caveId": cave.id }))?;
        drop(butler);
        if let Some((executable, args)) = native_target(&targets, &cave.folder) {
            let mut command = Command::new(&executable);
            command
                .args(args)
                .current_dir(executable.parent().unwrap_or(&cave.folder));
            return crate::backends::play(options.wrap(command), "itchio", id);
        }
        let executable = windows_executable(&cave.folder).ok_or_else(|| {
            io::Error::other("No Linux or Windows game executable was found in the itch.io folder.")
        })?;
        check_umu()?;
        let mut command = Command::new("umu-run");
        command
            .arg(&executable)
            .current_dir(executable.parent().unwrap_or(&cave.folder))
            .envs(crate::backends::proton_env("itchio", id, &self.prefix(id)));
        crate::backends::play(options.wrap(command), "itchio", id)
    }

    fn profile(&self) -> Option<Profile> {
        serde_json::from_slice(&fs::read(self.root.join("profile.json")).ok()?).ok()
    }

    fn butler(&self) -> io::Result<Butler> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)?;
        Butler::start(&self.root.join("butler.db"))
    }

    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> io::Result<T> {
        match fs::read(self.root.join(name)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| io::Error::other("Invalid itch.io library data.")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(error),
        }
    }

    fn write<T: Serialize>(&self, name: &str, value: &T) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)?;
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, value)?;
        pending.persist(self.root.join(name))?;
        Ok(())
    }
}

fn install_root() -> io::Result<PathBuf> {
    crate::backends::install_base(crate::backends::Service::Itch)
}

/// butler's bandwidth throttle for a limit in bytes per second; butler counts kilobits.
fn throttle(limit: Option<u64>) -> Value {
    match limit {
        Some(limit) => json!({ "enabled": true, "rate": (limit * 8 / 1024).max(1) }),
        None => json!({ "enabled": false, "rate": 0 }),
    }
}

/// butler's progress in the form the other helpers print, for the download worker.
fn progress_line(params: &Value, total: Option<u64>) -> Option<String> {
    let fraction = params["progress"].as_f64()?.clamp(0.0, 1.0);
    let percent = fraction * 100.0;
    let eta = params["eta"].as_f64().unwrap_or(0.0).max(0.0) as u64;
    let eta = format!("{:02}:{:02}:{:02}", eta / 3600, eta / 60 % 60, eta % 60);
    let mut line = match total {
        Some(total) => {
            let done = (fraction * total as f64) as u64;
            format!("= Progress: {percent:.2} {done}/{total}, ETA: {eta}")
        }
        None => format!("= Progress: {percent:.2}%, ETA: {eta}"),
    };
    if let Some(speed) = params["bps"].as_f64() {
        line.push_str(&format!(
            "\n + Download\t- {:.2} MiB/s",
            speed / 1024.0 / 1024.0
        ));
    }
    Some(line)
}

fn game_id(id: &str) -> io::Result<i64> {
    id.parse()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| io::Error::other("Invalid itch.io game ID."))
}

/// A downloadable game from an owned key, or `None` for tools, assets, books and web-only games.
fn owned_game(game: &Value) -> Option<Owned> {
    let game_id = game["id"].as_i64().filter(|id| *id > 0)?;
    if !matches!(game["classification"].as_str(), None | Some("game")) {
        return None;
    }
    let platform = |name: &str| {
        game["platforms"][name]
            .as_str()
            .is_some_and(|arch| !arch.is_empty())
    };
    let linux = platform("linux");
    if !linux && !platform("windows") {
        return None;
    }
    let title = single_line(game["title"].as_str().unwrap_or_default());
    Some(Owned {
        game_id,
        title: if title.is_empty() {
            game_id.to_string()
        } else {
            title
        },
        description: plain_description(game["shortText"].as_str().unwrap_or_default()),
        cover: ["coverUrl", "stillCoverUrl"]
            .into_iter()
            .filter_map(|key| game[key].as_str())
            .find(|url| permitted_url(url))
            .map(str::to_owned),
        linux,
    })
}

fn caves(butler: &mut Butler) -> io::Result<HashMap<i64, Cave>> {
    let mut caves = HashMap::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = json!({ "limit": PAGE });
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let page = butler.call("Fetch.Caves", params)?;
        for cave in page["items"].as_array().into_iter().flatten() {
            let (Some(id), Some(game), Some(folder)) = (
                cave["id"].as_str(),
                cave["game"]["id"].as_i64(),
                cave["installInfo"]["installFolder"].as_str(),
            ) else {
                continue;
            };
            let folder = PathBuf::from(folder);
            if !folder.is_absolute() {
                continue;
            }
            caves.entry(game).or_insert(Cave {
                id: id.to_owned(),
                folder,
                size: cave["installInfo"]["installedSize"].as_u64().unwrap_or(0),
                linux: cave["upload"]["platforms"]["linux"]
                    .as_str()
                    .is_some_and(|arch| !arch.is_empty()),
            });
        }
        let next = page["nextCursor"]
            .as_str()
            .filter(|next| !next.is_empty())
            .map(str::to_owned);
        if next.is_none() || next == cursor {
            return Ok(caves);
        }
        cursor = next;
    }
}

fn updated_games(result: &Value) -> HashSet<i64> {
    result["updates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|update| {
            update["choices"]
                .as_array()
                .is_some_and(|choices| !choices.is_empty())
        })
        .filter_map(|update| update["game"]["id"].as_i64())
        .collect()
}

/// The most likely update: butler's highest-confidence choice.
fn best_choice(result: &Value) -> Option<&Value> {
    result["updates"]
        .as_array()?
        .iter()
        .flat_map(|update| update["choices"].as_array().into_iter().flatten())
        .max_by(|a, b| {
            let confidence = |choice: &Value| choice["confidence"].as_f64().unwrap_or(0.0);
            confidence(a).total_cmp(&confidence(b))
        })
}

/// Prefers a Linux build, then Windows; skips soundtracks, books and other extras.
fn pick_upload(result: &Value) -> Option<&Value> {
    let uploads: Vec<_> = result["uploads"]
        .as_array()?
        .iter()
        .filter(|upload| {
            matches!(upload["type"].as_str(), None | Some("default"))
                && upload["storage"].as_str() != Some("external")
                && upload["preorder"] != Value::Bool(true)
        })
        .collect();
    let has = |upload: &Value, platform: &str| {
        upload["platforms"][platform]
            .as_str()
            .is_some_and(|arch| !arch.is_empty())
    };
    ["linux", "windows"].into_iter().find_map(|platform| {
        let mut builds = uploads.iter().filter(|upload| has(upload, platform));
        let first = builds
            .clone()
            .find(|upload| upload["demo"] != Value::Bool(true));
        first.or_else(|| builds.next()).copied()
    })
}

/// The size of the upload `pick_upload` chooses, as itch.io lists it.
fn upload_size(butler: &mut Butler, game: i64) -> io::Result<crate::sizes::Size> {
    let uploads = butler.call(
        "Fetch.GameUploads",
        json!({ "gameId": game, "compatible": false }),
    )?;
    crate::sizes::Size {
        install: None,
        download: pick_upload(&uploads).and_then(|upload| crate::sizes::bytes(&upload["size"])),
    }
    .known()
    .ok_or_else(|| io::Error::other("itch.io lists no size for this game."))
}

/// butler's first native Linux launch target that lies inside the game folder.
fn native_target(result: &Value, folder: &Path) -> Option<(PathBuf, Vec<String>)> {
    let base = folder.canonicalize().ok()?;
    result["targets"].as_array()?.iter().find_map(|target| {
        if target["host"]["runtime"]["platform"].as_str() != Some("linux")
            || target["strategy"]["strategy"].as_str() != Some("native")
        {
            return None;
        }
        let path = PathBuf::from(target["strategy"]["fullTargetPath"].as_str()?);
        let resolved = path.canonicalize().ok()?;
        if !resolved.is_file() || !resolved.starts_with(&base) {
            return None;
        }
        let args = target["action"]["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        Some((path, args))
    })
}

/// The largest `.exe` near the top of the folder, skipping installers and crash reporters.
fn windows_executable(folder: &Path) -> Option<PathBuf> {
    fn helper(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        [
            "uninst",
            "setup",
            "crashreport",
            "crash_report",
            "crashhandler",
            "crashpad",
            "redist",
        ]
        .iter()
        .any(|word| lower.contains(word))
            || lower.starts_with("unins")
            || lower.starts_with("dxsetup")
    }
    fn walk(directory: &Path, depth: usize, best: &mut Option<(usize, u64, PathBuf)>) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && depth < 4 {
                walk(&path, depth + 1, best);
            } else if kind.is_file()
                && let Some(name) = path.file_name().and_then(|name| name.to_str())
                && name.to_ascii_lowercase().ends_with(".exe")
                && !helper(name)
            {
                let size = entry.metadata().map_or(0, |metadata| metadata.len());
                // Shallower files win, then larger ones.
                let better = best.as_ref().is_none_or(|(best_depth, best_size, _)| {
                    depth < *best_depth || (depth == *best_depth && size > *best_size)
                });
                if better {
                    *best = Some((depth, size, path));
                }
            }
        }
    }
    let mut best = None;
    walk(folder, 0, &mut best);
    best.map(|(_, _, path)| path)
}

fn library(owned: Vec<Owned>, caves: &HashMap<i64, Cave>, updates: &HashSet<i64>) -> Vec<Game> {
    owned
        .into_iter()
        .map(|game| {
            let cave = caves.get(&game.game_id).filter(|cave| cave.folder.is_dir());
            let linux = cave.map_or(game.linux, |cave| cave.linux);
            Game {
                title: game.title,
                store: 3,
                platform: if linux { "Native Linux" } else { "Windows" },
                status: match cave {
                    Some(_) if updates.contains(&game.game_id) => Status::Update,
                    Some(_) => Status::Installed,
                    None => Status::Available,
                },
                description: game.description,
                developer: String::new(),
                release: String::new(),
                version: String::new(),
                size: cave.map(|cave| cave.size).filter(|size| *size != 0),
                artwork: game.cover.into_iter().collect(),
                id: Some(game.game_id.to_string()),
            }
        })
        .collect()
}

/// A butler daemon for one task. It stops when Jeton closes its input.
struct Butler {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Butler {
    fn start(database: &Path) -> io::Result<Self> {
        Self::spawn(
            Command::new(helper("butler", "JETON_BUTLER"))
                .args(["daemon", "--json", "--transport", "stdio", "--dbpath"])
                .arg(database)
                .arg("--destiny-pid")
                .arg(std::process::id().to_string()),
        )
    }

    fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    io::Error::new(
                        error.kind(),
                        "itch.io needs the butler helper shipped with Jeton's Arch package.",
                    )
                } else {
                    error
                }
            })?;
        let input = child.stdin.take();
        let output = child
            .stdout
            .take()
            .map(BufReader::new)
            .ok_or_else(|| io::Error::other("Could not talk to butler."))?;
        Ok(Self {
            child,
            input,
            output,
            next: 0,
        })
    }

    fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.call_with(method, params, |_, _| None)
    }

    fn call_with(
        &mut self,
        method: &str,
        params: Value,
        mut notify: impl FnMut(&str, &Value) -> Option<(&'static str, Value)>,
    ) -> io::Result<Value> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let mut line = String::new();
        loop {
            line.clear();
            if self.output.read_line(&mut line)? == 0 {
                return Err(io::Error::other("butler stopped unexpectedly."));
            }
            let Ok(mut message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match (message.get("id").cloned(), message["method"].as_str()) {
                // butler asks the client something Jeton does not offer, such as a dialog.
                (Some(request), Some(_)) => self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": request,
                    "error": { "code": -32601, "message": "Jeton does not handle this request" },
                }))?,
                (Some(reply), None) if reply.as_u64() == Some(id) => {
                    if let Some(error) = message.get("error") {
                        return Err(io::Error::other(error_text(error)));
                    }
                    return Ok(message["result"].take());
                }
                (None, Some(name)) => {
                    // A notification may prompt a request of its own; its reply is skipped.
                    if let Some((method, params)) = notify(name, &message["params"]) {
                        self.next += 1;
                        let request = self.next;
                        self.send(&json!({ "jsonrpc": "2.0", "id": request, "method": method, "params": params }))?;
                    }
                }
                _ => {}
            }
        }
    }

    fn send(&mut self, message: &Value) -> io::Result<()> {
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| io::Error::other("butler is closed."))?;
        serde_json::to_writer(&mut *input, message)?;
        input.write_all(b"\n")?;
        input.flush()
    }
}

impl Drop for Butler {
    fn drop(&mut self) {
        // butler shuts down once its input closes; stop it if it lingers.
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// butler's error message without its stack trace.
fn error_text(error: &Value) -> String {
    let message = error["message"]
        .as_str()
        .and_then(|message| message.lines().next())
        .map(single_line)
        .unwrap_or_default();
    let message: String = message.chars().take(160).collect();
    if message.is_empty() {
        "butler could not complete the itch.io request.".into()
    } else {
        format!("itch.io: {message}")
    }
}
