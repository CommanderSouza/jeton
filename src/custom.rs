// SPDX-License-Identifier: GPL-3.0-or-later

//! Custom games: programs from no store, added by hand like Steam's non-Steam games. They are
//! kept in `custom.json` next to `settings.json`; each has a stable id that also names its Wine
//! prefix under `custom/prefixes/`.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    backends::Service,
    epic::{Game, Status, absolute_env, state_root, valid_id},
};

/// The store name custom games use for launch settings and logs.
pub const STORE: &str = "custom";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub executable: PathBuf,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    /// The working folder; the executable's folder when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
}

impl Entry {
    /// The command that starts this game: umu-launcher with Proton for a Windows program, the
    /// program itself otherwise. Launch options are applied by the caller.
    pub fn command(&self, prefix: &Path) -> io::Result<Command> {
        let runner = runner(&self.executable).map_err(io::Error::other)?;
        let folder = self
            .folder
            .clone()
            .or_else(|| self.executable.parent().map(Path::to_owned))
            .unwrap_or_default();
        if !folder.is_dir() {
            return Err(io::Error::other(format!(
                "The working folder {} is missing.",
                folder.display()
            )));
        }
        let arguments = crate::launch::split(&self.arguments)
            .map_err(|reason| io::Error::other(format!("Arguments: {reason}.")))?;
        let mut command = match runner {
            Runner::Native => Command::new(&self.executable),
            Runner::Proton => {
                crate::epic::check_umu()?;
                let mut command = Command::new("umu-run");
                command
                    .arg(&self.executable)
                    .envs(crate::backends::proton_env(STORE, &self.id, prefix));
                command
            }
        };
        command.args(arguments).current_dir(folder);
        Ok(command)
    }

    fn game(&self) -> Game {
        let windows =
            windows_name(&self.executable) || runner(&self.executable) == Ok(Runner::Proton);
        let mut description = format!("Runs {}", home_path(&self.executable));
        if !self.arguments.is_empty() {
            description.push(' ');
            description.push_str(&self.arguments);
        }
        Game {
            title: self.title.clone(),
            store: Service::Custom as usize,
            platform: if windows { "Windows" } else { "Native Linux" },
            status: Status::Installed,
            description,
            developer: String::new(),
            release: String::new(),
            version: String::new(),
            size: None,
            artwork: self
                .image
                .iter()
                .map(|image| format!("file:{}", image.display()))
                .collect(),
            id: Some(self.id.clone()),
        }
    }

    fn valid(&self) -> bool {
        valid_id(&self.id) && !self.title.trim().is_empty() && self.executable.is_absolute()
    }
}

/// How a custom game starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Runner {
    /// A Windows program, run through umu-launcher and Proton.
    Proton,
    /// A Linux program or a script with a `#!` line.
    Native,
}

fn windows_name(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["exe", "bat", "msi"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Decides the runner from the file: Windows by its name or `MZ` header, native for an ELF
/// binary or a `#!` script that may be executed.
pub fn runner(path: &Path) -> Result<Runner, String> {
    let shown = home_path(path);
    let metadata = fs::metadata(path).map_err(|_| format!("{shown} was not found."))?;
    if !metadata.is_file() {
        return Err(format!("{shown} is not a file."));
    }
    if windows_name(path) {
        return Ok(Runner::Proton);
    }
    let mut head = [0; 4];
    let read = File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map_err(|error| format!("{shown} cannot be read: {error}."))?;
    let head = &head[..read];
    if head.starts_with(b"MZ") {
        return Ok(Runner::Proton);
    }
    if !(head.starts_with(b"\x7fELF") || head.starts_with(b"#!")) {
        return Err(format!(
            "{shown} is not a Windows program, a Linux program or a script starting with #!."
        ));
    }
    if metadata.permissions().mode() & 0o111 == 0 {
        return Err(format!("{shown} is not executable. Run chmod +x on it."));
    }
    Ok(Runner::Native)
}

/// A path with the home folder shown as `~`.
fn home_path(path: &Path) -> String {
    match absolute_env("HOME").and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// An absolute path from what was typed, with a leading `~` as the home folder.
fn typed_path(text: &str, home: Option<&Path>, name: &str) -> Result<PathBuf, String> {
    let text = text.trim();
    let path = match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home
            .ok_or("HOME is not set")?
            .join(rest.trim_start_matches('/')),
        _ => PathBuf::from(text),
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("{name}: use a full path, starting with / or ~."))
    }
}

/// The text of the add and edit form.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub title: String,
    pub executable: String,
    pub arguments: String,
    pub folder: String,
    pub image: String,
}

impl Draft {
    pub fn from_entry(entry: &Entry) -> Self {
        let text = |path: &Option<PathBuf>| {
            path.as_ref()
                .map_or_else(String::new, |path| path.display().to_string())
        };
        Self {
            title: entry.title.clone(),
            executable: entry.executable.display().to_string(),
            arguments: entry.arguments.clone(),
            folder: text(&entry.folder),
            image: text(&entry.image),
        }
    }

