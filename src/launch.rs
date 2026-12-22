// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-game Proton choice and Steam-style launch options, kept in `settings.json`.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::epic::{absolute_env, state_root};

/// What umu resolves to its newest managed GE-Proton.
pub const DEFAULT_PROTON: &str = "GE-Proton";

/// A Proton build umu can run: a directory path, or umu's own latest GE-Proton.
#[derive(Clone, Debug, PartialEq)]
pub struct Proton {
    pub label: String,
    pub value: String,
}

/// Steam's data folder, where umu keeps GE-Proton and Steam keeps its own builds.
pub fn steam_root() -> Option<PathBuf> {
    absolute_env("XDG_DATA_HOME")
        .or_else(|| absolute_env("HOME").map(|home| home.join(".local/share")))
        .map(|data| data.join("Steam"))
}

/// The default choice first, then every build found under `steam`.
pub fn discover(steam: &Path) -> Vec<Proton> {
    let mut found = vec![Proton {
        label: "GE-Proton · umu latest".into(),
        value: DEFAULT_PROTON.into(),
    }];
    for (folder, steam_owned) in [
        (steam.join("compatibilitytools.d"), false),
        (steam.join("steamapps/common"), true),
    ] {
        let mut builds: Vec<_> = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (entry.path().join("proton").is_file()
                    && (!steam_owned || name.starts_with("Proton")))
                .then(|| Proton {
                    label: if steam_owned {
                        format!("{name} · Steam")
                    } else {
                        name
                    },
                    value: entry.path().to_string_lossy().into_owned(),
                })
            })
            .collect();
        builds.sort_by(|a, b| a.label.cmp(&b.label));
        found.extend(builds);
    }
    found
}

/// Every build on this machine, or just the default when Steam's folder is unknown.
pub fn discover_all() -> Vec<Proton> {
    steam_root().map_or_else(
        || discover(Path::new("/nonexistent")),
        |root| discover(&root),
    )
}

