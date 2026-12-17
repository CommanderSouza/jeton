// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{HashMap, HashSet},
    env, fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    artwork::permitted_url,
    backends::{confirm, heroic_helper},
    epic::{
        Account, Game, Operation, Status, absolute_env, check_umu, plain_description, single_line,
        valid_id,
    },
};

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct Luna {
    root: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Profile {
    username: Option<String>,
    logged_in: bool,
}

#[derive(Deserialize)]
struct Entitlement {
    product: Product,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    id: String,
    title: Option<String>,
    product_detail: Option<ProductDetail>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProductDetail {
    details: Option<Details>,
    icon_url: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    short_description: Option<String>,
    developer: Option<String>,
    release_date: Option<String>,
    background_url1: Option<String>,
    background_url2: Option<String>,
}

#[derive(Deserialize)]
struct Installed {
    id: String,
    path: PathBuf,
    version: String,
    #[serde(default)]
    size: u64,
}

impl Luna {
    pub fn new() -> io::Result<Self> {
        let state = absolute_env("XDG_STATE_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".local/state")))
            .ok_or_else(|| io::Error::other("Set HOME or XDG_STATE_HOME to an absolute path"))?;
        Ok(Self {
            root: state.join("jeton/luna"),
        })
    }

    pub fn account(&self) -> Account {
        if !self.root.join("nile/current_user.json").is_file() {
            return Account::SignedOut;
        }
        match self.json::<Profile>(&["auth", "--status"]) {
            Ok(profile) if profile.logged_in => {
                Account::Saved(profile.username.map(|name| single_line(&name)))
            }
            Ok(_) => Account::SignedOut,
            Err(_) => Account::Unknown,
        }
    }

    pub fn cached(&self) -> io::Result<Vec<Game>> {
        let owned: Vec<Entitlement> = self.read("nile/library.json")?;
        let installed: Vec<Installed> = self.read("nile/installed.json")?;
        let updates: HashSet<String> = self.read("updates.json")?;
        Ok(library(owned, installed, &updates))
    }

    pub fn sync(&self) -> io::Result<Vec<Game>> {
        if !self.account().is_signed_in() {
            return Err(io::Error::other(
                "Sign in to Amazon Luna from Settings first.",
            ));
        }
        let sync_point = self.root.join("nile/syncpoint.raw");
        let previous = fs::read(&sync_point).ok();
        let status = self
            .command()
            .args(["library", "sync"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(backend_error)?;
        if !status.success() {
            return Err(io::Error::other("Amazon Luna library refresh failed."));
        }
        // Nile logs some sync failures but still returns zero. A successful sync writes this.
        let current = fs::read(&sync_point).ok();
        if current.is_none() || current == previous {
            return Err(io::Error::other("Nile did not save the Amazon library."));
        }
        if let Ok(updates) = self.json::<Vec<String>>(&["list-updates", "--json"]) {
            let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
            serde_json::to_writer(&mut pending, &updates)?;
            pending.persist(self.root.join("updates.json"))?;
        }
        self.cached()
    }

    pub fn run(&self, operation: &Operation) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)?;
        let mut command = self.command();
        let game_folder = || {
            absolute_env("HOME")
                .map(|home| home.join("Games/Jeton/Luna"))
                .ok_or_else(|| io::Error::other("Set HOME to an absolute path"))
        };
        match operation {
            Operation::Login => {
                command.args(["auth", "--login"]);
            }
            Operation::Install(_) | Operation::Update(_) => {
                return Err(io::Error::other("Use the download worker."));
            }
            Operation::Uninstall(id) => {
                let installed: Vec<Installed> = self.read("nile/installed.json")?;
                let folder = game_folder()?.join(id);
                let expected = folder.canonicalize()?;
                let root = game_folder()?.canonicalize()?;
                let known = installed.iter().any(|game| {
                    game.id == *id && game.path.canonicalize().is_ok_and(|path| path == expected)
                });
                if !known || expected.parent() != Some(root.as_path()) {
                    return Err(io::Error::other(
                        "Refusing to uninstall outside this game's Jeton folder.",
                    ));
                }
                if !confirm(&format!("Uninstall the game in {}?", folder.display()))? {
                    return Ok(());
                }
                command.args(["uninstall", id]);
            }
            Operation::Play(id) => {
                check_umu()?;
                command
                    .args(["launch", id, "--no-wine", "--wrapper", "umu-run"])
                    .env("STORE", "amazon")
                    .env("WINEPREFIX", self.root.join("prefixes").join(id))
                    .env(
                        "PROTONPATH",
                        env::var_os("JETON_PROTON").unwrap_or_else(|| "GE-Proton".into()),
                    )
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                return match crate::backends::observed(command, |_| {})? {
                    Some(error) => Err(io::Error::other(error)),
                    None => Ok(()),
                };
            }
        }
        if command.status().map_err(backend_error)?.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                "Nile did not complete the Amazon operation.",
            ))
        }
    }

    pub fn transfer(&self, id: &str, update: bool) -> io::Result<Command> {
        let folder = absolute_env("HOME")
            .map(|home| home.join("Games/Jeton/Luna").join(id))
            .ok_or_else(|| io::Error::other("Set HOME to an absolute path"))?;
        let mut command = self.command();
        command
            .args([if update { "update" } else { "install" }, id, "--path"])
            .arg(folder);
        Ok(command)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(heroic_helper("nile", "JETON_NILE"));
        command.env("NILE_CONFIG_PATH", &self.root);
        command
    }

    fn json<T: DeserializeOwned>(&self, args: &[&str]) -> io::Result<T> {
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(backend_error)?;
        if !output.status.success() {
            return Err(io::Error::other(
                "Nile did not complete the Amazon request.",
            ));
        }
        parse(&output.stdout)
    }

    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> io::Result<T> {
        match fs::read(self.root.join(name)) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(error),
        }
    }
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|_| io::Error::other("Invalid Amazon library response from Nile."))
}

fn backend_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            error.kind(),
            "Install Nile or set JETON_NILE to its executable path.",
        )
    } else {
        error
    }
}

fn library(
    owned: Vec<Entitlement>,
    installed: Vec<Installed>,
    updates: &HashSet<String>,
) -> Vec<Game> {
    let installed: HashMap<_, _> = installed
        .iter()
        .filter(|game| Path::is_dir(&game.path))
        .map(|game| (&game.id, game))
        .collect();
    owned
        .into_iter()
        .map(|entitlement| entitlement.product)
        .filter(|product| valid_id(&product.id))
        .map(|product| {
            let local = installed.get(&product.id);
            let status = match local {
                Some(_) if updates.contains(&product.id) => Status::Update,
                Some(_) => Status::Installed,
                None => Status::Available,
            };
            let media = product.product_detail.unwrap_or_default();
            let details = media.details.unwrap_or_default();
            Game {
                title: single_line(product.title.as_deref().unwrap_or(&product.id)),
                store: 1,
                platform: "Windows · GE-Proton",
                status,
                description: plain_description(
                    details.short_description.as_deref().unwrap_or_default(),
                ),
                developer: single_line(details.developer.as_deref().unwrap_or_default()),
                release: single_line(details.release_date.as_deref().unwrap_or_default()),
                version: local.map_or_else(String::new, |game| single_line(&game.version)),
                size: local.map(|game| game.size).filter(|size| *size != 0),
                artwork: [
                    details.background_url2,
                    details.background_url1,
                    media.icon_url,
                ]
                .into_iter()
                .flatten()
                .filter(|url| permitted_url(url))
                .collect(),
                id: Some(product.id),
            }
        })
        .collect()
}
