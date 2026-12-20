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
    backends::Service,
    demo::STORES,
    epic::Account,
    graphics::{Graphics, Slot},
    launch,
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

    let rows = std::array::from_fn::<_, 4, _>(|index| {
        let service = Service::ALL[index];
        let count = app.store_game_count(index);
        let (state, color, name, action) = match app.backends.as_ref() {
            None => ("◇ Demo", QUIET, None, None),
            Some(_) => {
                let (state, color, name) = match &app.accounts[index] {
                    Account::Unknown => ("○ Status unavailable", Color::Yellow, None),
                    Account::SignedOut => ("○ Not signed in", QUIET, None),
                    Account::Expired => ("○ Sign in again", Color::Yellow, None),
                    Account::Saved(name) => ("● Signed in", Color::Green, name.as_deref()),
                    Account::Connected(name) => ("● Connected", Color::Green, name.as_deref()),
                };
                let action = if app.accounts[index].is_signed_in() || app.busy() {
                    Action::FocusStore(service)
                } else {
                    Action::Login(service)
                };
                (state, color, name, Some(action))
            }
        };
        let subtitle = match name {
            Some(name) if count > 0 => format!("{name} · {count} games"),
            Some(name) => name.to_owned(),
            None if count > 0 => format!("{count} games in library"),
            None => [
                "Epic Games Store",
                "Amazon Games library",
                "DRM-free games",
                "Indie games and bundles",
            ][index]
                .into(),
        };
        (state, color, subtitle, action)
    });

    if inner.height < 15 || inner.width < 76 {
        let lines: Vec<_> = STORES[..Service::ALL.len()]
            .iter()
            .enumerate()
            .map(|(index, store)| {
                let (label, color, _, _) = rows[index];
                Line::from(vec![
                    Span::raw(format!(" {} {:<8} ", store.glyph, store.name))
                        .fg(COLORS[index])
                        .bold(),
                    Span::raw(label).fg(color),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
        for (index, (_, _, _, action)) in
            rows.into_iter().enumerate().take(usize::from(inner.height))
        {
            if let Some(action) = action {
                targets.add(
                    Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
                    action,
                );
            }
        }
        return;
    }

    let [top, bottom, remaining] = Layout::vertical([
        Constraint::Length(7),
        Constraint::Length(7),
        Constraint::Min(0),
    ])
    .areas(inner);
    let [epic_area, luna_area] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Fill(1)]).areas(top);
    let [gog_area, itch_area] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Fill(1)]).areas(bottom);
    for (index, (area, (state, color, subtitle, action))) in
        [epic_area, luna_area, gog_area, itch_area]
            .into_iter()
            .zip(rows)
            .enumerate()
    {
        let title = ["Epic Games", "Amazon Luna", "GOG", "itch.io"][index];
        let block = panel(action.is_some() && index == app.focused_store)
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
        if let Some(action) = action {
            targets.add(area, action);
        }
    }
    let [compatibility, transfers, remaining] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(0),
    ])
    .areas(remaining);
    if transfers.height == 3 {
        let block = panel(false)
            .title(" ⇅ Downloads ")
            .padding(Padding::horizontal(1));
        let inside = block.inner(transfers);
        frame.render_widget(block, transfers);
        let limit = app
            .settings
            .download_limit()
            .map_or("No limit".to_owned(), |limit| {
                format!("{}/s", crate::downloads::size_text(limit))
            });
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("Speed limit  ").fg(Color::Blue),
                Span::raw(limit),
                Span::raw("   d to change · applies to the running download").fg(QUIET),
            ])),
            inside,
        );
        targets.add(transfers, Action::Limit);
    }
    if compatibility.height == 3 {
        let block = panel(false)
            .title(" ⚙ Compatibility ")
            .padding(Padding::horizontal(1));
        let inside = block.inner(compatibility);
        frame.render_widget(block, compatibility);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("Proton  ").fg(Color::Blue),
                Span::raw(launch::label(&app.settings.default_proton())),
                Span::raw("   c to change · games can override it with o").fg(QUIET),
            ])),
            inside,
        );
        targets.add(compatibility, Action::Proton);
    }
    if !graphics.enabled() {
        frame.render_widget(
            Paragraph::new("Artwork requires Kitty graphics.").fg(QUIET),
            remaining,
        );
    }
}
