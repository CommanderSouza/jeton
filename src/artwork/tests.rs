use super::*;

#[test]
fn cached_cover_survives_restart_without_refetching() {
    let temp = tempfile::tempdir().unwrap();
    let url = "https://cdn2.unrealengine.com/jeton-cache-test.png";
    let file = temp.path().join(cache_name(url));
    let bytes = include_bytes!("../../assets/demo-cover.png");
    store_cached(&file, bytes);
    let cover = load(
        &[
            "https://cdn2.unrealengine.com/unused.png".into(),
            url.into(),
        ],
        Some(temp.path()),
    )
    .unwrap();
    assert_eq!((cover.width(), cover.height()), (960, 540));
    assert_eq!(fs::read(file).unwrap(), bytes);
    assert_ne!(
        cache_name(url),
        cache_name("https://cdn2.unrealengine.com/new.png")
    );
}

#[test]
fn pruning_only_removes_old_cover_files() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let older = dir.join(cache_name("older"));
    let recent = dir.join(cache_name("recent"));
    let unrelated = dir.join("other.img");
    for path in [&older, &recent, &unrelated] {
        fs::write(path, b"1234").unwrap();
    }
    File::open(&older)
        .unwrap()
        .set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
        .unwrap();
    prune(dir, 4);
    assert!(!older.exists());
    assert!(recent.exists());
    assert!(unrelated.exists());
}
