// SPDX-License-Identifier: GPL-3.0-or-later

//! Moves installs from Jeton 0.8's id folders (`GOG/<product id>/<folder>`, `Luna/<product id>`)
//! to the `<Store>/<Game>` folders new installs use.

use std::{
    collections::HashMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use crate::{
    backends::{Backends, Service, install_base},
    downloads::{self, Downloads},
    gog::valid_product,
};

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq)]
pub struct Move {
    pub service: Service,
    pub id: String,
    pub from: PathBuf,
    pub to: PathBuf,
}

/// GOG games inside `<root>/<product id>/`, moved to `<root>/<gogdl's folder name>`.
pub fn gog_moves(root: &Path) -> Vec<Move> {
    let mut moves: Vec<Move> = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let container = entry.path();
        let id = entry.file_name().to_string_lossy().into_owned();
        if !valid_product(&id) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let games: Vec<PathBuf> = fs::read_dir(&container)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|folder| folder.join(format!("goggame-{id}.info")).is_file())
            .collect();
        // Two copies of a game are left for the user to sort out.
        let [from] = games.as_slice() else {
            continue;
        };
        let name = from
            .file_name()
            .map(|name| downloads::folder_name(&name.to_string_lossy(), &id))
            .unwrap_or_else(|| id.clone());
        let taken: Vec<PathBuf> = moves.iter().map(|done| done.to.clone()).collect();
        moves.push(Move {
            service: Service::Gog,
            to: downloads::unique_folder(root, &name, &taken),
            from: from.clone(),
            id,
        });
    }
    moves.sort_by(|a, b| a.id.cmp(&b.id));
    moves
}

/// Amazon games Nile installed into `<root>/<product id>`, moved to `<root>/<title>`.
pub fn luna_moves(
    root: &Path,
    installs: &[(String, PathBuf)],
    titles: &HashMap<String, String>,
) -> Vec<Move> {
    let mut moves: Vec<Move> = Vec::new();
    for (id, path) in installs {
        if path.parent() != Some(root)
            || path.file_name().is_none_or(|name| name != id.as_str())
            || !path.is_dir()
        {
            continue;
        }
        let name = downloads::folder_name(titles.get(id).map_or(id, |title| title), id);
        if name == *id {
            continue;
        }
        let taken: Vec<PathBuf> = moves.iter().map(|done| done.to.clone()).collect();
        moves.push(Move {
            service: Service::Luna,
            id: id.clone(),
            from: path.clone(),
            to: downloads::unique_folder(root, &name, &taken),
        });
    }
    moves
}

/// Why a folder cannot move now, if it cannot.
pub fn blocker(planned: &Move, queue: &[downloads::Item]) -> Option<String> {
    if queue
        .iter()
        .any(|item| item.is(planned.service, &planned.id) && item.pending())
    {
        return Some("it is in Downloads".into());
    }
    if planned.from.is_symlink() || !planned.from.is_dir() {
        return Some("its folder is missing or a link".into());
    }
    if planned.to.symlink_metadata().is_ok() {
        return Some(format!("{} already exists", planned.to.display()));
    }
    let parent = planned.to.parent()?;
    match (fs::metadata(&planned.from), fs::metadata(parent)) {
        (Ok(from), Ok(to)) if from.dev() == to.dev() => {}
        _ => return Some("the new folder is on another file system".into()),
    }
    if in_use(&planned.from) {
        return Some("a running program uses it".into());
    }
    None
}

/// Whether any of the user's processes works in or holds a file under `folder`.
pub fn in_use(folder: &Path) -> bool {
    let Ok(folder) = folder.canonicalize() else {
        return false;
    };
    let inside =
        |link: PathBuf| fs::read_link(link).is_ok_and(|target| target.starts_with(&folder));
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .any(|process| {
            let path = process.path();
            inside(path.join("cwd"))
                || fs::read_dir(path.join("fd"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|fd| inside(fd.path()))
        })
}

/// Moves one folder with a rename and updates the helper's record of it. A failed record
/// update moves the folder back, so a later run can try again.
pub fn apply(planned: &Move, record: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    fs::rename(&planned.from, &planned.to)?;
    if let Err(error) = record(&planned.to) {
        fs::rename(&planned.to, &planned.from)?;
        return Err(error);
    }
    // The empty per-product folder GOG installs used to sit in.
    if planned.service == Service::Gog
        && let Some(container) = planned.from.parent()
    {
        let _ = fs::remove_dir(container);
    }
    Ok(())
}

/// Every move Jeton would make now.
pub fn plan(backends: &Backends) -> io::Result<Vec<Move>> {
    let mut moves = gog_moves(&install_base(Service::Gog)?);
    let titles = backends
        .cached(Service::Luna)
        .map(|(games, _)| {
            games
                .into_iter()
                .filter_map(|game| Some((game.id?, game.title)))
                .collect()
        })
        .unwrap_or_default();
    moves.extend(luna_moves(
        &install_base(Service::Luna)?,
        &backends.luna().installs()?,
        &titles,
    ));
    Ok(moves)
}

/// Moves what can move now, returning a line per game.
pub fn run(
    backends: &Backends,
    downloads: &Downloads,
    dry_run: bool,
) -> io::Result<Vec<(bool, String)>> {
    let queue = downloads.list();
    let mut report = Vec::new();
    for planned in plan(backends)? {
        let what = format!(
            "{} {}: {} → {}",
            planned.service.label(),
            planned.id,
            planned.from.display(),
            planned.to.display()
        );
        let line = match blocker(&planned, &queue) {
            Some(reason) => (false, format!("Skipped {what} ({reason})")),
            None if dry_run => (true, format!("Would move {what}")),
            None => {
                let result = apply(&planned, |to| match planned.service {
                    Service::Luna => backends.luna().record_move(&planned.id, to),
                    // Jeton finds GOG installs by their folder; gogdl keeps no path.
                    _ => Ok(()),
                });
                match result {
                    Ok(()) => (true, format!("Moved {what}")),
                    Err(error) => (false, format!("Could not move {what}: {error}")),
                }
            }
        };
        report.push(line);
    }
    Ok(report)
}
