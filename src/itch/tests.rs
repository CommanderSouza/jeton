use super::*;

#[test]
fn owned_keys_keep_downloadable_games_only() {
    let keys: Value = serde_json::from_str(
        r#"[
        {"game":{"id":1,"title":"Night  Train","classification":"game","shortText":"<b>Ride</b> on",
            "coverUrl":"https://img.itch.zone/cover.png","platforms":{"linux":"all"}}},
        {"game":{"id":2,"title":"Win Only","platforms":{"windows":"amd64"},
            "coverUrl":"https://evil.test/x.png","stillCoverUrl":"https://img.itch.zone/still.png"}},
        {"game":{"id":3,"title":"Brushes","classification":"assets","platforms":{"windows":"all"}}},
        {"game":{"id":4,"title":"Web Toy","classification":"game","platforms":{}}},
        {"game":{"id":5,"title":"Mac Only","platforms":{"osx":"all"}}},
        {"game":{"id":-1,"title":"Broken","platforms":{"linux":"all"}}}
        ]"#,
    )
    .unwrap();
    let owned: Vec<_> = keys
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|key| owned_game(&key["game"]))
        .collect();
    assert_eq!(owned.len(), 2);
    assert_eq!(owned[0].title, "Night Train");
    assert_eq!(owned[0].description, "Ride on");
    assert!(owned[0].linux);
    assert_eq!(
        owned[1].cover.as_deref(),
        Some("https://img.itch.zone/still.png")
    );
    assert!(!owned[1].linux);
}

#[test]
fn uploads_prefer_full_linux_builds() {
    let uploads: Value = serde_json::from_str(
        r#"{"uploads":[
        {"id":1,"type":"soundtrack","platforms":{"linux":"all"}},
        {"id":2,"type":"default","storage":"external","platforms":{"linux":"all"}},
        {"id":3,"type":"default","demo":true,"platforms":{"linux":"all"}},
        {"id":4,"type":"default","platforms":{"windows":"all"}},
        {"id":5,"type":"default","storage":"build","platforms":{"linux":"amd64"}}
        ]}"#,
    )
    .unwrap();
    assert_eq!(pick_upload(&uploads).unwrap()["id"], 5);
    let windows: Value = serde_json::from_str(
        r#"{"uploads":[{"id":4,"type":"default","platforms":{"windows":"all"}}]}"#,
    )
    .unwrap();
    assert_eq!(pick_upload(&windows).unwrap()["id"], 4);
    let demo: Value = serde_json::from_str(
        r#"{"uploads":[{"id":3,"type":"default","demo":true,"platforms":{"linux":"all"}}]}"#,
    )
    .unwrap();
    assert_eq!(pick_upload(&demo).unwrap()["id"], 3);
    assert!(pick_upload(&json!({"uploads":[]})).is_none());
}

#[test]
fn updates_use_the_most_confident_choice() {
    let result = json!({"updates":[
        {"caveId":"a","game":{"id":7},"choices":[
            {"upload":{"id":1},"confidence":0.4},
            {"upload":{"id":2},"build":{"id":9},"confidence":0.9}]},
        {"caveId":"b","game":{"id":8},"choices":[]}
    ]});
    assert_eq!(best_choice(&result).unwrap()["upload"]["id"], 2);
    assert_eq!(updated_games(&result), HashSet::from([7]));
    assert!(best_choice(&json!({"updates":[]})).is_none());
}

#[test]
fn launch_targets_stay_inside_the_game_folder() {
    let temp = tempfile::tempdir().unwrap();
    let game = temp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("run.sh"), b"#!/bin/sh\n").unwrap();
    fs::write(temp.path().join("outside"), b"").unwrap();
    let target = |path: &Path, platform: &str| {
        json!({
            "host": {"runtime": {"platform": platform}},
            "strategy": {"strategy": "native", "fullTargetPath": path},
            "action": {"args": ["--fullscreen"]}
        })
    };
    let targets = json!({"targets": [
        target(&temp.path().join("outside"), "linux"),
        target(&game.join("run.sh"), "windows"),
        target(&game.join("run.sh"), "linux"),
    ]});
    let (path, args) = native_target(&targets, &game).unwrap();
    assert_eq!(path, game.join("run.sh"));
    assert_eq!(args, ["--fullscreen"]);
    assert!(native_target(&json!({"targets": []}), &game).is_none());
}

#[test]
fn windows_executable_skips_helpers_and_prefers_the_top_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("bin/deep")).unwrap();
    fs::write(root.join("UnityCrashHandler64.exe"), vec![0; 900]).unwrap();
    fs::write(root.join("unins000.exe"), vec![0; 800]).unwrap();
    fs::write(root.join("Game.exe"), vec![0; 100]).unwrap();
    fs::write(root.join("Small.exe"), vec![0; 10]).unwrap();
    fs::write(root.join("bin/Huge.exe"), vec![0; 5000]).unwrap();
    assert_eq!(windows_executable(root).unwrap(), root.join("Game.exe"));
    fs::remove_file(root.join("Game.exe")).unwrap();
    fs::remove_file(root.join("Small.exe")).unwrap();
    assert_eq!(windows_executable(root).unwrap(), root.join("bin/Huge.exe"));
}

