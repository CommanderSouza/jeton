// SPDX-License-Identifier: GPL-3.0-or-later

use std::{ffi::OsStr, os::unix::fs::PermissionsExt};

use super::*;

fn scratch(name: &str) -> PathBuf {
    let path = PathBuf::from("/tmp/claude-1000/s/620626562794/scratchpad/jeton-test").join(name);
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn build(folder: &Path) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("proton"), "").unwrap();
}

#[test]
fn full_steam_line_splits_into_three_parts() {
    let options =
        Options::parse("PROTON_ENABLE_WAYLAND=1 DXVK_HUD=fps gamemoderun %command% -skipintro")
            .unwrap();
    assert_eq!(
        options.env,
        [
            ("PROTON_ENABLE_WAYLAND".into(), "1".into()),
            ("DXVK_HUD".into(), "fps".into())
        ]
    );
    assert_eq!(options.wrapper, ["gamemoderun"]);
    assert_eq!(options.args, ["-skipintro"]);
}

#[test]
fn text_without_command_is_all_arguments() {
    let options = Options::parse("-windowed FOO=bar").unwrap();
    assert!(options.env.is_empty() && options.wrapper.is_empty());
    assert_eq!(options.args, ["-windowed", "FOO=bar"]);
    assert_eq!(Options::parse("   ").unwrap(), Options::default());
}

#[test]
fn quotes_group_words_and_nothing_is_expanded() {
    let options =
        Options::parse(r#"A="x y" 'my wrapper' %command% "--name=Ana \"B\"" $HOME `id` a\ b"#)
            .unwrap();
    assert_eq!(options.env, [("A".into(), "x y".into())]);
    assert_eq!(options.wrapper, ["my wrapper"]);
    assert_eq!(options.args, ["--name=Ana \"B\"", "$HOME", "`id`", "a b"]);
    assert_eq!(Options::parse("''").unwrap().args, [""]);
}

#[test]
fn assignments_after_a_wrapper_are_wrapper_arguments() {
    let options = Options::parse("A=1 env B=2 %command%").unwrap();
    assert_eq!(options.env, [("A".into(), "1".into())]);
    assert_eq!(options.wrapper, ["env", "B=2"]);
    assert!(Options::parse("1A=x %command%").unwrap().env.is_empty());
}

#[test]
fn malformed_text_is_rejected() {
    assert!(Options::parse("'open").is_err());
    assert!(Options::parse("\"open").is_err());
    assert!(Options::parse("tail\\").is_err());
    assert!(Options::parse("%command% x %command%").is_err());
    assert!(Options::parse("a\0b").is_err());
}

#[test]
fn wrap_puts_the_wrapper_first_and_arguments_last() {
    let mut command = Command::new("umu-run");
    command
        .arg("/game.exe")
        .env("STORE", "gog")
        .current_dir("/games");
    let options = Options::parse("FOO=1 gamemoderun -x %command% -fast").unwrap();
    let wrapped = options.wrap(command);
    assert_eq!(wrapped.get_program(), "gamemoderun");
    let args: Vec<_> = wrapped.get_args().collect();
    assert_eq!(args, ["-x", "umu-run", "/game.exe", "-fast"]);
    let envs: Vec<_> = wrapped.get_envs().collect();
    assert!(envs.contains(&(OsStr::new("STORE"), Some(OsStr::new("gog")))));
    assert!(envs.contains(&(OsStr::new("FOO"), Some(OsStr::new("1")))));
    assert_eq!(wrapped.get_current_dir(), Some(Path::new("/games")));
}

#[test]
fn wrap_without_wrapper_keeps_the_program() {
    let wrapped = Options::parse("-a -b").unwrap().wrap(Command::new("/game"));
    assert_eq!(wrapped.get_program(), "/game");
    assert_eq!(wrapped.get_args().collect::<Vec<_>>(), ["-a", "-b"]);
}

#[test]
fn helper_gets_variables_and_one_wrapper_string() {
    let mut command = Command::new("gogdl");
    Options::parse("A=1 gamemoderun %command%")
        .unwrap()
        .helper(&mut command, Some("umu-run"))
        .unwrap();
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["--wrapper", "gamemoderun umu-run"]
    );
    assert_eq!(command.get_envs().count(), 1);
    assert!(
        Options::parse("-x")
            .unwrap()
            .helper(&mut command, Some("umu-run"))
            .is_err()
    );
    assert!(
        Options::parse("nice %command%")
            .unwrap()
            .helper(&mut command, None)
            .is_err()
    );
    assert_eq!(quote("a b'c"), r"'a b'\''c'");
}

#[test]
fn discovery_lists_umu_default_then_builds() {
    let steam = scratch("discover");
    build(&steam.join("compatibilitytools.d/GE-Proton11-19-x86_64"));
    build(&steam.join("compatibilitytools.d/Other-Tool"));
    fs::create_dir_all(steam.join("compatibilitytools.d/empty")).unwrap();
    build(&steam.join("steamapps/common/Proton 11.0"));
    build(&steam.join("steamapps/common/Hades"));
    let found = discover(&steam);
    let labels: Vec<_> = found.iter().map(|proton| proton.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "GE-Proton · umu latest",
            "GE-Proton11-19-x86_64",
            "Other-Tool",
            "Proton 11.0 · Steam"
        ]
    );
    assert_eq!(found[0].value, DEFAULT_PROTON);
    assert!(
        found[1]
            .value
            .ends_with("compatibilitytools.d/GE-Proton11-19-x86_64")
    );
    assert_eq!(discover(&steam.join("missing")).len(), 1);
    assert_eq!(label(&found[3].value), "Proton 11.0");
}

#[test]
fn settings_round_trip_and_inherit() {
    let folder = scratch("settings");
    let path = folder.join("state/settings.json");
    let mut settings = Settings::default();
    settings.set_default_proton("/p/GE-Proton9");
    settings.set_game(
        "gog",
        "1",
        Some("/p/Proton".into()),
        " FOO=1 %command% ".into(),
    );
    settings.set_game("epic", "2", None, "-x".into());
    settings.set_game("epic", "3", None, "  ".into());
    settings.set_store_filter(Some("GOG"));
    settings.save_to(&path).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let loaded = Settings::load_from(&path);
    assert_eq!(loaded.default_proton(), "/p/GE-Proton9");
    assert_eq!(loaded.proton_for("gog", "1"), "/p/Proton");
    assert_eq!(loaded.proton_for("epic", "2"), "/p/GE-Proton9");
    assert_eq!(loaded.options("gog", "1"), "FOO=1 %command%");
    assert_eq!(loaded.options("epic", "3"), "");
    assert_eq!(loaded.store_filter(), Some("GOG"));
    assert!(loaded.game_proton("epic", "3").is_none());
    assert!(
        Settings::load_from(&folder.join("none.json"))
            .game_proton("a", "b")
            .is_none()
    );
}
