// SPDX-License-Identifier: GPL-3.0-or-later

mod app;
mod artwork;
mod backends;
mod custom;
mod demo;
mod downloads;
mod epic;
mod gog;
mod graphics;
mod heroic;
mod itch;
mod launch;
mod luna;
mod migrate;
mod progress;
mod ui;
mod umu;

use std::{env, io, process::ExitCode, time::Duration};

use ratatui::crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture},
    execute,
};

fn main() -> ExitCode {
    match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => run_app(launch()),
        [flag] if flag == "--download-worker" => {
            run_app(downloads::Downloads::new().and_then(|downloads| downloads.work()))
        }
        [flag, id, rest @ ..]
            if flag == "--itch-transfer" && rest.iter().all(|arg| arg == "--update") =>
        {
            run_app(
                itch::Itch::new().and_then(|itch| {
                    itch.perform_transfer(&id.to_string_lossy(), !rest.is_empty())
                }),
            )
        }
        [command, rest @ ..]
            if command == "migrate-installs" && rest.iter().all(|arg| arg == "--dry-run") =>
        {
            migrate_installs(!rest.is_empty())
        }
        [arg] if arg == "--demo" => run_app(ratatui::run(|terminal| {
            draw(terminal, &mut app::App::demo())
        })),
        [arg] if arg == "--version" || arg == "-V" => {
            println!("jeton {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [arg] if arg == "--help" || arg == "-h" => {
            println!(
                "Jeton — terminal game launcher\n\nUsage: jeton [--demo | --help | --version]\n       jeton migrate-installs [--dry-run]\n\nmigrate-installs moves games from Jeton 0.8's id folders to ~/Games/Jeton/<Store>/<Game>."
            );
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("Usage: jeton [--demo | --help | --version | migrate-installs [--dry-run]]");
            ExitCode::from(2)
        }
    }
}

fn migrate_installs(dry_run: bool) -> ExitCode {
    let report = backends::Backends::worker()
        .and_then(|backends| migrate::run(&backends, &downloads::Downloads::new()?, dry_run));
    match report {
        Ok(lines) if lines.is_empty() => {
            println!("All games already use ~/Games/Jeton/<Store>/<Game>.");
            ExitCode::SUCCESS
        }
        Ok(lines) => {
            for (_, line) in &lines {
                println!("{line}");
            }
            if lines.iter().all(|(ok, _)| *ok) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => run_app(Err(error)),
    }
}

fn run_app(result: io::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("jeton: {error}");
            ExitCode::FAILURE
        }
    }
}

fn launch() -> io::Result<()> {
    let (backends, _lock) = backends::Backends::new()?;
    let mut app = app::App::live(backends.clone(), downloads::Downloads::new()?);
    loop {
        ratatui::run(|terminal| draw(terminal, &mut app))?;
        if std::mem::take(&mut app.adopt_heroic) {
            if let Err(error) = heroic::run(&backends) {
                eprintln!("{error}");
            }
            pause()?;
            for service in backends::Service::ALL {
                app.load_cached(service);
            }
            continue;
        }
        let Some((service, operation)) = app.operation.take() else {
            return Ok(());
        };
        let result = backends.run(service, &operation);
        match operation {
            epic::Operation::Login => {
                if let Err(error) = result {
                    eprintln!("{error}");
                }
                pause()?;
                app.refresh(Some(service));
            }
            _ => {
                if let Err(error) = result {
                    eprintln!("{error}");
                }
                pause()?;
                app.load_cached(service);
                if service == backends::Service::Luna {
                    app.refresh(Some(service));
                }
            }
        }
    }
}

fn pause() -> io::Result<()> {
    eprintln!("\nPress Enter to return to Jeton.");
    io::stdin().read_line(&mut String::new())?;
    Ok(())
}

fn draw(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> io::Result<()> {
    let mut graphics = graphics::Graphics::new();
    let _mouse = MouseCapture;
    execute!(io::stdout(), EnableMouseCapture)?;
    while !app.quit && app.operation.is_none() && !app.adopt_heroic {
        app.collect_jobs();
        let size = terminal.size()?;
        app.update_artwork(graphics.enabled(), size.width, size.height);
        let mut targets = ui::Targets::default();
        graphics.begin_frame();
        terminal.draw(|frame| ui::draw(frame, app, &mut targets, &mut graphics))?;
        graphics.finish_frame()?;
        if !(app.needs_tick() || app.artwork.pending()) || event::poll(Duration::from_millis(120))?
        {
            app.handle(event::read()?, &targets);
        }
    }
    Ok(())
}

struct MouseCapture;

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture);
    }
}
