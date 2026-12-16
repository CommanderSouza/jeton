// SPDX-License-Identifier: GPL-3.0-or-later

use ratatui::{
    crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind},
    layout::Position,
};

use crate::{
    demo::{GAMES, Game, STORES},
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
}

impl App {
    pub fn games(&self) -> Vec<&'static Game> {
        let filter = self.filter.to_lowercase();
        GAMES
            .iter()
            .filter(|game| {
                game.title.to_lowercase().contains(&filter)
                    || STORES[game.store].name.to_lowercase().contains(&filter)
            })
            .collect()
    }

    pub fn handle(&mut self, event: Event, targets: &Targets) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.quit = true;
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
            Action::Quit => self.quit = true,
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
