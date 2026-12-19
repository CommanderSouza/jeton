// SPDX-License-Identifier: GPL-3.0-or-later

//! Looks up a game's umu ID so umu-launcher can apply its Proton fixes.

use std::{collections::HashMap, fs, io, os::unix::fs::DirBuilderExt, process::Stdio};

use serde::Deserialize;

use crate::{backends::curl, epic::state_root};

const API: &str = "https://umu.openwinecomponents.org/umu_api.php";

#[derive(Deserialize)]
struct Entry {
    umu_id: Option<String>,
}

/// Returns the cached or freshly looked-up umu ID, or `None` when umu has no entry.
pub fn game_id(store: &str, id: &str) -> Option<String> {
    let path = state_root().ok()?.join("umu.json");
    let key = format!("{store}:{id}");
    let mut cache: HashMap<String, Option<String>> = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if let Some(known) = cache.get(&key) {
        return known.clone().filter(|value| valid(value));
    }
    // Keep failures uncached so a later launch can retry once the network is back.
    let found = lookup(store, id).ok()?;
    cache.insert(key, found.clone());
    let _ = save(&cache);
    found
}

fn lookup(store: &str, id: &str) -> io::Result<Option<String>> {
    let output = curl()
        .args(["--max-time", "4", "--get", "--data-urlencode"])
        .arg(format!("codename={}", id.to_lowercase()))
        .arg("--data-urlencode")
        .arg(format!("store={store}"))
        .arg(API)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("umu database request failed"));
    }
    parse(&output.stdout)
}

fn parse(bytes: &[u8]) -> io::Result<Option<String>> {
    let entries: Vec<Entry> = serde_json::from_slice(bytes)
        .map_err(|_| io::Error::other("Invalid umu database response"))?;
    Ok(entries
        .into_iter()
        .find_map(|entry| entry.umu_id)
        .filter(|value| valid(value)))
}

fn save(cache: &HashMap<String, Option<String>>) -> io::Result<()> {
    let root = state_root()?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    let mut pending = tempfile::NamedTempFile::new_in(&root)?;
    serde_json::to_writer(&mut pending, cache)?;
    pending.persist(root.join("umu.json"))?;
    Ok(())
}

fn valid(value: &str) -> bool {
    value.len() <= 64
        && value.strip_prefix("umu-").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_plain_umu_ids() {
        assert_eq!(
            parse(br#"[{"title":"Demo","umu_id":"umu-1245620","acronym":null}]"#).unwrap(),
            Some("umu-1245620".into())
        );
        assert_eq!(parse(b"[]").unwrap(), None);
        assert_eq!(parse(br#"[{"umu_id":"umu-1; rm -rf"}]"#).unwrap(), None);
        assert_eq!(parse(br#"[{"umu_id":"1245620"}]"#).unwrap(), None);
        assert!(parse(b"<html>").is_err());
    }
}
