// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    io,
    path::PathBuf,
    thread::{self, JoinHandle},
    time::{Instant, SystemTime},
};

use ratatui::{
    crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind},
    layout::Position,
};

use crate::{
    artwork::Artwork,
    backends::{Backends, Service},
    demo::{self, STORES},
    downloads::{Downloads, Transfer, TransferState},
    epic::{Account, Game, Operation, Status},
    progress,
    ui::Targets,
};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Tab {
    #[default]
    Library,
    Downloads,
    Settings,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Library, Self::Downloads, Self::Settings];

    pub fn title(self) -> &'static str {
        match self {
            Self::Library => "▤ Library",
            Self::Downloads => "⇅ Downloads",
            Self::Settings => "⚙ Settings",
        }
    }
}

#[derive(Clone, Copy)]
pub enum Action {
    Tab(Tab),
    Filter,
    Installed,
    Game(usize),
    Details,
    Help,
    Back,
    Quit,
    Login(Service),
    FocusStore(Service),
    Heroic,
    Sync,
    Play,
    Install,
    Uninstall,
}

#[derive(Default)]
pub struct App {
    pub tab: Tab,
    pub selected: usize,
    pub offset: usize,
    pub filter: String,
    pub filtering: bool,
    pub installed_only: bool,
    pub details: bool,
    pub help: bool,
    pub quit: bool,
    pub operation: Option<(Service, Operation)>,
    pub adopt_heroic: bool,
    pub notice: String,
    pub backends: Option<Backends>,
    pub accounts: [Account; Service::ALL.len()],
    pub focused_store: usize,
    pub artwork: Artwork,
    downloads: Option<Downloads>,
    pub transfer: Option<Transfer>,
    launch: Option<JoinHandle<io::Result<()>>>,
    starting: Option<Starting>,
    games: Vec<Game>,
    sync: Option<JoinHandle<Vec<Refresh>>>,
}

/// A game launch whose log is followed to show what the start-up is doing.
struct Starting {
    title: String,
    log: Option<PathBuf>,
    clock: Instant,
    since: SystemTime,
    stage: Option<progress::Stage>,
}

struct Refresh {
    service: Service,
    games: io::Result<Vec<Game>>,
    account: Account,
}

impl App {
    pub fn demo() -> Self {
        Self {
            games: demo::library(),
            notice: "◇ Demo library · no accounts connected".into(),
            ..Self::default()
        }
    }

    pub fn live(backends: Backends, downloads: Downloads) -> Self {
        let mut app = Self {
            accounts: Service::ALL.map(|service| backends.account(service)),
            backends: Some(backends),
            artwork: Artwork::live(),
            transfer: downloads.current(),
            downloads: Some(downloads),
            ..Self::default()
        };
        let needs_metadata = app.load_cached(Service::Epic);
        for service in &Service::ALL[1..] {
            app.load_cached(*service);
        }
        if needs_metadata && app.accounts[0].is_signed_in() {
            app.refresh(Some(Service::Epic));
        } else if app.notice.is_empty() {
            app.notice = if app.accounts.iter().any(Account::is_signed_in) {
                "● Store sign-in saved · F5 to refresh"
            } else {
                "Open Settings to sign in to a store"
            }
            .into();
        }
        app
    }

    pub fn load_cached(&mut self, service: Service) -> bool {
        if let Some(backends) = &self.backends {
            match backends.cached(service) {
                Ok((games, needs_metadata)) => {
                    self.replace_library(service, games);
                    return needs_metadata;
                }
                Err(error) => self.notice = error.to_string(),
            }
        }
        false
    }

    fn replace_library(&mut self, service: Service, games: Vec<Game>) {
        let selected = self
            .games()
            .get(self.selected)
            .and_then(|game| game.id.clone().map(|id| (game.store, id)));
        self.games.retain(|game| game.store != service as usize);
        self.games.extend(games);
        self.games
            .sort_by_cached_key(|game| game.title.to_lowercase());
        self.select_first();
        if let Some((store, id)) = selected {
            self.selected = self
                .games()
                .iter()
                .position(|game| game.store == store && game.id.as_ref() == Some(&id))
                .unwrap_or(0);
        }
        self.details &= !self.games().is_empty();
    }

