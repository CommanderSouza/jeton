use super::*;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Fixture {
    _temp: tempfile::TempDir,
    heroic: PathBuf,
    games: PathBuf,
    targets: Targets,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let heroic = temp.path().join("config/heroic");
    let games = temp.path().join("Games/Heroic");
    let jeton = temp.path().join("state/jeton");
    for folder in ["Fortnite", "Kingdom", "Native", "Mac", "Amazon"] {
        fs::create_dir_all(games.join(folder)).unwrap();
    }
    let path = |folder: &str| games.join(folder).display().to_string();
    write(
        &heroic.join("legendaryConfig/legendary/installed.json"),
        &format!(
            r#"{{
            "Fortnite": {{"app_name":"Fortnite","title":"Fortnite","install_path":"{0}",
                "platform":"Windows","version":"++Fortnite+Release-1.0","is_dlc":false,
                "executable":"Game.exe"}},
            "FortniteDLC": {{"app_name":"FortniteDLC","title":"Pack","install_path":"{0}",
                "platform":"Windows","version":"1","is_dlc":true}},
            "MacOnly": {{"app_name":"MacOnly","title":"Mac Only","install_path":"{1}",
                "platform":"Mac","version":"1","is_dlc":false}},
            "Gone": {{"app_name":"Gone","title":"Gone","install_path":"/nowhere/at/all",
                "platform":"Windows","version":"1","is_dlc":false}}
            }}"#,
            path("Fortnite"),
            path("Mac")
        ),
    );
    write(
        &heroic.join(
            "legendaryConfig/legendary/manifests/Fortnite_Windows_++Fortnite+Release-1.0.manifest",
        ),
        "manifest",
    );
    write(
        &heroic.join("legendaryConfig/legendary/manifests/FortniteDLC_Windows_1.manifest"),
        "dlc manifest",
    );
    write(
        &heroic.join("nile_config/nile/installed.json"),
        &format!(
            r#"[{{"id":"0127edd7-4a35-4991-ab79-ff7601a699da","version":"v1","path":"{}","size":5}}]"#,
            path("Amazon")
        ),
    );
    write(
        &heroic.join("nile_config/nile/manifests/0127edd7-4a35-4991-ab79-ff7601a699da.raw"),
        "nile manifest",
    );
    write(
        &heroic.join("gog_store/installed.json"),
        &format!(
            r#"{{"installed":[
            {{"appName":"1207658924","platform":"windows","install_path":"{}","language":"pt-BR","is_dlc":false}},
            {{"appName":"1207658930","platform":"linux","install_path":"{}","is_dlc":false}},
            {{"appName":"1207658931","platform":"osx","install_path":"{}","is_dlc":false}},
            {{"appName":"1207658932","platform":"windows","install_path":"{}","is_dlc":true}}
            ]}}"#,
            path("Kingdom"),
            path("Native"),
            path("Mac"),
            path("Kingdom")
        ),
    );
    write(
        &heroic.join("gogdlConfig/heroic_gogdl/manifests/1207658924"),
        "gog manifest",
    );
    let prefix = games.join("Prefixes/default/Fortnite");
    fs::create_dir_all(&prefix).unwrap();
    write(
        &heroic.join("GamesConfig/Fortnite.json"),
        &format!(
            r#"{{"Fortnite":{{"winePrefix":"{}","wineVersion":{{"type":"proton"}}}}}}"#,
            prefix.display()
        ),
    );
    let shared = games.join("Prefixes/shared");
    fs::create_dir_all(&shared).unwrap();
    write(
        &heroic.join("GamesConfig/1207658924.json"),
        &format!(
            r#"{{"1207658924":{{"winePrefix":"{}","wineVersion":{{"type":"wine"}}}}}}"#,
            shared.display()
        ),
    );
    let targets = Targets {
        legendary: jeton.join("epic/legendary"),
        nile: jeton.join("luna/nile"),
        gog: jeton.join("gog"),
        prefixes: [
            jeton.join("epic/prefixes"),
            jeton.join("luna/prefixes"),
            jeton.join("gog/prefixes"),
            jeton.join("itch/prefixes"),
        ],
    };
    Fixture {
        _temp: temp,
        heroic,
        games,
        targets,
    }
}

fn library(entries: &[(Service, &str, &str, bool)]) -> Library {
    entries
        .iter()
        .map(|(service, id, title, installed)| {
            (
                (*service as usize, (*id).to_owned()),
                ((*title).to_owned(), *installed),
            )
        })
        .collect()
}

#[test]
fn plan_takes_only_games_jeton_owns_and_can_run() {
    let fixture = fixture();
    let library = library(&[
        (Service::Epic, "Fortnite", "Fortnite", false),
        (
            Service::Luna,
            "0127edd7-4a35-4991-ab79-ff7601a699da",
            "Jedi Academy",
            false,
        ),
        (Service::Gog, "1207658924", "Kingdom", true),
        (Service::Gog, "1207658930", "Native Game", false),
    ]);
    let plan = plan(std::slice::from_ref(&fixture.heroic), &library);
    let ready: Vec<_> = plan
        .ready
        .iter()
        .map(|game| (game.service, game.title.as_str()))
        .collect();
    assert_eq!(
        ready,
        [
            (Service::Epic, "Fortnite"),
            (Service::Luna, "Jedi Academy"),
            (Service::Gog, "Native Game"),
        ]
    );
    let reasons: Vec<_> = plan
        .skipped
        .iter()
        .map(|game| (game.title.as_str(), game.reason))
        .collect();
    assert!(reasons.contains(&("Mac Only", "Jeton only runs Windows builds from Epic")));
    assert!(reasons.contains(&("Gone", "its game folder is missing")));
    assert!(reasons.contains(&("Kingdom", "already installed in Jeton")));
    assert!(reasons.contains(&(
        "1207658931",
        "Jeton runs only Windows and Linux builds from GOG"
    )));
    // DLC rides along with its base game instead of being listed on its own.
    assert!(!reasons.iter().any(|(title, _)| title.contains("Pack")));
    assert!(!reasons.iter().any(|(title, _)| *title == "1207658932"));

    let epic = &plan.ready[0];
    assert!(epic.prefix.as_ref().is_some_and(|prefix| !prefix.wine));
}

