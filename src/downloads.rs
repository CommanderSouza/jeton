// SPDX-License-Identifier: GPL-3.0-or-later

//! The download queue: a state file shared by Jeton and its detached worker, which installs one
//! game at a time and keeps going after Jeton closes.

use std::{
    env,
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    backends::{Backends, Service},
    epic::{state_root, valid_id},
};

#[cfg(test)]
mod tests;

/// One game in the queue.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Item {
    pub key: u64,
    pub service: Service,
    pub id: String,
    pub title: String,
    pub update: bool,
    /// The game folder a new install goes to, chosen when it was queued.
    #[serde(default)]
    pub folder: Option<PathBuf>,
    pub state: State,
    #[serde(default)]
    pub progress: Progress,
    /// A pause or cancel the worker has yet to carry out.
    #[serde(default)]
    pub request: Option<Request>,
    /// The helper ran at least once, so partial files may exist.
    #[serde(default)]
    pub started: bool,
    /// A transfer started by Jeton 0.8, shown until it ends but not controlled.
    #[serde(skip)]
    pub external: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub enum State {
    Queued,
    Downloading,
    Installing,
    Paused,
    Failed(String),
    Done,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Request {
    Pause,
    Cancel,
}

/// What the store helper last reported.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Progress {
    pub percent: Option<f32>,
    pub done: Option<u64>,
    pub total: Option<u64>,
    /// Bytes per second.
    pub speed: Option<u64>,
    /// Seconds left.
    pub eta: Option<u64>,
    #[serde(default)]
    pub installing: bool,
}

const MIB: f64 = 1024.0 * 1024.0;

impl Progress {
    /// Reads one line of helper output, returning whether it changed anything.
    ///
    /// Legendary, gogdl and Nile log the same kind of progress block once a second, and Jeton's
    /// own itch.io helper prints it too:
    /// `= Progress: 12.50% (10/80), Running for 00:00:05, ETA: 00:00:35` (Legendary counts
    /// chunks, so its size comes from `Download size:` and ` - Downloaded:`), or
    /// `= Progress: 12.50 1024/8192, Running for: 00:00:05, ETA: 00:00:35` (bytes), and
    /// ` + Download\t- 4.20 MiB/s (raw) / 8.00 MiB/s (decompressed)`.
    pub fn read(&mut self, line: &str) -> bool {
        let before = *self;
        if let Some(rest) = after(line, "= Progress: ") {
            let mut words = rest.split_whitespace();
            let first = words.next().unwrap_or_default().trim_end_matches(',');
            if let Some(percent) = first.strip_suffix('%') {
                self.percent = percent.parse().ok().or(self.percent);
            } else if let Ok(percent) = first.parse() {
                self.percent = Some(percent);
                if let Some((done, total)) = words
                    .next()
                    .map(|pair| pair.trim_end_matches(','))
                    .and_then(|pair| pair.split_once('/'))
                    && let (Ok(done), Ok(total)) = (done.parse(), total.parse())
                {
                    self.done = Some(done);
                    self.total = Some(total).filter(|total| *total > 0);
                }
            }
            self.percent = self.percent.map(|percent: f32| percent.clamp(0.0, 100.0));
            self.eta = after(rest, "ETA: ").and_then(clock);
        } else if let Some(size) = after(line, " - Downloaded: ").and_then(mebibytes) {
            self.done = Some(size);
        } else if let Some(size) = after(line, "Download size: ").and_then(mebibytes) {
            self.total = Some(size).filter(|total| *total > 0);
        } else if let Some(rest) = after(line, "+ Download") {
            let rest = rest.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '-');
            self.speed = rest
                .strip_suffix("MiB/s")
                .or_else(|| rest.split_once(" MiB/s").map(|(speed, _)| speed))
                .and_then(|speed| speed.trim().parse::<f64>().ok())
                .map(|speed| (speed * MIB) as u64);
        } else if line.contains("= Installing") {
            self.installing = true;
        }
        *self != before
    }

    /// Seconds left: the helper's estimate, or one from the speed and the size left.
    pub fn eta(&self) -> Option<u64> {
        self.eta.filter(|eta| *eta > 0).or_else(|| {
            let left = self.total?.saturating_sub(self.done?);
            let speed = self.speed.filter(|speed| *speed > 0)?;
            Some(left.div_ceil(speed))
        })
    }

    /// The share done, from the helper's percentage or the sizes.
    pub fn fraction(&self) -> Option<f64> {
        self.percent
            .map(|percent| f64::from(percent) / 100.0)
            .or_else(|| Some(self.done? as f64 / self.total? as f64))
            .map(|fraction| fraction.clamp(0.0, 1.0))
    }
}

fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.find(marker).map(|start| &line[start + marker.len()..])
}

fn mebibytes(text: &str) -> Option<u64> {
    let number = text.split_whitespace().next()?.trim_end_matches(',');
    let value: f64 = number.parse().ok()?;
    text.split_whitespace()
        .nth(1)
        .is_some_and(|unit| unit.starts_with("MiB"))
        .then_some((value * MIB) as u64)
}

fn clock(text: &str) -> Option<u64> {
    let mut parts = text
        .split_whitespace()
        .next()?
        .trim_end_matches(',')
        .split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    Some(
        hours.parse::<u64>().ok()? * 3600
            + minutes.parse::<u64>().ok()? * 60
            + seconds.parse::<u64>().ok()?,
    )
}

impl Item {
    /// Still to be finished: queued, running, paused or failed.
    pub fn pending(&self) -> bool {
        self.state != State::Done
    }

    /// The worker is running this item's helper.
    pub fn active(&self) -> bool {
        matches!(self.state, State::Downloading | State::Installing)
    }

    /// The game's files may be half written, so the game must not start.
    pub fn touches_files(&self) -> bool {
        self.active() || (self.started && matches!(self.state, State::Paused | State::Failed(_)))
    }

    pub fn is(&self, service: Service, id: &str) -> bool {
        self.service == service && self.id == id
    }
}

// Queue changes, kept free of files so they can be tested and used by the demo.

/// Adds a game to the end of the queue, replacing a finished entry for it.
pub fn enqueue(queue: &mut Vec<Item>, mut item: Item) -> Result<(), &'static str> {
    if queue
        .iter()
        .any(|queued| queued.is(item.service, &item.id) && queued.pending())
    {
        return Err("This game is already in Downloads.");
    }
    queue.retain(|queued| !queued.is(item.service, &item.id));
    item.key = queue
        .iter()
        .map(|queued| queued.key + 1)
        .max()
        .unwrap_or_default()
        .max(item.key);
    queue.push(item);
    Ok(())
}

/// Pauses an item: at once when it is waiting, through the worker when it is running.
pub fn pause(queue: &mut [Item], key: u64, worker: bool) {
    if let Some(item) = queue.iter_mut().find(|item| item.key == key) {
        match item.state {
            State::Queued => item.state = State::Paused,
            State::Downloading | State::Installing if worker => item.request = Some(Request::Pause),
            State::Downloading | State::Installing => item.state = State::Paused,
            _ => {}
        }
    }
}

/// Puts a paused or failed item back in line.
pub fn resume(queue: &mut [Item], key: u64) -> bool {
    let Some(item) = queue.iter_mut().find(|item| item.key == key) else {
        return false;
    };
    if !matches!(item.state, State::Paused | State::Failed(_)) {
        return false;
    }
    item.state = State::Queued;
    item.request = None;
    item.progress.speed = None;
    item.progress.eta = None;
    true
}

/// Cancels an item. A running one is stopped by the worker; any other leaves the queue at once
/// and is returned so its partial files can be removed.
pub fn cancel(queue: &mut Vec<Item>, key: u64, worker: bool) -> Option<Item> {
    let index = queue.iter().position(|item| item.key == key)?;
    if queue[index].active() && worker {
        queue[index].request = Some(Request::Cancel);
        return None;
    }
    let item = queue.remove(index);
    item.pending().then_some(item)
}

/// Moves an item up (`-1`) or down (`1`) in the queue.
pub fn shift(queue: &mut [Item], key: u64, delta: isize) -> bool {
    let Some(index) = queue.iter().position(|item| item.key == key) else {
        return false;
    };
    let Some(target) = index
        .checked_add_signed(delta)
        .filter(|target| *target < queue.len())
    else {
        return false;
    };
    queue.swap(index, target);
    true
}

