use super::*;

#[test]
fn accepts_only_the_gog_login_callback() {
    assert_eq!(
        authorization_code("https://embed.gog.com/on_login_success?origin=client&code=a-b_123"),
        Some("a-b_123")
    );
    assert_eq!(
        authorization_code("https://embed.gog.com/on_login_success?code=a-b_123&origin=client"),
        Some("a-b_123")
    );
    assert_eq!(
        authorization_code("https://other.test/on_login_success?origin=client&code=a-b_123"),
        None
    );
}

#[test]
fn catalog_cache_omits_serials_and_install_checks_play_tasks() {
    let owned: Owned = parse(
        br#"{"product_id":"42","title":"Demo","serials":"private",
        "icon":"//images-1.gog-statics.com/icon.jpg"}"#,
    )
    .unwrap();
    let cache = serde_json::to_string(&owned).unwrap();
    assert!(!cache.contains("serials"));
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("42");
    fs::create_dir(&folder).unwrap();
    write_install(&folder, "42", false);
    assert!(install_info(&folder, "42").is_none());
    fs::write(folder.join("bin/demo.exe"), b"fixture").unwrap();
    let install = find_install(temp.path(), &HashMap::new(), "42");
    let game = to_game(owned, install);
    assert!(game.status == Status::Installed);
    assert_eq!(game.version, "123");
    assert_eq!(
        game.artwork,
        ["gog:42", "https://images-1.gog-statics.com/icon.jpg"]
    );
}

