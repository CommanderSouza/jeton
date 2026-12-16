// SPDX-License-Identifier: GPL-3.0-or-later

use crate::epic::{Game, Status};

pub struct Store {
    pub name: &'static str,
    pub glyph: &'static str,
    pub backend: &'static str,
}

pub const STORES: [Store; 4] = [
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
        backend: "butlerd",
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
        platform: "Windows · GE-Proton",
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
        platform: "Windows · GE-Proton",
        status: Status::Available,
        description: "Chart old roads through a valley of sleeping volcanoes.",
    },
    DemoGame {
        title: "Drift Signal",
        store: 1,
        platform: "Windows · GE-Proton",
        status: Status::Update,
        description: "Recover lost transmissions from the edge of the asteroid belt.",
    },
    DemoGame {
        title: "Floodlight",
        store: 0,
        platform: "Windows · GE-Proton",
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
        platform: "Windows · GE-Proton",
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
