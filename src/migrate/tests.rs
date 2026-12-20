use super::*;

fn gog_game(folder: &Path, id: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join(format!("goggame-{id}.info")), "{}").unwrap();
}

#[test]
fn old_gog_folders_move_to_named_folders_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    gog_game(
        &root.join("1495134320/The Witcher 3 Wild Hunt GOTY"),
        "1495134320",
    );
    gog_game(&root.join("7/Celeste"), "7");
    // A named folder already in use gets a number.
    fs::create_dir(root.join("Celeste")).unwrap();
    // New-style installs and ambiguous copies stay where they are.
    gog_game(&root.join("Hades"), "9");
    gog_game(&root.join("8/A"), "8");
    gog_game(&root.join("8/B"), "8");

    let moves = gog_moves(root);
    assert_eq!(
        moves,
        [
            Move {
                service: Service::Gog,
                id: "1495134320".into(),
                from: root.join("1495134320/The Witcher 3 Wild Hunt GOTY"),
                to: root.join("The Witcher 3 Wild Hunt GOTY"),
            },
            Move {
                service: Service::Gog,
                id: "7".into(),
                from: root.join("7/Celeste"),
                to: root.join("Celeste 2"),
            },
        ]
    );
    for planned in &moves {
        assert_eq!(blocker(planned, &[]), None);
        apply(planned, |_| Ok(())).unwrap();
    }
    assert!(
        root.join("The Witcher 3 Wild Hunt GOTY/goggame-1495134320.info")
            .is_file()
    );
    assert!(!root.join("1495134320").exists() && !root.join("7").exists());
    // A second run has nothing to do.
    assert!(gog_moves(root).is_empty());
}

#[test]
fn luna_folders_named_by_id_move_and_failed_records_roll_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("amzn1.adg.product.1")).unwrap();
    fs::create_dir(root.join("Named")).unwrap();
    let installs = [
        (
            "amzn1.adg.product.1".to_owned(),
            root.join("amzn1.adg.product.1"),
        ),
        ("amzn1.adg.product.2".to_owned(), root.join("Named")),
        (
            "amzn1.adg.product.3".to_owned(),
            root.join("amzn1.adg.product.3"),
        ),
    ];
    let titles = HashMap::from([("amzn1.adg.product.1".to_owned(), "Drift: Signal".to_owned())]);
    let moves = luna_moves(root, &installs, &titles);
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].to, root.join("Drift Signal"));

    let error = apply(&moves[0], |_| Err(io::Error::other("record failed"))).unwrap_err();
    assert_eq!(error.to_string(), "record failed");
    assert!(moves[0].from.is_dir() && !moves[0].to.exists());
    let mut recorded = None;
    apply(&moves[0], |to| {
        recorded = Some(to.to_owned());
        Ok(())
    })
    .unwrap();
    assert_eq!(recorded, Some(root.join("Drift Signal")));
    // Luna's folder is the game folder itself; nothing else is removed.
    assert!(root.is_dir());
}

#[test]
fn busy_or_unsafe_moves_are_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let from = root.join("42/Game");
    gog_game(&from, "42");
    let planned = Move {
        service: Service::Gog,
        id: "42".into(),
        from: from.clone(),
        to: root.join("Game"),
    };
    let mut item = crate::demo::downloads().remove(0);
    item.service = Service::Gog;
    item.id = "42".into();
    assert_eq!(
        blocker(&planned, &[item]).as_deref(),
        Some("it is in Downloads")
    );

    let mut sleeper = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(&from)
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        blocker(&planned, &[]).as_deref(),
        Some("a running program uses it")
    );
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    assert_eq!(blocker(&planned, &[]), None);

    fs::create_dir(root.join("Game")).unwrap();
    assert!(blocker(&planned, &[]).is_some_and(|reason| reason.ends_with("already exists")));
}
