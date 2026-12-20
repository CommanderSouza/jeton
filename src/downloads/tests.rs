use super::*;

const MIB_U: u64 = 1024 * 1024;

fn read_all(lines: &[&str]) -> Progress {
    let mut progress = Progress::default();
    for line in lines {
        progress.read(line);
    }
    progress
}

#[test]
fn legendary_progress_uses_chunks_for_percent_and_mib_for_sizes() {
    let progress = read_all(&[
        "[cli] INFO: Install size: 2048.00 MiB",
        "[cli] INFO: Download size: 1024.00 MiB (Compression savings: 50.0%)",
        "[DLManager] INFO: = Progress: 25.50% (51/200), Running for 00:00:30, ETA: 00:01:28",
        "[DLManager] INFO:  - Downloaded: 256.00 MiB, Written: 300.00 MiB",
        "[DLManager] INFO:  - Cache usage: 10.00 MiB, active tasks: 4",
        "[DLManager] INFO:  + Download\t- 8.50 MiB/s (raw) / 12.00 MiB/s (decompressed)",
        "[DLManager] INFO:  + Disk\t- 12.00 MiB/s (write) / 0.00 MiB/s (read)",
    ]);
    assert_eq!(progress.percent, Some(25.5));
    assert_eq!(progress.total, Some(1024 * MIB_U));
    assert_eq!(progress.done, Some(256 * MIB_U));
    assert_eq!(progress.speed, Some((8.5 * MIB) as u64));
    assert_eq!(progress.eta(), Some(88));
}

#[test]
fn gogdl_and_nile_progress_carry_bytes() {
    let gog = read_all(&[
        "[PROGRESS] INFO: = Progress: 41.83 1048576/2506752, Running for: 00:00:12, ETA: 00:00:16",
        "[PROGRESS] INFO: = Downloaded: 0.50 MiB, Written: 1.00 MiB",
        "[PROGRESS] INFO:  + Download\t- 2.00 MiB/s (raw) / 4.00 MiB/s (decompressed)",
    ]);
    assert_eq!(gog.percent, Some(41.83));
    assert_eq!((gog.done, gog.total), (Some(1048576), Some(2506752)));
    assert_eq!(gog.speed, Some(2 * MIB_U));
    assert_eq!(gog.eta(), Some(16));

    let nile = read_all(&[
        "[PROGRESS] INFO: = Progress: 10.00 100/1000, Running for: 00:00:01, ETA: 00:00:00",
        "[PROGRESS] INFO:  + Download\t- 0.00 MiB/s",
    ]);
    assert_eq!((nile.done, nile.total), (Some(100), Some(1000)));
    // No estimate from the helper and no speed: no time left is shown.
    assert_eq!(nile.speed, Some(0));
    assert_eq!(nile.eta(), None);
}

#[test]
fn unrelated_lines_change_nothing_and_installing_is_noticed() {
    let mut progress = Progress::default();
    assert!(!progress.read("[cli] INFO: Compression savings: 12.3%"));
    assert!(!progress.read("[V2] INFO: Initialized V2 Download Manager"));
    assert!(progress.read("= Installing"));
    assert!(progress.installing);
}

#[test]
fn time_left_falls_back_to_speed_and_size() {
    let progress = Progress {
        done: Some(10 * MIB_U),
        total: Some(70 * MIB_U),
        speed: Some(2 * MIB_U),
        ..Progress::default()
    };
    assert_eq!(progress.eta(), Some(30));
    assert_eq!(progress.fraction(), Some(1.0 / 7.0));
}

#[test]
fn sizes_and_times_read_naturally() {
    assert_eq!(size_text(512 * MIB_U), "512 MiB");
    assert_eq!(size_text(512 * 1024), "512 KiB");
    assert_eq!(size_text(9 * 1024 * MIB_U + 820 * MIB_U), "9.8 GiB");
    assert_eq!(time_text(45), "45 s");
    assert_eq!(time_text(61), "2 min");
    assert_eq!(time_text(7500), "2 h 05 min");
}

