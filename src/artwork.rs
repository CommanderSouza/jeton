// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::VecDeque,
    env, fs,
    fs::{File, FileTimes},
    io::{Cursor, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use image::{DynamicImage, ImageReader};
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

const DEMO: &str = "demo:aster-circuit";
const DEBOUNCE: Duration = Duration::from_millis(180);
const MAX_BYTES: usize = 12 * 1024 * 1024;
const CACHE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Default)]
pub struct Artwork {
    selected: Option<(Vec<String>, Instant)>,
    worker: Option<(String, JoinHandle<Option<DynamicImage>>)>,
    recent: VecDeque<(String, Option<DynamicImage>)>,
    cache: Option<PathBuf>,
}

impl Artwork {
    pub fn live() -> Self {
        let absolute = |key| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let cache = absolute("XDG_CACHE_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
            .map(|base| base.join("jeton/covers"));
        Self {
            cache,
            ..Self::default()
        }
    }

    pub fn update(&mut self, urls: Vec<String>) {
        if self
            .selected
            .as_ref()
            .map(|(urls, _)| urls.as_slice())
            .unwrap_or_default()
            != urls
        {
            let key = urls.first();
            if let Some(index) = self.recent.iter().position(|(url, _)| Some(url) == key)
                && let Some(entry) = self.recent.remove(index)
            {
                self.recent.push_front(entry);
            }
            self.selected = (!urls.is_empty()).then(|| (urls, Instant::now()));
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
            && let Some((key, worker)) = self.worker.take()
        {
            self.recent.push_front((key, worker.join().ok().flatten()));
            self.recent.truncate(8);
        }
        if let Some((urls, selected_at)) = &self.selected
            && self.worker.is_none()
            && self.cached(&urls[0]).is_none()
            && (urls[0] == DEMO || selected_at.elapsed() >= DEBOUNCE)
        {
            let requested = urls.clone();
            let cache = self.cache.clone();
            self.worker = Some((
                urls[0].clone(),
                thread::spawn(move || load(&requested, cache.as_deref())),
            ));
        }
    }

    pub fn pending(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|(urls, _)| self.cached(&urls[0]).is_none())
    }

    pub fn retry_failed(&mut self) {
        self.recent.retain(|(_, image)| image.is_some());
    }

    pub fn get(&self, url: &str) -> Option<&DynamicImage> {
        let (selected, _) = self.selected.as_ref()?;
        if selected[0] == url {
            self.cached(url).and_then(Option::as_ref)
        } else {
            None
        }
    }

    fn cached(&self, url: &str) -> Option<&Option<DynamicImage>> {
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
        && [
            "epicgames.com",
            "unrealengine.com",
            "media-amazon.com",
            "ssl-images-amazon.com",
            "gog-statics.com",
            "gog.com",
            "itch.zone",
        ]
        .iter()
        .any(|domain| {
            host == *domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|part| part.ends_with('.'))
        })
        && !url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
}

fn cache_name(url: &str) -> String {
    format!("{:x}.img", Sha256::digest(url.as_bytes()))
}

fn load(urls: &[String], cache: Option<&Path>) -> Option<DynamicImage> {
    if urls.first().is_some_and(|url| url == DEMO) {
        return decode(include_bytes!("../assets/demo-cover.png"));
    }
    // A custom game's own image file, read in place.
    if let Some(path) = urls.first().and_then(|url| url.strip_prefix("file:")) {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_BYTES as u64).read_to_end(&mut bytes))
            .ok()?;
        return decode(&bytes);
    }
    let urls: Vec<_> = urls
        .iter()
        .filter(|url| permitted_url(url) || gog_product(url).is_some())
        .collect();
    if let Some(image) = cache.and_then(|directory| {
        urls.iter()
            .find_map(|url| read_cached(&directory.join(cache_name(url))))
    }) {
        return Some(image);
    }
    urls.into_iter().find_map(|url| {
        let bytes = match gog_product(url) {
            Some(id) => gog_cover(id),
            None => download(url),
        }?;
        let image = decode(&bytes)?;
        if let Some(directory) = cache {
            store_cached(&directory.join(cache_name(url)), &bytes);
        }
        Some(image)
    })
}

fn gog_product(key: &str) -> Option<&str> {
    let id = key.strip_prefix("gog:")?;
    (!id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(id)
}

fn gog_cover(id: &str) -> Option<Vec<u8>> {
    let response = download(&format!("https://api.gog.com/v2/games/{id}?locale=en-US"))?;
    let product: serde_json::Value = serde_json::from_slice(&response).ok()?;
    ["boxArtImage", "galaxyBackgroundImage", "backgroundImage"]
        .into_iter()
        .find_map(|kind| {
            let url = product["_links"][kind]["href"].as_str()?;
            permitted_url(url).then(|| download(url)).flatten()
        })
}

fn download(url: &str) -> Option<Vec<u8>> {
    let mut current = url.to_owned();
    for _ in 0..3 {
        let mut output = Command::new("curl")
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
            .args([
                "--write-out",
                "\n%{http_code} %{redirect_url}",
                "--",
                &current,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let marker = output.stdout.iter().rposition(|byte| *byte == b'\n')?;
        let (status, redirect) = std::str::from_utf8(&output.stdout[marker + 1..])
            .ok()?
            .split_once(' ')?;
        match status {
            "200" => {
                output.stdout.truncate(marker);
                return Some(output.stdout);
            }
            "301" | "302" | "303" | "307" | "308" if permitted_url(redirect) => {
                current = redirect.to_owned();
            }
            _ => return None,
        }
    }
    None
}

fn read_cached(path: &Path) -> Option<DynamicImage> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let image = decode(&bytes)?;
    let _ = file.set_times(FileTimes::new().set_modified(SystemTime::now()));
    Some(image)
}

fn store_cached(path: &Path, bytes: &[u8]) {
    let Some(directory) = path.parent() else {
        return;
    };
    if fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .is_err()
    {
        return;
    }
    if let Ok(mut pending) = tempfile::NamedTempFile::new_in(directory)
        && pending.write_all(bytes).is_ok()
        && pending.persist(path).is_ok()
    {
        prune(directory, CACHE_BYTES);
    }
}

fn prune(directory: &Path, limit: u64) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let key = name.to_str()?.strip_suffix(".img")?;
            if key.len() != 64
                || !key.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !entry.file_type().ok()?.is_file()
            {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect();
    let mut size: u64 = files.iter().map(|(_, len, _)| len).sum();
    if size <= limit {
        return;
    }
    files.sort_unstable_by_key(|(modified, _, _)| *modified);
    for (_, len, path) in files {
        if fs::remove_file(path).is_ok() {
            size = size.saturating_sub(len);
        }
        if size <= limit {
            break;
        }
    }
}

fn decode(bytes: &[u8]) -> Option<DynamicImage> {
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
    let image = reader.decode().ok()?;
    if image.width() > 1600 || image.height() > 1280 {
        Some(image.resize(1600, 1280, image::imageops::FilterType::Lanczos3))
    } else {
        Some(image)
    }
}
