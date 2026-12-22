// SPDX-License-Identifier: GPL-3.0-or-later

mod stores;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph, Wrap},
};

use crate::{
    app::{Action, App, Form, Properties, Tab},
    backends::Service,
    demo::STORES,
    downloads::{self, Item, State},
    epic::{Game, Status},
    graphics::{Graphics, Slot},
    launch,
    sizes::{Shown, Size},
};

const ACCENT: Color = Color::Blue;
const QUIET: Color = Color::White;

#[derive(Default)]
pub struct Targets {
    areas: Vec<(Rect, Action)>,
    pub list: Rect,
    pub page_size: usize,
}

impl Targets {
    pub fn at(&self, position: Position) -> Option<Action> {
        self.areas
            .iter()
            .rev()
            .find_map(|(area, action)| area.contains(position).then_some(*action))
    }

    fn add(&mut self, area: Rect, action: Action) {
        self.areas.push((area, action));
    }
}

pub fn draw(frame: &mut Frame, app: &mut App, targets: &mut Targets, graphics: &mut Graphics) {
    let area = frame.area();
    if area.width < 32 || area.height < 10 {
        frame.render_widget(Paragraph::new("Jeton · enlarge terminal"), area);
        return;
    }
    let [body, notice, footer] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let shell = panel(true).title(" ◆ Jeton ");
    let inner = shell.inner(body);
    frame.render_widget(shell, body);
    let [header, content] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(inner);

    let tabs = Tab::ALL.map(|tab| {
        let label = if area.width < 48 {
            match tab {
                Tab::Library => "Library",
                Tab::Downloads => "Jobs",
                Tab::Settings => "Settings",
            }
        } else {
            tab.title()
        };
        let style = if tab == app.tab {
            selected_style()
        } else {
            Style::new().fg(QUIET)
        };
        (
            Line::from(format!(" {label} ")).style(style),
            Action::Tab(tab),
        )
    });
    buttons(frame, header, tabs, targets);

    match app.tab {
        Tab::Library => library(frame, content, app, targets, graphics),
        Tab::Downloads => downloads(frame, content, app, targets),
        Tab::Settings => stores::draw(frame, content, app, targets, graphics),
    }

    let message = if app.filtering {
        format!(
            " / Filter: {}{}",
            app.filter,
            if app.filtering { "▏" } else { "" }
        )
    } else {
        format!(" {}", app.notice)
    };
    frame.render_widget(Paragraph::new(message).fg(QUIET), notice);
    let mut actions = vec![
        shortcut("?", "Help", Action::Help),
        shortcut("q", "Quit", Action::Quit),
    ];
    if app.tab == Tab::Library {
        actions.insert(0, shortcut("/", "Filter", Action::Filter));
        if area.width >= 70 {
            let mode = if app.installed_only {
                "All games"
            } else {
                "Installed"
            };
            actions.insert(0, shortcut("v", mode, Action::Installed));
        }
        if area.width >= 84 {
            actions.insert(1, shortcut("s", "Store", Action::NextStore));
        }
        if area.width >= 46 {
            actions.insert(1, shortcut("Enter", "Details", Action::Details));
        }
    }
    if app.tab == Tab::Downloads
        && let Some(item) = app.queue.get(app.download_selected)
    {
        let mut controls = Vec::new();
        match item.state {
            State::Paused | State::Failed(_) => {
                controls.push(shortcut("p", "Resume", Action::PauseResume))
            }
            State::Done => {}
            _ => controls.push(shortcut("p", "Pause", Action::PauseResume)),
        }
        if item.pending() {
            controls.push(shortcut("c", "Cancel", Action::Cancel));
        }
        if area.width >= 80 && app.queue.len() > 1 {
            controls.push(shortcut("⇧↑", "Up", Action::MoveUp));
            controls.push(shortcut("⇧↓", "Down", Action::MoveDown));
        }
        if area.width >= 64 && app.queue.iter().any(|item| !item.pending()) {
            controls.push(shortcut("x", "Clear done", Action::ClearFinished));
        }
        actions.splice(0..0, controls);
    }
    if app.backends.is_some() {
        if app.tab == Tab::Settings
            && let Some(service) = Service::from_index(app.focused_store)
        {
            let label = match service {
                Service::Epic => "Epic login",
                Service::Luna => "Luna login",
                Service::Gog => "GOG login",
                Service::Itch => "itch.io login",
                Service::Custom => "Sign in",
            };
            actions.insert(0, shortcut("l", label, Action::Login(service)));
            if area.width >= 90 {
                actions.insert(1, shortcut("c", "Proton", Action::Proton));
            }
            if area.width >= 104 {
                actions.insert(1, shortcut("d", "Speed limit", Action::Limit));
            }
        }
        if app.tab != Tab::Downloads && area.width >= 58 {
            actions.insert(0, shortcut("F5", "Sync", Action::Sync));
        }
        if app.tab == Tab::Library
            && let Some(game) = app.games().get(app.selected)
        {
            if area.width < 36 {
                actions.retain(|(_, action)| !matches!(action, Action::Filter));
            }
            let custom = game.store == Service::Custom as usize;
            let primary = match game.status {
                Status::Available => shortcut("i", "Install", Action::Install),
                Status::Update if area.width < 87 => shortcut("i", "Update", Action::Install),
                _ => shortcut("p", "Play", Action::Play),
            };
            actions.insert(0, primary);
            if area.width >= 100 {
                actions.insert(1, shortcut("o", "Options", Action::Properties));
            }
            if area.width >= 87 && custom {
                actions.insert(1, shortcut("u", "Remove", Action::Uninstall));
                actions.insert(1, shortcut("e", "Edit", Action::EditGame));
            } else if area.width >= 87 {
                if game.status == Status::Update
                    || (game.store == Service::Gog as usize && game.status == Status::Installed)
                {
                    actions.insert(1, shortcut("i", "Update", Action::Install));
                }
                if game.status != Status::Available {
                    actions.insert(1, shortcut("u", "Uninstall", Action::Uninstall));
                }
            }
        }
    }
    if app.tab == Tab::Library && area.width >= 112 {
        let at = actions.len() - 2;
        actions.insert(at, shortcut("a", "Add game", Action::AddGame));
    }
    buttons(frame, footer, actions, targets);

    if let Some(item) = app
        .confirm_cancel
        .and_then(|key| app.queue.iter().find(|item| item.key == key))
    {
        targets.areas.clear();
        targets.list = Rect::default();
        confirm_cancel(frame, area, item, targets);
    } else if let Some((_, title)) = &app.confirm_remove {
        targets.areas.clear();
        targets.list = Rect::default();
        confirm_remove(frame, area, title, targets);
    } else if let Some(form) = &app.form {
        targets.areas.clear();
        targets.list = Rect::default();
        self::form(frame, area, form, targets);
    } else if let Some(properties) = &app.properties {
        targets.areas.clear();
        targets.list = Rect::default();
        self::properties(frame, area, app, properties, targets);
    } else if app.help {
        targets.areas.clear();
        targets.list = Rect::default();
        let width = area.width.saturating_sub(2).min(44);
        let height = area.height.min(15);
        let overlay = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, overlay);
        display(
            frame,
            overlay,
            " ? Shortcuts ",
            vec![
                Line::from("  1–3 / Tab   Switch views"),
                Line::from("  ↑↓ / PgUp   Browse games"),
                Line::from("  / Filter  v Installed  s Store"),
                Line::from("  Enter       Game details"),
                Line::from("  Esc         Back / clear"),
                if app.backends.is_some() {
                    Line::from("  F5 sync / l sign in")
                } else {
                    Line::from("  ? / F1      Help")
                },
                if app.backends.is_some() {
                    Line::from("  p play / i install / u remove")
                } else {
                    Line::from("  q           Quit")
                },
                Line::from("  o options / c Proton / d speed"),
                Line::from("  a add game / e edit / u remove"),
                Line::from("  h hide game / H hidden games"),
                Line::from("  Downloads: p pause  c cancel"),
            ],
        );
        buttons(
            frame,
            Rect::new(overlay.x + 2, overlay.bottom() - 2, width - 4, 1),
            [shortcut("Esc", "Close", Action::Back)],
            targets,
        );
    }
}

