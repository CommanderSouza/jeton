// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::HashMap,
    env, fs,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
pub enum Status {
    Installed,
    Available,
    Update,
}

pub struct Game {
    pub title: String,
    pub store: usize,
    pub platform: &'static str,
    pub status: Status,
    pub description: String,
    pub developer: String,
    pub release: String,
    pub version: String,
    pub size: Option<u64>,
    pub artwork: Vec<String>,
    pub id: Option<String>,
}

#[derive(Default)]
pub enum Account {
    #[default]
    Unknown,
    SignedOut,
    Saved(Option<String>),
    Connected(Option<String>),
    /// The store rejected the saved sign-in.
    Expired,
}

impl Account {
    pub fn is_signed_in(&self) -> bool {
        matches!(self, Self::Saved(_) | Self::Connected(_))
    }
}

#[derive(Clone)]
pub struct Epic {
    root: PathBuf,
}

pub enum Operation {
    Login,
    Install(String),
    Update(String),
    Uninstall(String),
    Play(String),
}

#[derive(Deserialize, Serialize)]
struct Owned {
    app_name: String,
    app_title: String,
    #[serde(default)]
    asset_infos: HashMap<String, Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<Catalog>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Catalog {
    short_description: Option<String>,
    description: Option<String>,
    developer: Option<String>,
    release_info: Option<Vec<Release>>,
    key_images: Option<Vec<KeyImage>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    app_id: Option<String>,
    date_added: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct KeyImage {
    #[serde(rename = "type")]
    kind: Option<String>,
    url: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Asset {
    build_version: String,
}

#[derive(Deserialize)]
struct Installed {
    app_name: String,
    version: String,
    install_path: PathBuf,
    #[serde(default)]
    install_size: u64,
}

#[derive(Deserialize)]
struct Profile {
    account: Option<String>,
}

#[derive(Deserialize)]
struct Launch {
    game_directory: PathBuf,
    game_executable: PathBuf,
    working_directory: PathBuf,
    #[serde(default)]
    game_parameters: Vec<String>,
    #[serde(default)]
    user_parameters: Vec<String>,
    #[serde(default)]
    egl_parameters: Vec<String>,
    #[serde(default)]
    environment: HashMap<String, String>,
}

impl Epic {
    pub fn new() -> io::Result<Self> {
        let root = state_root()?.join("epic");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        Ok(Self { root })
    }

    pub fn lock(&self) -> io::Result<File> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.root.join("jeton.lock"))?;
        lock.try_lock()
            .map_err(|error| io::Error::other(format!("Could not lock Jeton: {error}")))?;
        Ok(lock)
    }

    pub fn account(&self) -> Account {
        match self.json::<Profile>(&["status", "--offline", "--json"]) {
            Ok(profile) => match profile.account.as_deref() {
                None | Some("" | "<not logged in>") => Account::SignedOut,
                Some(name) => Account::Saved(Some(single_line(name))),
            },
            Err(_) => Account::Unknown,
        }
    }

    pub fn cached(&self) -> io::Result<(Vec<Game>, bool)> {
        match fs::read(self.root.join("library.json")) {
            Ok(bytes) => {
                let owned: Vec<Owned> = parse(&bytes, "saved library")?;
                let needs_metadata =
                    !owned.is_empty() && owned.iter().all(|game| game.metadata.is_none());
                let installed = self.installed()?;
                Ok((library(owned, installed), needs_metadata))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((Vec::new(), false)),
            Err(error) => Err(error),
        }
    }

    pub fn sync(&self) -> io::Result<Vec<Game>> {
        let owned: Vec<Owned> = self.json(&["list", "--json", "--platform", "Windows"])?;
        let installed = self.installed()?;
        let pending = self.root.join("library.tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&pending)?;
        serde_json::to_writer(&mut file, &owned)?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(pending, self.root.join("library.json"))?;
        Ok(library(owned, installed))
    }

    pub fn run(&self, operation: &Operation) -> io::Result<()> {
        let mut command = self.command();
        match operation {
            Operation::Login => {
                command.args(["auth", "--disable-webview"]);
            }
            Operation::Install(_) | Operation::Update(_) => {
                return Err(io::Error::other("Use the download worker."));
            }
            Operation::Uninstall(id) => {
                command.args(["uninstall", "--", id]);
            }
            Operation::Play(id) => {
                check_umu()?;
                let log = crate::backends::GameLog::create("epic", id)?;
                let request = command
                    .args(["launch", "--json", "--no-wine", "--skip-version-check", id])
                    .stdin(Stdio::null())
                    .stderr(log.writer()?)
                    .output()
                    .map_err(backend_error)?;
                if !request.status.success() {
                    return Err(io::Error::other(format!(
                        "Epic could not prepare this launch. Check your sign-in and refresh the library. Log: {}",
                        log.path.display()
                    )));
                }
                let plan: Launch = parse(&request.stdout, "Legendary launch")?;
                let executable = plan.game_directory.join(plan.game_executable);
                if !executable.is_file() || !plan.working_directory.is_dir() {
                    return Err(io::Error::other(
                        "The Epic executable or its working directory is missing.",
                    ));
                }
                let options = crate::launch::Options::load("epic", id)?;
                let mut runner = Command::new("umu-run");
                runner
                    .arg(executable)
                    .args(plan.game_parameters)
                    .args(plan.user_parameters)
                    .args(plan.egl_parameters)
                    .current_dir(plan.working_directory)
                    .envs(plan.environment)
                    .envs(crate::backends::proton_env("egs", id, &self.prefix(id)));
                return crate::backends::play_logged(options.wrap(runner), &log);
            }
        }
        if command.status().map_err(backend_error)?.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                "Legendary did not complete the Epic operation.",
            ))
        }
    }

