// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    io,
    path::PathBuf,
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use ratatui::{
    crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind},
    layout::Position,
};

use crate::{
    artwork::Artwork,
    backends::{Backends, Service},
    custom::{self, Draft, Library},
    demo::{self, STORES},
    downloads::{self, Downloads, Item, State},
    epic::{Account, Game, Operation, Status},
    launch::{self, Options, Proton, Settings},
    progress,
    sizes::{Request, Shown, Size, Sizes},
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
    Hide,
    ShowHidden,
    Store(Option<usize>),
    NextStore,
    Game(usize),
    Details,
    Help,
    Back,
    Quit,
    Login(Service),
    FocusStore(Service),
    Sync,
    Play,
    Install,
    Uninstall,
    Properties,
    AddGame,
    EditGame,
    ConfirmRemove,
    Proton,
    Limit,
    Save,
    Download(usize),
    PauseResume,
    Cancel,
    ConfirmCancel,
    MoveUp,
    MoveDown,
    ClearFinished,
}

/// The add or edit form of a custom game.
pub struct Form {
    /// The id of the game being edited; `None` adds a new one.
    pub editing: Option<String>,
    pub draft: Draft,
    pub focus: usize,
    pub error: Option<String>,
}

impl Form {
    pub const LABELS: [&str; 5] = ["Title", "Executable", "Arguments", "Folder", "Image"];

    pub fn field(&self, index: usize) -> &str {
        let draft = &self.draft;
        [
            &draft.title,
            &draft.executable,
            &draft.arguments,
            &draft.folder,
            &draft.image,
        ][index]
    }

