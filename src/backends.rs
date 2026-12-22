// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use crate::{
    downloads::Control,
    epic::{Account, Epic, Game, Operation, single_line},
    gog::Gog,
    itch::Itch,
    luna::Luna,
};

use crate::custom::Custom;

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum Service {
    Epic,
    Luna,
    Gog,
    Itch,
    /// Games added by hand, from no store.
    Custom,
}

impl Service {
    /// The stores with accounts; custom games come after them.
    pub const ALL: [Self; 4] = [Self::Epic, Self::Luna, Self::Gog, Self::Itch];

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL
            .get(index)
            .copied()
            .or((index == Self::Custom as usize).then_some(Self::Custom))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Epic => "Epic",
            Self::Luna => "Amazon Luna",
            Self::Gog => "GOG",
            Self::Itch => "itch.io",
            Self::Custom => "Custom",
        }
    }

    /// The store name that prefixes this service's game logs.
    pub fn log_store(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::Luna => "amazon",
            Self::Gog => "gog",
            Self::Itch => "itchio",
            Self::Custom => crate::custom::STORE,
        }
    }
}

#[derive(Clone)]
pub struct Backends {
    epic: Epic,
    luna: Luna,
    gog: Gog,
    itch: Itch,
    custom: Custom,
}

impl Backends {
    pub fn new() -> io::Result<(Self, File)> {
        let backends = Self::worker()?;
        let lock = backends.epic.lock()?;
        Ok((backends, lock))
    }

    pub fn worker() -> io::Result<Self> {
        Ok(Self {
            epic: Epic::new()?,
            luna: Luna::new()?,
            gog: Gog::new()?,
            itch: Itch::new()?,
            custom: Custom::new()?,
        })
    }

    pub fn luna(&self) -> &Luna {
        &self.luna
    }

    pub fn custom(&self) -> &Custom {
        &self.custom
    }

    pub fn account(&self, service: Service) -> Account {
        match service {
            Service::Epic => self.epic.account(),
            Service::Luna => self.luna.account(),
            Service::Gog => self.gog.account(),
            Service::Itch => self.itch.account(),
            Service::Custom => Account::Unknown,
        }
    }

    pub fn cached(&self, service: Service) -> io::Result<(Vec<Game>, bool)> {
        match service {
            Service::Epic => self.epic.cached(),
            Service::Luna => self.luna.cached().map(|games| (games, false)),
            Service::Gog => self.gog.cached().map(|games| (games, false)),
            Service::Itch => self.itch.cached().map(|games| (games, false)),
            Service::Custom => self.custom.open().map(|library| (library.games(), false)),
        }
    }

    pub fn sync(&self, service: Service) -> io::Result<Vec<Game>> {
        match service {
            Service::Epic => self.epic.sync(),
            Service::Luna => self.luna.sync(),
            Service::Gog => self.gog.sync(),
            Service::Itch => self.itch.sync(),
            Service::Custom => self.custom.open().map(|library| library.games()),
        }
    }

    pub fn run(&self, service: Service, operation: &Operation) -> io::Result<()> {
        match service {
            Service::Epic => self.epic.run(operation),
            Service::Luna => self.luna.run(operation),
            Service::Gog => self.gog.run(operation),
            Service::Itch => self.itch.run(operation),
            Service::Custom => match operation {
                Operation::Play(id) => self.custom.play(id),
                _ => Err(io::Error::other("Custom games only start from Jeton.")),
            },
        }
    }

    /// A game's size, asked of its store helper; see `crate::sizes`.
    pub fn size(&self, request: &crate::sizes::Request) -> io::Result<crate::sizes::Size> {
        let id = request.id.as_str();
        match request.service {
            Service::Gog => self.gog.size(id, request.installed),
            _ if request.installed => Err(io::Error::other("The store records this size.")),
            Service::Epic => self.epic.size(id),
            Service::Luna => self.luna.size(id),
            Service::Itch => self.itch.size(id),
            Service::Custom => Err(io::Error::other("Custom games have no store size.")),
        }
    }

    /// Where a new install of a game goes: `~/Games/Jeton/<Store>/<Game>`, with a number
    /// added when another game already has that folder. butler picks itch.io folders itself,
    /// the same way.
    pub fn destination(
        &self,
        service: Service,
        id: &str,
        title: &str,
        taken: &[PathBuf],
    ) -> io::Result<Option<PathBuf>> {
        let name = match service {
            Service::Itch | Service::Custom => return Ok(None),
            Service::Epic => self
                .epic
                .folder_name(id)
                .unwrap_or_else(|| crate::downloads::folder_name(title, id)),
            Service::Luna | Service::Gog => crate::downloads::folder_name(title, id),
        };
        Ok(Some(crate::downloads::unique_folder(
            &install_base(service)?,
            &name,
            taken,
        )))
    }