    pub fn refresh(&mut self, requested: Option<Service>) {
        if let Some(backends) = self.backends.clone().filter(|_| self.sync.is_none()) {
            let services: Vec<_> = Service::ALL
                .into_iter()
                .filter(|service| {
                    requested.map_or_else(
                        || self.accounts[*service as usize].is_signed_in(),
                        |wanted| *service == wanted,
                    )
                })
                .collect();
            if services.is_empty() {
                self.notice = "Sign in from Settings before refreshing the library.".into();
                return;
            }
            self.notice = "⇅ Refreshing store libraries…".into();
            self.sync = Some(thread::spawn(move || {
                services
                    .into_iter()
                    .map(|service| {
                        let games = backends.sync(service);
                        let account = backends.account(service);
                        Refresh {
                            service,
                            games,
                            account,
                        }
                    })
                    .collect()
            }));
        }
    }

    pub fn busy(&self) -> bool {
        self.sync.is_some()
    }

    pub fn download_running(&self) -> bool {
        self.transfer.as_ref().is_some_and(Transfer::running)
    }

    pub fn needs_tick(&self) -> bool {
        self.busy() || self.download_running() || self.launch.is_some()
    }

    pub fn collect_jobs(&mut self) {
        self.collect_sync();
        if self.download_running()
            && let Some(downloads) = &self.downloads
        {
            let next = downloads.current();
            self.transfer = next;
            if let Some(transfer) = &self.transfer
                && !transfer.running()
            {
                let service = transfer.service;
                self.notice = match &transfer.state {
                    TransferState::Complete => {
                        format!("● {}: installation complete", transfer.title)
                    }
                    TransferState::Failed(message) => format!("{}: {message}", transfer.title),
                    TransferState::Running => unreachable!(),
                };
                self.load_cached(service);
            }
        }
        if let Some(starting) = &mut self.starting {
            if let Some(path) = &starting.log
                && let Some(stage) = progress::read(path, starting.since)
            {
                starting.stage = Some(stage);
            }
            self.notice = progress::status(
                &starting.title,
                starting.stage.as_ref(),
                starting.clock.elapsed(),
            );
        }
        if self.launch.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(job) = self.launch.take()
        {
            self.starting = None;
            self.notice = match job.join() {
                Ok(Ok(())) => "Game closed.".into(),
                Ok(Err(error)) => error.to_string(),
                Err(_) => "The game launch stopped unexpectedly.".into(),
            };
        }
    }

    pub fn collect_sync(&mut self) {
        if !self.sync.as_ref().is_some_and(JoinHandle::is_finished) {
            return;
        }
        if let Some(job) = self.sync.take() {
            match job.join() {
                Ok(results) => {
                    let mut notices = Vec::new();
                    for Refresh {
                        service,
                        games,
                        account,
                    } in results
                    {
                        let label = service.label();
                        let previous = &mut self.accounts[service as usize];
                        match games {
                            Ok(games) => {
                                let name = match account {
                                    Account::Saved(name) => name,
                                    _ => None,
                                };
                                *previous = Account::Connected(name);
                                notices.push(format!("● {label}: {} games", games.len()));
                                self.replace_library(service, games);
                            }
                            Err(error) => {
                                *previous = match (account, std::mem::take(previous)) {
                                    (
                                        Account::Unknown,
                                        Account::Connected(name) | Account::Saved(name),
                                    ) => Account::Saved(name),
                                    (account, _) => account,
                                };
                                notices.push(format!("{label}: {error}"));
                            }
                        }
                    }
                    self.notice = notices.join(" · ");
                }
                Err(_) => self.notice = "Store refresh stopped unexpectedly.".into(),
            }
        }
    }

    pub fn games(&self) -> Vec<&Game> {
        let filter = self.filter.to_lowercase();
        self.games
            .iter()
            .filter(|game| {
                (!self.installed_only || game.status != Status::Available)
                    && (game.title.to_lowercase().contains(&filter)
                        || STORES[game.store].name.to_lowercase().contains(&filter))
            })
            .collect()
    }

    pub fn store_game_count(&self, store: usize) -> usize {
        self.games
            .iter()
            .filter(|game| game.store == store && game.id.is_some())
            .count()
    }