fn properties(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    properties: &Properties,
    targets: &mut Targets,
) {
    let width = area.width.saturating_sub(2).min(76);
    let height = area.height.min(if properties.windows { 14 } else { 11 });
    let overlay = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, overlay);
    let field = |label: &str, focused: bool, value: String| {
        let marker = if focused { "▌" } else { " " };
        let style = if focused {
            selected_style()
        } else {
            Style::new()
        };
        Line::from(vec![
            Span::raw(format!("{marker} {label:<9}")).fg(ACCENT),
            Span::styled(value, style),
        ])
    };
    let mut lines = vec![
        Line::from(format!("  {}", properties.title)).bold(),
        Line::from(""),
    ];
    if properties.windows {
        let shown = properties.proton.as_deref().map_or_else(
            || {
                format!(
                    "{} (default)",
                    launch::label(&app.settings.default_proton())
                )
            },
            launch::label,
        );
        lines.push(field(
            "Proton",
            !properties.on_options,
            format!(" ◂ {shown} ▸ "),
        ));
        lines.push(
            Line::from("             ←→ chooses a build; builds come from Steam's folders")
                .fg(QUIET),
        );
        lines.push(Line::from(""));
    }
    let room = usize::from(width).saturating_sub(16);
    let typed: String = properties.options.chars().rev().take(room).collect();
    let typed: String = typed.chars().rev().collect();
    lines.push(field(
        "Options",
        properties.on_options,
        format!(" {typed}{}", if properties.on_options { "▏" } else { "" }),
    ));
    lines.push(Line::from(""));
    lines.push(Line::from("  Like Steam: VAR=1 gamemoderun %command% -skipintro").fg(QUIET));
    lines.push(Line::from("  Without %command%, the text is added as game arguments.").fg(QUIET));
    if let Some(error) = &properties.error {
        lines.push(Line::from(format!("  {error}")).fg(Color::Red));
    }
    display(frame, overlay, " ⚙ Launch settings ", lines);
    let bar = Rect::new(overlay.x + 2, overlay.bottom() - 2, width - 4, 1);
    buttons(
        frame,
        bar,
        [
            shortcut("Enter", "Save", Action::Save),
            shortcut("Esc", "Cancel", Action::Back),
        ],
        targets,
    );
}

