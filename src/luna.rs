// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    artwork::permitted_url,
    backends::{confirm, helper},
    epic::{
        Account, Game, Operation, Status, check_umu, plain_description, single_line, state_root,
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
        Ok(Self {
            root: state_root()?.join("luna"),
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
        match operation {
            Operation::Login => {
                command.args(["auth", "--login"]);
            }
            Operation::Install(_) | Operation::Update(_) => {
                return Err(io::Error::other("Use the download worker."));
            }
            Operation::Uninstall(id) => {
                let installed: Vec<Installed> = self.read("nile/installed.json")?;
                let folder = installed
                    .iter()
                    .find(|game| game.id == *id)
                    .map(|game| game.path.clone())
                    .filter(|path| path.is_absolute() && !path.is_symlink() && path.is_dir())
                    .ok_or_else(|| {
                        io::Error::other("No Amazon installation of this game was found.")
                    })?;
                if !confirm(&format!("Uninstall the game in {}?", folder.display()))? {
                    return Ok(());
                }
                command.args(["uninstall", id]);
            }
            Operation::Play(id) => {
                check_umu()?;
                command
                    .args(["launch", id, "--no-wine"])
                    .envs(crate::backends::proton_env("amazon", id, &self.prefix(id)));
                crate::launch::Options::load("amazon", id)?
                    .helper(&mut command, Some("umu-run"))?;
                return crate::backends::play(command, "amazon", id);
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

    /// Nile installs into `folder` for a new install, and into its recorded folder for an update.
    pub fn transfer(&self, id: &str, folder: Option<&Path>) -> io::Result<Command> {
        let mut command = self.command();
        match folder {
            Some(folder) => command.args(["install", id, "--path"]).arg(folder),
            None => command.args(["update", id]),
        };
        Ok(command)
    }

    /// The size of a game's current build. Nile downloads its files uncompressed, so the total
    /// it reports is both the download and the space on disk.
    pub fn size(&self, id: &str) -> io::Result<crate::sizes::Size> {
        self.size_with(self.command(), id)
    }

    fn size_with(&self, mut command: Command, id: &str) -> io::Result<crate::sizes::Size> {
        if !valid_id(id) {
            return Err(io::Error::other("Invalid Amazon game ID."));
        }
        command.args(["install", id, "--info", "--json"]);
        Ok(info_size(&crate::sizes::helper_json(command)?))
    }

    pub(crate) fn prefix(&self, id: &str) -> PathBuf {
        self.root.join("prefixes").join(id)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(helper("nile", "JETON_NILE"));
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

    /// Installed games and their folders, as Nile records them.
    pub fn installs(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let installed: Vec<Installed> = self.read("nile/installed.json")?;
        Ok(installed
            .into_iter()
            .map(|game| (game.id, game.path))
            .collect())
    }

    /// Records a moved game folder in Nile's install list, keeping every other field.
    pub fn record_move(&self, id: &str, folder: &Path) -> io::Result<()> {
        let path = self.root.join("nile/installed.json");
        let mut installed: Vec<serde_json::Value> = parse(&fs::read(&path)?)?;
        for game in &mut installed {
            if game["id"] == id {
                game["path"] = folder.to_string_lossy().into();
            }
        }
        let mut pending = tempfile::NamedTempFile::new_in(self.root.join("nile"))?;
        serde_json::to_writer(&mut pending, &installed)?;
        pending.persist(path)?;
        Ok(())
    }

    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> io::Result<T> {
        match fs::read(self.root.join(name)) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(error),
        }
    }
}

/// Nile's `install --info --json` prints `{"download_size": <bytes>}`.
fn info_size(info: &serde_json::Value) -> crate::sizes::Size {
    let total = crate::sizes::bytes(&info["download_size"]);
    crate::sizes::Size {
        install: total,
        download: total,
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
                platform: "Windows",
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
