// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env, fs,
    fs::OpenOptions,
    io,
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    backends::{Backends, Service},
    epic::{absolute_env, valid_id},
};

#[derive(Clone, Deserialize, Serialize)]
pub struct Transfer {
    generation: String,
    pub service: Service,
    id: String,
    pub title: String,
    pub update: bool,
    pub percent: Option<u8>,
    pub state: TransferState,
    pid: Option<u32>,
    created: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub enum TransferState {
    Running,
    Complete,
    Failed(String),
}

impl Transfer {
    pub fn running(&self) -> bool {
        matches!(self.state, TransferState::Running)
    }
}

pub struct Downloads {
    root: PathBuf,
}

impl Downloads {
    pub fn new() -> io::Result<Self> {
        let root = absolute_env("XDG_STATE_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".local/state")))
            .ok_or_else(|| io::Error::other("Set HOME or XDG_STATE_HOME to an absolute path"))?
            .join("jeton/downloads");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        Ok(Self { root })
    }

    pub fn current(&self) -> Option<Transfer> {
        let mut transfer: Transfer =
            serde_json::from_slice(&fs::read(self.root.join("latest.json")).ok()?).ok()?;
        if transfer.running() {
            let interrupted = match transfer.pid {
                Some(pid) => !PathBuf::from(format!("/proc/{pid}")).is_dir(),
                None => timestamp().saturating_sub(transfer.created) > 10,
            };
            if interrupted {
                transfer.state = TransferState::Failed(
                    "Download was interrupted. Start it again from the library.".into(),
                );
            }
        }
        Some(transfer)
    }

    pub fn start(
        &self,
        service: Service,
        id: String,
        title: String,
        update: bool,
    ) -> io::Result<()> {
        if self.current().is_some_and(|transfer| transfer.running()) {
            return Err(io::Error::other("Another download is already running."));
        }
        if !valid_id(&id) {
            return Err(io::Error::other("Invalid game ID."));
        }
        let executable = env::current_exe()?;
        let generation = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        let mut transfer = Transfer {
            generation,
            service,
            id,
            title,
            update,
            percent: None,
            state: TransferState::Running,
            pid: None,
            created: timestamp(),
        };
        self.write(&transfer)?;
        match Command::new(executable)
            .args(["--transfer-worker", &transfer.generation])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                Ok(())
            }
            Err(error) => {
                transfer.state =
                    TransferState::Failed("Could not start the download worker.".into());
                self.write(&transfer)?;
                Err(error)
            }
        }
    }

    pub fn run(&self, generation: &str) -> io::Result<()> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.root.join("transfer.lock"))?;
        lock.lock()?;
        let mut transfer = self
            .current()
            .filter(|job| job.generation == generation && job.running())
            .ok_or_else(|| io::Error::other("Download request is no longer current."))?;
        transfer.pid = Some(std::process::id());
        self.write(&transfer)?;
        let service = transfer.service;
        let id = transfer.id.clone();
        let result = Backends::worker().and_then(|backends| {
            backends.transfer(service, &id, transfer.update, |percent| {
                if transfer.percent.is_none_or(|previous| percent > previous) {
                    transfer.percent = Some(percent);
                    let _ = self.write(&transfer);
                }
            })
        });
        transfer.state = match result {
            Ok(()) => TransferState::Complete,
            Err(error) => TransferState::Failed(error.to_string()),
        };
        self.write(&transfer)
    }

    fn write(&self, transfer: &Transfer) -> io::Result<()> {
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, transfer)?;
        pending.persist(self.root.join("latest.json"))?;
        Ok(())
    }
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