/// The add and edit form of a custom game.
fn form(frame: &mut Frame, area: Rect, form: &Form, targets: &mut Targets) {
    let width = area.width.saturating_sub(2).min(76);
    let height = area.height.min(15);
    let overlay = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, overlay);
    let room = usize::from(width).saturating_sub(17);
    let mut lines = vec![Line::from("")];
    for (index, label) in Form::LABELS.into_iter().enumerate() {
        let focused = index == form.focus;
        let value = form.field(index);
        let marker = if focused { "▌" } else { " " };
        let shown = if value.is_empty() && !focused {
            Span::raw(format!(
                " {}",
                [
                    "required",
                    "required · full path, ~ for home",
                    "optional",
                    "optional · the executable's folder",
                    "optional · a PNG, JPEG or WebP file",
                ][index]
            ))
            .fg(QUIET)
        } else {
            // The end of a long value stays in view, where typing happens.
            let tail: String = value.chars().rev().take(room).collect();
            let tail: String = tail.chars().rev().collect();
            let text = format!(" {tail}{}", if focused { "▏" } else { "" });
            if focused {
                Span::styled(text, selected_style())
            } else {
                Span::raw(text)
            }
        };
        lines.push(Line::from(vec![
            Span::raw(format!("{marker} {label:<11}")).fg(ACCENT),
            shown,
        ]));
    }
    lines.push(Line::from(""));
    lines.push(
        Line::from("  A .exe, .bat or .msi runs with Proton; Linux programs run as they are.")
            .fg(QUIET),
    );
    lines.push(Line::from("  Tab or ↑↓ moves between fields. Ctrl+U clears one.").fg(QUIET));
    if let Some(error) = &form.error {
        lines.push(Line::from(format!("  {error}")).fg(Color::Red));
    }
    let title = if form.editing.is_some() {
        " ✎ Edit game "
    } else {
        " ✚ Add game "
    };
    display(frame, overlay, title, lines);
    buttons(
        frame,
        Rect::new(overlay.x + 2, overlay.bottom() - 2, width - 4, 1),
        [
            shortcut("Enter", "Save", Action::Save),
            shortcut("Esc", "Cancel", Action::Back),
        ],
        targets,
    );
}