fn write_install(folder: &Path, id: &str, executable: bool) {
    fs::create_dir_all(folder).unwrap();
    fs::write(
        folder.join(format!("goggame-{id}.info")),
        format!(r#"{{"gameId":"{id}","buildId":"123","playTasks":[{{"path":"bin\\demo.exe"}}]}}"#),
    )
    .unwrap();
    // The play task uses a Windows separator like real GOG metadata.
    fs::create_dir_all(folder.join("bin")).unwrap();
    if executable {
        fs::write(folder.join("bin/demo.exe"), b"fixture").unwrap();
    }
}

#[test]
fn download_folder_is_found_inside_the_product_folder() {
    let temp = tempfile::tempdir().unwrap();
    let game = temp.path().join("42/Demo Game");
    write_install(&game, "42", true);
    let install = find_install(temp.path(), &HashMap::new(), "42").unwrap();
    assert_eq!(install.folder, game);
    assert!(install.platform == Platform::Windows);
    assert_eq!(install.build.as_deref(), Some("123"));

    // Two candidate folders are ambiguous, so neither is treated as the install.
    write_install(&temp.path().join("42/Copy"), "42", true);
    assert!(find_install(temp.path(), &HashMap::new(), "42").is_none());
}

#[test]
fn incomplete_or_linked_downloads_are_not_installs() {
    let temp = tempfile::tempdir().unwrap();
    write_install(&temp.path().join("42/Demo Game"), "42", false);
    assert!(find_install(temp.path(), &HashMap::new(), "42").is_none());

    let elsewhere = temp.path().join("elsewhere");
    write_install(&elsewhere, "7", true);
    std::os::unix::fs::symlink(&elsewhere, temp.path().join("7")).unwrap();
    assert!(find_install(temp.path(), &HashMap::new(), "7").is_none());
}

#[test]
fn adopted_installs_keep_their_folder_platform_and_language() {
    let temp = tempfile::tempdir().unwrap();
    let windows = temp.path().join("Heroic/Demo");
    write_install(&windows, "42", true);
    let linux = temp.path().join("Heroic/Native");
    fs::create_dir_all(&linux).unwrap();
    let adopted: HashMap<_, _> = [
        (
            "42".to_owned(),
            Adopted {
                path: windows.clone(),
                platform: Platform::Windows,
                language: Some("pt-BR".into()),
            },
        ),
        (
            "7".to_owned(),
            Adopted {
                path: linux.clone(),
                platform: Platform::Linux,
                language: None,
            },
        ),
    ]
    .into();
    let root = temp.path().join("Jeton");
    let install = find_install(&root, &adopted, "42").unwrap();
    assert!(install.adopted);
    assert_eq!(install.folder, windows);
    assert_eq!(install.language.as_deref(), Some("pt-BR"));
    assert!(find_install(&root, &adopted, "7").is_none());
    fs::write(linux.join("start.sh"), b"#!/bin/sh\n").unwrap();
    let native = find_install(&root, &adopted, "7").unwrap();
    assert!(native.platform == Platform::Linux);
    assert_eq!(to_game(owned("7"), Some(native)).platform, "Native Linux");
}

fn owned(id: &str) -> Owned {
    Owned {
        product_id: id.into(),
        title: "Demo".into(),
        icon: None,
    }
}

#[test]
fn a_missing_adopted_folder_falls_back_to_jetons_own_install() {
    let temp = tempfile::tempdir().unwrap();
    let adopted: HashMap<_, _> = [(
        "42".to_owned(),
        Adopted {
            path: temp.path().join("Heroic/Gone"),
            platform: Platform::Windows,
            language: None,
        },
    )]
    .into();
    let root = temp.path().join("Jeton");
    assert!(find_install(&root, &adopted, "42").is_none());
    let game = root.join("42/Demo");
    write_install(&game, "42", true);
    let install = find_install(&root, &adopted, "42").unwrap();
    assert_eq!(install.folder, game);
    assert!(!install.adopted);
}

#[test]
fn size_adds_the_shared_files_and_english_from_a_fake_gogdl() {
    let temp = tempfile::tempdir().unwrap();
    let gog = Gog {
        root: temp.path().to_owned(),
    };
    let arguments = temp.path().join("arguments");
    // Shaped like `gogdl info`: per-language sizes of the base game, DLCs listed apart.
    let script = format!(
        r#"echo "$@" > '{}'
echo '[GENERIC DOWNLOAD_MANAGER] INFO: Getting builds' >&2
echo '{{"size":{{"*":{{"download_size":1000,"disk_size":3000}},"en-US":{{"download_size":200,"disk_size":400}},"de-DE":{{"download_size":250,"disk_size":500}}}},"dlcs":[{{"title":"Extra","id":"2","size":{{"*":{{"download_size":9,"disk_size":9}}}}}}],"buildId":"5","languages":["en-US","de-DE"],"folder_name":"Cinder Atlas","dependencies":[],"versionEtag":null,"versionName":"1.0","available_branches":[null],"builds":{{}}}}'"#,
        arguments.display()
    );
    let mut fake = Command::new("sh");
    fake.args(["-c", &script, "gogdl"]);
    let size = gog.size_with(fake, "1207658924").unwrap();
    assert_eq!(
        fs::read_to_string(&arguments).unwrap().trim(),
        "info 1207658924 --platform windows --skip-dlcs"
    );
    assert_eq!(size.install, Some(3400));
    assert_eq!(size.download, Some(1200));

    // A game with a single language has no `*` entry.
    let single = json!({"size": {"fr-FR": {"download_size": 70, "disk_size": 90}}});
    assert_eq!(
        info_size(&single),
        Some(crate::sizes::Size {
            install: Some(90),
            download: Some(70)
        })
    );
    assert_eq!(info_size(&json!({"size": {}})), None);
    assert_eq!(info_size(&json!({"error": true})), None);
    let mut failing = Command::new("sh");
    failing.args(["-c", "echo 'No builds found' >&2; exit 1"]);
    assert!(gog.size_with(failing, "1207658924").is_err());
}

#[test]
fn unlisted_products_without_installers_are_not_games() {
    assert_eq!(unlisted(b"[]"), Unlisted::NotAGame);
    let goodies = br#"{"title":"The Witcher Goodies Collection","downloads":[],"extras":[{}]}"#;
    assert_eq!(unlisted(goodies), Unlisted::NotAGame);
    let game = br#"{"title":"Daggerfall Unity - GOG Cut","downloads":[["English",{"windows":[{"name":"setup"}],"linux":[]}]]}"#;
    assert_eq!(
        unlisted(game),
        Unlisted::Game("Daggerfall Unity - GOG Cut".into())
    );
    assert_eq!(unlisted(b"<html>"), Unlisted::Unknown);
}
