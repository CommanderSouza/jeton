// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::HashMap,
    env, fs,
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
    backends::{confirm, heroic_helper},
    epic::{Account, Game, Operation, Status, absolute_env, check_umu, single_line},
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
        let state = absolute_env("XDG_STATE_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".local/state")))
            .ok_or_else(|| io::Error::other("Set HOME or XDG_STATE_HOME to an absolute path"))?;
        Ok(Self {
            root: state.join("jeton/gog"),
        })
    }

    pub fn account(&self) -> Account {
        if self.auth_path().is_file() {
            Account::Saved(None)
        } else {
            Account::SignedOut
        }
    }

    pub fn cached(&self) -> io::Result<Vec<Game>> {
        match fs::read(self.root.join("library.json")) {
            Ok(bytes) => {
                let owned: Vec<Owned> = parse(&bytes)?;
                let root = install_root()?;
                Ok(owned
                    .into_iter()
                    .filter(|game| valid_product(&game.product_id))
                    .map(|game| to_game(game, &root))
                    .collect())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub fn sync(&self) -> io::Result<Vec<Game>> {
        self.prepare()?;
        let credentials = self
            .command()
            .arg("auth")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(helper_error)?;
        let credentials: Value = parse(&credentials.stdout)?;
        let token = credentials["access_token"]
            .as_str()
            .filter(|token| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()))
            .ok_or_else(|| io::Error::other("Sign in to GOG from Settings."))?;
        let user = credentials["user_id"]
            .as_str()
            .filter(|user| valid_product(user))
            .map(str::to_owned)
            .or_else(|| credentials["user_id"].as_u64().map(|user| user.to_string()))
            .ok_or_else(|| io::Error::other("GOG did not return a valid account ID."))?;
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
            .map(|(product_id, title)| {
                if let Some(game) = cached.get(&product_id)
                    && game.title != product_id
                {
                    return Owned {
                        product_id,
                        title: game.title.clone(),
                        icon: game.icon.clone(),
                    };
                }
                let title = title
                    .filter(|title| !title.is_empty())
                    .or_else(|| public_title(&product_id))
                    .unwrap_or_else(|| product_id.clone());
                Owned {
                    product_id,
                    title,
                    icon: None,
                }
            })
            .collect();
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, &owned)?;
        pending.persist(self.root.join("library.json"))?;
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
                let folder = install_root()?.join(id);
                reject_link(&folder)?;
                if install_info(&folder, id).is_none() {
                    return Err(io::Error::other(
                        "No GOG installation found in Jeton's game folder.",
                    ));
                }
                if confirm(&format!("Delete the game files in {}?", folder.display()))? {
                    fs::remove_dir_all(folder)?;
                }
                Ok(())
            }
            Operation::Play(id) => {
                check_umu()?;
                let folder = install_root()?.join(id);
                reject_link(&folder)?;
                if install_info(&folder, id).is_none() {
                    return Err(io::Error::other(
                        "GOG launch metadata is missing or its executable is unavailable.",
                    ));
                }
                let mut command = self.command();
                command
                    .arg("launch")
                    .arg(folder)
                    .args([
                        id,
                        "--platform",
                        "windows",
                        "--no-wine",
                        "--wrapper",
                        "umu-run",
                    ])
                    .env("STORE", "gog")
                    .env("WINEPREFIX", self.root.join("prefixes").join(id))
                    .env(
                        "PROTONPATH",
                        env::var_os("JETON_PROTON").unwrap_or_else(|| "GE-Proton".into()),
                    );
                match crate::backends::observed(command, |_| {})? {
                    Some(error) => Err(io::Error::other(error)),
                    None => Ok(()),
                }
            }
        }
    }

    pub fn transfer(&self, id: &str, update: bool) -> io::Result<Command> {
        if !valid_product(id) || !self.auth_path().is_file() {
            return Err(io::Error::other("Sign in to GOG from Settings first."));
        }
        let folder = install_root()?.join(id);
        reject_link(&folder)?;
        fs::create_dir_all(&folder)?;
        let mut command = self.command();
        command
            .args([
                if update { "update" } else { "download" },
                id,
                "--platform",
                "windows",
                "--skip-dlcs",
                "--path",
            ])
            .arg(folder);
        Ok(command)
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

    fn command(&self) -> Command {
        let mut command = Command::new(heroic_helper("gogdl", "JETON_GOGDL"));
        command.arg("--auth-config-path").arg(self.auth_path());
        command
    }
}

fn valid_product(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn install_root() -> io::Result<PathBuf> {
    absolute_env("HOME")
        .map(|home| home.join("Games/Jeton/GOG"))
        .ok_or_else(|| io::Error::other("Set HOME to an absolute path"))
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

fn curl() -> Command {
    let mut command = Command::new("curl");
    command.args([
        "-q",
        "--silent",
        "--fail",
        "--globoff",
        "--proto",
        "=https",
        "--connect-timeout",
        "5",
        "--max-time",
        "12",
        "--max-filesize",
        "12582912",
    ]);
    command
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

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|_| io::Error::other("Invalid GOG library or install data."))
}

fn to_game(game: Owned, root: &Path) -> Game {
    let installed = install_info(&root.join(&game.product_id), &game.product_id);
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
        platform: "Windows · GE-Proton",
        status: if installed.is_some() {
            Status::Installed
        } else {
            Status::Available
        },
        description: String::new(),
        developer: String::new(),
        release: String::new(),
        version: installed.and_then(|info| info.build_id).unwrap_or_default(),
        size: None,
        artwork,
        id: Some(game.product_id),
    }
}
