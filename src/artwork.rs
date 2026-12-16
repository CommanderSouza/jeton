// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::VecDeque,
    io::Cursor,
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use image::{ImageReader, RgbImage};
use ratatui::{Frame, layout::Rect, style::Color};

const DEMO: &str = "demo:aster-circuit";
const DEBOUNCE: Duration = Duration::from_millis(180);
const MAX_BYTES: usize = 5 * 1024 * 1024;

#[derive(Default)]
pub struct Artwork {
    selected: Option<(String, Instant)>,
    worker: Option<(String, JoinHandle<Option<RgbImage>>)>,
    recent: VecDeque<(String, Option<RgbImage>)>,
}

impl Artwork {
    pub fn update(&mut self, url: Option<&str>) {
        if self.selected.as_ref().map(|(url, _)| url.as_str()) != url {
            self.selected = url.map(|url| (url.to_owned(), Instant::now()));
            if let Some(index) = self
                .recent
                .iter()
                .position(|(key, _)| Some(key.as_str()) == url)
                && let Some(entry) = self.recent.remove(index)
            {
                self.recent.push_front(entry);
            }
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
            && let Some((key, worker)) = self.worker.take()
        {
            self.recent.push_front((key, worker.join().ok().flatten()));
            self.recent.truncate(32);
        }
        if let Some((url, selected_at)) = &self.selected
            && self.worker.is_none()
            && self.cached(url).is_none()
            && (url == DEMO || selected_at.elapsed() >= DEBOUNCE)
        {
            let requested = url.clone();
            self.worker = Some((url.clone(), thread::spawn(move || load(&requested))));
        }
    }

    pub fn pending(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|(url, _)| self.cached(url).is_none())
    }

    pub fn get(&self, url: &str) -> Option<&RgbImage> {
        self.cached(url).and_then(Option::as_ref)
    }

    fn cached(&self, url: &str) -> Option<&Option<RgbImage>> {
        self.recent
            .iter()
            .find_map(|(key, image)| (key == url).then_some(image))
    }
}

pub fn permitted_url(url: &str) -> bool {
    let Some((host, path)) = url
        .strip_prefix("https://")
        .and_then(|url| url.split_once('/'))
    else {
        return false;
    };
    !path.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && ["epicgames.com", "unrealengine.com"].iter().any(|domain| {
            host == *domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|part| part.ends_with('.'))
        })
        && !url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
}

fn load(url: &str) -> Option<RgbImage> {
    if url == DEMO {
        return decode(include_bytes!("../assets/demo-cover.png"));
    }
    if !permitted_url(url) {
        return None;
    }
    let output = Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--globoff",
            "--proto",
            "=https",
            "--connect-timeout",
            "4",
            "--max-time",
            "8",
            "--max-filesize",
        ])
        .arg(MAX_BYTES.to_string())
        .args(["--", url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| decode(&output.stdout))
        .flatten()
}

fn decode(bytes: &[u8]) -> Option<RgbImage> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    Some(reader.decode().ok()?.thumbnail(176, 128).to_rgb8())
}

pub fn draw(frame: &mut Frame, area: Rect, image: &RgbImage) {
    let scale = (f64::from(area.width) / f64::from(image.width()))
        .min(f64::from(area.height) * 2.0 / f64::from(image.height()));
    let width = ((f64::from(image.width()) * scale).floor() as u16).max(1);
    let height =
        (((f64::from(image.height()) * scale / 2.0).floor() as u16).max(1)).min(area.height);
    let x = area.x + (area.width - width) / 2;
    let y = area.y + (area.height - height) / 2;
    let thumb = image::imageops::resize(
        image,
        u32::from(width),
        u32::from(height) * 2,
        image::imageops::FilterType::Triangle,
    );
    let buffer = frame.buffer_mut();
    let color = |col, row| {
        let [red, green, blue] = thumb.get_pixel(u32::from(col), u32::from(row)).0;
        Color::Rgb(red, green, blue)
    };
    for row in 0..height {
        for col in 0..width {
            buffer[(x + col, y + row)]
                .set_char('▀')
                .set_fg(color(col, row * 2))
                .set_bg(color(col, row * 2 + 1));
        }
    }
}
