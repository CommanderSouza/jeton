// SPDX-License-Identifier: GPL-3.0-or-later

use std::os::unix::fs::PermissionsExt;

use super::*;

fn scratch(name: &str) -> PathBuf {
    let path =
        PathBuf::from("/tmp/claude-1000/s/620626562794/scratchpad/jeton-test/custom").join(name);
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn write(path: &Path, bytes: &[u8], mode: u32) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn entry(title: &str, executable: &Path) -> Entry {
    Entry {
        id: String::new(),
        title: title.into(),
        executable: executable.into(),
        arguments: String::new(),
        folder: None,
        image: None,
    }
}

#[test]
fn runner_follows_the_file() {
    let folder = scratch("runner");
    let exe = folder.join("Wow.EXE");
    write(&exe, b"MZ\x90\x00", 0o644);
    let bat = folder.join("setup.bat");
    write(&bat, b"@echo off", 0o644);
    let bare = folder.join("game");
    write(&bare, b"MZ\x90\x00", 0o644);
    let elf = folder.join("native");
    write(&elf, b"\x7fELF\x02\x01", 0o755);
    let script = folder.join("start.sh");
    write(&script, b"#!/bin/sh\n", 0o755);
    let unexecutable = folder.join("plain.sh");
    write(&unexecutable, b"#!/bin/sh\n", 0o644);
    let text = folder.join("readme.txt");
    write(&text, b"hello", 0o755);

    assert_eq!(runner(&exe), Ok(Runner::Proton));
    assert_eq!(runner(&bat), Ok(Runner::Proton));
    assert_eq!(runner(&bare), Ok(Runner::Proton));
    assert_eq!(runner(&elf), Ok(Runner::Native));
    assert_eq!(runner(&script), Ok(Runner::Native));
    assert!(runner(&unexecutable).unwrap_err().contains("chmod +x"));
    assert!(runner(&text).unwrap_err().contains("not a Windows program"));
    assert!(
        runner(&folder.join("gone.exe"))
            .unwrap_err()
            .contains("was not found")
    );
    assert!(runner(&folder).unwrap_err().contains("not a file"));
    assert_eq!(entry("W", &exe).game().platform, "Windows");
    assert_eq!(entry("S", &script).game().platform, "Native Linux");
}

#[test]
fn form_validates_and_expands_home() {
    let home = scratch("home");
    fs::create_dir_all(home.join("Games/Chromie")).unwrap();
    write(&home.join("Games/Chromie/Wow.exe"), b"MZ", 0o644);
    write(&home.join("cover.png"), b"png", 0o644);
    let mut draft = Draft {
        title: "  Chromie   Craft ".into(),
        executable: "~/Games/Chromie/Wow.exe".into(),
        arguments: "-console \"two words\"".into(),
        ..Draft::default()
    };
    let checked = draft.validate(Some(&home)).unwrap();
    assert_eq!(checked.title, "Chromie Craft");
    assert_eq!(checked.executable, home.join("Games/Chromie/Wow.exe"));
    assert_eq!(checked.folder, None);

    draft.folder = "~/Games".into();
    draft.image = "~/cover.png".into();
    let checked = draft.validate(Some(&home)).unwrap();
    assert_eq!(checked.folder, Some(home.join("Games")));
    assert_eq!(checked.image, Some(home.join("cover.png")));

    let error = |change: fn(&mut Draft)| {
        let mut draft = draft.clone();
        change(&mut draft);
        draft.validate(Some(&home)).unwrap_err()
    };
    assert!(error(|draft| draft.title = " ".into()).starts_with("Title"));
    assert!(error(|draft| draft.executable.clear()).starts_with("Executable"));
    assert!(error(|draft| draft.executable = "Wow.exe".into()).contains("full path"));
    assert!(error(|draft| draft.executable = "~/missing.exe".into()).contains("not found"));
    assert!(error(|draft| draft.arguments = "'open".into()).starts_with("Arguments"));
    assert!(error(|draft| draft.folder = "~/cover.png".into()).starts_with("Folder"));
    assert!(error(|draft| draft.image = "~/none.png".into()).starts_with("Image"));
    assert_eq!(
        Draft::from_entry(&checked).validate(Some(&home)),
        Ok(checked)
    );
}

#[test]
fn list_round_trips_and_is_written_atomically() {
    let folder = scratch("store");
    let file = folder.join("state/custom.json");
    let prefixes = folder.join("state/custom/prefixes");
    let mut library = Library::open(file.clone(), prefixes.clone()).unwrap();
    assert!(library.games().is_empty());
    let mut game = entry("ChromieCraft", Path::new("/opt/wow/Wow.exe"));
    game.arguments = "-windowed".into();
    game.image = Some("/opt/wow/cover.png".into());
    let id = library.add(game.clone());
    assert_eq!(id, "chromiecraft");
    library.save().unwrap();
    // Only the finished file is left: the temporary one was renamed over it.
    let names: Vec<_> = fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["custom.json"]);

    let mut again = Library::open(file.clone(), prefixes.clone()).unwrap();
    game.id = id.clone();
    assert_eq!(again.get(&id), Some(&game));
    let shown = &again.games()[0];
    assert_eq!(shown.store, Service::Custom as usize);
    assert_eq!(shown.artwork, ["file:/opt/wow/cover.png"]);
    assert_eq!(again.prefix(&id), Some(prefixes.join("chromiecraft")));

    // Editing keeps the id, so the prefix and launch settings stay the game's own.
    let mut renamed = entry("Chromie Craft 3.3.5", Path::new("/opt/wow/Wow.exe"));
    assert!(again.update(&id, renamed.clone()));
    assert!(!again.update("missing", renamed.clone()));
    again.save().unwrap();
    renamed.id = id.clone();
    let reread = Library::open(file.clone(), prefixes).unwrap();
    assert_eq!(reread.get(&id), Some(&renamed));

    assert!(again.remove(&id).is_some());
    again.save().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap().trim(), "[]");
}

