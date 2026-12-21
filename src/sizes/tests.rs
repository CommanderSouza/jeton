use super::*;

/// A fake store helper: `sh` running `script`.
fn fake(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script, "fake-helper"]);
    command
}

fn request(id: &str) -> Request {
    Request {
        service: Service::Epic,
        id: id.into(),
        installed: false,
    }
}

/// Calls `update` until the size worker has finished.
fn settle(sizes: &mut Sizes, wanted: &Request, size: io::Result<Size>) {
    let mut size = Some(size);
    let deadline = Instant::now() + Duration::from_secs(10);
    while sizes.pending() && Instant::now() < deadline {
        let answer = size.take();
        sizes.update(Some(wanted.clone()), move |_| {
            answer.unwrap_or_else(|| Err(io::Error::other("asked twice")))
        });
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!sizes.pending());
}

#[test]
fn helper_json_reads_stdout_and_ignores_logs() {
    let value = helper_json(fake(
        r#"echo '[cli] INFO: Logging in...' >&2; echo '{"manifest":{"disk_size":5}}'"#,
    ))
    .unwrap();
    assert_eq!(value["manifest"]["disk_size"], 5);
    // A helper that prints a log line on standard output before its JSON.
    let value = helper_json(fake(r#"echo 'Found: Game'; echo '{"download_size":7}'"#)).unwrap();
    assert_eq!(value["download_size"], 7);
    assert!(helper_json(fake("echo '{\"a\":1}'; exit 1")).is_err());
    assert!(helper_json(fake("echo 'no json here'")).is_err());
}

#[test]
fn a_helper_that_hangs_is_stopped() {
    let started = Instant::now();
    let error = helper_json_within(fake("sleep 30"), Duration::from_millis(200)).unwrap_err();
    assert!(error.to_string().contains("in time"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn folder_size_adds_files_without_following_links() {
    let temp = tempfile::tempdir().unwrap();
    let game = temp.path().join("game");
    fs::create_dir_all(game.join("data/deep")).unwrap();
    fs::write(game.join("game.exe"), vec![0; 1000]).unwrap();
    fs::write(game.join("data/deep/pak"), vec![0; 24]).unwrap();
    fs::write(temp.path().join("outside"), vec![0; 5000]).unwrap();
    std::os::unix::fs::symlink(temp.path().join("outside"), game.join("link")).unwrap();
    std::os::unix::fs::symlink(temp.path(), game.join("loop")).unwrap();
    assert_eq!(folder_size(&game).unwrap(), 1024);
}

#[test]
fn sizes_are_fetched_after_a_pause_and_kept_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let mut sizes = Sizes::open(temp.path());
    let game = request("Sugar");
    assert_eq!(sizes.shown(&game), Shown::Loading);
    // Selecting a game starts nothing at once; browsing past it costs no helper.
    sizes.update(Some(game.clone()), |_| panic!("fetched without a pause"));
    assert!(sizes.pending() && sizes.worker.is_none());
    thread::sleep(DEBOUNCE + Duration::from_millis(50));
    let size = Size {
        install: Some(3 << 30),
        download: Some(1 << 30),
    };
    settle(&mut sizes, &game, Ok(size));
    assert_eq!(sizes.shown(&game), Shown::Known(size));

    // A new session reads the saved size and asks the store nothing.
    let mut again = Sizes::open(temp.path());
    assert_eq!(again.shown(&game), Shown::Known(size));
    again.update(Some(game.clone()), |_| {
        panic!("a fresh size was fetched again")
    });
    assert!(!again.pending());
}

#[test]
fn failures_show_unknown_until_f5_and_old_sizes_are_refreshed() {
    let temp = tempfile::tempdir().unwrap();
    let old = Size {
        install: Some(10),
        download: None,
    };
    fs::write(
        temp.path().join("sizes.json"),
        serde_json::to_vec(&serde_json::json!({
            "epic:store:Old": {"install": 10, "checked": 0},
        }))
        .unwrap(),
    )
    .unwrap();
    let mut sizes = Sizes::open(temp.path());
    let stale = request("Old");
    let missing = request("Gone");

    sizes.update(Some(missing.clone()), |_| unreachable!());
    thread::sleep(DEBOUNCE + Duration::from_millis(50));
    settle(&mut sizes, &missing, Err(io::Error::other("offline")));
    assert_eq!(sizes.shown(&missing), Shown::Unknown);
    // A store that answers with no size counts as a failure too.
    sizes.update(Some(stale.clone()), |_| unreachable!());
    thread::sleep(DEBOUNCE + Duration::from_millis(50));
    assert!(sizes.pending(), "a week-old size is asked for again");
    settle(&mut sizes, &stale, Ok(Size::default()));
    // The older size stays shown when the store cannot be reached.
    assert_eq!(sizes.shown(&stale), Shown::Known(old));

    sizes.retry_failed();
    assert_eq!(sizes.shown(&missing), Shown::Loading);
    assert!(sizes.pending());
}

#[test]
fn measured_folders_are_not_saved() {
    let temp = tempfile::tempdir().unwrap();
    let mut sizes = Sizes::open(temp.path());
    let installed = Request {
        service: Service::Gog,
        id: "1207658924".into(),
        installed: true,
    };
    sizes.update(Some(installed.clone()), |_| unreachable!());
    thread::sleep(DEBOUNCE + Duration::from_millis(50));
    let size = Size {
        install: Some(42),
        download: None,
    };
    settle(&mut sizes, &installed, Ok(size));
    assert_eq!(sizes.shown(&installed), Shown::Known(size));
    assert_eq!(Sizes::open(temp.path()).shown(&installed), Shown::Loading);
}