fn confirm_remove(frame: &mut Frame, area: Rect, title: &str, targets: &mut Targets) {
    let width = area.width.saturating_sub(2).min(60);
    let height = area.height.min(8);
    let overlay = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, overlay);
    display(
        frame,
        overlay,
        " ✕ Remove game ",
        vec![
            Line::from(""),
            Line::from(format!("  Remove {title} from the library?")).bold(),
            Line::from("  Its game folder and Wine prefix stay on disk.").fg(QUIET),
        ],
    );
    buttons(
        frame,
        Rect::new(overlay.x + 2, overlay.bottom() - 2, width - 4, 1),
        [
            shortcut("y", "Remove", Action::ConfirmRemove),
            shortcut("n", "Keep", Action::Back),
        ],
        targets,
    );
}

fn downloads(frame: &mut Frame, area: Rect, app: &App, targets: &mut Targets) {
    let waiting = app.queue.iter().filter(|item| item.pending()).count();
    let title = match app.settings.download_limit() {
        Some(limit) => format!(
            " ⇅ Downloads · {waiting} · limited to {}/s ",
            downloads::size_text(limit)
        ),
        None => format!(" ⇅ Downloads · {waiting} "),
    };
    let block = panel(true).title(title.as_str());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    targets.list = inner;
    if app.queue.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from("  No downloads yet.").bold(),
                Line::from("  Select a game in Library and press i.").fg(QUIET),
            ]),
            inner,
        );
        return;
    }
    const ROWS: u16 = 4;
    let visible = usize::from((inner.height / ROWS).max(1));
    let offset = app.download_selected.saturating_sub(visible - 1);
    // The place in line of each waiting item, for "next" and "3rd in line".
    let mut place = 0;
    let places: Vec<usize> = app
        .queue
        .iter()
        .map(|item| {
            if item.state == State::Queued {
                place += 1;
            }
            place
        })
        .collect();
    for (index, item) in app.queue.iter().enumerate().skip(offset).take(visible) {
        let y = inner.y + (index - offset) as u16 * ROWS;
        let height = ROWS.min(inner.bottom().saturating_sub(y));
        let row = Rect::new(inner.x, y, inner.width, height);
        let selected = index == app.download_selected;
        let place = places[index];
        frame.render_widget(
            Paragraph::new(download_lines(item, selected, place, inner.width)),
            row,
        );
        targets.add(row, Action::Download(index));
    }
}

