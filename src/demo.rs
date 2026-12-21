// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    backends::Service,
    downloads::{Item, Progress, State},
    epic::{Game, Status},
};

pub struct Store {
    pub name: &'static str,
    pub glyph: &'static str,
    pub backend: &'static str,
}

pub const STORES: [Store; 5] = [
    Store {
        name: "Epic",
        glyph: "◆",
        backend: "Legendary",
    },
    Store {
        name: "Amazon",
        glyph: "◇",
        backend: "Nile",
    },
    Store {
        name: "GOG",
        glyph: "◈",
        backend: "gogdl",
    },
    Store {
        name: "itch.io",
        glyph: "✦",
        backend: "butler",
    },
    Store {
        name: "Custom",
        glyph: "✚",
        backend: "Jeton",
    },
];

struct DemoGame {
    pub title: &'static str,
    pub store: usize,
    pub platform: &'static str,
    pub status: Status,
    pub description: &'static str,
}

const GAMES: &[DemoGame] = &[
    DemoGame {
        title: "Aster Circuit",
        store: 0,
        platform: "Windows",
        status: Status::Installed,
        description: "Race through a solar-powered city after dark.",
    },
    DemoGame {
        title: "Bellweather",
        store: 3,
        platform: "Native Linux",
        status: Status::Installed,
        description: "Follow a trail of handwritten forecasts across a quiet island.",
    },
    DemoGame {
        title: "Cinder Atlas",
        store: 2,
        platform: "Windows",
        status: Status::Available,
        description: "Chart old roads through a valley of sleeping volcanoes.",
    },
    DemoGame {
        title: "Drift Signal",
        store: 1,
        platform: "Windows",
        status: Status::Update,
        description: "Recover lost transmissions from the edge of the asteroid belt.",
    },
    DemoGame {
        title: "Floodlight",
        store: 0,
        platform: "Windows",
        status: Status::Available,
        description: "Keep the lights on during a night shift at a remote harbor.",
    },
    DemoGame {
        title: "Glass Garden",
        store: 3,
        platform: "Native Linux",
        status: Status::Available,
        description: "Grow a miniature forest inside a series of abandoned terrariums.",
    },
    DemoGame {
        title: "Hollow Crown",
        store: 2,
        platform: "Native Linux",
        status: Status::Installed,
        description: "Solve a mystery in a castle that rearranges itself at dusk.",
    },
    DemoGame {
        title: "Juniper Run",
        store: 1,
        platform: "Windows",
        status: Status::Available,
        description: "Deliver letters on a bicycle before the first winter snow.",
    },
];

pub fn library() -> Vec<Game> {
    GAMES
        .iter()
        .map(|game| Game {
            title: game.title.into(),
            store: game.store,
            platform: game.platform,
            status: game.status,
            description: game.description.into(),
            developer: if game.title == "Aster Circuit" {
                "Copper Orbit".into()
            } else {
                String::new()
            },
            release: if game.title == "Aster Circuit" {
                "2025-09-18".into()
            } else {
                String::new()
            },
            version: if game.title == "Aster Circuit" {
                "1.4.2".into()
            } else {
                String::new()
            },
            size: None,
            artwork: (game.title == "Aster Circuit")
                .then(|| "demo:aster-circuit".into())
                .into_iter()
                .collect(),
            id: None,
        })
        .collect()
}

/// The sizes a store would report for the demo games that are not installed.
pub fn size(title: &str) -> Option<crate::sizes::Size> {
    const MIB: u64 = 1024 * 1024;
    let (download, install) = match title {
        "Cinder Atlas" => (18_637 * MIB, 23 * 1024 * MIB),
        "Floodlight" => (5_222 * MIB, 7 * 1024 * MIB),
        "Juniper Run" => (3_686 * MIB, 3_686 * MIB),
        "Glass Garden" => {
            return Some(crate::sizes::Size {
                install: None,
                download: Some(412 * MIB),
            });
        }
        _ => return None,
    };
    Some(crate::sizes::Size {
        install: Some(install),
        download: Some(download),
    })
}

/// A custom game, kept in memory.
pub fn custom() -> crate::custom::Library {
    crate::custom::Library::memory(vec![crate::custom::Entry {
        id: "lantern-keep".into(),
        title: "Lantern Keep".into(),
        executable: "/opt/games/Lantern Keep/LanternKeep.exe".into(),
        arguments: "-windowed".into(),
        folder: None,
        image: None,
    }])
}

/// A queue showing each download state, kept in memory.
pub fn downloads() -> Vec<Item> {
    const GIB: u64 = 1024 * 1024 * 1024;
    let item = |key,
                service,
                title: &str,
                update,
                state,
                percent: Option<f32>,
                total: u64,
                speed: Option<u64>| Item {
        key,
        service,
        id: format!("demo-{key}"),
        title: title.into(),
        update,
        folder: None,
        state,
        progress: Progress {
            percent,
            done: percent.map(|percent| (f64::from(percent) / 100.0 * total as f64) as u64),
            total: Some(total),
            speed,
            eta: None,
            installing: false,
        },
        request: None,
        started: percent.is_some(),
        external: false,
    };
    vec![
        item(
            1,
            Service::Gog,
            "Cinder Atlas",
            false,
            State::Downloading,
            Some(42.5),
            23 * GIB,
            Some(18 * 1024 * 1024),
        ),
        item(
            2,
            Service::Luna,
            "Drift Signal",
            true,
            State::Queued,
            None,
            2 * GIB,
            None,
        ),
        item(
            3,
            Service::Epic,
            "Floodlight",
            false,
            State::Paused,
            Some(12.0),
            7 * GIB,
            None,
        ),
        item(
            4,
            Service::Itch,
            "Bellweather",
            false,
            State::Done,
            Some(100.0),
            GIB / 2,
            None,
        ),
    ]
}
