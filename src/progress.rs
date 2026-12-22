// SPDX-License-Identifier: GPL-3.0-or-later

//! Turns the log lines of umu-launcher and the store helpers into short status text while a game starts.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, SystemTime},
};

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const TAIL: u64 = 16 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Step(String),
    Running,
}

/// Describes one log line, or `None` when it says nothing about the start-up.
pub fn describe(line: &str) -> Option<Stage> {
    let line = line.trim();
    if line == crate::backends::PREPARING {
        return Some(Stage::Step("Checking game fixes…".into()));
    }
    if line == crate::backends::STARTING {
        return Some(Stage::Step("Starting…".into()));
    }
    // GE-Proton's protonfixes installs winetricks verbs before the game starts.
    if line.starts_with("ProtonFixes") && line.contains("INFO: Installing winetricks ") {
        return Some(Stage::Step("Installing game fixes…".into()));
    }
    if line.starts_with("Proton: Upgrading prefix") {
        return Some(Stage::Step("Preparing the Wine prefix…".into()));
    }
    if line.starts_with("ProtonFixes") || line.starts_with("INFO: Running '") {
        return Some(Stage::Running);
    }
    let text = line.split_once("INFO: ")?.1;
    let step = if let Some(name) = text.strip_prefix("Downloading ") {
        if name.starts_with("steamrt") {
            "Downloading Steam runtime".into()
        } else {
            format!("Downloading {}", proton(name)?)
        }
    } else if let Some(name) = text.strip_prefix("Extracting ") {
        format!("Extracting {}", proton(name)?)
    } else if text.starts_with("Updating steamrt") {
        "Updating Steam runtime".into()
    } else if text.starts_with("Verifying integrity of") {
        "Verifying Steam runtime".into()
    } else if text.starts_with("Logging in") || text.starts_with("Getting authentication") {
        "Logging in to Epic".into()
    } else {
        return None;
    };
    Some(Stage::Step(format!("{step}…")))
}

/// The Proton build in a file name such as `GE-Proton11-19-x86_64.tar.gz`.
fn proton(file: &str) -> Option<&str> {
    let name = file
        .split(['.', ' '])
        .next()
        .filter(|name| name.contains("Proton"))?;
    Some(name.strip_suffix("-x86_64").unwrap_or(name))
}

/// The latest recognised stage in a block of log text. While Jeton prepares the game's fixes,
/// Proton runs a stand-in program, so nothing then means the game itself is running.
pub fn latest(text: &str) -> Option<Stage> {
    let mut preparing = false;
    let mut stage = None;
    for line in text.lines().flat_map(|line| line.split('\r')) {
        match line.trim() {
            crate::backends::PREPARING => preparing = true,
            crate::backends::STARTING => preparing = false,
            _ => {}
        }
        match describe(line) {
            Some(Stage::Running) if preparing => {}
            Some(found) => stage = Some(found),
            None => {}
        }
    }
    stage
}

/// The stage reached by a log written since `since`, reading only its end.
pub fn read(path: &Path, since: SystemTime) -> Option<Stage> {
    let mut file = File::open(path).ok()?;
    if file.metadata().ok()?.modified().ok()? < since {
        return None;
    }
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL)))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    latest(&String::from_utf8_lossy(&bytes))
}