/// Drops finished items.
pub fn clear(queue: &mut Vec<Item>) {
    queue.retain(Item::pending);
}

/// The worker takes the first waiting item. Items left running belong to a worker that
/// stopped without finishing them, so they wait again.
pub fn next(queue: &mut [Item]) -> Option<Item> {
    for item in queue.iter_mut() {
        if item.active() {
            item.state = match item.request.take() {
                Some(Request::Pause) => State::Paused,
                _ => State::Queued,
            };
        }
    }
    let item = queue.iter_mut().find(|item| item.state == State::Queued)?;
    item.state = State::Downloading;
    item.started = true;
    item.request = None;
    item.progress.speed = None;
    item.progress.eta = None;
    item.progress.installing = false;
    Some(item.clone())
}

/// Records how the helper ended. Returns a cancelled item whose partial files should go.
pub fn finish(queue: &mut Vec<Item>, key: u64, result: Result<(), String>) -> Option<Item> {
    let index = queue.iter().position(|item| item.key == key)?;
    let item = &mut queue[index];
    item.progress.speed = None;
    item.progress.eta = None;
    match (result, item.request.take()) {
        (Ok(()), _) => {
            item.state = State::Done;
            item.progress.percent = Some(100.0);
            item.progress.done = item.progress.total;
        }
        (Err(_), Some(Request::Cancel)) => return Some(queue.remove(index)),
        (Err(_), Some(Request::Pause)) => item.state = State::Paused,
        (Err(message), None) => item.state = State::Failed(message),
    }
    None
}

/// Applies freshly read progress to the running item.
fn report(queue: &mut [Item], key: u64, progress: Progress) {
    if let Some(item) = queue
        .iter_mut()
        .find(|item| item.key == key && item.active())
    {
        item.progress = progress;
        if progress.installing || progress.percent.is_some_and(|percent| percent >= 100.0) {
            item.state = State::Installing;
        }
    }
}

// Install folders.

/// A folder name for a game title, without characters other systems reject in paths.
pub fn folder_name(title: &str, id: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let name = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|ch: char| ch == '.' || ch.is_whitespace())
        .chars()
        .take(100)
        .collect::<String>()
        .trim_end()
        .to_owned();
    if name.is_empty() { id.to_owned() } else { name }
}

/// `base/name`, or `base/name 2`, `base/name 3`… when that folder is in use on disk or by
/// another queued install.
pub fn unique_folder(base: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let used =
        |folder: &Path| folder.symlink_metadata().is_ok() || taken.iter().any(|t| t == folder);
    let first = base.join(name);
    if !used(&first) {
        return first;
    }
    (2..)
        .map(|suffix| base.join(format!("{name} {suffix}")))
        .find(|folder| !used(folder))
        .unwrap_or(first)
}

/// Removes a new install's partial game folder, only when it sits directly in the store folder.
pub fn remove_partial(base: &Path, folder: &Path) -> io::Result<()> {
    if folder.parent() != Some(base) || folder.is_symlink() || !folder.is_dir() {
        return Ok(());
    }
    fs::remove_dir_all(folder)
}

/// The queue's state files under `${XDG_STATE_HOME}/jeton/downloads`.
pub struct Downloads {
    root: PathBuf,
}

impl Downloads {
    pub fn new() -> io::Result<Self> {
        Self::at(state_root()?.join("downloads"))
    }