#[test]
fn ids_are_stable_and_never_share_a_prefix() {
    let folder = scratch("ids");
    let prefixes = folder.join("prefixes");
    let mut library = Library::open(folder.join("custom.json"), prefixes.clone()).unwrap();
    let exe = Path::new("/opt/game.exe");
    assert_eq!(
        library.add(entry("Half-Life: Source!", exe)),
        "half-life-source"
    );
    assert_eq!(
        library.add(entry("Half Life Source", exe)),
        "half-life-source-2"
    );
    assert_eq!(library.add(entry("ゲーム", exe)), "game");
    // A removed game's prefix is left on disk; a new game with that name gets its own.
    fs::create_dir_all(prefixes.join("celeste")).unwrap();
    assert_eq!(library.add(entry("Celeste", exe)), "celeste-2");
    let long = library.add(entry(&"a".repeat(80), exe));
    assert_eq!(long.len(), 48);
    assert!(
        library
            .games()
            .iter()
            .all(|game| valid_id(game.id.as_deref().unwrap()))
    );
}

#[test]
fn invalid_files_and_entries_do_not_crash() {
    let folder = scratch("invalid");
    let file = folder.join("custom.json");
    let prefixes = folder.join("prefixes");
    fs::write(&file, b"{ not json").unwrap();
    let error = Library::open(file.clone(), prefixes.clone()).err().unwrap();
    assert!(error.to_string().contains("not a valid custom games list"));
    fs::write(&file, br#"{"id":"x"}"#).unwrap();
    assert!(Library::open(file.clone(), prefixes.clone()).is_err());

    fs::write(
        &file,
        br#"[
            {"id": "good", "title": "Good", "executable": "/opt/good.exe"},
            {"id": "good", "title": "Twin", "executable": "/opt/twin.exe"},
            {"id": "../escape", "title": "Bad id", "executable": "/opt/bad.exe"},
            {"id": "relative", "title": "Relative", "executable": "bad.exe"},
            {"title": "No id"},
            42
        ]"#,
    )
    .unwrap();
    let mut library = Library::open(file.clone(), prefixes.clone()).unwrap();
    assert_eq!(library.games().len(), 1);
    // Unreadable entries keep their ids out of use and are written back untouched.
    assert_eq!(
        library.add(entry("Relative", Path::new("/opt/r.exe"))),
        "relative-2"
    );
    library.save().unwrap();
    let values: Vec<Value> = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(values.len(), 7);
    assert!(values.contains(&Value::from(42)));
}

#[test]
fn native_game_starts_through_the_launch_path() {
    let folder = scratch("launch");
    let game = folder.join("My Game");
    fs::create_dir_all(&game).unwrap();
    let script = game.join("start.sh");
    write(
        &script,
        b"#!/bin/sh\nprintf '%s|%s|%s\\n' \"$PWD\" \"$*\" \"$MARK\" > \"$PWD/marker\"\n",
        0o755,
    );
    let mut custom = entry("Script", &script);
    custom.id = "script".into();
    custom.arguments = "--level \"two words\"".into();
    let options = crate::launch::Options::parse("MARK=on %command% --fast").unwrap();
    let command = options.wrap(custom.command(&folder.join("prefix")).unwrap());
    let log = crate::backends::GameLog {
        path: folder.join("custom-script.log"),
    };
    fs::write(&log.path, b"").unwrap();
    crate::backends::play_logged(command, &log).unwrap();
    assert_eq!(
        fs::read_to_string(game.join("marker")).unwrap(),
        format!("{}|--level two words --fast|on\n", game.display())
    );
    assert!(!folder.join("prefix").exists());

    custom.folder = Some(folder.join("missing"));
    let error = custom.command(&folder.join("prefix")).unwrap_err();
    assert!(error.to_string().contains("working folder"));
}
