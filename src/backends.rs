// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
};

use crate::{
    epic::{Account, Epic, Game, Operation},
    gog::Gog,
    luna::Luna,
};

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum Service {
    Epic,
    Luna,
    Gog,
}

impl Service {
    pub const ALL: [Self; 3] = [Self::Epic, Self::Luna, Self::Gog];

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Epic => "Epic",
            Self::Luna => "Amazon Luna",
            Self::Gog => "GOG",
        }
    }
}

#[derive(Clone)]
pub struct Backends {
    epic: Epic,
    luna: Luna,
    gog: Gog,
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
        })
    }

    pub fn account(&self, service: Service) -> Account {
        match service {
            Service::Epic => self.epic.account(),
            Service::Luna => self.luna.account(),
            Service::Gog => self.gog.account(),
        }
    }

    pub fn cached(&self, service: Service) -> io::Result<(Vec<Game>, bool)> {
        match service {
            Service::Epic => self.epic.cached(),
            Service::Luna => self.luna.cached().map(|games| (games, false)),
            Service::Gog => self.gog.cached().map(|games| (games, false)),
        }
    }

    pub fn sync(&self, service: Service) -> io::Result<Vec<Game>> {
        match service {
            Service::Epic => self.epic.sync(),
            Service::Luna => self.luna.sync(),
            Service::Gog => self.gog.sync(),
        }
    }

    pub fn run(&self, service: Service, operation: &Operation) -> io::Result<()> {
        match service {
            Service::Epic => self.epic.run(operation),
            Service::Luna => self.luna.run(operation),
            Service::Gog => self.gog.run(operation),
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

pub fn observed(
    mut command: Command,
    mut progress: impl FnMut(u8),
) -> io::Result<Option<&'static str>> {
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
        Ok(Some(reason.unwrap_or(
            "The game or store helper exited with an error.",
        )))
    }
}

enum ProcessEvent {
    Progress(u8),
    Error(&'static str),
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
                let lower = line.to_ascii_lowercase();
                let message = if lower.contains("protonpath")
                    && (lower.contains("not found") || lower.contains("empty"))
                {
                    Some("umu could not find or download Proton.")
                } else if lower.contains("no space left") || lower.contains("not enough free space")
                {
                    Some("There is not enough free disk space.")
                } else if lower.contains("failed to connect")
                    || lower.contains("network is unreachable")
                {
                    Some("The backend could not reach the network.")
                } else if lower.contains("not logged in") || lower.contains("login failed") {
                    Some("The store sign-in expired. Sign in again from Settings.")
                } else if lower.contains("executable not found") || lower.contains("c0000135") {
                    Some("The game executable or a required Windows library could not be loaded.")
                } else {
                    None
                };
                if let Some(message) = message {
                    let _ = send.send(ProcessEvent::Error(message));
                }
            }
        }
    });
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