    fn at(root: PathBuf) -> io::Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        Ok(Self { root })
    }

    /// The queue, with a transfer an older Jeton started at its top.
    pub fn list(&self) -> Vec<Item> {
        let mut queue = self.read();
        if let Some(legacy) = self.legacy() {
            queue.insert(0, legacy);
        }
        queue
    }

    fn read(&self) -> Vec<Item> {
        fs::read(self.root.join("queue.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Changes the queue while holding its lock, so Jeton and the worker never lose each
    /// other's changes.
    pub fn edit<T>(&self, change: impl FnOnce(&mut Vec<Item>) -> T) -> io::Result<T> {
        let lock = self.open("queue.lock")?;
        lock.lock()?;
        let mut queue = self.read();
        let result = change(&mut queue);
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, &queue)?;
        pending.persist(self.root.join("queue.json"))?;
        Ok(result)
    }

    fn open(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.root.join(name))
    }

    pub fn worker_running(&self) -> bool {
        self.open("worker.lock")
            .is_ok_and(|lock| lock.try_lock().is_err())
    }

    /// Starts the detached worker unless one is running.
    pub fn ensure_worker(&self) -> io::Result<()> {
        if self.worker_running() {
            return Ok(());
        }
        let mut child = Command::new(env::current_exe()?)
            .arg("--download-worker")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    pub fn enqueue(
        &self,
        service: Service,
        id: String,
        title: String,
        update: bool,
        folder: Option<PathBuf>,
    ) -> io::Result<()> {
        if !valid_id(&id) {
            return Err(io::Error::other("Invalid game ID."));
        }
        let item = Item {
            key: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            service,
            id,
            title,
            update,
            folder,
            state: State::Queued,
            progress: Progress::default(),
            request: None,
            started: false,
            external: false,
        };
        self.edit(|queue| enqueue(queue, item))?
            .map_err(io::Error::other)?;
        self.ensure_worker()
    }

    /// The folders queued installs will use, so two of them never share one.
    pub fn taken(&self) -> Vec<PathBuf> {
        self.read()
            .into_iter()
            .filter(Item::pending)
            .filter_map(|item| item.folder)
            .collect()
    }

    pub fn pause(&self, key: u64) -> io::Result<()> {
        let worker = self.worker_running();
        self.edit(|queue| pause(queue, key, worker))
    }

    pub fn resume(&self, key: u64) -> io::Result<()> {
        if self.edit(|queue| resume(queue, key))? {
            self.ensure_worker()?;
        }
        Ok(())
    }

    pub fn cancel(&self, key: u64, backends: &Backends) -> io::Result<()> {
        let worker = self.worker_running();
        match self.edit(|queue| cancel(queue, key, worker))? {
            Some(item) if item.started => backends.discard(&item),
            _ => Ok(()),
        }
    }

    pub fn shift(&self, key: u64, delta: isize) -> io::Result<()> {
        self.edit(|queue| shift(queue, key, delta)).map(drop)
    }

    pub fn clear(&self) -> io::Result<()> {
        self.edit(clear)
    }

    /// The worker: installs queued games one at a time until none are left.
    pub fn work(&self) -> io::Result<()> {
        let lock = self.open("worker.lock")?;
        if lock.try_lock().is_err() {
            return Ok(());
        }
        let backends = Backends::worker()?;
        loop {
            while self.legacy().is_some() {
                thread::sleep(Duration::from_secs(2));
            }
            let Some(item) = self.edit(|queue| next(queue))? else {
                // Jeton may queue a game between this check and the lock's release, so look
                // once more after releasing it; Jeton starts a new worker otherwise.
                lock.unlock()?;
                if self.read().iter().any(|item| item.state == State::Queued)
                    && lock.try_lock().is_ok()
                {
                    continue;
                }
                return Ok(());
            };
            let key = item.key;
            let progress = std::cell::Cell::new(Progress {
                installing: false,
                ..item.progress
            });
            let mut written = Instant::now();
            let mut checked = Instant::now();
            let mut stop = false;
            let mut limit = None;
            let mut governor = Governor::default();
            let result = backends.transfer(
                &item,
                |line| {
                    let mut next = progress.get();
                    if next.read(line) {
                        progress.set(next);
                        if written.elapsed() >= Duration::from_millis(500) {
                            written = Instant::now();
                            let _ = self.edit(|queue| report(queue, key, next));
                        }
                    }
                },
                || {
                    if checked.elapsed() >= Duration::from_millis(500) {
                        checked = Instant::now();
                        stop = !self
                            .read()
                            .iter()
                            .any(|queued| queued.key == key && queued.request.is_none());
                        limit = crate::launch::Settings::load().download_limit();
                    }
                    if stop {
                        Control::Stop
                    } else if item.service == Service::Luna {
                        governor.control(progress.get().done, limit, Instant::now())
                    } else {
                        Control::Run
                    }
                },
            );
            let progress = progress.get();
            let _ = self.edit(|queue| report(queue, key, progress));
            let result = result.map_err(|error| error.to_string());
            if let Some(cancelled) = self.edit(|queue| finish(queue, key, result))? {
                let _ = backends.discard(&cancelled);
            }
        }
    }

    /// A transfer Jeton 0.8 started and is still running; finished ones are cleaned up.
    fn legacy(&self) -> Option<Item> {
        #[derive(Deserialize)]
        struct Legacy {
            service: Service,
            id: String,
            title: String,
            update: bool,
            percent: Option<u8>,
            state: LegacyState,
            pid: Option<u32>,
        }
        #[derive(Deserialize, PartialEq)]
        enum LegacyState {
            Running,
            Complete,
            Failed(String),
        }
        let path = self.root.join("latest.json");
        let legacy: Legacy = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        if legacy.state == LegacyState::Running
            && legacy
                .pid
                .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).is_dir())
        {
            return Some(Item {
                key: 0,
                service: legacy.service,
                id: legacy.id,
                title: legacy.title,
                update: legacy.update,
                folder: None,
                state: State::Downloading,
                progress: Progress {
                    percent: legacy.percent.map(f32::from),
                    ..Progress::default()
                },
                request: None,
                started: true,
                external: true,
            });
        }
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(self.root.join("transfer.lock"));
        None
    }
}