fn item(key: u64, id: &str, state: State) -> Item {
    Item {
        key,
        service: Service::Gog,
        id: id.into(),
        title: id.into(),
        update: false,
        folder: None,
        state,
        progress: Progress::default(),
        request: None,
        started: false,
        external: false,
    }
}

#[test]
fn queue_accepts_a_game_once_and_replaces_its_finished_entry() {
    let mut queue = vec![item(5, "1", State::Done), item(6, "2", State::Paused)];
    assert!(enqueue(&mut queue, item(0, "2", State::Queued)).is_err());
    enqueue(&mut queue, item(0, "1", State::Queued)).unwrap();
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[1].id, "1");
    assert_eq!(queue[1].key, 7);
}

#[test]
fn worker_takes_the_first_waiting_item_and_recovers_stale_ones() {
    let mut stale = item(1, "1", State::Downloading);
    stale.request = Some(Request::Pause);
    let mut queue = vec![
        stale,
        item(2, "2", State::Installing),
        item(3, "3", State::Paused),
        item(4, "4", State::Queued),
    ];
    let next_item = next(&mut queue).unwrap();
    assert_eq!(next_item.key, 2);
    assert_eq!(queue[0].state, State::Paused);
    assert_eq!(queue[1].state, State::Downloading);
    assert!(queue[1].started);
    assert_eq!(queue[2].state, State::Paused);
    assert!(next(&mut [item(1, "1", State::Paused)]).is_none());
}

#[test]
fn pause_resume_cancel_and_move() {
    let mut queue = vec![
        item(1, "1", State::Downloading),
        item(2, "2", State::Queued),
        item(3, "3", State::Queued),
    ];
    // A running download is paused by the worker; a waiting one at once.
    pause(&mut queue, 1, true);
    assert_eq!(queue[0].request, Some(Request::Pause));
    assert_eq!(queue[0].state, State::Downloading);
    pause(&mut queue, 2, true);
    assert_eq!(queue[1].state, State::Paused);
    assert!(resume(&mut queue, 2));
    assert_eq!(queue[1].state, State::Queued);
    assert!(!resume(&mut queue, 3));

    assert!(shift(&mut queue, 3, -1));
    assert_eq!(queue[1].key, 3);
    assert!(!shift(&mut queue, 1, -1));
    assert!(!shift(&mut queue, 2, 1));

    assert_eq!(cancel(&mut queue, 1, true), None);
    assert_eq!(queue[0].request, Some(Request::Cancel));
    let cancelled = cancel(&mut queue, 2, true).unwrap();
    assert_eq!(cancelled.key, 2);
    assert_eq!(queue.len(), 2);
    // Without a worker, a download left running is simply removed.
    assert!(cancel(&mut queue, 1, false).is_some());
    let mut done = vec![item(9, "9", State::Done)];
    assert_eq!(cancel(&mut done, 9, false), None);
    assert!(done.is_empty());
}

#[test]
fn finished_helpers_settle_the_item() {
    let mut queue = vec![item(1, "1", State::Downloading)];
    queue[0].progress.total = Some(10);
    assert_eq!(finish(&mut queue, 1, Ok(())), None);
    assert_eq!(queue[0].state, State::Done);
    assert_eq!(queue[0].progress.done, Some(10));

    let mut queue = vec![item(1, "1", State::Downloading)];
    finish(&mut queue, 1, Err("No space".into()));
    assert_eq!(queue[0].state, State::Failed("No space".into()));

    let mut queue = vec![item(1, "1", State::Downloading)];
    queue[0].request = Some(Request::Pause);
    finish(&mut queue, 1, Err("Stopped.".into()));
    assert_eq!(queue[0].state, State::Paused);
    assert_eq!(queue[0].request, None);

    let mut queue = vec![item(1, "1", State::Downloading)];
    queue[0].request = Some(Request::Cancel);
    assert!(finish(&mut queue, 1, Err("Stopped.".into())).is_some());
    assert!(queue.is_empty());

    // A helper that finished before it saw the pause still counts as done.
    let mut queue = vec![item(1, "1", State::Downloading)];
    queue[0].request = Some(Request::Pause);
    finish(&mut queue, 1, Ok(()));
    assert_eq!(queue[0].state, State::Done);
}