/// A short name for a stored Proton value.
pub fn label(value: &str) -> String {
    if value == DEFAULT_PROTON {
        "GE-Proton · umu latest".into()
    } else {
        Path::new(value).file_name().map_or_else(
            || value.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proton: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store: Option<String>,
    /// The download speed limit in bytes per second. The helpers read it from this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    download_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    games: BTreeMap<String, GameSettings>,
    /// Games hidden from the library, as `store:id`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    hidden: BTreeSet<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct GameSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proton: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    options: String,
}

fn key(store: &str, id: &str) -> String {
    format!("{store}:{id}")
}

impl Settings {
    pub fn load() -> Self {
        state_root()
            .map(|root| Self::load_from(&root.join("settings.json")))
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&state_root()?.join("settings.json"))
    }

    fn load_from(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save_to(&self, path: &Path) -> io::Result<()> {
        let folder = path.parent().unwrap_or(path);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        let mut pending = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(&mut pending, self)?;
        pending.write_all(b"\n")?;
        pending.persist(path)?;
        Ok(())
    }

    /// The Proton every game without its own choice uses.
    pub fn default_proton(&self) -> String {
        self.proton
            .clone()
            .or_else(|| env::var("JETON_PROTON").ok())
            .unwrap_or_else(|| DEFAULT_PROTON.into())
    }

    pub fn set_default_proton(&mut self, value: &str) {
        self.proton = (value != DEFAULT_PROTON).then(|| value.to_owned());
    }

    /// The store the library is limited to, by name.
    pub fn store_filter(&self) -> Option<&str> {
        self.store.as_deref()
    }

    pub fn set_store_filter(&mut self, store: Option<&str>) {
        self.store = store.map(str::to_owned);
    }

    pub fn is_hidden(&self, store: &str, id: &str) -> bool {
        self.hidden.contains(&key(store, id))
    }

    pub fn set_hidden(&mut self, store: &str, id: &str, hidden: bool) {
        if hidden {
            self.hidden.insert(key(store, id));
        } else {
            self.hidden.remove(&key(store, id));
        }
    }

    /// The download speed limit in bytes per second, if one is set.
    pub fn download_limit(&self) -> Option<u64> {
        self.download_limit.filter(|limit| *limit > 0)
    }

    pub fn set_download_limit(&mut self, limit: Option<u64>) {
        self.download_limit = limit.filter(|limit| *limit > 0);
    }

    /// The game's own Proton choice, if it overrides the default.
    pub fn game_proton(&self, store: &str, id: &str) -> Option<&str> {
        self.games.get(&key(store, id))?.proton.as_deref()
    }

    pub fn proton_for(&self, store: &str, id: &str) -> String {
        self.game_proton(store, id)
            .map_or_else(|| self.default_proton(), str::to_owned)
    }

    pub fn options(&self, store: &str, id: &str) -> &str {
        self.games
            .get(&key(store, id))
            .map_or("", |game| game.options.as_str())
    }

    pub fn set_game(&mut self, store: &str, id: &str, proton: Option<String>, options: String) {
        let key = key(store, id);
        if proton.is_none() && options.trim().is_empty() {
            self.games.remove(&key);
        } else {
            self.games.insert(
                key,
                GameSettings {
                    proton,
                    options: options.trim().to_owned(),
                },
            );
        }
    }
}

/// Launch options split into what Steam's field means: variables, wrapper and game arguments.
#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub env: Vec<(String, String)>,
    pub wrapper: Vec<String>,
    pub args: Vec<String>,
}

impl Options {
    /// Reads `NAME=value … wrapper … %command% args`. Without `%command%` the whole text is
    /// game arguments, as in Steam. Nothing is passed through a shell.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let words = split(text)?;
        let mut options = Self::default();
        let Some(position) = words.iter().position(|word| word == "%command%") else {
            options.args = words;
            return Ok(options);
        };
        if words[position + 1..].iter().any(|word| word == "%command%") {
            return Err("%command% appears twice");
        }
        let mut words = words.into_iter();
        let mut assignments = true;
        for word in words.by_ref().take(position) {
            match assignment(&word).filter(|_| assignments) {
                Some(pair) => options.env.push(pair),
                None => {
                    assignments = false;
                    options.wrapper.push(word);
                }
            }
        }
        options.args = words.skip(1).collect();
        Ok(options)
    }

    pub fn load(store: &str, id: &str) -> io::Result<Self> {
        Self::parse(Settings::load().options(store, id))
            .map_err(|reason| io::Error::other(format!("Launch options: {reason}.")))
    }

    /// Runs `command` as the final program: variables set, wrapper in front, arguments behind.
    pub fn wrap(&self, command: Command) -> Command {
        let mut wrapped = if let Some((program, rest)) = self.wrapper.split_first() {
            let mut wrapped = Command::new(program);
            wrapped
                .args(rest)
                .arg(command.get_program())
                .args(command.get_args());
            for (name, value) in command.get_envs() {
                match value {
                    Some(value) => wrapped.env(name, value),
                    None => wrapped.env_remove(name),
                };
            }
            if let Some(folder) = command.get_current_dir() {
                wrapped.current_dir(folder);
            }
            wrapped
        } else {
            command
        };
        wrapped.args(&self.args).envs(self.env.iter().cloned());
        wrapped
    }

    /// Prepares a store helper that starts the game itself (`--wrapper` takes one string).
    /// `runner` is the Windows launcher the wrapper goes in front of; native games have none.
    pub fn helper(&self, command: &mut Command, runner: Option<&str>) -> io::Result<()> {
        if !self.args.is_empty() {
            return Err(io::Error::other(
                "GOG and Amazon games cannot take launch arguments. Remove them from the launch options.",
            ));
        }
        command.envs(self.env.iter().cloned());
        match runner {
            Some(runner) => {
                let words: Vec<_> = self
                    .wrapper
                    .iter()
                    .map(String::as_str)
                    .chain([runner])
                    .map(quote)
                    .collect();
                command
                    .arg("--wrapper")
                    .arg(OsString::from(words.join(" ")));
            }
            None if !self.wrapper.is_empty() => {
                return Err(io::Error::other(
                    "Native GOG games cannot use a launch wrapper. Remove it from the launch options.",
                ));
            }
            None => {}
        }
        Ok(())
    }
}

fn assignment(word: &str) -> Option<(String, String)> {
    let (name, value) = word.split_once('=')?;
    let mut bytes = name.bytes();
    (bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    .then(|| (name.to_owned(), value.to_owned()))
}

fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-./=:@%+,".contains(&byte))
    {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Shell-like word splitting: whitespace, single and double quotes, backslash escapes.
pub fn split(text: &str) -> Result<Vec<String>, &'static str> {
    const OPEN: &str = "unterminated quote";
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        match character {
            '\0' => return Err("invalid character"),
            '\'' => {
                started = true;
                loop {
                    match chars.next().ok_or(OPEN)? {
                        '\'' => break,
                        other => word.push(other),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next().ok_or(OPEN)? {
                        '"' => break,
                        '\\' => match chars.next().ok_or(OPEN)? {
                            escaped @ ('"' | '\\' | '$' | '`') => word.push(escaped),
                            other => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        other => word.push(other),
                    }
                }
            }
            '\\' => {
                started = true;
                word.push(chars.next().ok_or("trailing backslash")?);
            }
            space if space.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            other => {
                started = true;
                word.push(other);
            }
        }
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests;