/// The speed limits Settings offers, in bytes per second, after "no limit".
pub const LIMITS: [u64; 8] = [
    512 * 1024,
    1024 * 1024,
    2 * 1024 * 1024,
    5 * 1024 * 1024,
    10 * 1024 * 1024,
    20 * 1024 * 1024,
    50 * 1024 * 1024,
    100 * 1024 * 1024,
];

/// The limit after `current` in Settings' list, wrapping to no limit.
pub fn next_limit(current: Option<u64>) -> Option<u64> {
    match current {
        None => Some(LIMITS[0]),
        Some(limit) => LIMITS.into_iter().find(|choice| *choice > limit),
    }
}

/// How the worker steers a running helper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Run,
    /// Freeze the helper until it falls back under the speed limit.
    Hold,
    /// Interrupt it for a pause or cancel.
    Stop,
}

/// Keeps a helper without a limit of its own (Nile) under the speed limit by freezing it once
/// it has downloaded more than the limit allows since it started.
#[derive(Default)]
pub struct Governor {
    start: Option<(Instant, u64)>,
}

impl Governor {
    pub fn control(&mut self, done: Option<u64>, limit: Option<u64>, now: Instant) -> Control {
        let (Some(done), Some(limit)) = (done, limit) else {
            self.start = None;
            return Control::Run;
        };
        // A resumed helper counts from zero again.
        if self.start.is_none_or(|(_, base)| done < base) {
            self.start = Some((now, done));
        }
        let Some((since, base)) = self.start else {
            return Control::Run;
        };
        let allowed = (now.duration_since(since).as_secs_f64() * limit as f64) as u64 + limit;
        if done.saturating_sub(base) > allowed {
            Control::Hold
        } else {
            Control::Run
        }
    }
}

/// Environment that loads Jeton's speed limit into the Python helpers (Legendary, gogdl).
pub fn python_limiter() -> io::Result<Vec<(&'static str, PathBuf)>> {
    let state = state_root()?;
    let folder = state.join("downloads/python");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let script = folder.join("sitecustomize.py");
    let source = include_str!("downloads/sitecustomize.py");
    if fs::read_to_string(&script).ok().as_deref() != Some(source) {
        fs::write(&script, source)?;
    }
    Ok(vec![
        ("PYTHONPATH", folder),
        ("JETON_SETTINGS", state.join("settings.json")),
        ("JETON_BUCKET", state.join("downloads/bandwidth")),
    ])
}

/// A size such as `512 MiB` or `9.8 GiB`.
pub fn size_text(bytes: u64) -> String {
    let mib = bytes as f64 / MIB;
    if bytes < 1024 * 1024 {
        format!("{} KiB", bytes / 1024)
    } else if mib >= 1024.0 {
        format!("{:.1} GiB", mib / 1024.0)
    } else {
        format!("{mib:.0} MiB")
    }
}

/// A time left such as `45 s`, `12 min` or `2 h 05 min`.
pub fn time_text(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds.div_ceil(60)),
        _ => format!("{} h {:02} min", seconds / 3600, seconds % 3600 / 60),
    }
}