    /// Checks the form and returns the entry it describes, with `id` left empty.
    pub fn validate(&self, home: Option<&Path>) -> Result<Entry, String> {
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            return Err("Title: enter the game's name.".into());
        }
        if self.executable.trim().is_empty() {
            return Err("Executable: enter the program that starts the game.".into());
        }
        let executable = typed_path(&self.executable, home, "Executable")?;
        runner(&executable).map_err(|reason| format!("Executable: {reason}"))?;
        crate::launch::split(&self.arguments).map_err(|reason| format!("Arguments: {reason}."))?;
        let optional = |text: &str, name: &str| {
            (!text.trim().is_empty())
                .then(|| typed_path(text, home, name))
                .transpose()
        };
        let folder = optional(&self.folder, "Folder")?;
        if let Some(folder) = &folder
            && !folder.is_dir()
        {
            return Err(format!("Folder: {} is not a folder.", home_path(folder)));
        }
        let image = optional(&self.image, "Image")?;
        if let Some(image) = &image
            && !image.is_file()
        {
            return Err(format!("Image: {} was not found.", home_path(image)));
        }
        Ok(Entry {
            id: String::new(),
            title,
            executable,
            arguments: self.arguments.trim().to_owned(),
            folder,
            image,
        })
    }
}

/// The custom games list. Entries Jeton cannot read are kept as they are and written back.
#[derive(Clone, Default)]
pub struct Library {
    file: Option<PathBuf>,
    prefixes: Option<PathBuf>,
    entries: Vec<Entry>,
    unreadable: Vec<Value>,
}

impl Library {
    /// Reads `file`; a missing file is an empty list. `prefixes` holds the games' Wine prefixes.
    pub fn open(file: PathBuf, prefixes: PathBuf) -> io::Result<Self> {
        let values: Vec<Value> = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                io::Error::other(format!(
                    "{} is not a valid custom games list. Fix or move it.",
                    file.display()
                ))
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        let mut library = Self {
            file: Some(file),
            prefixes: Some(prefixes),
            ..Self::default()
        };
        for value in values {
            match serde_json::from_value::<Entry>(value.clone()) {
                Ok(entry) if entry.valid() && library.get(&entry.id).is_none() => {
                    library.entries.push(entry)
                }
                _ => library.unreadable.push(value),
            }
        }
        Ok(library)
    }

    /// A list kept in memory only, for the demo.
    pub fn memory(entries: Vec<Entry>) -> Self {
        Self {
            entries,
            ..Self::default()
        }
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn games(&self) -> Vec<Game> {
        self.entries.iter().map(Entry::game).collect()
    }

    /// The Wine prefix of a game: `custom/prefixes/<id>` in Jeton's state folder.
    pub fn prefix(&self, id: &str) -> Option<PathBuf> {
        Some(self.prefixes.as_ref()?.join(id))
    }

    /// Adds a game under a new id made from its title, and returns the id. The id is never one
    /// another entry has, nor one whose prefix is still on disk, so no prefix is ever shared.
    pub fn add(&mut self, mut entry: Entry) -> String {
        let mut base: String = entry
            .title
            .to_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        base.truncate(48);
        let base = base.trim_end_matches('-');
        let base = if base.is_empty() { "game" } else { base };
        let taken = |id: &str| {
            self.get(id).is_some()
                || self
                    .unreadable
                    .iter()
                    .any(|value| value["id"].as_str() == Some(id))
                || self
                    .prefix(id)
                    .is_some_and(|prefix| prefix.symlink_metadata().is_ok())
        };
        let id = (1..)
            .map(|number| match number {
                1 => base.to_owned(),
                _ => format!("{base}-{number}"),
            })
            .find(|id| !taken(id))
            .unwrap_or_default();
        entry.id = id.clone();
        self.entries.push(entry);
        id
    }

    /// Replaces a game's details; its id, and so its prefix and launch settings, stay.
    pub fn update(&mut self, id: &str, mut entry: Entry) -> bool {
        let Some(old) = self.entries.iter_mut().find(|old| old.id == id) else {
            return false;
        };
        entry.id = id.to_owned();
        *old = entry;
        true
    }

    /// Drops a game from the list. Its folder and prefix stay on disk.
    pub fn remove(&mut self, id: &str) -> Option<Entry> {
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        Some(self.entries.remove(index))
    }

    /// Writes the list to a temporary file and renames it over the old one.
    pub fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let folder = file.parent().unwrap_or(file);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        let values: Vec<Value> = self
            .entries
            .iter()
            .map(serde_json::to_value)
            .chain(self.unreadable.iter().cloned().map(Ok))
            .collect::<Result<_, _>>()?;
        let mut pending = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(&mut pending, &values)?;
        pending.write_all(b"\n")?;
        pending.as_file().sync_all()?;
        pending.persist(file)?;
        Ok(())
    }
}

/// Custom games in Jeton's state folder.
#[derive(Clone)]
pub struct Custom {
    state: PathBuf,
}

impl Custom {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            state: state_root()?,
        })
    }

    pub fn open(&self) -> io::Result<Library> {
        Library::open(
            self.state.join("custom.json"),
            self.state.join("custom/prefixes"),
        )
    }

    pub fn play(&self, id: &str) -> io::Result<()> {
        let library = self.open()?;
        let entry = library
            .get(id)
            .ok_or_else(|| io::Error::other("This game is no longer in the library."))?;
        let prefix = library.prefix(id).unwrap_or_default();
        let options = crate::launch::Options::load(STORE, id)?;
        crate::backends::play(options.wrap(entry.command(&prefix)?), STORE, id)
    }
}

#[cfg(test)]
mod tests;