/// The status line for a game that is starting or running.
pub fn status(title: &str, stage: Option<&Stage>, elapsed: Duration) -> String {
    let clock = format!("{}:{:02}", elapsed.as_secs() / 60, elapsed.as_secs() % 60);
    match stage {
        Some(Stage::Running) => format!("▶ {title} is running · {clock}"),
        _ => {
            let frame = FRAMES[(elapsed.as_millis() / 100) as usize % FRAMES.len()];
            let step = match stage {
                Some(Stage::Step(step)) => step.as_str(),
                _ => "Starting…",
            };
            format!("{frame} {title}: {step} {clock}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(text: &str) -> Option<Stage> {
        Some(Stage::Step(text.into()))
    }

    #[test]
    fn umu_lines_become_short_text() {
        assert_eq!(
            describe("INFO: Downloading GE-Proton11-19-x86_64.tar.gz..."),
            step("Downloading GE-Proton11-19…")
        );
        assert_eq!(
            describe("INFO: Downloading GE-Proton11-19-x86_64.sha512sum..."),
            step("Downloading GE-Proton11-19…")
        );
        assert_eq!(
            describe("INFO: Extracting GE-Proton11-19-x86_64.tar.gz..."),
            step("Extracting GE-Proton11-19…")
        );
        assert_eq!(
            describe("INFO: Updating steamrt4 to 4.0.20261209.273066..."),
            step("Updating Steam runtime…")
        );
        assert_eq!(
            describe("INFO: Downloading steamrt4 (4.0.20261209.273066), please wait..."),
            step("Downloading Steam runtime…")
        );
        assert_eq!(
            describe("INFO: Verifying integrity of steamrt4_platform_4.0.20261209.273066..."),
            step("Verifying Steam runtime…")
        );
        assert_eq!(
            describe("[Core] INFO: Logging in..."),
            step("Logging in to Epic…")
        );
    }

    #[test]
    fn handoff_lines_mean_running() {
        assert_eq!(
            describe("INFO: Running 'GE-Proton11-19-x86_64' using runtime 'steamrt4'"),
            Some(Stage::Running)
        );
        assert_eq!(
            describe("ProtonFixes[1390712] INFO: Running checks"),
            Some(Stage::Running)
        );
    }

    #[test]
    fn protonfixes_steps_show_until_the_game_starts() {
        assert_eq!(
            describe("ProtonFixes[3491520] INFO: Installing winetricks vcrun2022"),
            step("Installing game fixes…")
        );
        assert_eq!(
            describe("Proton: Upgrading prefix from None to 11.0-100 with GE-Proton11-19 (/p/)"),
            step("Preparing the Wine prefix…")
        );
        let log = "ProtonFixes[1] INFO: Installing winetricks vcrun2022\n\
                   Executing w_do_call vcrun2022\n";
        assert_eq!(latest(log), step("Installing game fixes…"));
        let log = format!("{log}ProtonFixes[1] INFO: Winetricks complete\n");
        assert_eq!(latest(&log), Some(Stage::Running));
    }

    #[test]
    fn the_fixes_run_is_not_the_game() {
        let log = "Jeton: preparing game fixes\n\
                   INFO: Running 'GE-Proton11-19-x86_64' using runtime 'steamrt4'\n\
                   ProtonFixes[1] INFO: Running checks\n";
        assert_eq!(latest(log), step("Checking game fixes…"));
        let log = format!("{log}ProtonFixes[1] INFO: Installing winetricks vcrun2022\n");
        assert_eq!(latest(&log), step("Installing game fixes…"));
        let log = format!("{log}Jeton: starting the game\n");
        assert_eq!(latest(&log), step("Starting…"));
        let log = format!("{log}INFO: Running 'GE-Proton11-19-x86_64' using runtime 'steamrt4'\n");
        assert_eq!(latest(&log), Some(Stage::Running));
    }

    #[test]
    fn other_lines_are_ignored() {
        assert_eq!(describe("INFO: No GAMEID set, using umu-default"), None);
        assert_eq!(describe("INFO: steamrt4 is up to date"), None);
        assert_eq!(describe("wine: something"), None);
    }

    #[test]
    fn latest_stage_wins_and_carriage_returns_split_lines() {
        let log = "INFO: Downloading GE-Proton11-19-x86_64.tar.gz...\nINFO: Extracting GE-Proton11-19-x86_64.tar.gz...\rINFO: Updating steamrt4 to 1\nINFO: Using x\n";
        assert_eq!(latest(log), step("Updating Steam runtime…"));
        assert_eq!(latest("INFO: nothing\n"), None);
    }

    #[test]
    fn status_shows_spinner_stage_and_time() {
        let stage = step("Verifying Steam runtime…");
        assert_eq!(
            status("Parakeet", stage.as_ref(), Duration::from_secs(83)),
            "⠋ Parakeet: Verifying Steam runtime… 1:23"
        );
        assert_eq!(
            status("Parakeet", None, Duration::from_millis(150)),
            "⠙ Parakeet: Starting… 0:00"
        );
        assert_eq!(
            status("Parakeet", Some(&Stage::Running), Duration::from_secs(5)),
            "▶ Parakeet is running · 0:05"
        );
    }
}