    pub(crate) fn prefix(&self, id: &str) -> PathBuf {
        self.root.join("prefixes").join(id)
    }

    /// Legendary installs into `folder` for a new install, and in place for an update.
    pub fn transfer(&self, id: &str, folder: Option<&Path>) -> io::Result<Command> {
        let mut command = self.command();
        command.args(["-y", "install", "--skip-dlcs", "--skip-sdl"]);
        match folder.and_then(|folder| Some((folder.parent()?, folder.file_name()?))) {
            Some((base, name)) => {
                command
                    .args(["--platform", "Windows", "--base-path"])
                    .arg(base)
                    .arg("--game-folder")
                    .arg(name);
            }
            None => {
                command.arg("--update-only");
            }
        }
        command.args(["--", id]);
        Ok(command)
    }

    /// The folder name Epic suggests for a game, from Legendary's saved metadata.
    pub fn folder_name(&self, id: &str) -> Option<String> {
        if !valid_id(id) {
            return None;
        }
        let path = self
            .root
            .join("legendary/metadata")
            .join(format!("{id}.json"));
        let game: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        let name = game["metadata"]["customAttributes"]["FolderName"]["value"].as_str()?;
        Some(crate::downloads::folder_name(name, id))
    }

    /// The download and disk size of a game's current Windows build, from Legendary's manifest.
    pub fn size(&self, id: &str) -> io::Result<crate::sizes::Size> {
        self.size_with(self.command(), id)
    }

    fn size_with(&self, mut command: Command, id: &str) -> io::Result<crate::sizes::Size> {
        if !valid_id(id) {
            return Err(io::Error::other("Invalid Epic game ID."));
        }
        command.args(["info", "--json", "--platform", "Windows", "--", id]);
        Ok(info_size(&crate::sizes::helper_json(command)?))
    }

    /// Forgets Legendary's resume record of a cancelled new install.
    pub fn discard_resume(&self, id: &str) -> io::Result<()> {
        if !valid_id(id) {
            return Ok(());
        }
        match fs::remove_file(self.root.join("legendary/tmp").join(format!("{id}.resume"))) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn installed(&self) -> io::Result<Vec<Installed>> {
        self.json(&["list-installed", "--json"])
    }

    fn json<T: DeserializeOwned>(&self, arguments: &[&str]) -> io::Result<T> {
        let output = self
            .command()
            .args(arguments)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(backend_error)?;
        if !output.status.success() {
            return Err(io::Error::other(
                "Epic sync failed. Check the connection or sign in from Settings.",
            ));
        }
        parse(&output.stdout, "Legendary")
    }

    fn command(&self) -> Command {
        let binary = crate::backends::helper("legendary", "JETON_LEGENDARY");
        let mut command = Command::new(binary);
        command.env("LEGENDARY_CONFIG_PATH", self.root.join("legendary"));
        command
    }
}

/// `${XDG_STATE_HOME:-$HOME/.local/state}/jeton`
pub(crate) fn state_root() -> io::Result<PathBuf> {
    absolute_env("XDG_STATE_HOME")
        .or_else(|| absolute_env("HOME").map(|home| home.join(".local/state")))
        .map(|state| state.join("jeton"))
        .ok_or_else(|| io::Error::other("Set HOME or XDG_STATE_HOME to an absolute path"))
}

pub(crate) fn absolute_env(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(crate) fn check_umu() -> io::Result<()> {
    let found = env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|directory| {
            fs::metadata(directory.join("umu-run")).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    });
    if found {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Install umu-launcher to play Windows games.",
        ))
    }
}

