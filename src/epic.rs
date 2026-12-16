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
    pub epic_id: Option<String>,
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
}

impl Epic {
    pub fn new() -> io::Result<(Self, File)> {
        let state = absolute_env("XDG_STATE_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".local/state")))
            .ok_or_else(|| io::Error::other("Set HOME or XDG_STATE_HOME to an absolute path"))?;
        let root = state.join("jeton/epic");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(root.join("jeton.lock"))?;
        lock.try_lock()
            .map_err(|error| io::Error::other(format!("Could not lock Jeton: {error}")))?;
        Ok((Self { root }, lock))
    }

    pub fn cached(&self) -> io::Result<Vec<Game>> {
        match fs::read(self.root.join("library.json")) {
            Ok(bytes) => {
                let owned = parse(&bytes, "saved library")?;
                let installed = self.installed()?;
                Ok(library(owned, installed))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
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
            Operation::Install(id) => {
                let base = absolute_env("HOME")
                    .ok_or_else(|| io::Error::other("Set HOME to an absolute path"))?;
                command
                    .args(["install", "--platform", "Windows", "--base-path"])
                    .arg(base.join("Games/Jeton/Epic"))
                    .arg("--")
                    .arg(id);
            }
            Operation::Update(id) => {
                command.args(["update", "--update-only", "--", id]);
            }
            Operation::Uninstall(id) => {
                command.args(["uninstall", "--", id]);
            }
            Operation::Play(id) => {
                check_umu()?;
                command
                    .args(["launch", "--no-wine", "--wrapper", "umu-run", id])
                    .env("STORE", "egs")
                    .env("WINEPREFIX", self.root.join("prefixes").join(id))
                    .env(
                        "PROTONPATH",
                        env::var_os("JETON_PROTON").unwrap_or_else(|| "GE-Proton".into()),
                    )
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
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
        let binary = env::var_os("JETON_LEGENDARY").unwrap_or_else(|| "legendary".into());
        let mut command = Command::new(binary);
        command.env("LEGENDARY_CONFIG_PATH", self.root.join("legendary"));
        command
    }
}

fn absolute_env(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn check_umu() -> io::Result<()> {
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
            "Install umu-launcher to play Epic games.",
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
        .map(|game| (game.app_name, game.version))
        .collect();
    let mut games: Vec<_> = owned
        .into_iter()
        .filter(|game| valid_id(&game.app_name))
        .map(|game| {
            let status = match installed.get(&game.app_name) {
                Some(version)
                    if game.asset_infos.get("Windows").is_some_and(|asset| {
                        !asset.build_version.is_empty() && asset.build_version != *version
                    }) =>
                {
                    Status::Update
                }
                Some(_) => Status::Installed,
                None => Status::Available,
            };
            Game {
                title: game
                    .app_title
                    .chars()
                    .filter(|character| !character.is_control())
                    .collect(),
                store: 0,
                platform: "Windows · GE-Proton",
                status,
                description: String::new(),
                epic_id: Some(game.app_name),
            }
        })
        .collect();
    games.sort_by_cached_key(|game| game.title.to_lowercase());
    games
}

fn valid_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}
