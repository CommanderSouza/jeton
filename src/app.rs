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
    launch::{self, Options, Proton, Settings},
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
    Store(Option<usize>),
    NextStore,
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
    Properties,
    Proton,
    Save,
}

/// The per-game Proton and launch options being edited.
pub struct Properties {
    pub title: String,
    store: &'static str,
    id: String,
    pub windows: bool,
    pub proton: Option<String>,
    pub options: String,
    pub on_options: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct App {
    pub tab: Tab,
    pub selected: usize,
    pub offset: usize,
    pub filter: String,
    pub filtering: bool,
    pub installed_only: bool,
    pub store_filter: Option<usize>,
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
    pub settings: Settings,
    pub properties: Option<Properties>,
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
            settings: Settings::load(),
            transfer: downloads.current(),
            downloads: Some(downloads),
            ..Self::default()
        };
        app.store_filter = app
            .settings
            .store_filter()
            .and_then(|name| STORES.iter().position(|store| store.name == name));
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
                    && self.store_filter.is_none_or(|store| game.store == store)
                    && (game.title.to_lowercase().contains(&filter)
                        || STORES[game.store].name.to_lowercase().contains(&filter))
            })
            .collect()
    }

    /// The stores the library can be limited to: those with games or a connected account.
    pub fn filter_stores(&self) -> Vec<usize> {
        (0..STORES.len())
            .filter(|store| {
                self.accounts[*store].is_signed_in()
                    || self.games.iter().any(|game| game.store == *store)
            })
            .collect()
    }

    fn set_store_filter(&mut self, store: Option<usize>) {
        self.store_filter = store;
        self.settings
            .set_store_filter(store.map(|store| STORES[store].name));
        self.details = false;
        self.filtering = false;
        self.select_first();
        if let Err(error) = self.persist() {
            self.notice = error.to_string();
        }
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
                } else if self.properties.is_some() {
                    self.properties_key(key.code, key.modifiers);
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
            KeyCode::Char('s') => self.apply(Action::NextStore),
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
            KeyCode::Char('c') if self.tab == Tab::Settings => self.apply(Action::Proton),
            KeyCode::Char('o') => self.apply(Action::Properties),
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
            Action::Store(store) if self.tab == Tab::Library => self.set_store_filter(store),
            Action::NextStore if self.tab == Tab::Library => {
                let choices: Vec<Option<usize>> = std::iter::once(None)
                    .chain(self.filter_stores().into_iter().map(Some))
                    .collect();
                let current = choices
                    .iter()
                    .position(|choice| *choice == self.store_filter)
                    .unwrap_or(0);
                self.set_store_filter(choices[(current + 1) % choices.len()]);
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
            Action::Back if self.properties.is_some() => self.properties = None,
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
            Action::Proton if self.tab == Tab::Settings => self.cycle_default_proton(),
            Action::Properties if self.tab == Tab::Library => self.open_properties(),
            Action::Save => self.save_properties(),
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

    /// The store name and id launch settings are saved under.
    fn game_key(game: &Game) -> Option<(&'static str, String)> {
        Some((
            Service::from_index(game.store)?.log_store(),
            game.id.clone()?,
        ))
    }

    /// The Proton and launch options a game would start with, for the details view.
    pub fn launch_summary(&self, game: &Game) -> (String, String) {
        let Some((store, id)) = Self::game_key(game) else {
            let default = launch::label(&self.settings.default_proton());
            return (format!("{default} (default)"), String::new());
        };
        let proton = match self.settings.game_proton(store, &id) {
            Some(own) => launch::label(own),
            None => format!(
                "{} (default)",
                launch::label(&self.settings.default_proton())
            ),
        };
        (proton, self.settings.options(store, &id).to_owned())
    }

    fn open_properties(&mut self) {
        if self.help || self.busy() {
            return;
        }
        let Some(game) = self.games().get(self.selected).copied() else {
            return;
        };
        let Some((store, id)) = Self::game_key(game) else {
            return;
        };
        self.properties = Some(Properties {
            title: game.title.clone(),
            store,
            proton: self.settings.game_proton(store, &id).map(str::to_owned),
            options: self.settings.options(store, &id).to_owned(),
            id,
            windows: game.platform == "Windows",
            on_options: game.platform != "Windows",
            error: None,
        });
        self.filtering = false;
    }

    fn properties_key(&mut self, key: KeyCode, modifiers: KeyModifiers) {
        let Some(properties) = &mut self.properties else {
            return;
        };
        properties.error = None;
        match key {
            KeyCode::Esc => self.properties = None,
            KeyCode::Enter => self.save_properties(),
            KeyCode::Tab | KeyCode::Up | KeyCode::Down if properties.windows => {
                properties.on_options = !properties.on_options
            }
            KeyCode::Left | KeyCode::Right if !properties.on_options => {
                let steps = if key == KeyCode::Right { 1 } else { -1 };
                properties.proton = cycle(
                    &launch::discover_all(),
                    properties.proton.as_deref(),
                    steps,
                    true,
                );
            }
            KeyCode::Backspace if properties.on_options => {
                properties.options.pop();
            }
            KeyCode::Char('u')
                if properties.on_options && modifiers.contains(KeyModifiers::CONTROL) =>
            {
                properties.options.clear()
            }
            KeyCode::Char(character)
                if properties.on_options
                    && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                properties.options.push(character)
            }
            _ => {}
        }
    }

    fn save_properties(&mut self) {
        let Some(properties) = &mut self.properties else {
            return;
        };
        if let Err(reason) = Options::parse(&properties.options) {
            properties.error = Some(format!("Launch options: {reason}."));
            return;
        }
        self.settings.set_game(
            properties.store,
            &properties.id,
            properties.proton.take(),
            std::mem::take(&mut properties.options),
        );
        let title = self.properties.take().map(|properties| properties.title);
        self.notice = match self.persist() {
            Ok(()) => format!("● Saved launch settings for {}", title.unwrap_or_default()),
            Err(error) => error.to_string(),
        };
    }

    fn cycle_default_proton(&mut self) {
        let current = self.settings.default_proton();
        let Some(next) = cycle(&launch::discover_all(), Some(&current), 1, false) else {
            return;
        };
        self.settings.set_default_proton(&next);
        self.notice = match self.persist() {
            Ok(()) => format!("● Default Proton: {}", launch::label(&next)),
            Err(error) => error.to_string(),
        };
    }

    /// The demo library keeps its settings in memory only.
    fn persist(&self) -> io::Result<()> {
        if self.backends.is_some() {
            self.settings.save()
        } else {
            Ok(())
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

/// The Proton after `current` in `choices`, moving `steps` places. With `inherit`, "no
/// choice" (`None`, the default) takes a place before the first build. A value that is no
/// longer installed counts as that place.
fn cycle(choices: &[Proton], current: Option<&str>, steps: isize, inherit: bool) -> Option<String> {
    let offset = usize::from(inherit);
    let places = choices.len() + offset;
    let position = current
        .and_then(|value| choices.iter().position(|proton| proton.value == value))
        .map_or(0, |index| index + offset);
    let next = (position as isize + steps).rem_euclid(places as isize) as usize;
    next.checked_sub(offset)
        .and_then(|index| choices.get(index))
        .map(|proton| proton.value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builds() -> Vec<Proton> {
        ["GE-Proton", "/a", "/b"]
            .map(|value| Proton {
                label: value.into(),
                value: value.into(),
            })
            .into()
    }

    fn windows_game() -> Game {
        Game {
            title: "Demo".into(),
            store: 2,
            platform: "Windows",
            status: Status::Installed,
            description: String::new(),
            developer: String::new(),
            release: String::new(),
            version: String::new(),
            size: None,
            artwork: Vec::new(),
            id: Some("42".into()),
        }
    }

    #[test]
    fn store_filter_cycles_and_combines_with_other_filters() {
        let mut epic = windows_game();
        epic.store = 0;
        epic.status = Status::Available;
        epic.title = "Alpha".into();
        let mut itch = windows_game();
        itch.store = 3;
        itch.title = "Beta".into();
        let mut app = App {
            games: vec![epic, itch, windows_game()],
            ..App::default()
        };
        assert_eq!(app.filter_stores(), vec![0, 2, 3]);
        app.apply(Action::NextStore);
        assert_eq!(app.store_filter, Some(0));
        assert_eq!(app.games().len(), 1);
        app.installed_only = true;
        assert!(app.games().is_empty());
        app.installed_only = false;
        app.filter = "beta".into();
        assert!(app.games().is_empty());
        app.filter.clear();
        app.apply(Action::NextStore);
        app.apply(Action::NextStore);
        assert_eq!(app.store_filter, Some(3));
        assert_eq!(app.games().len(), 1);
        app.apply(Action::NextStore);
        assert_eq!(app.store_filter, None);
        app.apply(Action::Store(Some(2)));
        assert_eq!(app.settings.store_filter(), Some("GOG"));
        assert_eq!(app.games().len(), 1);
    }

    #[test]
    fn properties_edit_validate_and_save_per_game() {
        let mut app = App {
            games: vec![windows_game()],
            ..App::default()
        };
        app.open_properties();
        assert!(
            app.properties
                .as_ref()
                .is_some_and(|p| p.windows && !p.on_options)
        );
        app.properties_key(KeyCode::Tab, KeyModifiers::NONE);
        for character in "A=1 'oops".chars() {
            app.properties_key(KeyCode::Char(character), KeyModifiers::NONE);
        }
        app.properties_key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.properties.as_ref().is_some_and(|p| p.error.is_some()));
        app.properties_key(KeyCode::Char('\''), KeyModifiers::NONE);
        app.properties_key(KeyCode::Char(' '), KeyModifiers::NONE);
        for character in "%command%".chars() {
            app.properties_key(KeyCode::Char(character), KeyModifiers::NONE);
        }
        app.properties_key(KeyCode::Tab, KeyModifiers::NONE);
        app.properties_key(KeyCode::Left, KeyModifiers::NONE);
        app.properties_key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.properties.is_none());
        assert_eq!(app.settings.options("gog", "42"), "A=1 'oops' %command%");
        assert!(
            app.settings.game_proton("gog", "42").is_some() || launch::discover_all().len() == 1
        );
        let (proton, options) = app.launch_summary(&windows_game());
        assert!(!proton.is_empty());
        assert_eq!(options, "A=1 'oops' %command%");
    }

    #[test]
    fn properties_overlay_renders() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = App {
            games: vec![windows_game()],
            ..App::default()
        };
        app.open_properties();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut targets = Targets::default();
        let mut graphics = crate::graphics::Graphics::new();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app, &mut targets, &mut graphics))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Launch settings") && text.contains("Proton"));
    }

    #[test]
    fn choices_wrap_around_with_and_without_a_default_place() {
        let list = builds();
        assert_eq!(cycle(&list, None, 1, true).as_deref(), Some("GE-Proton"));
        assert_eq!(cycle(&list, Some("/b"), 1, true), None);
        assert_eq!(cycle(&list, None, -1, true).as_deref(), Some("/b"));
        assert_eq!(
            cycle(&list, Some("/gone"), 1, true).as_deref(),
            Some("GE-Proton")
        );
        assert_eq!(
            cycle(&list, Some("/b"), 1, false).as_deref(),
            Some("GE-Proton")
        );
        assert_eq!(
            cycle(&list, Some("GE-Proton"), -1, false).as_deref(),
            Some("/b")
        );
    }
}