    /// Runs one queued install or update, passing each output line to `line`. The helper is
    /// interrupted when `stop` returns true; all of them resume from their partial files.
    pub fn transfer(
        &self,
        item: &crate::downloads::Item,
        line: impl FnMut(&str),
        control: impl FnMut() -> crate::downloads::Control,
    ) -> io::Result<()> {
        let id = item.id.as_str();
        let command = if item.service == Service::Itch {
            self.itch.transfer(id, item.update)
        } else if item.service == Service::Custom {
            return Err(io::Error::other("Custom games are not downloaded."));
        } else {
            // A new install goes to the folder chosen when it was queued; updates stay in place.
            let folder = match (item.update, item.folder.as_deref()) {
                (true, _) => None,
                (false, Some(folder)) => Some(folder),
                (false, None) => {
                    return Err(io::Error::other(
                        "Cancel this download and install the game again.",
                    ));
                }
            };
            if let Some(parent) = folder.and_then(Path::parent) {
                fs::create_dir_all(parent)?;
            }
            match item.service {
                Service::Epic => self.epic.transfer(id, folder),
                Service::Luna => self.luna.transfer(id, folder),
                _ => self.gog.transfer(id, folder),
            }
        };
        let mut command = command?;
        if matches!(item.service, Service::Epic | Service::Gog) {
            command.envs(crate::downloads::python_limiter()?);
        }
        if let Some(error) = observed(command, line, control)? {
            return Err(io::Error::other(error));
        }
        let (games, _) = self.cached(item.service)?;
        if games.into_iter().any(|game| {
            game.id.as_deref() == Some(id) && game.status != crate::epic::Status::Available
        }) {
            Ok(())
        } else {
            Err(io::Error::other(
                "The backend exited without a playable installation.",
            ))
        }
    }

    /// Removes what a cancelled download left behind. An update keeps the game's own files, and
    /// nothing is removed for a game the store reports as installed.
    pub fn discard(&self, item: &crate::downloads::Item) -> io::Result<()> {
        if item.service == Service::Itch {
            return self.itch.discard(&item.id, item.update);
        }
        let installed = self.cached(item.service)?.0.into_iter().any(|game| {
            game.id.as_deref() == Some(item.id.as_str())
                && game.status != crate::epic::Status::Available
        });
        if item.update || installed {
            return Ok(());
        }
        if item.service == Service::Epic {
            self.epic.discard_resume(&item.id)?;
        }
        match &item.folder {
            Some(folder) => crate::downloads::remove_partial(&install_base(item.service)?, folder),
            None => Ok(()),
        }
    }
}

/// `~/Games/Jeton/<Store>`, where each store's new installs go.
pub fn install_base(service: Service) -> io::Result<PathBuf> {
    let store = match service {
        Service::Epic => "Epic",
        Service::Luna => "Luna",
        Service::Gog => "GOG",
        Service::Itch => "itch",
        Service::Custom => return Err(io::Error::other("Custom games are not downloaded.")),
    };
    crate::epic::absolute_env("HOME")
        .map(|home| home.join("Games/Jeton").join(store))
        .ok_or_else(|| io::Error::other("Set HOME to an absolute path"))
}

/// Runs a store helper, passing its output lines to `line` and diagnosing failures. `control`
/// is asked about four times a second: `Hold` freezes the helper's process group with SIGSTOP
/// until it says `Run`, and `Stop` sends SIGINT, which every helper treats as a pause, then
/// SIGTERM and SIGKILL if it lingers.
pub fn observed(
    mut command: Command,
    mut line: impl FnMut(&str),
    mut control: impl FnMut() -> Control,
) -> io::Result<Option<String>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    error.kind(),
                    "A required store or Proton helper was not found.",
                )
            } else {
                error
            }
        })?;
    let (send, receive) = mpsc::sync_channel(256);
    if let Some(out) = child.stdout.take() {
        observe_output(out, send.clone());
    }
    if let Some(out) = child.stderr.take() {
        observe_output(out, send.clone());
    }
    drop(send);
    let group = -(child.id() as i32);
    // SAFETY: kill only sends a signal to the helper's own process group.
    let signal = |signal| unsafe { libc::kill(group, signal) };
    let mut stopped: Option<Instant> = None;
    let mut held = false;
    let mut reason = None;
    loop {
        match receive.recv_timeout(Duration::from_millis(250)) {
            Ok(ProcessEvent::Line(text)) => line(&text),
            Ok(ProcessEvent::Error(error)) => reason = Some(error),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(since) = stopped {
            if since.elapsed() >= Duration::from_secs(30) {
                signal(libc::SIGKILL);
            } else if since.elapsed() >= Duration::from_secs(10) {
                signal(libc::SIGTERM);
            }
            continue;
        }
        match control() {
            Control::Stop => {
                stopped = Some(Instant::now());
                if held {
                    signal(libc::SIGCONT);
                }
                signal(libc::SIGINT);
            }
            Control::Hold if !held => {
                held = true;
                signal(libc::SIGSTOP);
            }
            Control::Run if held => {
                held = false;
                signal(libc::SIGCONT);
            }
            _ => {}
        }
    }
    if child.wait()?.success() {
        Ok(None)
    } else if stopped.is_some() {
        Ok(Some("Stopped.".into()))
    } else {
        Ok(Some(reason.unwrap_or_else(|| {
            "The game or store helper exited with an error.".into()
        })))
    }
}

