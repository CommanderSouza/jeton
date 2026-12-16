// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    io,
    thread::{self, JoinHandle},
};

use ratatui::{
    crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind},
    layout::Position,
};

use crate::{
    artwork::Artwork,
    demo::{self, STORES},
    epic::{Account, Epic, Game, Operation, Status},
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
    Game(usize),
    Details,
    Help,
    Back,
    Quit,
    Login,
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
    pub details: bool,
    pub help: bool,
    pub quit: bool,
    pub operation: Option<Operation>,
    pub notice: String,
    pub epic: Option<Epic>,
    pub account: Account,
    pub artwork: Artwork,
    games: Vec<Game>,
    sync: Option<JoinHandle<(io::Result<Vec<Game>>, Account)>>,
}

impl App {
    pub fn demo() -> Self {
        Self {
            games: demo::library(),
            notice: "◇ Demo library · no accounts connected".into(),
            ..Self::default()
        }
    }

    pub fn live(epic: Epic) -> Self {
        let mut app = Self {
            account: epic.account(),
            epic: Some(epic),
            artwork: Artwork::live(),
            ..Self::default()
        };
        let needs_metadata = app.load_cached();
        if needs_metadata && app.account.is_signed_in() {
            app.refresh();
        } else if app.notice.is_empty() {
            app.notice = if app.account.is_signed_in() {
                "● Epic sign-in saved · F5 to refresh"
            } else {
                "Open Settings to sign in to Epic"
            }
            .into();
        }
        app
    }

    pub fn load_cached(&mut self) -> bool {
        if let Some(epic) = &self.epic {
            match epic.cached() {
                Ok((games, needs_metadata)) => {
                    self.replace_library(games);
                    return needs_metadata;
                }
                Err(error) => self.notice = error.to_string(),
            }
        }
        false
    }

    fn replace_library(&mut self, games: Vec<Game>) {
        let selected = self
            .games()
            .get(self.selected)
            .and_then(|game| game.epic_id.clone());
        self.games = games;
        self.select_first();
        if let Some(id) = selected {
            self.selected = self
                .games()
                .iter()
                .position(|game| game.epic_id.as_ref() == Some(&id))
                .unwrap_or(0);
        }
        self.details &= !self.games().is_empty();
    }

    pub fn refresh(&mut self) {
        if let Some(epic) = self.epic.clone().filter(|_| self.sync.is_none()) {
            self.notice = "⇅ Refreshing Epic library…".into();
            self.sync = Some(thread::spawn(move || {
                let result = epic.sync();
                (result, epic.account())
            }));
        }
    }

    pub fn busy(&self) -> bool {
        self.sync.is_some()
    }

    pub fn collect_sync(&mut self) {
        if !self.sync.as_ref().is_some_and(JoinHandle::is_finished) {
            return;
        }
        if let Some(job) = self.sync.take() {
            match job.join() {
                Ok((Ok(games), account)) => {
                    let name = match account {
                        Account::Saved(name) => name,
                        _ => None,
                    };
                    self.account = Account::Connected(name);
                    self.notice = format!("● Epic library refreshed · {} games", games.len());
                    self.replace_library(games);
                }
                Ok((Err(error), account)) => {
                    self.account = match (account, std::mem::take(&mut self.account)) {
                        (Account::Unknown, Account::Connected(name) | Account::Saved(name)) => {
                            Account::Saved(name)
                        }
                        (account, _) => account,
                    };
                    self.notice = error.to_string();
                }
                Err(_) => self.notice = "Epic sync stopped unexpectedly.".into(),
            }
        }
    }

    pub fn games(&self) -> Vec<&Game> {
        let filter = self.filter.to_lowercase();
        self.games
            .iter()
            .filter(|game| {
                game.title.to_lowercase().contains(&filter)
                    || STORES[game.store].name.to_lowercase().contains(&filter)
            })
            .collect()
    }

    pub fn epic_game_count(&self) -> usize {
        self.games
            .iter()
            .filter(|game| game.epic_id.is_some())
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
                .and_then(|game| game.artwork.clone())
        } else {
            None
        };
        self.artwork.update(url.as_deref());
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
            KeyCode::Enter => self.apply(Action::Details),
            KeyCode::F(5) => self.apply(Action::Sync),
            KeyCode::Char('l') => self.apply(Action::Login),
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
                self.notice = "Wait for Epic refresh to finish before quitting.".into()
            }
            Action::Quit => self.quit = true,
            Action::Login if self.tab == Tab::Settings && self.epic.is_some() && !self.busy() => {
                self.operation = Some(Operation::Login);
            }
            Action::Sync => self.refresh(),
            Action::Play | Action::Install | Action::Uninstall
                if self.tab == Tab::Library && !self.busy() =>
            {
                self.operation = self.games().get(self.selected).and_then(|game| {
                    let id = game.epic_id.clone()?;
                    match action {
                        Action::Play if game.status != Status::Available => {
                            Some(Operation::Play(id))
                        }
                        Action::Install if game.status == Status::Available => {
                            Some(Operation::Install(id))
                        }
                        Action::Install if game.status == Status::Update => {
                            Some(Operation::Update(id))
                        }
                        Action::Uninstall if game.status != Status::Available => {
                            Some(Operation::Uninstall(id))
                        }
                        _ => None,
                    }
                });
            }
            _ => {}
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
