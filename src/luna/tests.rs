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
