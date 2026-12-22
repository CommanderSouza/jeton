// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

use crate::{
    artwork::permitted_url,
    backends::{confirm, curl, helper},
    epic::{Account, Game, Operation, Status, absolute_env, check_umu, single_line, state_root},
};

#[derive(Clone)]
pub struct Gog {
    root: PathBuf,
}

#[derive(Deserialize, Serialize)]
struct Owned {
    product_id: String,
    title: String,
    icon: Option<String>,
}

/// A GOG install outside Jeton's game folder, recorded by the Heroic import of Jeton 0.9 and
/// earlier.
#[derive(Clone, Deserialize, Serialize)]
pub struct Adopted {
    pub path: PathBuf,
    pub platform: Platform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Linux,
}

impl Platform {
    fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }
}

struct Install {
    folder: PathBuf,
    platform: Platform,
    language: Option<String>,
    build: Option<String>,
    adopted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallInfo {
    game_id: Option<String>,
    build_id: Option<String>,
    play_tasks: Vec<PlayTask>,
}

#[derive(Deserialize)]
struct PlayTask {
    path: Option<String>,
}

// The public desktop client parameters used by the bundled gogdl helper.
const CLIENT_ID: &str = "46899977096215655";
const CLIENT_KEY: &str = "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
const CALLBACK: &str = "https://embed.gog.com/on_login_success?origin=client";
const CALLBACK_ENCODED: &str = "https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient";

#[derive(Deserialize)]
struct Page {
    items: Vec<Release>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    platform_id: String,
    external_id: String,
    owned: bool,
    title: Option<String>,
}

impl Gog {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            root: state_root()?.join("gog"),
        })
    }

    pub fn account(&self) -> Account {
        if !self.auth_path().is_file() {
            return Account::SignedOut;
        }
        if self.root.join("expired").exists() {
            return Account::Expired;
        }
        let name = fs::read(self.root.join("user.json"))
            .ok()
            .and_then(|bytes| parse::<Value>(&bytes).ok())
            .and_then(|user| user["username"].as_str().map(single_line))
            .filter(|name| !name.is_empty());
        Account::Saved(name)
    }

    pub fn cached(&self) -> io::Result<Vec<Game>> {
        match fs::read(self.root.join("library.json")) {
            Ok(bytes) => {
                let owned: Vec<Owned> = parse(&bytes)?;
                let root = install_root()?;
                let adopted = self.adopted();
                Ok(owned
                    .into_iter()
                    .filter(|game| valid_product(&game.product_id))
                    .map(|game| {
                        let install = find_install(&root, &adopted, &game.product_id);
                        to_game(game, install)
                    })
                    .collect())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// A current access token and account ID from gogdl, which refreshes an expired token.
    fn credentials(&self) -> io::Result<(String, String)> {
        self.prepare()?;
        let output = self
            .command()
            .arg("auth")
            .stdin(Stdio::null())
            .output()
            .map_err(helper_error)?;
        let credentials: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        let token = credentials["access_token"]
            .as_str()
            .filter(|token| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()));
        let Some(token) = token else {
            // gogdl prints null both when GOG is unreachable and when it rejects the
            // saved sign-in; only the first one logs this line.
            if String::from_utf8_lossy(&output.stderr).contains("Failed to refresh credentials") {
                return Err(io::Error::other(
                    "GOG could not be reached to renew the sign-in.",
                ));
            }
            if self.auth_path().is_file() {
                fs::write(self.root.join("expired"), b"")?;
            }
            return Err(io::Error::other(
                "GOG no longer accepts the saved sign-in. Sign in again from Settings.",
            ));
        };
        let user = credentials["user_id"]
            .as_str()
            .filter(|user| valid_product(user))
            .map(str::to_owned)
            .or_else(|| credentials["user_id"].as_u64().map(|user| user.to_string()))
            .ok_or_else(|| io::Error::other("GOG did not return a valid account ID."))?;
        Ok((token.to_owned(), user))
    }

    pub fn sync(&self) -> io::Result<Vec<Game>> {
        let (token, user) = self.credentials()?;
        let endpoint = format!("https://galaxy-library.gog.com/users/{user}/releases");
        let header = format!("Authorization: Bearer {token}\n");
        let mut entries = HashMap::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut request = curl();
            request.args(["--header", "@-", "--get"]);
            if let Some(cursor) = &cursor {
                request
                    .arg("--data-urlencode")
                    .arg(format!("page_token={cursor}"));
            }
            request.arg(&endpoint);
            let page: Page = parse(&request_bytes(request, header.as_bytes())?)?;
            for entry in page.items {
                if entry.platform_id == "gog" && entry.owned && valid_product(&entry.external_id) {
                    entries.insert(entry.external_id, entry.title);
                }
            }
            let next = page.next_page_token.filter(|key| !key.is_empty());
            if next.is_none() {
                break;
            }
            if next == cursor {
                return Err(io::Error::other("GOG returned a repeated library page."));
            }
            cursor = next;
        }
        let cached: HashMap<_, _> = fs::read(self.root.join("library.json"))
            .ok()
            .and_then(|bytes| parse::<Vec<Owned>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|game| (game.product_id.clone(), game))
            .collect();
        let owned: Vec<_> = entries
            .into_iter()
            .filter_map(|(product_id, title)| {
                if let Some(game) = cached.get(&product_id)
                    && game.title != product_id
                {
                    return Some(Owned {
                        product_id,
                        title: game.title.clone(),
                        icon: game.icon.clone(),
                    });
                }
                let title = match title
                    .filter(|title| !title.is_empty())
                    .or_else(|| public_title(&product_id))
                {
                    Some(title) => title,
                    // Off the public catalog: goodies packs and delisted products.
                    None => match account_product(&header, &product_id) {
                        Unlisted::Game(title) => title,
                        Unlisted::NotAGame => return None,
                        Unlisted::Unknown => product_id.clone(),
                    },
                };
                Some(Owned {
                    product_id,
                    title,
                    icon: None,
                })
            })
            .collect();
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, &owned)?;
        pending.persist(self.root.join("library.json"))?;
        // Keep only the account name for Settings; GOG's profile also holds the email address.
        let mut request = curl();
        request
            .args(["--header", "@-"])
            .arg(format!("https://users.gog.com/users/{user}"));
        if let Some(name) = request_bytes(request, header.as_bytes())
            .ok()
            .and_then(|bytes| parse::<Value>(&bytes).ok())
            .and_then(|profile| profile["username"].as_str().map(single_line))
        {
            let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
            serde_json::to_writer(&mut pending, &json!({ "username": name }))?;
            pending.persist(self.root.join("user.json"))?;
        }
        self.cached()
    }

    pub fn run(&self, operation: &Operation) -> io::Result<()> {
        self.prepare()?;
        match operation {
            Operation::Login => self.login(),
            Operation::Install(_) | Operation::Update(_) => {
                Err(io::Error::other("Use the download worker."))
            }
            Operation::Uninstall(id) => {
                let root = install_root()?;
                let mut adopted = self.adopted();
                let install = find_install(&root, &adopted, id).ok_or_else(|| {
                    io::Error::other("No GOG installation of this game was found.")
                })?;
                // Jeton 0.8 kept gogdl's game folder inside a per-product folder.
                let legacy = root.join(id);
                let folder = if !install.adopted && install.folder.starts_with(&legacy) {
                    legacy
                } else {
                    install.folder
                };
                reject_link(&folder)?;
                if confirm(&format!("Delete the game files in {}?", folder.display()))? {
                    fs::remove_dir_all(folder)?;
                    if adopted.remove(id).is_some() {
                        self.save_adopted(&adopted)?;
                    }
                    let manifest = self.manifest_path(id);
                    if manifest.is_file() {
                        fs::remove_file(manifest)?;
                    }
                }
                Ok(())
            }
            Operation::Play(id) => {
                let install =
                    find_install(&install_root()?, &self.adopted(), id).ok_or_else(|| {
                        io::Error::other(
                            "GOG launch metadata is missing or its executable is unavailable.",
                        )
                    })?;
                let mut command = self.command();
                command.arg("launch").arg(&install.folder).args([
                    id,
                    "--platform",
                    install.platform.name(),
                ]);
                let options = crate::launch::Options::load("gog", id)?;
                if install.platform == Platform::Windows {
                    check_umu()?;
                    command.arg("--no-wine").envs(crate::backends::proton_env(
                        "gog",
                        id,
                        &self.prefix(id),
                    ));
                    options.helper(&mut command, Some("umu-run"))?;
                } else {
                    options.helper(&mut command, None)?;
                }
                crate::backends::play(command, "gog", id)
            }
        }
    }

    /// gogdl installs into `folder` for a new install, and into the game's folder for an update.
    pub fn transfer(&self, id: &str, folder: Option<&Path>) -> io::Result<Command> {
        if !valid_product(id) || !self.auth_path().is_file() {
            return Err(io::Error::other("Sign in to GOG from Settings first."));
        }
        let mut command = self.command();
        match folder {
            None => {
                let install = find_install(&install_root()?, &self.adopted(), id)
                    .ok_or_else(|| io::Error::other("Install this GOG game before updating it."))?;
                self.migrate_manifest(id)?;
                command
                    .args(["update", id, "--platform", install.platform.name()])
                    .args(
                        install
                            .language
                            .iter()
                            .flat_map(|language| ["--lang", language]),
                    )
                    .arg("--skip-dlcs")
                    .arg("--path")
                    .arg(install.folder);
            }
            Some(folder) => {
                reject_link(folder)?;
                // `update` writes into the exact folder, where `download` would add GOG's own
                // folder name to it.
                command
                    .args([
                        "update",
                        id,
                        "--platform",
                        "windows",
                        "--skip-dlcs",
                        "--path",
                    ])
                    .arg(folder);
            }
        }
        Ok(command)
    }

    /// A game's size: for an install, what gogdl reports for the Windows build Jeton would
    /// download; for an installed game, its folder measured on disk.
    pub fn size(&self, id: &str, installed: bool) -> io::Result<crate::sizes::Size> {
        if !valid_product(id) {
            return Err(io::Error::other("Invalid GOG game ID."));
        }
        if installed {
            let install = find_install(&install_root()?, &self.adopted(), id)
                .ok_or_else(|| io::Error::other("No GOG installation of this game was found."))?;
            reject_link(&install.folder)?;
            return Ok(crate::sizes::Size {
                install: Some(crate::sizes::folder_size(&install.folder)?),
                download: None,
            });
        }
        if !self.auth_path().is_file() {
            return Err(io::Error::other("Sign in to GOG from Settings first."));
        }
        self.size_with(self.command(), id)
    }

    fn size_with(&self, mut command: Command, id: &str) -> io::Result<crate::sizes::Size> {
        // The same build, platform and DLC choice as a new install from Jeton.
        command.args(["info", id, "--platform", "windows", "--skip-dlcs"]);
        info_size(&crate::sizes::helper_json(command)?)
            .ok_or_else(|| io::Error::other("gogdl reported no size for this game."))
    }

    fn login(&self) -> io::Result<()> {
        let url = format!(
            "https://auth.gog.com/auth?client_id={CLIENT_ID}&redirect_uri={CALLBACK_ENCODED}&response_type=code&layout=client2"
        );
        eprintln!(
            "Sign in to GOG in your browser:\n{url}\nWhen it redirects, copy the address from the browser."
        );
        let _ = Command::new("xdg-open")
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let redirect = rpassword::prompt_password("Paste the GOG redirect URL (hidden): ")?;
        // The saved name belonged to the previous sign-in; the next refresh stores the new one.
        let _ = fs::remove_file(self.root.join("user.json"));
        let code = authorization_code(&redirect)
            .ok_or_else(|| io::Error::other("Expected the GOG login-success redirect URL."))?;
        let mut request = curl();
        request.args(["--get", "--data-urlencode", "code@-"])
            .arg(format!("https://auth.gog.com/token?client_id={CLIENT_ID}&client_secret={CLIENT_KEY}&grant_type=authorization_code&redirect_uri={CALLBACK_ENCODED}"));
        let mut auth: Value = parse(&request_bytes(request, code.as_bytes())?)?;
        if !auth["access_token"].is_string() || !auth["refresh_token"].is_string() {
            return Err(io::Error::other(
                "GOG did not accept the authorization code.",
            ));
        }
        auth["loginTime"] = json!(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        );
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, &json!({ (CLIENT_ID): auth }))?;
        pending.persist(self.auth_path())?;
        let _ = fs::remove_file(self.root.join("expired"));
        // Read the sign-in back the way every later GOG step will, before calling it done.
        self.credentials()?;
        eprintln!("Signed in to GOG. Jeton refreshes the GOG library when you return.");
        Ok(())
    }

    fn auth_path(&self) -> PathBuf {
        self.root.join("gogdl.json")
    }

    fn prepare(&self) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)
    }

    pub(crate) fn prefix(&self, id: &str) -> PathBuf {
        self.root.join("prefixes").join(id)
    }

    fn adopted(&self) -> HashMap<String, Adopted> {
        read_adopted(&self.root)
    }

    fn save_adopted(&self, adopted: &HashMap<String, Adopted>) -> io::Result<()> {
        save_adopted(&self.root, adopted)
    }

    fn manifest_path(&self, id: &str) -> PathBuf {
        self.root.join("heroic_gogdl/manifests").join(id)
    }

    /// Jeton 0.6 let gogdl keep manifests in its default `~/.config/heroic_gogdl`; copy the
    /// game's manifest over so `gogdl update` only fetches changed files.
    fn migrate_manifest(&self, id: &str) -> io::Result<()> {
        let target = self.manifest_path(id);
        let Some(legacy) = absolute_env("XDG_CONFIG_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".config")))
            .map(|config| config.join("heroic_gogdl/manifests").join(id))
            .filter(|legacy| legacy.is_file() && !target.exists())
        else {
            return Ok(());
        };
        if let Some(parent) = target.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        fs::copy(legacy, target).map(|_| ())
    }

    fn command(&self) -> Command {
        let mut command = Command::new(helper("gogdl", "JETON_GOGDL"));
        command
            .arg("--auth-config-path")
            .arg(self.auth_path())
            // gogdl keeps build manifests under $GOGDL_CONFIG_PATH/heroic_gogdl.
            .env("GOGDL_CONFIG_PATH", &self.root);
        command
    }
}