#[test]
fn progress_reports_move_a_full_download_to_installing() {
    let mut queue = vec![
        item(1, "1", State::Downloading),
        item(2, "2", State::Queued),
    ];
    let progress = Progress {
        percent: Some(100.0),
        ..Progress::default()
    };
    report(&mut queue, 1, progress);
    report(&mut queue, 2, progress);
    assert_eq!(queue[0].state, State::Installing);
    assert_eq!(queue[1].state, State::Queued);
    assert_eq!(queue[1].progress, Progress::default());
}

#[test]
fn only_started_unfinished_downloads_block_playing() {
    let mut paused = item(1, "1", State::Paused);
    assert!(!paused.touches_files());
    paused.started = true;
    assert!(paused.touches_files());
    assert!(item(2, "2", State::Installing).touches_files());
    assert!(!item(3, "3", State::Queued).touches_files());
    assert!(!item(4, "4", State::Done).touches_files());
}

#[test]
fn folders_are_named_after_the_game_and_never_shared() {
    assert_eq!(
        folder_name("The Witcher 3: Wild Hunt - Game of the Year Edition", "1"),
        "The Witcher 3 Wild Hunt - Game of the Year Edition"
    );
    assert_eq!(folder_name(" ../a/b? ", "7"), "a b");
    assert_eq!(folder_name("...", "7"), "7");

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    assert_eq!(unique_folder(base, "Celeste", &[]), base.join("Celeste"));
    fs::create_dir(base.join("Celeste")).unwrap();
    assert_eq!(unique_folder(base, "Celeste", &[]), base.join("Celeste 2"));
    assert_eq!(
        unique_folder(base, "Celeste", &[base.join("Celeste 2")]),
        base.join("Celeste 3")
    );
}

#[test]
fn partial_folders_are_removed_only_inside_the_store_folder() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("GOG");
    let game = base.join("Game");
    fs::create_dir_all(game.join("bin")).unwrap();
    let outside = temp.path().join("Other");
    fs::create_dir(&outside).unwrap();
    remove_partial(&base, &outside).unwrap();
    remove_partial(&base, &game.join("bin")).unwrap();
    assert!(outside.is_dir() && game.join("bin").is_dir());
    std::os::unix::fs::symlink(&outside, base.join("Link")).unwrap();
    remove_partial(&base, &base.join("Link")).unwrap();
    assert!(outside.is_dir());
    remove_partial(&base, &game).unwrap();
    assert!(!game.exists());
}

