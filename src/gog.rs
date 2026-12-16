// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env, fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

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
        if self.root.join("library.json").is_file() {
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
        if !self
            .command()
            .arg("--check-login-status")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(downloader_error)?
            .success()
        {
            return Err(io::Error::other(
                "GOG sign-in could not be verified. Sign in from Settings.",
            ));
        }
        let output = self
            .command()
            .args(["--list=json", "--no-color"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(downloader_error)?;
        if !output.status.success() {
            return Err(io::Error::other("GOG library refresh failed."));
        }
        // This endpoint also returns license keys and download URLs. Persist only the display fields.
        let owned = parse(&output.stdout).or_else(|_| {
            let json = output
                .stdout
                .windows(2)
                .position(|pair| pair == b"\n[")
                .ok_or_else(|| io::Error::other("No GOG library JSON returned."))?;
            parse(&output.stdout[json + 1..])
        })?;
        let owned: Vec<Owned> = owned;
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, &owned)?;
        pending.persist(self.root.join("library.json"))?;
        self.cached()
    }

    pub fn run(&self, operation: &Operation) -> io::Result<()> {
        self.prepare()?;
        let mut command = self.command();
        match operation {
            Operation::Login => {
                command.arg("--browser-login");
            }
            Operation::Install(id) | Operation::Update(id) => {
                let root = install_root()?;
                fs::create_dir_all(&root)?;
                let folder = root.join(id);
                reject_link(&folder)?;
                if !confirm(&format!(
                    "Download GOG Windows game files to {}?",
                    folder.display()
                ))? {
                    return Ok(());
                }
                command
                    .args([
                        "--galaxy-install",
                        id,
                        "--galaxy-platform",
                        "windows",
                        "--subdir-galaxy-install",
                        "%product_id%",
                        "--directory",
                    ])
                    .arg(root);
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
                return Ok(());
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
                let binary = heroic_helper("gogdl", "JETON_GOGDL");
                let mut child = Command::new(binary)
                    .arg("--auth-config-path")
                    .arg(self.root.join("gogdl.json"))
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
                    )
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::NotFound {
                            io::Error::new(
                                error.kind(),
                                "Install gogdl or set JETON_GOGDL to its executable path.",
                            )
                        } else {
                            error
                        }
                    })?;
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
        }
        if command.status().map_err(downloader_error)?.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                "LGOGDownloader did not complete the GOG operation.",
            ))
        }
    }

    fn prepare(&self) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)
    }

    fn command(&self) -> Command {
        let binary = env::var_os("JETON_LGOGDOWNLOADER").unwrap_or_else(|| "lgogdownloader".into());
        let mut command = Command::new(binary);
        command
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CACHE_HOME", self.root.join("cache"));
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

fn downloader_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            error.kind(),
            "Install LGOGDownloader 3.21+ or set JETON_LGOGDOWNLOADER.",
        )
    } else {
        error
    }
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