/// Three lines for one download: the game, a progress bar with sizes, and its state.
fn download_lines(item: &Item, selected: bool, place: usize, width: u16) -> Vec<Line<'static>> {
    let marker = if selected { "▌ " } else { "  " };
    let kind = if item.update { "Update" } else { "Install" };
    let store = format!("{} · {kind} ", item.service.label());
    let room = usize::from(width).saturating_sub(store.chars().count() + 3);
    let title = title_column(&item.title, room);
    let title_style = if selected {
        selected_style()
    } else {
        Style::new().bold()
    };
    let mut lines = vec![Line::from(vec![
        Span::raw(marker).fg(Color::Cyan),
        Span::styled(title, title_style),
        Span::raw(" "),
        Span::raw(store).fg(QUIET),
    ])];

    let progress = &item.progress;
    let fraction = match item.state {
        State::Done => Some(1.0),
        _ => progress.fraction(),
    };
    let sizes = match (progress.done, progress.total) {
        (_, Some(total)) if item.state == State::Done => downloads::size_text(total),
        (Some(done), Some(total)) => format!(
            "{} / {}",
            downloads::size_text(done.min(total)),
            downloads::size_text(total)
        ),
        (None, Some(total)) => downloads::size_text(total),
        _ => String::new(),
    };
    let percent = fraction.map_or("–".to_owned(), |fraction| {
        format!("{:.1}%", fraction * 100.0)
    });
    let bar_width = usize::from(width)
        .saturating_sub(sizes.chars().count() + 14)
        .clamp(4, 40);
    let filled = fraction.map_or(0, |fraction| (fraction * bar_width as f64).round() as usize);
    let color = match item.state {
        State::Done => Color::Green,
        State::Failed(_) => Color::Red,
        State::Paused => Color::Yellow,
        _ => ACCENT,
    };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::raw("█".repeat(filled)).fg(color),
        Span::raw("░".repeat(bar_width - filled)).fg(QUIET),
        Span::raw(format!(" {percent:>6}  ")),
        Span::raw(sizes).fg(QUIET),
    ]));

    let (text, color) = match (&item.state, item.request) {
        (_, Some(downloads::Request::Pause)) => ("⏸ Pausing…".to_owned(), Color::Yellow),
        (_, Some(downloads::Request::Cancel)) => ("✕ Cancelling…".to_owned(), Color::Red),
        (State::Downloading, _) => {
            let mut text = "⇅ Downloading".to_owned();
            if let Some(speed) = progress.speed {
                text.push_str(&format!(" · {}/s", downloads::size_text(speed)));
            }
            if let Some(eta) = progress.eta() {
                text.push_str(&format!(" · {} left", downloads::time_text(eta)));
            }
            if item.external {
                text.push_str(" · started by Jeton 0.8");
            }
            (text, ACCENT)
        }
        (State::Installing, _) => ("⚙ Installing…".to_owned(), ACCENT),
        (State::Queued, _) => (
            match place {
                1 => "◷ Queued · next".to_owned(),
                place => format!("◷ Queued · {} in line", ordinal(place)),
            },
            QUIET,
        ),
        (State::Paused, _) => ("⏸ Paused · p to resume".to_owned(), Color::Yellow),
        (State::Failed(message), _) => (format!("○ Failed · {message}"), Color::Red),
        (State::Done, _) => (
            if item.update {
                "● Updated"
            } else {
                "● Installed"
            }
            .to_owned(),
            Color::Green,
        ),
    };
    lines.push(Line::from(format!("  {text}")).fg(color));
    lines
}

fn ordinal(number: usize) -> String {
    let suffix = match (number % 10, number % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{number}{suffix}")
}

fn confirm_cancel(frame: &mut Frame, area: Rect, item: &Item, targets: &mut Targets) {
    let width = area.width.saturating_sub(2).min(56);
    let height = area.height.min(8);
    let overlay = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, overlay);
    let detail = if item.update {
        "The installed game is kept. The update can start again later."
    } else {
        "Its partially downloaded files will be deleted."
    };
    display(
        frame,
        overlay,
        " ✕ Cancel download ",
        vec![
            Line::from(""),
            Line::from(format!("  Cancel the download of {}?", item.title)).bold(),
            Line::from(format!("  {detail}")).fg(QUIET),
        ],
    );
    buttons(
        frame,
        Rect::new(overlay.x + 2, overlay.bottom() - 2, width - 4, 1),
        [
            shortcut("y", "Cancel download", Action::ConfirmCancel),
            shortcut("n", "Keep", Action::Back),
        ],
        targets,
    );
}

