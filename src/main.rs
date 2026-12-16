// SPDX-License-Identifier: GPL-3.0-or-later

mod app;
mod demo;
mod ui;

use std::{env, io, process::ExitCode};

use ratatui::crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture},
    execute,
};

fn main() -> ExitCode {
    match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => match ratatui::run(run) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("jeton: {error}");
                ExitCode::FAILURE
            }
        },
        [arg] if arg == "--version" || arg == "-V" => {
            println!("jeton {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [arg] if arg == "--help" || arg == "-h" => {
            println!("Jeton — terminal game launcher preview\n\nUsage: jeton [--help | --version]");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("Usage: jeton [--help | --version]");
            ExitCode::from(2)
        }
    }
}

fn run(terminal: &mut ratatui::DefaultTerminal) -> io::Result<()> {
    let _mouse = MouseCapture;
    execute!(io::stdout(), EnableMouseCapture)?;
    let mut app = app::App::default();
    while !app.quit {
        let mut targets = ui::Targets::default();
        terminal.draw(|frame| ui::draw(frame, &mut app, &mut targets))?;
        app.handle(event::read()?, &targets);
    }
    Ok(())
}

struct MouseCapture;

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture);
    }
}