#[test]
fn queue_file_round_trips_and_old_transfers_are_shown_until_they_end() {
    let temp = tempfile::tempdir().unwrap();
    let downloads = Downloads::at(temp.path().join("downloads")).unwrap();
    assert!(!downloads.worker_running());
    downloads
        .edit(|queue| enqueue(queue, item(1, "42", State::Queued)))
        .unwrap()
        .unwrap();
    assert_eq!(downloads.list().len(), 1);
    downloads.pause(1).unwrap();
    assert_eq!(downloads.list()[0].state, State::Paused);
    downloads.shift(1, 1).unwrap();
    downloads.clear().unwrap();
    assert_eq!(downloads.list().len(), 1);

    let latest = downloads.root.join("latest.json");
    let legacy = |state: &str, pid: u32| {
        format!(
            r#"{{"generation":"1","service":"Gog","id":"7","title":"Old","update":false,"percent":12,"state":{state},"pid":{pid},"created":0}}"#
        )
    };
    fs::write(&latest, legacy(r#""Running""#, std::process::id())).unwrap();
    let list = downloads.list();
    assert_eq!(list.len(), 2);
    assert!(list[0].external && list[0].active());
    assert_eq!(list[0].progress.percent, Some(12.0));
    fs::write(&latest, legacy(r#"{"Failed":"x"}"#, std::process::id())).unwrap();
    assert_eq!(downloads.list().len(), 1);
    assert!(!latest.exists());
}

#[test]
fn a_stop_request_interrupts_the_helper() {
    let mut command = Command::new("sh");
    command.args([
        "-c",
        "echo '= Progress: 50.00 5/10, ETA: 00:00:01'; exec sleep 30",
    ]);
    let mut lines = Vec::new();
    let started = Instant::now();
    let result = crate::backends::observed(
        command,
        |line| lines.push(line.to_owned()),
        || {
            if started.elapsed() > Duration::from_millis(300) {
                Control::Stop
            } else {
                Control::Run
            }
        },
    )
    .unwrap();
    assert_eq!(result.as_deref(), Some("Stopped."));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(lines, ["= Progress: 50.00 5/10, ETA: 00:00:01"]);
}

#[test]
fn a_held_helper_is_frozen_and_released() {
    // The helper counts while it runs; frozen, it misses the window it was given.
    let mut command = Command::new("sh");
    command.args([
        "-c",
        "for i in 1 2 3 4 5 6 7 8; do echo tick; sleep 0.1; done",
    ]);
    let started = Instant::now();
    let mut ticks = 0;
    let result = crate::backends::observed(
        command,
        |_| ticks += 1,
        || {
            let elapsed = started.elapsed();
            if elapsed > Duration::from_millis(150) && elapsed < Duration::from_millis(1150) {
                Control::Hold
            } else {
                Control::Run
            }
        },
    )
    .unwrap();
    assert_eq!(result, None);
    assert_eq!(ticks, 8);
    assert!(started.elapsed() >= Duration::from_millis(1500));
}

#[test]
fn the_governor_holds_a_helper_that_runs_ahead_of_the_limit() {
    let mut governor = Governor::default();
    let start = Instant::now();
    let limit = Some(MIB_U);
    assert_eq!(governor.control(Some(0), limit, start), Control::Run);
    // One second of burst is allowed, then the average must stay at the limit.
    let later = start + Duration::from_secs(2);
    assert_eq!(
        governor.control(Some(3 * MIB_U), limit, later),
        Control::Run
    );
    assert_eq!(
        governor.control(Some(4 * MIB_U), limit, later),
        Control::Hold
    );
    assert_eq!(
        governor.control(Some(4 * MIB_U), limit, start + Duration::from_secs(3)),
        Control::Run
    );
    // No limit, or a helper that starts counting again, resets it.
    assert_eq!(governor.control(Some(9 * MIB_U), None, later), Control::Run);
    assert_eq!(governor.control(Some(0), limit, later), Control::Run);
}

#[test]
fn limits_cycle_through_the_choices_and_back_to_none() {
    assert_eq!(next_limit(None), Some(512 * 1024));
    assert_eq!(next_limit(Some(512 * 1024)), Some(MIB_U));
    assert_eq!(next_limit(Some(100 * MIB_U)), None);
    assert_eq!(next_limit(Some(3 * MIB_U)), Some(5 * MIB_U));
}

#[test]
fn python_helpers_read_at_the_speed_limit() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let site = temp.path().join("site");
    fs::create_dir(&site).unwrap();
    fs::write(
        site.join("sitecustomize.py"),
        include_str!("sitecustomize.py"),
    )
    .unwrap();
    let settings = temp.path().join("settings.json");
    fs::write(&settings, format!(r#"{{"download_limit":{}}}"#, 4 * MIB_U)).unwrap();
    // 12 MiB through a socket pair: one second of burst, then two seconds at 4 MiB/s.
    let script = r#"
import socket, threading, time
a, b = socket.socketpair()
data = b"x" * (12 * 1024 * 1024)
threading.Thread(target=lambda: (a.sendall(data), a.close()), daemon=True).start()
start = time.monotonic()
total = 0
while True:
    chunk = b.recv(65536)
    if not chunk:
        break
    total += len(chunk)
print(total, round(time.monotonic() - start, 2))
"#;
    let output = Command::new("python3")
        .args(["-c", script])
        .env("PYTHONPATH", &site)
        .env("JETON_SETTINGS", &settings)
        .env("JETON_BUCKET", temp.path().join("bucket"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let mut words = text.split_whitespace();
    assert_eq!(words.next(), Some("12582912"), "{text}");
    let seconds: f64 = words.next().unwrap().parse().unwrap();
    assert!((1.7..3.5).contains(&seconds), "took {seconds} s");
}
