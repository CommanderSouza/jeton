use super::*;

#[test]
fn luna_metadata_and_updates_are_keyed_by_product_id() {
    let folder = tempfile::tempdir().unwrap();
    let owned = parse(
        br#"[{"id":"entitlement","product":{"id":"product","title":"Test game",
        "productDetail":{"details":{"shortDescription":"A &amp; B","developer":"Demo",
        "backgroundUrl2":"https://m.media-amazon.com/images/game.jpg"}}}}]"#,
    )
    .unwrap();
    let installed = vec![Installed {
        id: "product".into(),
        path: folder.path().into(),
        version: "1".into(),
        size: 40,
    }];
    let games = library(owned, installed, &HashSet::from(["product".into()]));
    assert!(games[0].status == Status::Update);
    assert_eq!(games[0].store, 1);
    assert_eq!(games[0].id.as_deref(), Some("product"));
    assert_eq!(games[0].description, "A & B");
    assert_eq!(games[0].artwork.len(), 1);
}

#[test]
fn size_comes_from_nile_install_info_with_a_fake_helper() {
    let temp = tempfile::tempdir().unwrap();
    let luna = Luna {
        root: temp.path().to_owned(),
    };
    let arguments = temp.path().join("arguments");
    let script = format!(
        r#"echo "$@" > '{}'
echo 'INFO [CLI]:	 Found: Juniper Run' >&2
echo '{{"download_size": 3865470566}}'"#,
        arguments.display()
    );
    let mut fake = Command::new("sh");
    fake.args(["-c", &script, "nile"]);
    let size = luna.size_with(fake, "amzn1.adg.product.0000-demo").unwrap();
    assert_eq!(
        fs::read_to_string(&arguments).unwrap().trim(),
        "install amzn1.adg.product.0000-demo --info --json"
    );
    assert_eq!(size.install, Some(3865470566));
    assert_eq!(size.download, Some(3865470566));
    // Nile prints nothing when the game is missing from its library.
    let mut fake = Command::new("sh");
    fake.args(["-c", "echo 'ERROR [CLI]: Could not find it' >&2"]);
    assert!(luna.size_with(fake, "amzn1.adg.product.0000-demo").is_err());
}