    pub fn update_artwork(&mut self, enabled: bool, width: u16, height: u16) {
        let url = if enabled
            && self.tab == Tab::Library
            && !self.help
            && (self.details || width >= 79)
            && height >= 21
        {
            self.games()
                .get(self.selected)
                .map(|game| game.artwork.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.artwork.update(url);
    }

    pub fn handle(&mut self, event: Event, targets: &Targets) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.apply(Action::Quit);
                } else if self.filtering {
                    match key.code {
                        KeyCode::Esc | KeyCode::Enter => self.filtering = false,
                        KeyCode::Backspace => {
                            self.filter.pop();
                            self.select_first();
                        }
                        KeyCode::Char(character)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            self.filter.push(character);
                            self.select_first();
                        }
                        _ => {}
                    }
                } else {
                    self.key(key.code, targets.page_size);
                }
            }
            Event::Mouse(mouse) => {
                let position = Position::new(mouse.column, mouse.row);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        if let Some(action) = targets.at(position) {
                            self.apply(action);
                        }
                    }
                    MouseEventKind::ScrollUp if targets.list.contains(position) => self.move_by(-1),
                    MouseEventKind::ScrollDown if targets.list.contains(position) => {
                        self.move_by(1)
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, key: KeyCode, page_size: usize) {
        match key {
            KeyCode::Esc => self.apply(Action::Back),
            KeyCode::Char('q') => self.apply(Action::Quit),
            KeyCode::Char('?') | KeyCode::F(1) => self.apply(Action::Help),
            _ if self.help => {}
            KeyCode::Char('1') => self.apply(Action::Tab(Tab::Library)),
            KeyCode::Char('2') => self.apply(Action::Tab(Tab::Downloads)),
            KeyCode::Char('3') => self.apply(Action::Tab(Tab::Settings)),
            KeyCode::Tab => {
                let index = Tab::ALL
                    .iter()
                    .position(|tab| *tab == self.tab)
                    .unwrap_or(0);
                self.apply(Action::Tab(Tab::ALL[(index + 1) % Tab::ALL.len()]));
            }
            KeyCode::Char('/') => self.apply(Action::Filter),
            KeyCode::Char('v') => self.apply(Action::Installed),
            KeyCode::Enter => self.apply(Action::Details),
            KeyCode::F(5) => self.apply(Action::Sync),
            KeyCode::Char('l') if let Some(service) = Service::from_index(self.focused_store) => {
                self.apply(Action::Login(service))
            }
            KeyCode::Left | KeyCode::Up if self.tab == Tab::Settings => {
                self.focused_store = self.focused_store.saturating_sub(1)
            }
            KeyCode::Right | KeyCode::Down if self.tab == Tab::Settings => {
                self.focused_store = (self.focused_store + 1).min(Service::ALL.len() - 1)
            }
            KeyCode::Char('e') if self.tab == Tab::Settings => {
                self.apply(Action::Login(Service::Epic))
            }
            KeyCode::Char('a') if self.tab == Tab::Settings => {
                self.apply(Action::Login(Service::Luna))
            }
            KeyCode::Char('g') if self.tab == Tab::Settings => {
                self.apply(Action::Login(Service::Gog))
            }
            KeyCode::Char('i') if self.tab == Tab::Settings => {
                self.apply(Action::Login(Service::Itch))
            }
            KeyCode::Char('h') if self.tab == Tab::Settings => self.apply(Action::Heroic),
            KeyCode::Char('p') => self.apply(Action::Play),
            KeyCode::Char('i') => self.apply(Action::Install),
            KeyCode::Char('u') => self.apply(Action::Uninstall),
            KeyCode::Up if !self.details => self.move_by(-1),
            KeyCode::Down if !self.details => self.move_by(1),
            KeyCode::PageUp if !self.details => self.move_by(-(page_size as isize)),
            KeyCode::PageDown if !self.details => self.move_by(page_size as isize),
            _ => {}
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::Tab(tab) => {
                self.tab = tab;
                self.filtering = false;
                self.details = false;
            }
            Action::Filter if self.tab == Tab::Library => {
                self.details = false;
                self.filtering = true;
            }
            Action::Installed if self.tab == Tab::Library => {
                self.installed_only = !self.installed_only;
                self.details = false;
                self.filtering = false;
                self.select_first();
            }
            Action::Game(index) => {
                self.selected = index;
                self.filtering = false;
            }
            Action::Details if self.tab == Tab::Library && !self.games().is_empty() => {
                self.details = !self.details;
                self.filtering = false;
            }
            Action::Help => self.help = !self.help,
            Action::Back if self.help => self.help = false,
            Action::Back if self.filtering => self.filtering = false,
            Action::Back if self.details => self.details = false,
            Action::Back if !self.filter.is_empty() && self.tab == Tab::Library => {
                self.filter.clear();
                self.select_first();
            }
            Action::Quit if self.busy() => {
                self.notice = "Wait for the store refresh to finish before quitting.".into()
            }
            Action::Quit => self.quit = true,
            Action::Login(service)
                if self.tab == Tab::Settings
                    && self.backends.is_some()
                    && !self.busy()
                    && !self.download_running() =>
            {
                self.focused_store = service as usize;
                self.operation = Some((service, Operation::Login));
            }
            Action::FocusStore(service) => self.focused_store = service as usize,
            Action::Heroic
                if self.tab == Tab::Settings
                    && self.backends.is_some()
                    && !self.busy()
                    && !self.download_running()
                    && self.launch.is_none() =>
            {
                self.adopt_heroic = true;
            }
            Action::Heroic if self.tab == Tab::Settings && self.backends.is_some() => {
                self.notice = "Import from Heroic after the current store job finishes.".into();
            }
            Action::Sync => {
                self.artwork.retry_failed();
                if self.download_running() {
                    self.notice = "Refresh is available after the current download.".into();
                } else {
                    self.refresh(None);
                }
            }
            Action::Play | Action::Install | Action::Uninstall
                if self.tab == Tab::Library && !self.busy() =>
            {
                let selected = self.games().get(self.selected).and_then(|game| {
                    let service = Service::from_index(game.store)?;
                    let id = game.id.clone()?;
                    let operation = match action {
                        Action::Play if game.status != Status::Available => {
                            Some(Operation::Play(id))
                        }
                        Action::Install if game.status == Status::Available => {
                            Some(Operation::Install(id))
                        }
                        Action::Install
                            if game.status == Status::Update || service == Service::Gog =>
                        {
                            Some(Operation::Update(id))
                        }
                        Action::Uninstall if game.status != Status::Available => {
                            Some(Operation::Uninstall(id))
                        }
                        _ => None,
                    }?;
                    Some((service, operation, game.title.clone()))
                });
                if let Some((service, operation, title)) = selected {
                    self.run_game_action(service, operation, title);
                }
            }
            _ => {}
        }
    }

    fn run_game_action(&mut self, service: Service, operation: Operation, title: String) {
        match operation {
            Operation::Install(ref id) | Operation::Update(ref id) if self.launch.is_none() => {
                if let Some(downloads) = &self.downloads {
                    self.notice = match downloads.start(
                        service,
                        id.clone(),
                        title,
                        matches!(operation, Operation::Update(_)),
                    ) {
                        Ok(()) => "⇅ Download started · see Downloads".into(),
                        Err(error) => error.to_string(),
                    };
                    self.transfer = downloads.current();
                }
            }
            Operation::Play(ref id) if !self.download_running() && self.launch.is_none() => {
                if let Some(backends) = self.backends.clone() {
                    self.starting = Some(Starting {
                        log: crate::backends::GameLog::path(service.log_store(), id).ok(),
                        title,
                        clock: Instant::now(),
                        since: SystemTime::now(),
                        stage: None,
                    });
                    self.launch = Some(thread::spawn(move || backends.run(service, &operation)));
                }
            }
            Operation::Uninstall(_) if !self.download_running() && self.launch.is_none() => {
                self.operation = Some((service, operation));
            }
            _ => self.notice = "Wait for the current game operation to finish.".into(),
        }
    }

    fn select_first(&mut self) {
        self.selected = 0;
        self.offset = 0;
    }

    fn move_by(&mut self, delta: isize) {
        if self.tab == Tab::Library && !self.help && !self.details {
            self.selected = self
                .selected
                .saturating_add_signed(delta)
                .min(self.games().len().saturating_sub(1));
        }
    }
}