#[test]
fn library_marks_installs_and_updates() {
    let temp = tempfile::tempdir().unwrap();
    let owned = vec![
        Owned {
            game_id: 1,
            title: "Installed".into(),
            description: String::new(),
            cover: None,
            linux: false,
        },
        Owned {
            game_id: 2,
            title: "Fresh".into(),
            description: String::new(),
            cover: None,
            linux: true,
        },
    ];
    let caves = HashMap::from([(
        1,
        Cave {
            id: "cave".into(),
            folder: temp.path().to_owned(),
            size: 42,
            linux: true,
        },
    )]);
    let games = library(owned, &caves, &HashSet::from([1]));
    assert!(games[0].status == Status::Update);
    assert_eq!(games[0].platform, "Native Linux");
    assert_eq!(games[0].size, Some(42));
    assert!(games[1].status == Status::Available);
    assert_eq!(games[1].id.as_deref(), Some("2"));
    assert_eq!(games[1].store, 3);
}

#[test]
fn rpc_answers_server_requests_and_reports_errors_without_stacks() {
    let temp = tempfile::tempdir().unwrap();
    let replies = temp.path().join("replies");
    let extra = temp.path().join("extra");
    let script = format!(
        r#"read request
echo '{{"jsonrpc":"2.0","method":"Progress","params":{{"progress":0.5}}}}'
read extra
echo "$extra" > '{extra}'
echo '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
echo '{{"jsonrpc":"2.0","id":99,"method":"PickUpload","params":{{}}}}'
read reply
echo "$reply" > '{replies}'
echo '{{"jsonrpc":"2.0","id":1,"result":{{"ok":true}}}}'
read request
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"error":{{"code":-32603,"message":"Could not find profile 12\ngoroutine stack"}}}}'
read request"#,
        extra = extra.display(),
        replies = replies.display()
    );
    let mut butler = Butler::spawn(Command::new("sh").args(["-c", &script])).unwrap();
    let mut progress = Vec::new();
    let result = butler
        .call_with("Install.Perform", json!({}), |method, params| {
            progress.push((method.to_owned(), params["progress"].as_f64()));
            Some(("Network.SetBandwidthThrottle", throttle(Some(1024 * 1024))))
        })
        .unwrap();
    assert_eq!(result, json!({"ok": true}));
    assert_eq!(progress, [("Progress".to_owned(), Some(0.5))]);
    let reply: Value = serde_json::from_str(&fs::read_to_string(&replies).unwrap()).unwrap();
    assert_eq!(reply["id"], 99);
    let extra: Value = serde_json::from_str(&fs::read_to_string(&extra).unwrap()).unwrap();
    assert_eq!(extra["method"], "Network.SetBandwidthThrottle");
    assert_eq!(extra["params"], json!({ "enabled": true, "rate": 8192 }));
    assert_eq!(reply["error"]["code"], -32601);
    let error = butler
        .call("Fetch.ProfileOwnedKeys", json!({}))
        .unwrap_err();
    assert_eq!(error.to_string(), "itch.io: Could not find profile 12");
}

#[test]
fn butler_progress_is_printed_like_the_other_helpers() {
    let params = json!({ "progress": 0.25, "eta": 3725.0, "bps": 2097152.0 });
    let line = progress_line(&params, Some(4000)).unwrap();
    assert_eq!(
        line,
        "= Progress: 25.00 1000/4000, ETA: 01:02:05\n + Download\t- 2.00 MiB/s"
    );
    let mut progress = crate::downloads::Progress::default();
    for line in line.lines() {
        progress.read(line);
    }
    assert_eq!((progress.done, progress.total), (Some(1000), Some(4000)));
    assert_eq!(progress.speed, Some(2097152));
    assert_eq!(progress.eta(), Some(3725));
    assert_eq!(
        progress_line(&json!({ "progress": 0.5 }), None).unwrap(),
        "= Progress: 50.00%, ETA: 00:00:00"
    );
}

#[test]
fn size_is_the_listed_size_of_the_upload_jeton_installs() {
    let temp = tempfile::tempdir().unwrap();
    let request = temp.path().join("request");
    let script = format!(
        r#"read request
echo "$request" > '{}'
echo '{{"jsonrpc":"2.0","id":1,"result":{{"uploads":[
{{"id":1,"type":"soundtrack","size":99999,"platforms":{{"linux":"all"}}}},
{{"id":4,"type":"default","size":1000,"platforms":{{"windows":"all"}}}},
{{"id":5,"type":"default","storage":"build","size":524288000,"platforms":{{"linux":"amd64"}}}}
]}}}}' | tr -d '\n'
echo
read request
echo '{{"jsonrpc":"2.0","id":2,"result":{{"uploads":[{{"id":7,"type":"default","platforms":{{"windows":"all"}}}}]}}}}'
read request"#,
        request.display()
    );
    let mut butler = Butler::spawn(Command::new("sh").args(["-c", &script])).unwrap();
    let size = upload_size(&mut butler, 12).unwrap();
    assert_eq!(size.download, Some(524288000));
    assert_eq!(size.install, None);
    let sent: Value = serde_json::from_str(&fs::read_to_string(&request).unwrap()).unwrap();
    assert_eq!(sent["method"], "Fetch.GameUploads");
    assert_eq!(sent["params"], json!({ "gameId": 12, "compatible": false }));
    // An upload with no listed size leaves the size unknown.
    assert!(upload_size(&mut butler, 12).is_err());
}