fn read_adopted(root: &Path) -> HashMap<String, Adopted> {
    fs::read(root.join("adopted.json"))
        .ok()
        .and_then(|bytes| parse(&bytes).ok())
        .unwrap_or_default()
}

fn save_adopted(root: &Path, adopted: &HashMap<String, Adopted>) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let mut pending = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut pending, adopted)?;
    pending.persist(root.join("adopted.json"))?;
    Ok(())
}

pub(crate) fn valid_product(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn install_root() -> io::Result<PathBuf> {
    crate::backends::install_base(crate::backends::Service::Gog)
}

fn reject_link(path: &Path) -> io::Result<()> {
    if path.is_symlink() {
        Err(io::Error::other(
            "The game folder cannot be a symbolic link.",
        ))
    } else {
        Ok(())
    }
}

fn install_info(folder: &Path, id: &str) -> Option<InstallInfo> {
    let base = folder.canonicalize().ok()?;
    let info: InstallInfo =
        parse(&fs::read(folder.join(format!("goggame-{id}.info"))).ok()?).ok()?;
    if info.game_id.as_deref().is_some_and(|actual| actual != id) {
        return None;
    }
    info.play_tasks
        .iter()
        .any(|task| {
            task.path.as_ref().is_some_and(|path| {
                folder
                    .join(path.replace('\\', "/"))
                    .canonicalize()
                    .is_ok_and(|file| file.is_file() && file.starts_with(&base))
            })
        })
        .then_some(info)
}

fn find_install(root: &Path, adopted: &HashMap<String, Adopted>, id: &str) -> Option<Install> {
    if !valid_product(id) {
        return None;
    }
    // An adopted install whose folder is gone falls back to Jeton's own folder.
    if let Some(install) = adopted.get(id).and_then(|entry| adopted_install(entry, id)) {
        return Some(install);
    }
    let base = root.join(id);
    if base.is_symlink() {
        return None;
    }
    let found = |folder: PathBuf| {
        install_info(&folder, id).map(|info| Install {
            folder,
            platform: Platform::Windows,
            language: None,
            build: info.build_id,
            adopted: false,
        })
    };
    if let Some(install) = found(base.clone()) {
        return Some(install);
    }
    let subfolders = |folder: &Path| {
        fs::read_dir(folder)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                entry
                    .file_type()
                    .is_ok_and(|kind| kind.is_dir())
                    .then(|| entry.path())
            })
    };
    // Jeton 0.8 used `<root>/<product id>/<GOG's folder name>`.
    let mut candidates = subfolders(&base).filter_map(found);
    if let Some(install) = candidates.next() {
        return candidates.next().is_none().then_some(install);
    }
    // Newer installs use `<root>/<game folder>`, named after the game.
    subfolders(root)
        .filter(|folder| folder.join(format!("goggame-{id}.info")).is_file())
        .find_map(found)
}

