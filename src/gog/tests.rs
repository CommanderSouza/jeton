use super::*;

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
    let manifest = folder.join("goggame-42.info");
    fs::write(
        &manifest,
        br#"{"gameId":"42","buildId":"123","playTasks":[{"path":"demo.exe"}]}"#,
    )
    .unwrap();
    assert!(install_info(&folder, "42").is_none());
    fs::write(folder.join("demo.exe"), b"fixture").unwrap();
    let game = to_game(owned, temp.path());
    assert!(game.status == Status::Installed);
    assert_eq!(game.version, "123");
    assert_eq!(
        game.artwork,
        ["gog:42", "https://images-1.gog-statics.com/icon.jpg"]
    );
}