fn library(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    targets: &mut Targets,
    graphics: &mut Graphics,
) {
    let games = app.games();
    if app.details {
        if let Some(game) = games.get(app.selected) {
            details(frame, area, game, true, app, graphics);
        }
        return;
    }
    let (list, sidebar) = if area.width >= 77 {
        let [list, sidebar] =
            Layout::horizontal([Constraint::Percentage(59), Constraint::Percentage(41)])
                .areas(area);
        (list, Some(sidebar))
    } else {
        (area, None)
    };

    let scope = if app.show_hidden {
        "Hidden"
    } else if app.installed_only {
        "Installed"
    } else {
        "All games"
    };
    let store = app
        .store_filter
        .map_or(String::new(), |store| format!(" · {}", STORES[store].name));
    let title = if app.filter.is_empty() {
        format!(" ▤ {scope}{store} · {} ", games.len())
    } else {
        format!(" ▤ {scope}{store} · {} · /{} ", games.len(), app.filter)
    };
    let block = panel(true).title(title.as_str());
    let inner = block.inner(list);
    frame.render_widget(block, list);
    if list.height > 0 {
        targets.add(
            Rect::new(
                list.x + 1,
                list.y,
                (title.chars().count() as u16).min(list.width.saturating_sub(2)),
                1,
            ),
            Action::Installed,
        );
    }
    let inner = if inner.height >= 6 {
        let [chips, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        let choices = std::iter::once(None).chain(app.filter_stores().into_iter().map(Some));
        buttons(
            frame,
            chips,
            choices.map(|choice| {
                let name = choice.map_or("All", |store| STORES[store].name);
                let style = if choice == app.store_filter {
                    selected_style()
                } else {
                    Style::new().fg(QUIET)
                };
                (
                    Line::from(format!(" {name} ")).style(style),
                    Action::Store(choice),
                )
            }),
            targets,
        );
        rest
    } else {
        inner
    };
    targets.list = inner;
    targets.page_size = usize::from(inner.height).saturating_sub(2).max(1);
    if games.is_empty() {
        let line = if app.show_hidden && app.filter.is_empty() {
            "  No hidden games. Press h on a game to hide it, Esc to go back."
        } else if app.store_filter.is_some() && app.filter.is_empty() {
            "  No games in this store. Press s to change the store."
        } else if app.installed_only && app.filter.is_empty() {
            "  No installed games. Press v to show all games."
        } else if app.filter.is_empty() {
            "  Sign in from Settings and refresh with F5, or press a to add a game."
        } else {
            "  No games match this filter."
        };
        frame.render_widget(
            Paragraph::new(line).fg(QUIET).wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let show_columns = inner.width >= 46;
    let heading_height = u16::from(show_columns) * 2;
    let visible = usize::from(inner.height.saturating_sub(heading_height));
    if visible == 0 {
        return;
    }
    targets.page_size = visible;
    let offset = app
        .offset
        .min(app.selected)
        .max(app.selected.saturating_sub(visible - 1))
        .min(games.len().saturating_sub(visible));

    if show_columns {
        let title_width = usize::from(inner.width - 26);
        let heading = format!("   {:title_width$} {:<10} {}", "TITLE", "STORE", "STATUS");
        frame.render_widget(Line::from(heading).fg(QUIET), inner);
    }

    for (row, game) in games.iter().enumerate().skip(offset).take(visible) {
        let is_selected = row == app.selected;
        let queued = app.queued(game).map(queue_status);
        let (status, indicator, color) = match &queued {
            Some((label, glyph, color)) => (label.as_str(), *glyph, *color),
            None => {
                let (label, glyph, color) = status(game.status);
                (label, glyph, color)
            }
        };
        let store = &STORES[game.store];
        let marker = if is_selected { "▌" } else { " " };
        let line = if show_columns {
            let title_width = usize::from(inner.width - 26);
            Line::from(vec![
                Span::raw(format!(
                    "{marker}  {} ",
                    title_column(&game.title, title_width)
                )),
                Span::raw(format!("{} {:<8} ", store.glyph, store.name)),
                Span::styled(format!("{indicator} {status}"), Style::new().fg(color)),
            ])
        } else {
            Line::from(vec![
                Span::raw(format!("{marker} {indicator} {}", game.title)),
                Span::raw(format!("  {}", store.glyph)).fg(QUIET),
            ])
        };
        let row_area = Rect::new(
            inner.x,
            inner.y + heading_height + (row - offset) as u16,
            inner.width,
            1,
        );
        frame.render_widget(line, row_area);
        if is_selected {
            frame.buffer_mut().set_style(row_area, selected_style());
        }
        targets.add(row_area, Action::Game(row));
    }
    if let Some(sidebar) = sidebar {
        details(frame, sidebar, games[app.selected], false, app, graphics);
    }
    app.offset = offset;
}

fn details(
    frame: &mut Frame,
    area: Rect,
    game: &Game,
    focused: bool,
    app: &App,
    graphics: &mut Graphics,
) {
    let artwork = &app.artwork;
    let (proton, options) = app.launch_summary(game);
    let store = &STORES[game.store];
    let (label, glyph, color) = status(game.status);
    let border = panel(focused)
        .title(" ⓘ Details ")
        .padding(Padding::horizontal(2));
    let inner = border.inner(area);
    frame.render_widget(border, area);
    let mut fields = Vec::new();
    for (label, value) in [
        ("Developer", game.developer.as_str()),
        ("Store date", game.release.as_str()),
        ("Build", game.version.as_str()),
    ] {
        if !value.is_empty() {
            fields.push(Line::from(vec![
                Span::raw(format!("{label:<11}")).fg(ACCENT),
                Span::raw(value),
            ]));
        }
    }
    if !options.is_empty() {
        fields.push(Line::from(vec![
            Span::raw("Options    ").fg(ACCENT),
            Span::raw(options),
        ]));
    }
    fields.extend(size_lines(game, app));
    let image = game
        .artwork
        .first()
        .map(String::as_str)
        .filter(|_| graphics.enabled())
        .and_then(|url| artwork.get(url).map(|image| (url, image)));
    let show_cover = graphics.enabled()
        && frame.area().height >= 21
        && inner.width >= 22
        && !game.artwork.is_empty();
    let cover_height = if image.is_some() && show_cover {
        inner.height.saturating_sub(9 + fields.len() as u16).min(22)
    } else {
        0
    };
    let [heading, cover, body] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Length(cover_height),
        Constraint::Min(0),
    ])
    .areas(inner);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(game.title.as_str()).bold(),
            Line::from(vec![
                Span::raw(format!("{} {}", store.glyph, store.name)).fg(ACCENT),
                Span::raw(format!("   {glyph} {label}")).fg(color),
            ]),
            Line::from(if game.platform == "Windows" {
                format!("Windows · {proton}")
            } else {
                game.platform.to_owned()
            })
            .fg(QUIET),
            Line::from(""),
        ]),
        heading,
    );
    if let Some((url, image)) = image.filter(|_| cover_height >= 2) {
        graphics.draw(frame, Slot::Cover, cover, url, image);
        fields.insert(0, Line::from(""));
    } else if show_cover && inner.height >= 12 && image.is_none() {
        fields.insert(
            0,
            Line::from(if artwork.pending() {
                "Loading cover…"
            } else {
                "Cover unavailable"
            })
            .fg(QUIET),
        );
    }
    if !game.description.is_empty() {
        if !fields.is_empty() {
            fields.push(Line::from(""));
        }
        fields.push(Line::from(game.description.as_str()));
    }
    frame.render_widget(Paragraph::new(fields).wrap(Wrap { trim: true }), body);
}