fn adopted_install(entry: &Adopted, id: &str) -> Option<Install> {
    let folder = &entry.path;
    if !folder.is_absolute() || folder.is_symlink() {
        return None;
    }
    let build = match entry.platform {
        Platform::Windows => install_info(folder, id)?.build_id,
        Platform::Linux => {
            folder.join("start.sh").is_file().then_some(())?;
            None
        }
    };
    Some(Install {
        folder: folder.clone(),
        platform: entry.platform,
        language: entry.language.clone(),
        build,
        adopted: true,
    })
}

fn helper_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            error.kind(),
            "GOG needs the gogdl helper shipped with Jeton's Arch package.",
        )
    } else {
        error
    }
}

fn authorization_code(redirect: &str) -> Option<&str> {
    let (expected, _) = CALLBACK.split_once('?')?;
    let (target, query) = redirect.trim().split_once('?')?;
    if target != expected || !query.split('&').any(|param| param == "origin=client") {
        return None;
    }
    let code = query
        .split('&')
        .find_map(|param| param.strip_prefix("code="))?;
    (!code.is_empty()
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then_some(code)
}

fn request_bytes(mut request: Command, input: &[u8]) -> io::Result<Vec<u8>> {
    let mut child = request
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other(
            "GOG request failed. Check your connection or sign in again.",
        ))
    }
}