fn backend_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            error.kind(),
            "Install Legendary or set JETON_LEGENDARY to its path.",
        )
    } else {
        error
    }
}

fn parse<T: DeserializeOwned>(bytes: &[u8], source: &str) -> io::Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|_| io::Error::other(format!("Invalid library response from {source}.")))
}

fn library(owned: Vec<Owned>, installed: Vec<Installed>) -> Vec<Game> {
    let installed: HashMap<_, _> = installed
        .into_iter()
        .filter(|game| Path::is_dir(&game.install_path))
        .map(|game| (game.app_name.clone(), game))
        .collect();
    let mut games: Vec<_> = owned
        .into_iter()
        .filter(|game| valid_id(&game.app_name))
        .map(|game| {
            let local = installed.get(&game.app_name);
            let remote = game
                .asset_infos
                .get("Windows")
                .map_or("", |asset| asset.build_version.as_str());
            let status = match local {
                Some(install) if !remote.is_empty() && remote != install.version => Status::Update,
                Some(_) => Status::Installed,
                None => Status::Available,
            };
            let catalog = game.metadata.unwrap_or_default();
            let releases = catalog.release_info.as_deref().unwrap_or_default();
            let release = releases
                .iter()
                .find(|release| release.app_id.as_deref() == Some(&game.app_name))
                .or_else(|| releases.first())
                .and_then(|release| release.date_added.as_deref())
                .and_then(|date| date.split('T').next())
                .filter(|date| valid_date(date))
                .unwrap_or_default()
                .to_owned();
            Game {
                title: single_line(&game.app_title),
                store: 0,
                platform: "Windows",
                status,
                description: [
                    catalog.short_description.as_deref(),
                    catalog.description.as_deref(),
                ]
                .into_iter()
                .flatten()
                .map(plain_description)
                .find(|text| !text.is_empty())
                .unwrap_or_default(),
                developer: single_line(catalog.developer.as_deref().unwrap_or_default()),
                release,
                version: single_line(local.map_or(remote, |install| &install.version)),
                size: local
                    .map(|install| install.install_size)
                    .filter(|size| *size != 0),
                artwork: cover_urls(catalog.key_images.as_deref().unwrap_or_default()),
                id: Some(game.app_name),
            }
        })
        .collect();
    games.sort_by_cached_key(|game| game.title.to_lowercase());
    games
}

/// Legendary's `info --json` keeps the manifest's sizes under `manifest`.
fn info_size(info: &serde_json::Value) -> crate::sizes::Size {
    crate::sizes::Size {
        install: crate::sizes::bytes(&info["manifest"]["disk_size"]),
        download: crate::sizes::bytes(&info["manifest"]["download_size"]),
    }
}

pub(crate) fn single_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

pub(crate) fn plain_description(text: &str) -> String {
    let mut plain = String::new();
    let mut in_tag = false;
    for character in text.chars() {
        match character {
            '<' if !in_tag => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                plain.push(' ');
            }
            character if !in_tag => plain.push(character),
            _ => {}
        }
    }
    single_line(&html_escape::decode_html_entities(&plain))
}

fn valid_date(date: &str) -> bool {
    date.len() == 10
        && date.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 4 | 7) {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

fn cover_urls(images: &[KeyImage]) -> Vec<String> {
    let mut covers: Vec<String> = Vec::new();
    for kind in [
        "OfferImageWide",
        "DieselGameBox",
        "DieselStoreFrontWide",
        "DieselGameBoxTall",
        "OfferImageTall",
        "DieselStoreFrontTall",
        "Thumbnail",
    ] {
        if let Some(url) = images
            .iter()
            .filter(|image| image.kind.as_deref() == Some(kind))
            .filter_map(|image| image.url.as_ref())
            .find(|url| crate::artwork::permitted_url(url) && !covers.contains(*url))
        {
            covers.push(url.clone());
        }
    }
    covers
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}
