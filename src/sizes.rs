// SPDX-License-Identifier: GPL-3.0-or-later

//! Game sizes before an install: the download and the disk space each store reports, fetched in
//! the background for the selected game and kept in `sizes.json` in Jeton's state folder.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backends::Service;

#[cfg(test)]
mod tests;

/// A saved size is asked for again after a week; stores change sizes with updates.
const FRESH: Duration = Duration::from_secs(7 * 24 * 3600);
/// Entries not seen for a month leave the file.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);
/// Browsing quickly through the list starts no helper.
const DEBOUNCE: Duration = Duration::from_millis(400);
/// A helper that hangs, for example on a network that drops packets, is stopped.
const TIMEOUT: Duration = Duration::from_secs(90);

/// What a store reports about a game's size, in bytes.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Size {
    /// The space the installed game takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<u64>,
    /// The data downloaded, when the store compresses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<u64>,
}

impl Size {
    pub fn known(self) -> Option<Self> {
        (self.install.is_some_and(|size| size > 0) || self.download.is_some_and(|size| size > 0))
            .then_some(self)
    }
}

/// A size lookup: a store game that is not installed, or an installed GOG game, whose folder
/// is measured because gogdl records no size.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub service: Service,
    pub id: String,
    pub installed: bool,
}

impl Request {
    fn key(&self) -> String {
        let kind = if self.installed { "disk" } else { "store" };
        format!("{}:{kind}:{}", self.service.log_store(), self.id)
    }
}

/// The size shown for a game.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown {
    Loading,
    Known(Size),
    Unknown,
}

#[derive(Clone, Deserialize, Serialize)]
struct Entry {
    #[serde(flatten)]
    size: Size,
    /// Seconds since the Unix epoch when the store reported it.
    checked: u64,
}

#[derive(Default)]
pub struct Sizes {
    file: Option<PathBuf>,
    entries: HashMap<String, Entry>,
    /// Lookups that failed in this session; F5 tries them again.
    failed: HashSet<String>,
    selected: Option<(Request, Instant)>,
    worker: Option<(Request, JoinHandle<io::Result<Size>>)>,
}

impl Sizes {
    /// Sizes saved in `folder/sizes.json`.
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("sizes.json");
        let entries = fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            file: Some(file),
            entries,
            ..Self::default()
        }
    }

    /// Follows the selected game: once it has stayed selected for a moment, a missing or old
    /// size is fetched with `fetch` on a thread of its own, one game at a time.
    pub fn update<F>(&mut self, wanted: Option<Request>, fetch: F)
    where
        F: FnOnce(&Request) -> io::Result<Size> + Send + 'static,
    {
        if self.selected.as_ref().map(|(request, _)| request) != wanted.as_ref() {
            self.selected = wanted.map(|request| (request, Instant::now()));
        }
        self.collect();
        if let Some((request, since)) = &self.selected
            && self.worker.is_none()
            && self.needs_fetch(request)
            && since.elapsed() >= DEBOUNCE
        {
            let request = request.clone();
            let job = request.clone();
            self.worker = Some((request, thread::spawn(move || fetch(&job))));
        }
    }

    /// A size is being waited for, so the screen is redrawn without input.
    pub fn pending(&self) -> bool {
        self.worker.is_some()
            || self
                .selected
                .as_ref()
                .is_some_and(|(request, _)| self.needs_fetch(request))
    }

    /// Forgets this session's failures, so the next selection asks again.
    pub fn retry_failed(&mut self) {
        self.failed.clear();
    }

    pub fn shown(&self, request: &Request) -> Shown {
        let key = request.key();
        match self.entries.get(&key) {
            Some(entry) => Shown::Known(entry.size),
            None if self.failed.contains(&key) => Shown::Unknown,
            None => Shown::Loading,
        }
    }

    fn needs_fetch(&self, request: &Request) -> bool {
        let key = request.key();
        if self.failed.contains(&key) {
            return false;
        }
        self.entries
            .get(&key)
            .is_none_or(|entry| now().saturating_sub(entry.checked) >= FRESH.as_secs())
    }

    fn collect(&mut self) {
        if !self
            .worker
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
        {
            return;
        }
        let Some((request, worker)) = self.worker.take() else {
            return;
        };
        let key = request.key();
        match worker
            .join()
            .ok()
            .and_then(Result::ok)
            .and_then(Size::known)
        {
            Some(size) => {
                self.entries.insert(
                    key,
                    Entry {
                        size,
                        checked: now(),
                    },
                );
                // A folder measured on disk changes with updates, so it is not kept.
                if !request.installed {
                    let _ = self.save();
                }
            }
            // An older size stays shown; it is asked for again after F5.
            None => {
                self.failed.insert(key);
            }
        }
    }

    fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let folder = file.parent().unwrap_or(Path::new("."));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        let now = now();
        let kept: HashMap<_, _> = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                key.contains(":store:") && now.saturating_sub(entry.checked) < KEEP.as_secs()
            })
            .collect();
        let mut pending = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&mut pending, &kept)?;
        pending.persist(file)?;
        Ok(())
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Runs a store helper that prints JSON and returns what it printed. Its log lines go to
/// standard error and are dropped; a helper still running after `timeout` is stopped.
pub fn helper_json(command: Command) -> io::Result<Value> {
    helper_json_within(command, TIMEOUT)
}

fn helper_json_within(mut command: Command, timeout: Duration) -> io::Result<Value> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Could not read the store helper."))?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("The store helper did not answer in time."));
        }
        thread::sleep(Duration::from_millis(50));
    };
    let bytes = reader
        .join()
        .map_err(|_| io::Error::other("Could not read the store helper."))??;
    if !status.success() {
        return Err(io::Error::other(
            "The store helper could not report a size.",
        ));
    }
    json_output(&bytes).ok_or_else(|| io::Error::other("The store helper reported no size."))
}

/// The JSON a helper printed: the whole output, or else its last line that holds an object.
fn json_output(bytes: &[u8]) -> Option<Value> {
    serde_json::from_slice(bytes).ok().or_else(|| {
        bytes
            .split(|byte| *byte == b'\n')
            .rev()
            .filter(|line| line.trim_ascii_start().starts_with(b"{"))
            .find_map(|line| serde_json::from_slice(line).ok())
    })
}

/// A byte count from a JSON number.
pub fn bytes(value: &Value) -> Option<u64> {
    value.as_u64().filter(|size| *size > 0)
}

/// The space the files in `folder` take, without following links.
pub fn folder_size(folder: &Path) -> io::Result<u64> {
    let mut total = 0;
    let mut pending = vec![folder.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    Ok(total)
}
