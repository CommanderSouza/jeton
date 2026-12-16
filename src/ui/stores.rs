// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::LazyLock;

use image::DynamicImage;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Stylize},
    text::{Line, Span},
    widgets::{Padding, Paragraph},
};

use crate::{
    app::{Action, App},
    demo::STORES,
    epic::Account,
    graphics::{Graphics, Slot},
};

use super::{QUIET, Targets, panel};

static LOGOS: LazyLock<[Option<DynamicImage>; 4]> = LazyLock::new(|| {
    [
        include_bytes!("../../assets/stores/epic.png").as_slice(),
        include_bytes!("../../assets/stores/luna.png").as_slice(),
        include_bytes!("../../assets/stores/gog.png").as_slice(),
        include_bytes!("../../assets/stores/itch.png").as_slice(),
    ]
    .map(|bytes| image::load_from_memory(bytes).ok())
});

const COLORS: [Color; 4] = [
    Color::White,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightRed,
];

pub fn draw(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    targets: &mut Targets,
    graphics: &mut Graphics,
) {
    let border = panel(false)
        .title(" ⚙ Store connections ")
        .padding(Padding::horizontal(1));
    let inner = border.inner(area);
    frame.render_widget(border, area);

    let can_sign_in = app.epic.is_some() && !app.account.is_signed_in() && !app.busy();
    let (epic, epic_color, name) = if app.epic.is_none() {
        ("◇ Demo", QUIET, None)
    } else {
        match &app.account {
            Account::Unknown => ("○ Status unavailable", Color::Yellow, None),
            Account::SignedOut => ("○ Not signed in", QUIET, None),
            Account::Saved(name) => (
                if inner.width >= 101 {
                    "● Signed in · saved session"
                } else {
                    "● Signed in"
                },
                Color::Green,
                name.as_deref(),
            ),
            Account::Connected(name) => ("● Connected", Color::Green, name.as_deref()),
        }
    };
    let count = app.epic_game_count();
    let epic_subtitle = match name {
        Some(name) if count > 0 => format!("{name} · {count} games"),
        Some(name) => name.to_owned(),
        None if count > 0 => format!("{count} games in library"),
        None if can_sign_in => "l  Sign in to Epic".into(),
        None => "Epic Games Store".into(),
    };

    if inner.height < 15 || inner.width < 76 {
        let lines: Vec<_> = STORES
            .iter()
            .enumerate()
            .map(|(index, store)| {
                let (label, color) = if index == 0 {
                    (epic, epic_color)
                } else {
                    ("◇ Planned", QUIET)
                };
                Line::from(vec![
                    Span::raw(format!(" {} {:<8} ", store.glyph, store.name))
                        .fg(COLORS[index])
                        .bold(),
                    Span::raw(label).fg(color),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
        if can_sign_in && inner.height > 0 {
            targets.add(Rect { height: 1, ..inner }, Action::Login);
        }
        return;
    }

    let [top, bottom, _] = Layout::vertical([
        Constraint::Length(7),
        Constraint::Length(7),
        Constraint::Min(0),
    ])
    .areas(inner);
    let [epic_area, luna_area] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Fill(1)]).areas(top);
    let [gog_area, itch_area] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Fill(1)]).areas(bottom);
    let cards = [
        (epic_area, epic, epic_color, epic_subtitle.as_str()),
        (luna_area, "◇ Planned", QUIET, "Amazon Games library"),
        (gog_area, "◇ Planned", QUIET, "DRM-free games"),
        (itch_area, "◇ Planned", QUIET, "Indie games and bundles"),
    ];
    for (index, (area, state, color, subtitle)) in cards.into_iter().enumerate() {
        let title = ["Epic Games", "Amazon Luna", "GOG", "itch.io"][index];
        let block = panel(false)
            .title(format!(" {title} "))
            .padding(Padding::horizontal(1));
        let inside = block.inner(area);
        frame.render_widget(block, area);
        let text = if graphics.enabled() {
            let [mark, text] =
                Layout::horizontal([Constraint::Length(14), Constraint::Min(0)]).areas(inside);
            if !app.help
                && let Some(logo) = &LOGOS[index]
            {
                graphics.draw(frame, Slot::STORES[index], mark, title, logo);
            }
            text
        } else {
            inside
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(state).fg(color).bold(),
                Line::from(subtitle),
                Line::from(STORES[index].backend).fg(QUIET),
            ]),
            text,
        );
    }
    if can_sign_in {
        targets.add(epic_area, Action::Login);
    }
}
