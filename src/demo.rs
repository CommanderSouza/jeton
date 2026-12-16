// SPDX-License-Identifier: GPL-3.0-or-later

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

#[derive(Clone, Copy)]
pub enum Status {
    Installed,
    Available,
    Update,
}

pub struct Game {
    pub title: &'static str,
    pub store: usize,
    pub platform: &'static str,
    pub status: Status,
    pub description: &'static str,
}

pub const GAMES: &[Game] = &[
    Game {
        title: "Aster Circuit",
        store: 0,
        platform: "Windows · GE-Proton",
        status: Status::Installed,
        description: "Race through a solar-powered city after dark.",
    },
    Game {
        title: "Bellweather",
        store: 3,
        platform: "Native Linux",
        status: Status::Installed,
        description: "Follow a trail of handwritten forecasts across a quiet island.",
    },
    Game {
        title: "Cinder Atlas",
        store: 2,
        platform: "Windows · GE-Proton",
        status: Status::Available,
        description: "Chart old roads through a valley of sleeping volcanoes.",
    },
    Game {
        title: "Drift Signal",
        store: 1,
        platform: "Windows · GE-Proton",
        status: Status::Update,
        description: "Recover lost transmissions from the edge of the asteroid belt.",
    },
    Game {
        title: "Floodlight",
        store: 0,
        platform: "Windows · GE-Proton",
        status: Status::Available,
        description: "Keep the lights on during a night shift at a remote harbor.",
    },
    Game {
        title: "Glass Garden",
        store: 3,
        platform: "Native Linux",
        status: Status::Available,
        description: "Grow a miniature forest inside a series of abandoned terrariums.",
    },
    Game {
        title: "Hollow Crown",
        store: 2,
        platform: "Native Linux",
        status: Status::Installed,
        description: "Solve a mystery in a castle that rearranges itself at dusk.",
    },
    Game {
        title: "Juniper Run",
        store: 1,
        platform: "Windows · GE-Proton",
        status: Status::Available,
        description: "Deliver letters on a bicycle before the first winter snow.",
    },
];
