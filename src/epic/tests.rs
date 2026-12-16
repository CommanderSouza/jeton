use super::*;

#[test]
fn epic_status_comes_from_store_ids_versions_and_existing_install_dirs() {
    let owned = parse(
        br#"[
            {"app_name":"fresh","app_title":"Fresh","asset_infos":{"Windows":{"build_version":"2"}}},
            {"app_name":"patch","app_title":"Patched","asset_infos":{"Windows":{"build_version":"3"}}},
            {"app_name":"lost","app_title":"Missing"},
            {"app_name":"../../other","app_title":"Invalid"}
        ]"#,
        "fixture",
    ).unwrap();
    let installed = vec![
        Installed {
            app_name: "fresh".into(),
            version: "2".into(),
            install_path: env::current_dir().unwrap(),
            install_size: 100,
        },
        Installed {
            app_name: "patch".into(),
            version: "2".into(),
            install_path: env::current_dir().unwrap(),
            install_size: 0,
        },
        Installed {
            app_name: "lost".into(),
            version: "2".into(),
            install_path: PathBuf::new(),
            install_size: 0,
        },
    ];
    let games = library(owned, installed);
    assert_eq!(games.len(), 3);
    assert!(games[0].status == Status::Installed);
    assert!(games[1].status == Status::Available);
    assert!(games[2].status == Status::Update);
}

#[test]
fn catalog_keeps_safe_cover_and_text_with_legacy_cache_compatibility() {
    let owned = parse(
        br#"[
            {"app_name":"old","app_title":"Old cache"},
            {"app_name":"new","app_title":"New entry","metadata":{
                "description":"<p>Play &amp; explore</p>",
                "developer":"Demo Studio",
                "releaseInfo":[{"appId":"new","dateAdded":"2025-09-18T00:00:00Z"}],
                "keyImages":[
                    {"type":"DieselGameBox","url":"https://epicgames.com.evil.test/art"},
                    {"type":"OfferImageWide","url":"https://cdn2.unrealengine.com/art.jpg"}
                ]
            }}
        ]"#,
        "fixture",
    )
    .unwrap();
    let games = library(owned, Vec::new());
    assert_eq!(games[0].description, "Play & explore");
    assert_eq!(games[0].release, "2025-09-18");
    assert_eq!(
        games[0].artwork.first().map(String::as_str),
        Some("https://cdn2.unrealengine.com/art.jpg")
    );
    assert!(games[1].artwork.is_empty());
}

#[test]
fn backend_errors_do_not_repeat_credentials_or_raw_responses() {
    let error = parse::<Vec<Owned>>(b"not-json: example-sensitive-response", "Legendary")
        .err()
        .unwrap();
    assert!(!error.to_string().contains("example-sensitive-response"));
}
