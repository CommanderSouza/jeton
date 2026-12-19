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
