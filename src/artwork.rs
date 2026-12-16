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
const MAX_BYTES: usize = 5 * 1024 * 1024;
const CACHE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Default)]
pub struct Artwork {
    selected: Option<(String, Instant)>,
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
            self.recent.truncate(8);
        }
        if let Some((url, selected_at)) = &self.selected
            && self.worker.is_none()
            && self.cached(url).is_none()
            && (url == DEMO || selected_at.elapsed() >= DEBOUNCE)
        {
            let requested = url.clone();
            let cache = self.cache.clone();
            self.worker = Some((
                url.clone(),
                thread::spawn(move || load(&requested, cache.as_deref())),
            ));
        }
    }

    pub fn pending(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|(url, _)| self.cached(url).is_none())
    }

    pub fn get(&self, url: &str) -> Option<&DynamicImage> {
        let (selected, _) = self.selected.as_ref()?;
        if selected == url {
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

fn cache_name(url: &str) -> String {
    format!("{:x}.img", Sha256::digest(url.as_bytes()))
}

fn load(url: &str, cache: Option<&Path>) -> Option<DynamicImage> {
    if url == DEMO {
        return decode(include_bytes!("../assets/demo-cover.png"));
    }
    if !permitted_url(url) {
        return None;
    }
    let file = cache.map(|directory| directory.join(cache_name(url)));
    if let Some(image) = file.as_deref().and_then(read_cached) {
        return Some(image);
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
    if !output.status.success() {
        return None;
    }
    let image = decode(&output.stdout)?;
    if let Some(file) = file {
        store_cached(&file, &output.stdout);
    }
    Some(image)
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
