// SPDX-License-Identifier: GPL-3.0-or-later

//! Takes over games that Heroic Games Launcher installed, without touching Heroic's files.
//!
//! Each store helper that Jeton bundles is the one Heroic uses, so an install moves over by
//! copying the helper's own install record and build manifest into Jeton's helper profile.
//! The game folder stays where it is, and Jeton links the game's Heroic Wine prefix so saves
//! and settings in it carry over.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};

use crate::{
    backends::{Backends, Service, confirm},
    epic::{Status, absolute_env, single_line, valid_id},
    gog::{self, Adopted, Platform},
};

/// Heroic's config folders for the native and Flatpak builds.
pub fn config_dirs() -> Vec<PathBuf> {
    let native = absolute_env("XDG_CONFIG_HOME")
        .or_else(|| absolute_env("HOME").map(|home| home.join(".config")))
        .map(|config| config.join("heroic"));
    let flatpak = absolute_env("HOME")
        .map(|home| home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic"));
    [native, flatpak]
        .into_iter()
        .flatten()
        .filter(|path| path.is_dir())
        .collect()
}

/// Where adopted records go in Jeton's own helper profiles.
pub struct Targets {
    pub legendary: PathBuf,
    pub nile: PathBuf,
    pub gog: PathBuf,
    pub prefixes: [PathBuf; Service::ALL.len()],
}

pub struct Found {
    pub service: Service,
    pub id: String,
    pub title: String,
    pub path: PathBuf,
    pub prefix: Option<Prefix>,
    record: Record,
}

pub struct Prefix {
    pub path: PathBuf,
    /// Heroic ran this prefix with plain Wine; Proton converts it on the first launch.
    pub wine: bool,
}

enum Record {
    Epic {
        entries: Vec<(String, Value)>,
        manifests: Vec<PathBuf>,
    },
    Nile {
        entry: Value,
        manifest: Option<PathBuf>,
    },
    Gog {
        adopted: Adopted,
        manifest: Option<PathBuf>,
    },
}

pub struct Skipped {
    pub service: Service,
    pub title: String,
    pub reason: &'static str,
}

#[derive(Default)]
pub struct Plan {
    pub ready: Vec<Found>,
    pub skipped: Vec<Skipped>,
}

/// A game as Jeton's library knows it: its title and whether Jeton already has it installed.
pub type Library = HashMap<(usize, String), (String, bool)>;

pub fn plan(configs: &[PathBuf], library: &Library) -> Plan {
    let mut plan = Plan::default();
    let mut found = Vec::new();
    for config in configs {
        epic(config, &mut found, &mut plan.skipped);
        nile(config, &mut found, &mut plan.skipped);
        gog(config, &mut found, &mut plan.skipped);
    }
    // A prefix that several Heroic games use is shared, so no single Jeton game takes it.
    let mut users: HashMap<PathBuf, HashSet<(usize, String)>> = HashMap::new();
    for game in &found {
        if let Some(prefix) = &game.prefix {
            users
                .entry(prefix.path.clone())
                .or_default()
                .insert((game.service as usize, game.id.clone()));
        }
    }
    let mut seen = HashSet::new();
    for mut game in found {
        if game
            .prefix
            .as_ref()
            .is_some_and(|prefix| users[&prefix.path].len() > 1)
        {
            game.prefix = None;
        }
        if !seen.insert((game.service as usize, game.id.clone())) {
            continue;
        }
        match library.get(&(game.service as usize, game.id.clone())) {
            None => plan.skipped.push(Skipped {
                service: game.service,
                title: game.title,
                reason: "not in Jeton's library; sign in to the same account and refresh",
            }),
            Some((title, true)) => plan.skipped.push(Skipped {
                service: game.service,
                title: title.clone(),
                reason: "already installed in Jeton",
            }),
            Some((title, false)) => {
                game.title.clone_from(title);
                plan.ready.push(game);
            }
        }
    }
    plan.ready
        .sort_by_cached_key(|game| game.title.to_lowercase());
    plan
}

fn epic(config: &Path, found: &mut Vec<Found>, skipped: &mut Vec<Skipped>) {
    let legendary = config.join("legendaryConfig/legendary");
    let Some(Value::Object(installed)) = read_json(&legendary.join("installed.json")) else {
        return;
    };
    let base_paths: HashMap<String, String> = installed
        .iter()
        .filter(|(_, entry)| entry["is_dlc"] != Value::Bool(true))
        .filter_map(|(id, entry)| Some((entry["install_path"].as_str()?.to_owned(), id.clone())))
        .collect();
    let mut dlcs: HashMap<String, Vec<(String, Value)>> = HashMap::new();
    for (id, entry) in &installed {
        if entry["is_dlc"] == Value::Bool(true)
            && valid_id(id)
            && let Some(base) = entry["install_path"]
                .as_str()
                .and_then(|path| base_paths.get(path))
        {
            dlcs.entry(base.clone())
                .or_default()
                .push((id.clone(), entry.clone()));
        }
    }
    for (id, entry) in installed {
        if entry["is_dlc"] == Value::Bool(true) || !valid_id(&id) {
            continue;
        }
        let title = single_line(entry["title"].as_str().unwrap_or(&id));
        let Some(path) = install_path(&entry["install_path"]) else {
            skipped.push(Skipped {
                service: Service::Epic,
                title,
                reason: "its game folder is missing",
            });
            continue;
        };
        if !matches!(entry["platform"].as_str(), Some("Windows" | "Win32")) {
            skipped.push(Skipped {
                service: Service::Epic,
                title,
                reason: "Jeton only runs Windows builds from Epic",
            });
            continue;
        }
        let mut entries = vec![(id.clone(), entry)];
        entries.extend(dlcs.remove(&id).unwrap_or_default());
        let manifests = entries
            .iter()
            .flat_map(|(id, entry)| legendary_manifests(&legendary, id, entry))
            .collect();
        found.push(Found {
            service: Service::Epic,
            prefix: prefix(config, &id),
            id,
            title,
            path,
            record: Record::Epic { entries, manifests },
        });
    }
}

/// Legendary names a saved manifest `<app>_<platform>_<version>`, or `<app>_<version>` in
/// older profiles, without the characters Windows forbids in file names.
fn legendary_manifests(legendary: &Path, id: &str, entry: &Value) -> Vec<PathBuf> {
    let version = entry["version"].as_str().unwrap_or_default();
    let platform = entry["platform"].as_str().unwrap_or("Windows");
    [
        format!("{id}_{platform}_{version}"),
        format!("{id}_{version}"),
    ]
    .into_iter()
    .map(|name| {
        let clean: String = name
            .chars()
            .filter(|character| !"<>:\"/\\|?*".contains(*character))
            .collect();
        legendary
            .join("manifests")
            .join(format!("{clean}.manifest"))
    })
    .filter(|path| path.is_file())
    .collect()
}

fn nile(config: &Path, found: &mut Vec<Found>, skipped: &mut Vec<Skipped>) {
    let nile = config.join("nile_config/nile");
    let Some(Value::Array(installed)) = read_json(&nile.join("installed.json")) else {
        return;
    };
    for entry in installed {
        let Some(id) = entry["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .map(str::to_owned)
        else {
            continue;
        };
        let Some(path) = install_path(&entry["path"]) else {
            skipped.push(Skipped {
                service: Service::Luna,
                title: id,
                reason: "its game folder is missing",
            });
            continue;
        };
        let manifest =
            Some(nile.join("manifests").join(format!("{id}.raw"))).filter(|path| path.is_file());
        found.push(Found {
            service: Service::Luna,
            prefix: prefix(config, &id),
            title: id.clone(),
            id,
            path,
            record: Record::Nile { entry, manifest },
        });
    }
}

fn gog(config: &Path, found: &mut Vec<Found>, skipped: &mut Vec<Skipped>) {
    let Some(installed) = read_json(&config.join("gog_store/installed.json")) else {
        return;
    };
    let Some(installed) = installed["installed"].as_array() else {
        return;
    };
    for entry in installed {
        let Some(id) = entry["appName"]
            .as_str()
            .filter(|id| gog::valid_product(id))
            .map(str::to_owned)
        else {
            continue;
        };
        if entry["is_dlc"] == Value::Bool(true) {
            continue;
        }
        let platform = match entry["platform"].as_str() {
            Some("windows") => Platform::Windows,
            Some("linux") => Platform::Linux,
            _ => {
                skipped.push(Skipped {
                    service: Service::Gog,
                    title: id,
                    reason: "Jeton runs only Windows and Linux builds from GOG",
                });
                continue;
            }
        };
        let Some(path) = install_path(&entry["install_path"]) else {
            skipped.push(Skipped {
                service: Service::Gog,
                title: id,
                reason: "its game folder is missing",
            });
            continue;
        };
        let language = entry["language"]
            .as_str()
            .filter(|language| {
                !language.is_empty()
                    && language.len() <= 16
                    && language
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
            .map(str::to_owned);
        let manifest = Some(config.join("gogdlConfig/heroic_gogdl/manifests").join(&id))
            .filter(|path| path.is_file());
        found.push(Found {
            service: Service::Gog,
            prefix: (platform == Platform::Windows)
                .then(|| prefix(config, &id))
                .flatten(),
            title: id.clone(),
            id,
            path: path.clone(),
            record: Record::Gog {
                adopted: Adopted {
                    path,
                    platform,
                    language,
                },
                manifest,
            },
        });
    }
}

fn install_path(value: &Value) -> Option<PathBuf> {
    let path = PathBuf::from(value.as_str()?);
    (path.is_absolute() && !path.is_symlink() && path.is_dir()).then_some(path)
}

/// The game's own Wine prefix from Heroic's per-game settings, if it set one.
fn prefix(config: &Path, id: &str) -> Option<Prefix> {
    let settings = read_json(&config.join("GamesConfig").join(format!("{id}.json")))?;
    let game = &settings[id];
    let text = game["winePrefix"].as_str()?;
    let path = match text.strip_prefix("~/") {
        Some(rest) => absolute_env("HOME")?.join(rest),
        None => PathBuf::from(text),
    };
    // Heroic's shared prefix holds several games, so Jeton keeps per-game prefixes instead.
    if !path.is_absolute()
        || !path.is_dir()
        || path.file_name().is_some_and(|name| name == "shared")
    {
        return None;
    }
    let wine = game["wineVersion"]["type"]
        .as_str()
        .is_some_and(|kind| kind != "proton");
    Some(Prefix { path, wine })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Copies one game's records into Jeton's helper profiles and links its prefix.
/// Returns whether the Heroic prefix was linked.
pub fn adopt(game: &Found, targets: &Targets) -> io::Result<bool> {
    match &game.record {
        Record::Epic { entries, manifests } => {
            let path = targets.legendary.join("installed.json");
            let mut installed = match read_json(&path) {
                Some(Value::Object(installed)) => installed,
                _ => Map::new(),
            };
            for (id, entry) in entries {
                installed.entry(id.clone()).or_insert_with(|| entry.clone());
            }
            copy_files(manifests, &targets.legendary.join("manifests"))?;
            write_json(&path, &Value::Object(installed))?;
        }
        Record::Nile { entry, manifest } => {
            let path = targets.nile.join("installed.json");
            let mut installed = match read_json(&path) {
                Some(Value::Array(installed)) => installed,
                _ => Vec::new(),
            };
            if !installed
                .iter()
                .any(|known| known["id"].as_str() == Some(&game.id))
            {
                installed.push(entry.clone());
            }
            copy_files(manifest.iter(), &targets.nile.join("manifests"))?;
            write_json(&path, &Value::Array(installed))?;
        }
        Record::Gog { adopted, manifest } => {
            copy_files(manifest.iter(), &targets.gog.join("heroic_gogdl/manifests"))?;
            gog::add_adopted(&targets.gog, &game.id, adopted.clone())?;
        }
    }
    let Some(prefix) = &game.prefix else {
        return Ok(false);
    };
    let link = targets.prefixes[game.service as usize].join(&game.id);
    if link.symlink_metadata().is_ok() {
        return Ok(false);
    }
    create_private_dir(&targets.prefixes[game.service as usize])?;
    std::os::unix::fs::symlink(&prefix.path, link)?;
    Ok(true)
}

fn copy_files<'a>(files: impl IntoIterator<Item = &'a PathBuf>, target: &Path) -> io::Result<()> {
    for file in files {
        let Some(name) = file.file_name() else {
            continue;
        };
        create_private_dir(target)?;
        let destination = target.join(name);
        if !destination.exists() {
            fs::copy(file, destination)?;
        }
    }
    Ok(())
}

fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Invalid profile path"))?;
    create_private_dir(directory)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut pending, value)?;
    pending.flush()?;
    pending.persist(path)?;
    Ok(())
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// The terminal step started from Settings: shows the plan, asks, then adopts.
pub fn run(backends: &Backends) -> io::Result<()> {
    let configs = config_dirs();
    if configs.is_empty() {
        println!("No Heroic Games Launcher settings were found.");
        return Ok(());
    }
    let mut library = Library::new();
    for service in Service::ALL {
        if let Ok((games, _)) = backends.cached(service) {
            for game in games {
                if let Some(id) = game.id {
                    library.insert(
                        (service as usize, id),
                        (game.title, game.status != Status::Available),
                    );
                }
            }
        }
    }
    let plan = plan(&configs, &library);
    if !plan.skipped.is_empty() {
        println!("Jeton will leave these Heroic games alone:");
        for game in &plan.skipped {
            println!(
                "  {:<7} {} ({})",
                game.service.label(),
                game.title,
                game.reason
            );
        }
        println!();
    }
    if plan.ready.is_empty() {
        println!("No Heroic installs are ready to move to Jeton.");
        return Ok(());
    }
    println!("Jeton can take over these Heroic installs:");
    for game in &plan.ready {
        println!("  {:<7} {}", game.service.label(), game.title);
        println!("          Game folder: {}", game.path.display());
        match &game.prefix {
            Some(prefix) if prefix.wine => println!(
                "          Wine prefix: {} (Wine prefix; Proton updates it on the first launch)",
                prefix.path.display()
            ),
            Some(prefix) => println!("          Wine prefix: {}", prefix.path.display()),
            None => println!("          Wine prefix: a new one from Jeton"),
        }
    }
    println!(
        "\nJeton copies each install record and build manifest into its own store profiles and\n\
         links each game's Heroic Wine prefix. Game folders and Heroic's settings stay as they are.\n\
         After this, uninstalling a game in Jeton deletes its game folder."
    );
    if !confirm(&format!("Take over {} games?", plan.ready.len()))? {
        return Ok(());
    }
    let targets = backends.adoption_targets();
    let mut moved = 0;
    for game in &plan.ready {
        match adopt(game, &targets) {
            Ok(_) => moved += 1,
            Err(error) => println!("  {}: {error}", game.title),
        }
    }
    println!("Jeton now manages {moved} of {} games.", plan.ready.len());
    Ok(())
}

#[cfg(test)]
mod tests;