    fn field_mut(&mut self) -> &mut String {
        let draft = &mut self.draft;
        match self.focus {
            0 => &mut draft.title,
            1 => &mut draft.executable,
            2 => &mut draft.arguments,
            3 => &mut draft.folder,
            _ => &mut draft.image,
        }
    }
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
    /// The library shows only the hidden games.
    pub show_hidden: bool,
    pub store_filter: Option<usize>,
    pub details: bool,
    pub help: bool,
    pub quit: bool,
    pub operation: Option<(Service, Operation)>,
    pub notice: String,
    pub backends: Option<Backends>,
    pub accounts: [Account; Service::ALL.len()],
    pub focused_store: usize,
    pub artwork: Artwork,
    /// Game sizes before an install, fetched for the selected game.
    sizes: Sizes,
    pub settings: Settings,
    pub properties: Option<Properties>,
    pub form: Option<Form>,
    /// The id and title of the custom game whose removal waits for confirmation.
    pub confirm_remove: Option<(String, String)>,
    /// The custom games of the demo; live games are read from disk for each change.
    custom: Library,
    downloads: Option<Downloads>,
    pub queue: Vec<Item>,
    pub download_selected: usize,
    /// The queue item whose cancellation waits for confirmation.
    pub confirm_cancel: Option<u64>,
    worker_checked: Option<Instant>,
    launch: Option<JoinHandle<io::Result<()>>>,
    /// The store and id of the game started from Jeton.
    playing: Option<(Service, String)>,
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
        let custom = demo::custom();
        let mut games = demo::library();
        games.extend(custom.games());
        games.sort_by_cached_key(|game| game.title.to_lowercase());
        Self {
            games,
            custom,
            queue: demo::downloads(),
            notice: "◇ Demo library · no accounts connected".into(),
            ..Self::default()
        }
    }

    pub fn live(backends: Backends, downloads: Downloads) -> Self {
        let mut app = Self {
            accounts: Service::ALL.map(|service| backends.account(service)),
            backends: Some(backends),
            artwork: Artwork::live(),
            sizes: crate::epic::state_root()
                .map(|root| Sizes::open(&root))
                .unwrap_or_default(),
            settings: Settings::load(),
            queue: downloads.list(),
            downloads: Some(downloads),
            ..Self::default()
        };
        app.store_filter = app
            .settings
            .store_filter()
            .and_then(|name| STORES.iter().position(|store| store.name == name));
        // Games still in Jeton 0.8's id folders move to named folders when nothing uses them.
        let moved = app
            .backends
            .as_ref()
            .zip(app.downloads.as_ref())
            .and_then(|(backends, downloads)| crate::migrate::run(backends, downloads, false).ok())
            .map_or(0, |report| report.iter().filter(|(ok, _)| *ok).count());
        let needs_metadata = app.load_cached(Service::Epic);
        for service in Service::ALL[1..].iter().chain([&Service::Custom]) {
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
        if moved > 0 {
            app.notice = format!("● Moved {moved} games to ~/Games/Jeton/<Store>/<Game>");
        }
        if let Some(downloads) = &app.downloads
            && app
                .queue
                .iter()
                .any(|item| item.state == State::Queued || item.active())
            && let Err(error) = downloads.ensure_worker()
        {
            app.notice = format!("Could not resume downloads: {error}");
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
            self.select_game(store, &id);
        }
        self.details &= !self.games().is_empty();
    }

    fn select_game(&mut self, store: usize, id: &str) {
        self.selected = self
            .games()
            .iter()
            .position(|game| game.store == store && game.id.as_deref() == Some(id))
            .unwrap_or(0);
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

    /// Downloads are waiting or running, so the queue is followed.
    fn downloads_moving(&self) -> bool {
        self.queue
            .iter()
            .any(|item| item.state == State::Queued || item.active())
    }

    pub fn needs_tick(&self) -> bool {
        self.busy() || self.downloads_moving() || self.launch.is_some() || self.sizes.pending()
    }

    /// The unfinished queue item of a game.
    pub fn queued(&self, game: &Game) -> Option<&Item> {
        let service = Service::from_index(game.store)?;
        let id = game.id.as_deref()?;
        self.queue
            .iter()
            .find(|item| item.is(service, id) && item.pending())
    }

    /// Reads the queue again and reports downloads that finished since the last look.
    fn reload_queue(&mut self) {
        let Some(downloads) = &self.downloads else {
            return;
        };
        let next = downloads.list();
        let mut changed = Vec::new();
        for old in &self.queue {
            let new = next
                .iter()
                .find(|item| item.key == old.key && item.external == old.external);
            let notice = match (new.map(|item| &item.state), &old.state) {
                (Some(State::Done), State::Done) | (Some(State::Failed(_)), State::Failed(_)) => {
                    continue;
                }
                (Some(State::Done), _) => format!(
                    "● {}: {} complete",
                    old.title,
                    if old.update { "update" } else { "installation" }
                ),
                (Some(State::Failed(message)), _) => format!("{}: {message}", old.title),
                (None, _) if old.external => format!("● {}: download ended", old.title),
                _ => continue,
            };
            changed.push((old.service, notice));
        }
        self.queue = next;
        self.download_selected = self
            .download_selected
            .min(self.queue.len().saturating_sub(1));
        for (service, notice) in changed {
            self.notice = notice;
            self.load_cached(service);
        }
    }

    pub fn collect_jobs(&mut self) {
        self.collect_sync();
        if self.downloads_moving() {
            self.reload_queue();
            // A worker that stopped unexpectedly is started again for the waiting games.
            if self
                .worker_checked
                .is_none_or(|checked| checked.elapsed() >= Duration::from_secs(2))
                && let Some(downloads) = &self.downloads
            {
                self.worker_checked = Some(Instant::now());
                if self.queue.iter().any(|item| item.state == State::Queued)
                    && !self.queue.iter().any(|item| item.external)
                    && let Err(error) = downloads.ensure_worker()
                {
                    self.notice = format!("Could not start the download worker: {error}");
                }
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
            self.playing = None;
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
                self.hidden(game) == self.show_hidden
                    && (!self.installed_only || game.status != Status::Available)
                    && self.store_filter.is_none_or(|store| game.store == store)
                    && (game.title.to_lowercase().contains(&filter)
                        || STORES[game.store].name.to_lowercase().contains(&filter))
            })
            .collect()
    }

    /// The key a game is hidden under: its store id, or its title for the demo's games.
    fn hide_key(game: &Game) -> Option<(&'static str, String)> {
        Some((
            Service::from_index(game.store)?.log_store(),
            game.id.clone().unwrap_or_else(|| game.title.clone()),
        ))
    }

    fn hidden(&self, game: &Game) -> bool {
        Self::hide_key(game).is_some_and(|(store, id)| self.settings.is_hidden(store, &id))
    }

    /// Hides the selected game from the library, or brings it back in the hidden view.
    fn toggle_hidden(&mut self) {
        let Some(game) = self.games().get(self.selected).copied() else {
            return;
        };
        let Some((store, id)) = Self::hide_key(game) else {
            return;
        };
        let title = game.title.clone();
        let hide = !self.show_hidden;
        self.settings.set_hidden(store, &id, hide);
        self.details = false;
        self.selected = self.selected.min(self.games().len().saturating_sub(1));
        self.notice = if hide {
            format!("Hid {title}. Press H to see hidden games.")
        } else {
            format!("{title} is back in the library.")
        };
        if let Err(error) = self.persist() {
            self.notice = error.to_string();
        }
    }

    /// The stores the library can be limited to: those with games or a connected account.
    pub fn filter_stores(&self) -> Vec<usize> {
        (0..STORES.len())
            .filter(|store| {
                self.accounts.get(*store).is_some_and(Account::is_signed_in)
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

    /// Asks the selected game's store for its size in the background, for the details.
    pub fn update_size(&mut self) {
        let Some(backends) = self.backends.clone() else {
            return;
        };
        let wanted = if self.tab == Tab::Library && !self.help {
            self.games()
                .get(self.selected)
                .and_then(|game| Self::size_request(game))
        } else {
            None
        };
        self.sizes
            .update(wanted, move |request| backends.size(request));
    }

    /// The size lookup a game needs: the store's size before an install, and the folder of an
    /// installed GOG game, which gogdl does not measure. Other stores record installed sizes.
    fn size_request(game: &Game) -> Option<Request> {
        let service = Service::from_index(game.store)?;
        let id = game.id.clone()?;
        let installed = game.status != Status::Available;
        let wanted = match service {
            Service::Custom => false,
            Service::Gog => !installed || game.size.is_none(),
            _ => !installed,
        };
        wanted.then_some(Request {
            service,
            id,
            installed,
        })
    }

    /// The size the details show for a game, or `None` when there is none to show.
    pub fn size_shown(&self, game: &Game) -> Option<Shown> {
        if let Some(size) = game.size {
            return Some(Shown::Known(Size {
                install: Some(size),
                download: None,
            }));
        }
        // Demo games have no store id.
        if game.id.is_none() {
            return demo::size(&game.title).map(Shown::Known);
        }
        Self::size_request(game).map(|request| self.sizes.shown(&request))
    }

    pub fn handle(&mut self, event: Event, targets: &Targets) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.apply(Action::Quit);
                } else if self.confirm_cancel.is_some() {
                    match key.code {
                        KeyCode::Char('y') | KeyCode::Enter => self.apply(Action::ConfirmCancel),
                        KeyCode::Char('n') | KeyCode::Esc => self.apply(Action::Back),
                        _ => {}
                    }
                } else if self.confirm_remove.is_some() {
                    match key.code {
                        KeyCode::Char('y') | KeyCode::Enter => self.apply(Action::ConfirmRemove),
                        KeyCode::Char('n') | KeyCode::Esc => self.apply(Action::Back),
                        _ => {}
                    }
                } else if self.properties.is_some() {
                    self.properties_key(key.code, key.modifiers);
                } else if self.form.is_some() {
                    self.form_key(key.code, key.modifiers);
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
                    self.key(key.code, key.modifiers, targets.page_size);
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

    fn key(&mut self, key: KeyCode, modifiers: KeyModifiers, page_size: usize) {
        let shift = modifiers.contains(KeyModifiers::SHIFT);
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
            KeyCode::Char('h') => self.apply(Action::Hide),
            KeyCode::Char('H') => self.apply(Action::ShowHidden),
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
            KeyCode::Char('c') if self.tab == Tab::Settings => self.apply(Action::Proton),
            KeyCode::Char('d') if self.tab == Tab::Settings => self.apply(Action::Limit),
            KeyCode::Up if self.tab == Tab::Downloads && shift => self.apply(Action::MoveUp),
            KeyCode::Down if self.tab == Tab::Downloads && shift => self.apply(Action::MoveDown),
            KeyCode::Char('p') | KeyCode::Char(' ') if self.tab == Tab::Downloads => {
                self.apply(Action::PauseResume)
            }
            KeyCode::Char('c') if self.tab == Tab::Downloads => self.apply(Action::Cancel),
            KeyCode::Char('x') if self.tab == Tab::Downloads => self.apply(Action::ClearFinished),
            KeyCode::Char('a') if self.tab == Tab::Library => self.apply(Action::AddGame),
            KeyCode::Char('e') if self.tab == Tab::Library => self.apply(Action::EditGame),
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
            Action::Hide if self.tab == Tab::Library => self.toggle_hidden(),
            Action::ShowHidden if self.tab == Tab::Library => {
                self.show_hidden = !self.show_hidden;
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
            Action::Back if self.confirm_cancel.is_some() => self.confirm_cancel = None,
            Action::Back if self.confirm_remove.is_some() => self.confirm_remove = None,
            Action::Back if self.properties.is_some() => self.properties = None,
            Action::Back if self.form.is_some() => self.form = None,
            Action::Back if self.help => self.help = false,
            Action::Back if self.filtering => self.filtering = false,
            Action::Back if self.details => self.details = false,
            Action::Back if self.show_hidden && self.tab == Tab::Library => {
                self.show_hidden = false;
                self.select_first();
            }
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
                    && self
                        .queue
                        .iter()
                        .any(|item| item.service == service && item.active()) =>
            {
                self.notice = format!(
                    "Pause the {} download before signing in again.",
                    service.label()
                );
            }
            Action::Login(service)
                if self.tab == Tab::Settings && self.backends.is_some() && !self.busy() =>
            {
                self.focused_store = service as usize;
                self.operation = Some((service, Operation::Login));
            }
            Action::FocusStore(service) => self.focused_store = service as usize,
            Action::Proton if self.tab == Tab::Settings => self.cycle_default_proton(),
            Action::Limit if self.tab == Tab::Settings => {
                let limit = downloads::next_limit(self.settings.download_limit());
                self.settings.set_download_limit(limit);
                self.notice = match self.persist() {
                    Ok(()) => limit.map_or("● Downloads run at full speed".into(), |limit| {
                        format!("● Downloads limited to {}/s", downloads::size_text(limit))
                    }),
                    Err(error) => error.to_string(),
                };
            }
            Action::Properties if self.tab == Tab::Library => self.open_properties(),
            Action::Save if self.form.is_some() => self.save_form(),
            Action::Save => self.save_properties(),
            Action::AddGame if self.tab == Tab::Library && !self.help => {
                self.filtering = false;
                self.form = Some(Form {
                    editing: None,
                    draft: Draft::default(),
                    focus: 0,
                    error: None,
                });
            }
            Action::EditGame if self.tab == Tab::Library && !self.help => self.edit_custom(),
            Action::Uninstall if self.tab == Tab::Library && self.selected_custom().is_some() => {
                if let Some((id, title)) = self.selected_custom() {
                    self.confirm_remove = Some((id, title));
                }
            }
            Action::ConfirmRemove => self.remove_custom(),
            Action::Sync => {
                self.artwork.retry_failed();
                self.sizes.retry_failed();
                self.load_cached(Service::Custom);
                self.refresh(None);
            }
            Action::Play | Action::Install | Action::Uninstall
                if self.tab == Tab::Library && (matches!(action, Action::Play) || !self.busy()) =>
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
            Action::Download(index) if index < self.queue.len() => self.download_selected = index,
            Action::PauseResume | Action::Cancel | Action::MoveUp | Action::MoveDown
                if self.tab == Tab::Downloads =>
            {
                self.control_download(action)
            }
            Action::ConfirmCancel => {
                if let Some(key) = self.confirm_cancel.take() {
                    let title = self
                        .queue
                        .iter()
                        .find(|item| item.key == key)
                        .map(|item| item.title.clone());
                    let result = match (&self.downloads, &self.backends) {
                        (Some(downloads), Some(backends)) => downloads.cancel(key, backends),
                        _ => {
                            downloads::cancel(&mut self.queue, key, false);
                            Ok(())
                        }
                    };
                    self.notice = match result {
                        Ok(()) => format!("{}: download cancelled", title.unwrap_or_default()),
                        Err(error) => error.to_string(),
                    };
                    self.reload_queue();
                }
            }
            Action::ClearFinished if self.tab == Tab::Downloads => {
                match &self.downloads {
                    Some(downloads) => {
                        if let Err(error) = downloads.clear() {
                            self.notice = error.to_string();
                        }
                    }
                    None => downloads::clear(&mut self.queue),
                }
                self.reload_queue();
            }
            _ => {}
        }
    }

    /// Pauses, resumes, cancels or moves the selected download.
    fn control_download(&mut self, action: Action) {
        let Some(item) = self.queue.get(self.download_selected).cloned() else {
            return;
        };
        if item.external {
            self.notice = "Jeton 0.8 started this download; it finishes on its own.".into();
            return;
        }
        let key = item.key;
        let paused = matches!(item.state, State::Paused | State::Failed(_));
        match action {
            Action::Cancel if item.pending() => {
                self.confirm_cancel = Some(key);
                return;
            }
            Action::PauseResume if !item.pending() => return,
            Action::Cancel => return,
            _ => {}
        }
        let delta = if matches!(action, Action::MoveUp) {
            -1
        } else {
            1
        };
        let result = match &self.downloads {
            Some(downloads) => match action {
                Action::PauseResume if paused => downloads.resume(key),
                Action::PauseResume => downloads.pause(key),
                _ => downloads.shift(key, delta),
            },
            None => {
                match action {
                    Action::PauseResume if paused => {
                        downloads::resume(&mut self.queue, key);
                    }
                    Action::PauseResume => downloads::pause(&mut self.queue, key, false),
                    _ => {
                        downloads::shift(&mut self.queue, key, delta);
                    }
                }
                Ok(())
            }
        };
        if let Err(error) = result {
            self.notice = error.to_string();
        }
        self.reload_queue();
        if matches!(action, Action::MoveUp | Action::MoveDown) {
            self.download_selected = self
                .queue
                .iter()
                .position(|item| item.key == key)
                .unwrap_or(self.download_selected);
        }
    }

    /// Starts a game action. Only actions on the same game conflict: a game that is
    /// downloading cannot start, and a running game cannot be updated or removed.
    fn run_game_action(&mut self, service: Service, operation: Operation, title: String) {
        let id = match &operation {
            Operation::Install(id)
            | Operation::Update(id)
            | Operation::Play(id)
            | Operation::Uninstall(id) => id.clone(),
            Operation::Login => return,
        };
        if let Some(reason) = self.conflict(service, &id, &operation, &title) {
            self.notice = reason;
            return;
        }
        match operation {
            Operation::Install(_) | Operation::Update(_) => {
                let update = matches!(operation, Operation::Update(_));
                if let (Some(downloads), Some(backends)) = (&self.downloads, &self.backends) {
                    let waiting = self.queue.iter().any(|item| {
                        item.pending() && !item.external && item.state != State::Paused
                    });
                    let result = if update {
                        Ok(None)
                    } else {
                        backends.destination(service, &id, &title, &downloads.taken())
                    }
                    .and_then(|folder| {
                        downloads.enqueue(service, id, title.clone(), update, folder)
                    });
                    self.notice = match result {
                        Ok(()) if waiting => format!("◷ {title} queued · see Downloads"),
                        Ok(()) => format!("⇅ Downloading {title} · see Downloads"),
                        Err(error) => error.to_string(),
                    };
                    self.reload_queue();
                }
            }
            Operation::Play(_) => {
                if let Some(backends) = self.backends.clone() {
                    self.starting = Some(Starting {
                        log: crate::backends::GameLog::path(service.log_store(), &id).ok(),
                        title,
                        clock: Instant::now(),
                        since: SystemTime::now(),
                        stage: None,
                    });
                    self.playing = Some((service, id));
                    self.launch = Some(thread::spawn(move || backends.run(service, &operation)));
                }
            }
            Operation::Uninstall(_) => self.operation = Some((service, operation)),
            Operation::Login => {}
        }
    }

    /// Why an action cannot run on this game now, if it cannot.
    fn conflict(
        &self,
        service: Service,
        id: &str,
        operation: &Operation,
        title: &str,
    ) -> Option<String> {
        let queued = self
            .queue
            .iter()
            .find(|item| item.is(service, id) && item.pending());
        let running = self
            .playing
            .as_ref()
            .is_some_and(|(store, game)| *store == service && game == id);
        match operation {
            Operation::Play(_) if self.launch.is_some() => {
                Some("A game is already running from Jeton.".into())
            }
            Operation::Play(_) if queued.is_some_and(Item::active) => Some(format!(
                "{title} is downloading. Pause it in Downloads or wait for it to finish."
            )),
            Operation::Play(_) if queued.is_some_and(Item::touches_files) => Some(format!(
                "{title} has an unfinished download. Resume or cancel it in Downloads."
            )),
            Operation::Install(_) | Operation::Update(_) if running => {
                Some(format!("Close {title} before updating it."))
            }
            Operation::Install(_) | Operation::Update(_) if queued.is_some() => {
                Some(format!("{title} is already in Downloads."))
            }
            Operation::Uninstall(_) if self.launch.is_some() => {
                Some("Close the running game before uninstalling.".into())
            }
            Operation::Uninstall(_) if queued.is_some() => Some(format!(
                "{title} is in Downloads. Cancel its download first."
            )),
            _ => None,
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

    /// The id and title of the selected game when it is a custom game.
    fn selected_custom(&self) -> Option<(String, String)> {
        let game = self.games().get(self.selected).copied()?;
        if game.store != Service::Custom as usize {
            return None;
        }
        Some((game.id.clone()?, game.title.clone()))
    }

    /// The current custom games list: from disk, or the demo's in memory.
    fn custom_library(&self) -> io::Result<Library> {
        match &self.backends {
            Some(backends) => backends.custom().open(),
            None => Ok(self.custom.clone()),
        }
    }

    /// Saves a changed custom games list and shows it in the library.
    fn store_custom(&mut self, library: Library) -> io::Result<()> {
        library.save()?;
        self.replace_library(Service::Custom, library.games());
        self.custom = library;
        Ok(())
    }

    fn edit_custom(&mut self) {
        let Some((id, title)) = self.selected_custom() else {
            if !self.games().is_empty() {
                self.notice =
                    "Only custom games can be edited. Press a to add one, o for launch options."
                        .into();
            }
            return;
        };
        match self.custom_library() {
            Ok(library) => match library.get(&id) {
                Some(entry) => {
                    self.filtering = false;
                    self.form = Some(Form {
                        draft: Draft::from_entry(entry),
                        editing: Some(id),
                        focus: 0,
                        error: None,
                    });
                }
                None => self.notice = format!("{title} is no longer in custom.json. Press F5."),
            },
            Err(error) => self.notice = error.to_string(),
        }
    }

    fn form_key(&mut self, key: KeyCode, modifiers: KeyModifiers) {
        let Some(form) = &mut self.form else {
            return;
        };
        form.error = None;
        let count = Form::LABELS.len();
        match key {
            KeyCode::Esc => self.form = None,
            KeyCode::Enter => self.save_form(),
            KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % count,
            KeyCode::BackTab | KeyCode::Up => form.focus = (form.focus + count - 1) % count,
            KeyCode::Backspace => {
                form.field_mut().pop();
            }
            KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                form.field_mut().clear()
            }
            KeyCode::Char(character)
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                form.field_mut().push(character)
            }
            _ => {}
        }
    }

    fn save_form(&mut self) {
        let Some(form) = &mut self.form else {
            return;
        };
        let home = crate::epic::absolute_env("HOME");
        let entry = match form.draft.validate(home.as_deref()) {
            Ok(entry) => entry,
            Err(reason) => {
                form.error = Some(reason);
                return;
            }
        };
        let editing = form.editing.clone();
        let title = entry.title.clone();
        let result = self.custom_library().and_then(|mut library| {
            let id = match &editing {
                Some(id) => {
                    if !library.update(id, entry) {
                        return Err(io::Error::other("This game is no longer in the library."));
                    }
                    id.clone()
                }
                None => library.add(entry),
            };
            self.store_custom(library)?;
            Ok(id)
        });
        match result {
            Ok(id) => {
                self.form = None;
                self.filter.clear();
                if self
                    .store_filter
                    .is_some_and(|store| store != Service::Custom as usize)
                {
                    self.set_store_filter(None);
                }
                self.select_game(Service::Custom as usize, &id);
                self.notice = format!(
                    "● {} {title}",
                    if editing.is_some() { "Saved" } else { "Added" }
                );
            }
            Err(error) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(error.to_string());
                }
            }
        }
    }

    /// Drops the confirmed custom game from the library, with its launch settings. Its game
    /// folder and prefix stay on disk.
    fn remove_custom(&mut self) {
        let Some((id, title)) = self.confirm_remove.take() else {
            return;
        };
        if self
            .playing
            .as_ref()
            .is_some_and(|(service, playing)| *service == Service::Custom && *playing == id)
        {
            self.notice = format!("Close {title} before removing it.");
            return;
        }
        let result = self.custom_library().and_then(|mut library| {
            library.remove(&id);
            self.store_custom(library)
        });
        self.settings
            .set_game(custom::STORE, &id, None, String::new());
        self.notice = match result.and_then(|()| self.persist()) {
            Ok(()) => format!("● Removed {title} from the library; its files stay on disk"),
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
        if self.tab == Tab::Downloads && !self.help {
            self.download_selected = self
                .download_selected
                .saturating_add_signed(delta)
                .min(self.queue.len().saturating_sub(1));
        } else if self.tab == Tab::Library && !self.help && !self.details {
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

    fn queued(id: &str, state: State, started: bool) -> Item {
        let mut item = crate::demo::downloads().remove(0);
        item.id = id.into();
        item.state = state;
        item.started = started;
        item
    }

    #[test]
    fn downloads_only_block_actions_on_the_same_game() {
        let mut app = App {
            queue: vec![queued("witcher", State::Downloading, true)],
            ..App::default()
        };
        let play = |id: &str| Operation::Play(id.into());
        assert_eq!(
            app.conflict(Service::Gog, "celeste", &play("celeste"), "Celeste"),
            None
        );
        assert_eq!(
            app.conflict(Service::Epic, "witcher", &play("witcher"), "W"),
            None
        );
        assert!(
            app.conflict(Service::Gog, "witcher", &play("witcher"), "W")
                .is_some()
        );
        let uninstall = Operation::Uninstall("witcher".into());
        assert!(
            app.conflict(Service::Gog, "witcher", &uninstall, "W")
                .is_some()
        );
        let uninstall = Operation::Uninstall("celeste".into());
        assert_eq!(app.conflict(Service::Gog, "celeste", &uninstall, "C"), None);
        let install = Operation::Install("witcher".into());
        assert!(
            app.conflict(Service::Gog, "witcher", &install, "W")
                .is_some()
        );

        // A queued update that has not started leaves the installed game playable.
        app.queue = vec![queued("witcher", State::Queued, false)];
        assert_eq!(
            app.conflict(Service::Gog, "witcher", &play("witcher"), "W"),
            None
        );
        // A paused one may have half-written files.
        app.queue = vec![queued("witcher", State::Paused, true)];
        assert!(
            app.conflict(Service::Gog, "witcher", &play("witcher"), "W")
                .is_some()
        );

        // Only one game runs at a time, and the running game is not updated under it.
        app.launch = Some(thread::spawn(|| Ok(())));
        app.playing = Some((Service::Gog, "celeste".into()));
        assert!(
            app.conflict(Service::Gog, "other", &play("other"), "O")
                .is_some()
        );
        let update = Operation::Update("celeste".into());
        assert!(
            app.conflict(Service::Gog, "celeste", &update, "C")
                .is_some()
        );
    }

    #[test]
    fn download_controls_work_on_the_demo_queue_and_render() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = App::demo();
        app.tab = Tab::Downloads;
        let render = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            let mut graphics = crate::graphics::Graphics::new();
            terminal
                .draw(|frame| crate::ui::draw(frame, app, &mut Targets::default(), &mut graphics))
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        let text = render(&mut app);
        assert!(text.contains("Downloading · 18 MiB/s"), "{text}");
        assert!(text.contains("Queued · next") && text.contains("Paused"));
        assert!(text.contains("42.5%") && text.contains("9.8 GiB / 23.0 GiB"));

        app.key(KeyCode::Char('p'), KeyModifiers::NONE, 5);
        assert_eq!(app.queue[0].state, State::Paused);
        app.key(KeyCode::Char('p'), KeyModifiers::NONE, 5);
        assert_eq!(app.queue[0].state, State::Queued);
        app.key(KeyCode::Down, KeyModifiers::SHIFT, 5);
        assert_eq!(app.queue[1].title, "Cinder Atlas");
        assert_eq!(app.download_selected, 1);
        app.key(KeyCode::Char('c'), KeyModifiers::NONE, 5);
        assert!(render(&mut app).contains("Cancel the download of Cinder Atlas?"));
        app.handle(Event::Key(KeyCode::Char('y').into()), &Targets::default());
        assert!(app.queue.iter().all(|item| item.title != "Cinder Atlas"));
        app.key(KeyCode::Char('x'), KeyModifiers::NONE, 5);
        assert!(app.queue.iter().all(Item::pending));
    }

    #[test]
    fn games_are_hidden_and_shown_again() {
        let mut app = App::demo();
        let total = app.games().len();
        let title = app.games()[0].title.clone();
        app.key(KeyCode::Char('h'), KeyModifiers::NONE, 5);
        assert_eq!(app.games().len(), total - 1);
        assert!(app.games().iter().all(|game| game.title != title));
        app.key(KeyCode::Char('H'), KeyModifiers::SHIFT, 5);
        assert_eq!(app.games().len(), 1);
        assert_eq!(app.games()[0].title, title);
        app.key(KeyCode::Char('h'), KeyModifiers::NONE, 5);
        assert!(app.games().is_empty());
        app.key(KeyCode::Esc, KeyModifiers::NONE, 5);
        assert!(!app.show_hidden);
        assert_eq!(app.games().len(), total);
    }

    #[test]
    fn custom_games_are_added_edited_and_removed_from_the_library() {
        use ratatui::{Terminal, backend::TestBackend};
        let render = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            let mut graphics = crate::graphics::Graphics::new();
            terminal
                .draw(|frame| crate::ui::draw(frame, app, &mut Targets::default(), &mut graphics))
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        let type_text = |app: &mut App, text: &str| {
            for character in text.chars() {
                app.handle(
                    Event::Key(KeyCode::Char(character).into()),
                    &Targets::default(),
                );
            }
        };
        let custom = Service::Custom as usize;
        let mut app = App::demo();
        assert!(app.filter_stores().contains(&custom));
        app.set_store_filter(Some(custom));
        assert_eq!(app.games().len(), 1);
        assert!(render(&mut app).contains("a Add game"));

        app.key(KeyCode::Char('a'), KeyModifiers::NONE, 5);
        assert!(render(&mut app).contains("Add game"));
        app.handle(Event::Key(KeyCode::Enter.into()), &Targets::default());
        assert!(app.form.as_ref().is_some_and(|form| form.error.is_some()));
        type_text(&mut app, "Shell Quest");
        app.handle(Event::Key(KeyCode::Tab.into()), &Targets::default());
        type_text(&mut app, "/bin/sh");
        app.handle(Event::Key(KeyCode::Enter.into()), &Targets::default());
        assert!(
            app.form.is_none(),
            "{:?}",
            app.form.as_ref().map(|f| &f.error)
        );
        assert_eq!(app.games().len(), 2);
        assert_eq!(app.games()[app.selected].title, "Shell Quest");
        assert_eq!(app.games()[app.selected].id.as_deref(), Some("shell-quest"));

        app.key(KeyCode::Char('e'), KeyModifiers::NONE, 5);
        assert_eq!(app.form.as_ref().unwrap().draft.executable, "/bin/sh");
        app.handle(Event::Key(KeyCode::Char('!').into()), &Targets::default());
        app.handle(Event::Key(KeyCode::Enter.into()), &Targets::default());
        assert_eq!(app.games()[app.selected].title, "Shell Quest!");
        assert_eq!(app.games()[app.selected].id.as_deref(), Some("shell-quest"));

        app.key(KeyCode::Char('u'), KeyModifiers::NONE, 5);
        assert!(render(&mut app).contains("Wine prefix stay on disk"));
        app.handle(Event::Key(KeyCode::Char('y').into()), &Targets::default());
        assert_eq!(app.games().len(), 1);
        assert!(app.notice.contains("Removed Shell Quest!"));

        // Store games are not edited, and custom games offer no install or update.
        app.set_store_filter(Some(0));
        app.key(KeyCode::Char('e'), KeyModifiers::NONE, 5);
        assert!(app.form.is_none());
        app.set_store_filter(Some(custom));
        app.key(KeyCode::Char('i'), KeyModifiers::NONE, 5);
        assert!(app.operation.is_none() && app.queue.len() == 4);
    }

    #[test]
    fn details_show_the_size_before_an_install() {
        use ratatui::{Terminal, backend::TestBackend};
        let render = |app: &mut App| {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            let mut graphics = crate::graphics::Graphics::new();
            terminal
                .draw(|frame| crate::ui::draw(frame, app, &mut Targets::default(), &mut graphics))
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut app = App::demo();
        let floodlight = app
            .games()
            .iter()
            .position(|game| game.title == "Floodlight")
            .unwrap();
        app.apply(Action::Game(floodlight));
        let screen = render(&mut app);
        assert!(screen.contains("Download   5.1 GiB"), "{screen}");
        assert!(screen.contains("Disk space 7.0 GiB"), "{screen}");

        // A store game waits for its size; an installed one shows the size its store recorded.
        let mut epic = windows_game();
        epic.store = Service::Epic as usize;
        epic.status = Status::Available;
        let mut app = App {
            games: vec![epic],
            ..App::default()
        };
        assert!(render(&mut app).contains("Size       …"));
        app.games[0].status = Status::Installed;
        app.games[0].size = Some(3 * 1024 * 1024 * 1024 / 2);
        let screen = render(&mut app);
        assert!(screen.contains("On disk    1.5 GiB"), "{screen}");
        assert!(!screen.contains("Size       "));
    }

    #[test]
    fn sizes_are_asked_for_store_games_and_unmeasured_gog_folders() {
        let request = |store: Service, status: Status, size: Option<u64>| {
            let mut game = windows_game();
            game.store = store as usize;
            game.status = status;
            game.size = size;
            App::size_request(&game).map(|request| request.installed)
        };
        for store in [Service::Epic, Service::Luna, Service::Gog, Service::Itch] {
            assert_eq!(request(store, Status::Available, None), Some(false));
        }
        assert_eq!(request(Service::Epic, Status::Installed, None), None);
        assert_eq!(request(Service::Itch, Status::Update, Some(5)), None);
        assert_eq!(request(Service::Gog, Status::Installed, None), Some(true));
        assert_eq!(request(Service::Gog, Status::Update, Some(5)), None);
        assert_eq!(request(Service::Custom, Status::Installed, None), None);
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
