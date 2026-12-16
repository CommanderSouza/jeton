// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
};

use crate::{
    epic::{Account, Epic, Game, Operation},
    gog::Gog,
    luna::Luna,
};

#[derive(Clone, Copy, PartialEq)]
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
        let (epic, lock) = Epic::new()?;
        Ok((
            Self {
                epic,
                luna: Luna::new()?,
                gog: Gog::new()?,
            },
            lock,
        ))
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