/// A game's size in the details: the download and the disk space it needs before an install,
/// like a store page, and the space it takes once installed.
fn size_lines(game: &Game, app: &App) -> Vec<Line<'static>> {
    let line = |label: &str, value: String, quiet: bool| {
        let value = Span::raw(value);
        Line::from(vec![
            Span::raw(format!("{label:<11}")).fg(ACCENT),
            if quiet { value.fg(QUIET) } else { value },
        ])
    };
    let available = game.status == Status::Available;
    let label = if available { "Size" } else { "On disk" };
    match app.size_shown(game) {
        Some(Shown::Known(size)) if available => {
            [("Download", size.download), ("Disk space", size.install)]
                .into_iter()
                .filter_map(|(label, size)| Some(line(label, downloads::size_text(size?), false)))
                .collect()
        }
        Some(Shown::Known(Size {
            install: Some(size),
            ..
        })) => vec![line(label, downloads::size_text(size), false)],
        Some(Shown::Loading) => vec![line(label, "…".into(), true)],
        Some(Shown::Unknown) => vec![line(label, "unknown".into(), true)],
        _ => Vec::new(),
    }
}

fn title_column(title: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let mut text = String::new();
    let mut used = title.width();
    if used <= width {
        text.push_str(title);
    } else {
        used = 0;
        for character in title.chars() {
            let cells = character.width().unwrap_or(0);
            if used + cells >= width {
                break;
            }
            used += cells;
            text.push(character);
        }
        text.push('…');
        used += 1;
    }
    text.push_str(&" ".repeat(width - used));
    text
}