enum ProcessEvent {
    Line(String),
    Error(String),
}

fn observe_output(input: impl io::Read + Send + 'static, send: mpsc::SyncSender<ProcessEvent>) {
    std::thread::spawn(move || {
        for line in BufReader::new(input).split(b'\n').map_while(Result::ok) {
            let text = String::from_utf8_lossy(&line);
            for line in text.split('\r') {
                let _ = send.send(ProcessEvent::Line(line.to_owned()));
                // Jeton's own helper commands report their failure this way.
                let own = line.strip_prefix("jeton: ").map(single_line);
                if let Some(message) = own.or_else(|| diagnose(line).map(str::to_owned)) {
                    let _ = send.send(ProcessEvent::Error(message));
                }
            }
        }
    });
}

fn diagnose(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("protonpath") && (lower.contains("not found") || lower.contains("empty")) {
        Some("umu could not find or download Proton.")
    } else if lower.contains("no space left") || lower.contains("not enough free space") {
        Some("There is not enough free disk space.")
    } else if lower.contains("failed to connect") || lower.contains("network is unreachable") {
        Some("The backend could not reach the network.")
    } else if lower.contains("not logged in") || lower.contains("login failed") {
        Some("The store sign-in expired. Sign in again from Settings.")
    } else if lower.contains("executable not found") || lower.contains("c0000135") {
        Some("The game executable or a required Windows library could not be loaded.")
    } else {
        None
    }
}

/// Environment for running a Windows game through umu-launcher.
pub fn proton_env(store: &str, id: &str, prefix: &Path) -> Vec<(&'static str, OsString)> {
    // umu knows no store for custom games, and its database cannot name them.
    let custom = store == crate::custom::STORE;
    let mut variables = vec![
        ("STORE", if custom { "none" } else { store }.into()),
        ("WINEPREFIX", prefix.as_os_str().to_owned()),
        (
            "PROTONPATH",
            crate::launch::Settings::load().proton_for(store, id).into(),
        ),
    ];
    if let Some(game) = (!custom).then(|| crate::umu::game_id(store, id)).flatten() {
        variables.push(("GAMEID", game.into()));
    }
    variables
}

/// Runs a game until it exits, keeping its output in a per-game log.
pub fn play(command: Command, store: &str, id: &str) -> io::Result<()> {
    let log = GameLog::create(store, id)?;
    play_logged(command, &log)
}

pub fn play_logged(mut command: Command, log: &GameLog) -> io::Result<()> {
    prepare_fixes(&command, log)?;
    let status = command
        .stdin(Stdio::null())
        .stdout(log.writer()?)
        .stderr(log.writer()?)
        .process_group(0)
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    error.kind(),
                    "A required store or Proton helper was not found.",
                )
            } else {
                error
            }
        })?
        .wait()?;
    let reason = log.finish();
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} Log: {}",
            reason.unwrap_or("The game or store helper exited with an error."),
            log.path.display()
        )))
    }
}

/// Log line written before a Proton game's fixes are installed.
pub const PREPARING: &str = "Jeton: preparing game fixes";
/// Log line written once they are in place and the game itself starts.
pub const STARTING: &str = "Jeton: starting the game";

