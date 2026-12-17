// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::hash_map::RandomState,
    env,
    hash::BuildHasher,
    io::{self, IsTerminal, Write},
    process::{Command, Stdio},
};

use image::{
    DynamicImage, RgbaImage,
    imageops::{self, FilterType},
};
use ratatui::{
    Frame,
    crossterm::terminal::window_size,
    layout::{Rect, Size},
};
use ratatui_image::{
    FontSize, Image,
    picker::{Capability, Picker, ProtocolType},
    protocol::{Protocol, kitty::Kitty},
};

#[derive(Clone, Copy)]
pub enum Slot {
    Cover,
    Epic,
    Luna,
    Gog,
    Itch,
}

impl Slot {
    pub const STORES: [Self; 4] = [Self::Epic, Self::Luna, Self::Gog, Self::Itch];
}

struct Placement {
    id: u32,
    key: String,
    canvas: Size,
    cell: FontSize,
    visible: bool,
    protocol: Protocol,
}

pub struct Graphics {
    picker: Option<Picker>,
    cell: FontSize,
    placements: [Option<Placement>; 5],
    retired: Vec<u32>,
    id_source: RandomState,
    next_id: u64,
}

impl Graphics {
    pub fn new() -> Self {
        let picker = kitty_picker();
        let cell = picker
            .as_ref()
            .map_or(FontSize::new(10, 20), Picker::font_size);
        Self {
            picker,
            cell,
            placements: Default::default(),
            retired: Vec::new(),
            id_source: RandomState::new(),
            next_id: 0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.picker.is_some()
    }

    pub fn begin_frame(&mut self) {
        if let Ok(size) = window_size()
            && size.columns > 0
            && size.rows > 0
            && size.width >= size.columns
            && size.height >= size.rows
        {
            self.cell = FontSize::new(size.width / size.columns, size.height / size.rows);
        }
        for placement in self.placements.iter_mut().flatten() {
            placement.visible = false;
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        slot: Slot,
        area: Rect,
        key: &str,
        image: &DynamicImage,
    ) {
        let Some(picker) = &self.picker else {
            return;
        };
        if area.is_empty() {
            return;
        }
        let canvas = Size::new(area.width, area.height);
        let entry = &mut self.placements[slot as usize];
        if entry.as_ref().is_none_or(|old| {
            old.key != key
                || old.canvas != canvas
                || old.cell.width != self.cell.width
                || old.cell.height != self.cell.height
        }) {
            let (image, size) = fit(image, canvas, self.cell);
            self.next_id += 1;
            let id = (self.id_source.hash_one(self.next_id) as u32).max(1);
            let compress = picker
                .capabilities()
                .contains(&Capability::KittyCompression);
            let Ok(protocol) = Kitty::new(image, size, id, picker.tmux_detected(), compress) else {
                return;
            };
            if let Some(old) = entry.replace(Placement {
                id,
                key: key.to_owned(),
                canvas,
                cell: self.cell,
                visible: true,
                protocol: Protocol::Kitty(protocol),
            }) {
                self.retired.push(old.id);
            }
        }
        if let Some(placement) = entry {
            placement.visible = true;
            let size = placement.protocol.size();
            let area = Rect::new(
                area.x + (area.width - size.width) / 2,
                area.y + (area.height - size.height) / 2,
                size.width,
                size.height,
            );
            frame.render_widget(Image::new(&placement.protocol), area);
        }
    }

    pub fn finish_frame(&mut self) -> io::Result<()> {
        for slot in &mut self.placements {
            if slot.as_ref().is_some_and(|placement| !placement.visible)
                && let Some(placement) = slot.take()
            {
                self.retired.push(placement.id);
            }
        }
        if self.retired.is_empty() {
            return Ok(());
        }
        let mut stdout = io::stdout().lock();
        let tmux = self.picker.as_ref().is_some_and(Picker::tmux_detected);
        for id in self.retired.drain(..) {
            if tmux {
                write!(
                    stdout,
                    "\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\"
                )?;
            } else {
                write!(stdout, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
            }
        }
        stdout.flush()
    }
}

fn kitty_picker() -> Option<Picker> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return None;
    }
    if let Some(pane) = env::var_os("TMUX_PANE")
        && !Command::new("tmux")
            .args(["display-message", "-p", "-t"])
            .arg(pane)
            .arg("#{client_tty}")
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && output.stdout.iter().any(|byte| !byte.is_ascii_whitespace())
            })
    {
        return None;
    }
    // Kitty can advertise xterm-256color to tmux. Probe the graphics protocol
    // instead of using the advertised terminal name as a gate.
    let mut picker = Picker::from_query_stdio().ok()?;
    if picker.protocol_type() != ProtocolType::Kitty
        && (env::var_os("KITTY_WINDOW_ID").is_some_and(|value| !value.is_empty())
            || env::var("TERM").as_deref() == Ok("xterm-kitty"))
    {
        picker.set_protocol_type(ProtocolType::Kitty);
    }
    (picker.protocol_type() == ProtocolType::Kitty).then_some(picker)
}

impl Drop for Graphics {
    fn drop(&mut self) {
        for placement in self.placements.iter_mut().flatten() {
            placement.visible = false;
        }
        let _ = self.finish_frame();
    }
}

fn fit(image: &DynamicImage, area: Size, cell: FontSize) -> (DynamicImage, Size) {
    let width = u32::from(area.width) * u32::from(cell.width);
    let height = u32::from(area.height) * u32::from(cell.height);
    let scaled = image
        .resize(width, height, FilterType::Lanczos3)
        .into_rgba8();
    let cols = scaled.width().div_ceil(u32::from(cell.width));
    let rows = scaled.height().div_ceil(u32::from(cell.height));
    let mut canvas = RgbaImage::new(cols * u32::from(cell.width), rows * u32::from(cell.height));
    let x = (canvas.width() - scaled.width()) / 2;
    let y = (canvas.height() - scaled.height()) / 2;
    imageops::overlay(&mut canvas, &scaled, i64::from(x), i64::from(y));
    (
        DynamicImage::ImageRgba8(canvas),
        Size::new(cols as u16, rows as u16),
    )
}