#[test]
fn games_missing_from_the_jeton_library_are_skipped() {
    let fixture = fixture();
    let plan = plan(std::slice::from_ref(&fixture.heroic), &Library::new());
    assert!(plan.ready.is_empty());
    assert!(
        plan.skipped
            .iter()
            .any(|game| game.title == "Fortnite"
                && game.reason.starts_with("not in Jeton's library"))
    );
}

#[test]
fn adoption_copies_records_and_links_prefixes_without_touching_heroic() {
    let fixture = fixture();
    let heroic_before = fs::read(
        fixture
            .heroic
            .join("legendaryConfig/legendary/installed.json"),
    )
    .unwrap();
    write(
        &fixture.targets.legendary.join("installed.json"),
        r#"{"Existing":{"app_name":"Existing","install_path":"/games/existing"}}"#,
    );
    let library = library(&[
        (Service::Epic, "Fortnite", "Fortnite", false),
        (
            Service::Luna,
            "0127edd7-4a35-4991-ab79-ff7601a699da",
            "Jedi Academy",
            false,
        ),
        (Service::Gog, "1207658924", "Kingdom", false),
    ]);
    let plan = plan(std::slice::from_ref(&fixture.heroic), &library);
    assert_eq!(plan.ready.len(), 3);
    let linked: Vec<_> = plan
        .ready
        .iter()
        .map(|game| adopt(game, &fixture.targets).unwrap())
        .collect();
    assert_eq!(linked, [true, false, false]);

    let installed: Value = serde_json::from_slice(
        &fs::read(fixture.targets.legendary.join("installed.json")).unwrap(),
    )
    .unwrap();
    assert!(installed["Existing"].is_object());
    assert_eq!(installed["Fortnite"]["executable"], "Game.exe");
    assert_eq!(installed["FortniteDLC"]["is_dlc"], true);
    for manifest in [
        "Fortnite_Windows_++Fortnite+Release-1.0.manifest",
        "FortniteDLC_Windows_1.manifest",
    ] {
        assert!(
            fixture
                .targets
                .legendary
                .join("manifests")
                .join(manifest)
                .is_file()
        );
    }
    let link = fixture.targets.prefixes[0].join("Fortnite");
    assert_eq!(
        fs::read_link(&link).unwrap(),
        fixture.games.join("Prefixes/default/Fortnite")
    );

    let nile: Value =
        serde_json::from_slice(&fs::read(fixture.targets.nile.join("installed.json")).unwrap())
            .unwrap();
    assert_eq!(
        nile[0]["path"],
        fixture.games.join("Amazon").display().to_string()
    );
    assert!(
        fixture
            .targets
            .nile
            .join("manifests/0127edd7-4a35-4991-ab79-ff7601a699da.raw")
            .is_file()
    );

    // The shared prefix is never linked, and the GOG record keeps folder and language.
    assert!(
        fixture.targets.prefixes[2]
            .join("1207658924")
            .symlink_metadata()
            .is_err()
    );
    let adopted: Value =
        serde_json::from_slice(&fs::read(fixture.targets.gog.join("adopted.json")).unwrap())
            .unwrap();
    assert_eq!(adopted["1207658924"]["language"], "pt-BR");
    assert_eq!(adopted["1207658924"]["platform"], "windows");
    assert!(
        fixture
            .targets
            .gog
            .join("heroic_gogdl/manifests/1207658924")
            .is_file()
    );

    // A second run changes nothing and Heroic's own files stay as they were.
    assert!(!adopt(&plan.ready[0], &fixture.targets).unwrap());
    assert_eq!(
        fs::read(
            fixture
                .heroic
                .join("legendaryConfig/legendary/installed.json")
        )
        .unwrap(),
        heroic_before
    );
}

#[test]
fn a_prefix_used_by_two_games_is_not_linked() {
    let fixture = fixture();
    let prefix = fixture.games.join("Prefixes/default/Fortnite");
    write(
        &fixture
            .heroic
            .join("GamesConfig/0127edd7-4a35-4991-ab79-ff7601a699da.json"),
        &format!(
            r#"{{"0127edd7-4a35-4991-ab79-ff7601a699da":{{"winePrefix":"{}"}}}}"#,
            prefix.display()
        ),
    );
    let library = library(&[
        (Service::Epic, "Fortnite", "Fortnite", false),
        (
            Service::Luna,
            "0127edd7-4a35-4991-ab79-ff7601a699da",
            "Jedi Academy",
            false,
        ),
    ]);
    let plan = plan(std::slice::from_ref(&fixture.heroic), &library);
    assert_eq!(plan.ready.len(), 2);
    assert!(plan.ready.iter().all(|game| game.prefix.is_none()));
}