fn public_title(product_id: &str) -> Option<String> {
    let mut command = curl();
    command.arg(format!("https://api.gog.com/products/{product_id}"));
    let product: Value = parse(&request_bytes(command, &[]).ok()?).ok()?;
    product["title"]
        .as_str()
        .map(single_line)
        .filter(|title| !title.is_empty())
}

/// What the account API says about an owned product the public catalog does not list.
#[derive(Debug, PartialEq)]
enum Unlisted {
    Game(String),
    /// Goodies, an overlay or an empty entry: nothing Jeton could install.
    NotAGame,
    /// GOG could not be asked; the product keeps its number until the next refresh.
    Unknown,
}

fn account_product(header: &str, product_id: &str) -> Unlisted {
    let mut command = curl();
    command.args(["--header", "@-"]).arg(format!(
        "https://embed.gog.com/account/gameDetails/{product_id}.json"
    ));
    match request_bytes(command, header.as_bytes()) {
        Ok(bytes) => unlisted(&bytes),
        Err(_) => Unlisted::Unknown,
    }
}

/// Reads `gameDetails`: `[]` for no details, else a title and `downloads` as
/// `[language, {platform: [installer, ...]}]` pairs.
fn unlisted(bytes: &[u8]) -> Unlisted {
    let Ok(details) = serde_json::from_slice::<Value>(bytes) else {
        return Unlisted::Unknown;
    };
    if details.as_array().is_some_and(Vec::is_empty) {
        return Unlisted::NotAGame;
    }
    let installable = details["downloads"].as_array().is_some_and(|downloads| {
        downloads.iter().any(|pair| {
            pair[1].as_object().is_some_and(|platforms| {
                platforms
                    .values()
                    .any(|installers| installers.as_array().is_some_and(|list| !list.is_empty()))
            })
        })
    });
    match details["title"].as_str().map(single_line) {
        Some(title) if installable && !title.is_empty() => Unlisted::Game(title),
        Some(_) => Unlisted::NotAGame,
        None => Unlisted::Unknown,
    }
}