/// Lets GE-Proton's protonfixes install a Proton game's winetricks verbs before the game starts.
/// Without a display protonfixes shows no zenity dialog: Jeton's status line shows the step
/// instead, and the real launch then finds the fixes in place. Native games are left alone.
fn prepare_fixes(command: &Command, log: &GameLog) -> io::Result<()> {
    let variables: Vec<_> = command
        .get_envs()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect();
    if !variables.iter().any(|(name, _)| *name == "PROTONPATH") {
        return Ok(());
    }
    writeln!(log.writer()?, "{PREPARING}")?;
    // hostname.exe ships in every prefix and exits at once. A failure here is not fatal: the
    // launch itself still applies the fixes, only with protonfixes' own dialog.
    let _ = Command::new("umu-run")
        .arg("hostname.exe")
        .envs(variables)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log.writer()?)
        .process_group(0)
        .status();
    writeln!(log.writer()?, "{STARTING}")?;
    Ok(())
}

/// The output of the latest launch of one game, readable only by the user.
pub struct GameLog {
    pub path: PathBuf,
}

impl GameLog {
    pub fn path(store: &str, id: &str) -> io::Result<PathBuf> {
        Ok(crate::epic::state_root()?
            .join("logs")
            .join(format!("{store}-{id}.log")))
    }

    pub fn create(store: &str, id: &str) -> io::Result<Self> {
        let path = Self::path(store, id)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path.parent().unwrap_or(&path))?;
        OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self { path })
    }

    pub fn writer(&self) -> io::Result<File> {
        OpenOptions::new().append(true).open(&self.path)
    }

    /// Masks launch credentials in the log and returns the first recognised failure.
    fn finish(&self) -> Option<&'static str> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .ok()?;
        let mut bytes = Vec::new();
        (&mut file).take(LIMIT).read_to_end(&mut bytes).ok()?;
        // Masking keeps every byte in place, so only the start of a long log is rewritten.
        if scrub(&mut bytes) {
            let _ = file.write_all_at(&bytes, 0);
        }
        String::from_utf8_lossy(&bytes)
            .lines()
            .flat_map(|line| line.split('\r'))
            .find_map(diagnose)
    }
}

/// Masks Epic exchange codes and ownership-token paths that launchers may echo.
pub fn scrub(text: &mut [u8]) -> bool {
    let mut changed = false;
    for key in [b"-AUTH_PASSWORD=".as_slice(), b"-epicovt="] {
        let mut start = 0;
        while let Some(found) = text[start..]
            .windows(key.len())
            .position(|window| window == key)
        {
            let mut index = start + found + key.len();
            while index < text.len()
                && !text[index].is_ascii_whitespace()
                && !matches!(text[index], b'\'' | b'"' | b',' | b']')
            {
                if text[index] != b'*' {
                    text[index] = b'*';
                    changed = true;
                }
                index += 1;
            }
            start = index;
        }
    }
    changed
}

pub fn curl() -> Command {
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

pub fn confirm(message: &str) -> io::Result<bool> {
    print!("{message} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// A store helper: `variable` when set, the copy Jeton's package bundles, or one on `PATH`.
pub fn helper(name: &str, variable: &str) -> OsString {
    if let Some(path) = env::var_os(variable) {
        return path;
    }
    let installed = PathBuf::from("/usr/lib/jeton").join(name);
    if installed.is_file() {
        installed.into_os_string()
    } else {
        name.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_credentials_are_hidden_in_logs() {
        let mut text =
            b"['game.exe', '-AUTH_PASSWORD=abc123', '-epicovt=/tmp/x.ovt', '-epicenv=Prod']"
                .to_vec();
        assert!(scrub(&mut text));
        assert_eq!(
            text,
            b"['game.exe', '-AUTH_PASSWORD=******', '-epicovt=**********', '-epicenv=Prod']"
        );
        assert!(!scrub(&mut text));
        let mut end = b"-AUTH_PASSWORD=abc".to_vec();
        assert!(scrub(&mut end));
        assert_eq!(end, b"-AUTH_PASSWORD=***");
    }

    #[test]
    fn failed_launch_keeps_a_scrubbed_log_and_explains_it() {
        let temp = tempfile::tempdir().unwrap();
        let log = GameLog {
            path: temp.path().join("epic-demo.log"),
        };
        fs::write(&log.path, b"").unwrap();
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "echo 'run -AUTH_PASSWORD=secret'; echo 'err:module:import_dll c0000135' >&2; exit 3",
        ]);
        let error = play_logged(command, &log).unwrap_err().to_string();
        assert!(error.starts_with("The game executable or a required Windows library"));
        assert!(error.ends_with(&log.path.display().to_string()));
        let text = fs::read_to_string(&log.path).unwrap();
        assert!(text.contains("-AUTH_PASSWORD=******") && !text.contains("secret"));
        assert!(text.contains("c0000135"));

        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        assert!(play_logged(command, &log).is_ok());
    }
}
