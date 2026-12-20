// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

use crate::{
    epic::{Account, Epic, Game, Operation, single_line},
    gog::Gog,
    itch::Itch,
    luna::Luna,
};

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum Service {
    Epic,
    Luna,
    Gog,
    Itch,
}

impl Service {
    pub const ALL: [Self; 4] = [Self::Epic, Self::Luna, Self::Gog, Self::Itch];

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Epic => "Epic",
            Self::Luna => "Amazon Luna",
            Self::Gog => "GOG",
            Self::Itch => "itch.io",
        }
    }

    /// The store name that prefixes this service's game logs.
    pub fn log_store(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::Luna => "amazon",
            Self::Gog => "gog",
            Self::Itch => "itchio",
        }
    }
}

#[derive(Clone)]
pub struct Backends {
    epic: Epic,
    luna: Luna,
    gog: Gog,
    itch: Itch,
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
        })
    }

    pub fn adoption_targets(&self) -> crate::heroic::Targets {
        crate::heroic::Targets {
            legendary: self.epic.root().join("legendary"),
            nile: self.luna.root().join("nile"),
            gog: self.gog.root().to_owned(),
            prefixes: [
                self.epic.root().join("prefixes"),
                self.luna.root().join("prefixes"),
                self.gog.root().join("prefixes"),
                self.itch.root().join("prefixes"),
            ],
        }
    }

    pub fn account(&self, service: Service) -> Account {
        match service {
            Service::Epic => self.epic.account(),
            Service::Luna => self.luna.account(),
            Service::Gog => self.gog.account(),
            Service::Itch => self.itch.account(),
        }
    }

    pub fn cached(&self, service: Service) -> io::Result<(Vec<Game>, bool)> {
        match service {
            Service::Epic => self.epic.cached(),
            Service::Luna => self.luna.cached().map(|games| (games, false)),
            Service::Gog => self.gog.cached().map(|games| (games, false)),
            Service::Itch => self.itch.cached().map(|games| (games, false)),
        }
    }

    pub fn sync(&self, service: Service) -> io::Result<Vec<Game>> {
        match service {
            Service::Epic => self.epic.sync(),
            Service::Luna => self.luna.sync(),
            Service::Gog => self.gog.sync(),
            Service::Itch => self.itch.sync(),
        }
    }

    pub fn run(&self, service: Service, operation: &Operation) -> io::Result<()> {
        match service {
            Service::Epic => self.epic.run(operation),
            Service::Luna => self.luna.run(operation),
            Service::Gog => self.gog.run(operation),
            Service::Itch => self.itch.run(operation),
        }
    }

    pub fn transfer(
        &self,
        service: Service,
        id: &str,
        update: bool,
        progress: impl FnMut(u8),
    ) -> io::Result<()> {
        let command = match service {
            Service::Epic => self.epic.transfer(id, update),
            Service::Luna => self.luna.transfer(id, update),
            Service::Gog => self.gog.transfer(id, update),
            Service::Itch => self.itch.transfer(id, update),
        }?;
        if let Some(error) = observed(command, progress)? {
            return Err(io::Error::other(error));
        }
        let (games, _) = self.cached(service)?;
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
}

pub fn observed(mut command: Command, mut progress: impl FnMut(u8)) -> io::Result<Option<String>> {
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
    let (send, receive) = mpsc::sync_channel(32);
    if let Some(out) = child.stdout.take() {
        observe_output(out, send.clone());
    }
    if let Some(out) = child.stderr.take() {
        observe_output(out, send.clone());
    }
    drop(send);
    let mut reason = None;
    for event in receive {
        match event {
            ProcessEvent::Progress(percent) => progress(percent),
            ProcessEvent::Error(error) => reason = Some(error),
        }
    }
    if child.wait()?.success() {
        Ok(None)
    } else {
        Ok(Some(reason.unwrap_or_else(|| {
            "The game or store helper exited with an error.".into()
        })))
    }
}

enum ProcessEvent {
    Progress(u8),
    Error(String),
}

fn observe_output(input: impl io::Read + Send + 'static, send: mpsc::SyncSender<ProcessEvent>) {
    std::thread::spawn(move || {
        for line in BufReader::new(input).split(b'\n').map_while(Result::ok) {
            let text = String::from_utf8_lossy(&line);
            for line in text.split('\r') {
                if let Some(value) = line
                    .split(|ch: char| !(ch.is_ascii_digit() || matches!(ch, '.' | '%')))
                    .find_map(|word| word.strip_suffix('%')?.parse::<f32>().ok())
                    .filter(|value| (0.0..=100.0).contains(value))
                {
                    let _ = send.send(ProcessEvent::Progress(value as u8));
                }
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
    let mut variables = vec![
        ("STORE", store.into()),
        ("WINEPREFIX", prefix.as_os_str().to_owned()),
        (
            "PROTONPATH",
            env::var_os("JETON_PROTON").unwrap_or_else(|| "GE-Proton".into()),
        ),
    ];
    if let Some(game) = crate::umu::game_id(store, id) {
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

pub fn heroic_helper(name: &str, variable: &str) -> OsString {
    if let Some(path) = env::var_os(variable) {
        return path;
    }
    let installed = PathBuf::from("/usr/lib/jeton").join(name);
    if installed.is_file() {
        return installed.into_os_string();
    }
    let available = env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|directory| {
            directory.join(name).metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    });
    let bundled =
        PathBuf::from("/usr/lib/heroic-games-launcher/app.asar.unpacked/build/bin/x64/linux")
            .join(name);
    if !available && bundled.is_file() {
        bundled.into_os_string()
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