fn display(frame: &mut Frame, area: Rect, title: &str, lines: Vec<Line<'_>>) {
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(false).title(title))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn panel(focused: bool) -> Block<'static> {
    Block::new()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(if focused { ACCENT } else { QUIET }))
}

fn selected_style() -> Style {
    Style::new().fg(Color::Black).bg(Color::Cyan).bold()
}

fn status(status: Status) -> (&'static str, &'static str, Color) {
    match status {
        Status::Installed => ("Installed", "●", Color::Green),
        Status::Available => ("Available", "○", QUIET),
        Status::Update => ("Update", "↑", Color::Yellow),
    }
}

/// A game's library status while it is in Downloads.
fn queue_status(item: &Item) -> (String, &'static str, Color) {
    match item.state {
        State::Downloading | State::Installing => (
            item.progress
                .fraction()
                .map_or("Download".into(), |fraction| {
                    format!("{:.0}%", fraction * 100.0)
                }),
            "⇅",
            ACCENT,
        ),
        State::Queued => ("Queued".into(), "◷", QUIET),
        State::Paused => ("Paused".into(), "⏸", Color::Yellow),
        State::Failed(_) => ("Failed".into(), "○", Color::Red),
        State::Done => ("Installed".into(), "●", Color::Green),
    }
}

fn shortcut(key: &'static str, label: &'static str, action: Action) -> (Line<'static>, Action) {
    (
        Line::from(vec![
            Span::raw(key).fg(ACCENT).bold(),
            Span::raw(format!(" {label}")).fg(QUIET),
        ]),
        action,
    )
}

fn buttons<'a>(
    frame: &mut Frame,
    area: Rect,
    entries: impl IntoIterator<Item = (Line<'a>, Action)>,
    targets: &mut Targets,
) {
    if area.height == 0 {
        return;
    }
    let entries: Vec<_> = entries.into_iter().collect();
    let width = entries
        .iter()
        .map(|(line, _)| line.width() + 2)
        .sum::<usize>()
        .saturating_sub(2);
    let mut x = area.x + area.width.saturating_sub(width as u16) / 2;
    for (line, action) in entries {
        let width = line.width() as u16;
        if width > area.right().saturating_sub(x) {
            break;
        }
        let hit = Rect::new(x, area.y, width, 1);
        frame.render_widget(line, hit);
        targets.add(hit, action);
        x += width + 2;
    }
}