/// The language Jeton's GOG installs use: gogdl's default when no `--lang` is given.
const LANGUAGE: &str = "en-US";

/// gogdl's `info` prints the base game's sizes per language under `size`: `*` holds the files
/// every language needs, and each language adds its own. A game with a single language may
/// list only that one.
fn info_size(info: &Value) -> Option<crate::sizes::Size> {
    let languages = info["size"].as_object()?;
    let parts: Vec<&Value> = match ["*", LANGUAGE].map(|key| languages.get(key)) {
        [None, None] if languages.len() == 1 => languages.values().collect(),
        found => found.into_iter().flatten().collect(),
    };
    let total = |field: &str| {
        let sizes: Vec<u64> = parts
            .iter()
            .filter_map(|part| part[field].as_u64())
            .collect();
        (!sizes.is_empty())
            .then(|| sizes.iter().sum::<u64>())
            .filter(|size| *size > 0)
    };
    crate::sizes::Size {
        install: total("disk_size"),
        download: total("download_size"),
    }
    .known()
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|_| io::Error::other("Invalid GOG library or install data."))
}

fn to_game(game: Owned, installed: Option<Install>) -> Game {
    let mut artwork = vec![format!("gog:{}", game.product_id)];
    if let Some(icon) = game.icon {
        let icon = if icon.starts_with("//") {
            format!("https:{icon}")
        } else {
            icon
        };
        if permitted_url(&icon) {
            artwork.push(icon);
        }
    }
    Game {
        title: single_line(&game.title),
        store: 2,
        platform: match installed.as_ref().map(|install| install.platform) {
            Some(Platform::Linux) => "Native Linux",
            _ => "Windows",
        },
        status: if installed.is_some() {
            Status::Installed
        } else {
            Status::Available
        },
        description: String::new(),
        developer: String::new(),
        release: String::new(),
        version: installed
            .and_then(|install| install.build)
            .unwrap_or_default(),
        size: None,
        artwork,
        id: Some(game.product_id),
    }
}
