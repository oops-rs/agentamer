#![cfg(all(feature = "transcript-agy", feature = "transcript-content"))]
use agentamer::transcript::*;
use rusqlite::Connection;

fn fixture(size: i32) -> (tempfile::TempDir, Connection, Transcript) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    db.execute_batch(&format!(
        "PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+2 FROM n WHERE i<398)
         INSERT INTO steps(idx,step_type,status,step_format,step_payload)
         SELECT i,15,3,0,zeroblob({size}) FROM n;"
    ))
    .unwrap();
    let reader = Transcript::open(Source::agy_database(path)).unwrap();
    (dir, db, reader)
}

fn drain(view: &ContentReader<'_>) -> AgyFollow {
    let mut state = AgyFollow::default();
    loop {
        let page = view
            .poll_agy(
                &state,
                None,
                Limits {
                    records: 37,
                    ..Limits::default()
                },
            )
            .unwrap();
        state = page.next;
        if !page.more {
            return state;
        }
    }
}

#[test]
fn mixed_commits_cannot_hide_historical_changes() {
    for size in [30, 3912, 4096] {
        for change in [
            "DELETE FROM steps WHERE idx=42",
            "UPDATE steps SET idx=43 WHERE idx=42",
            "UPDATE steps SET status=5 WHERE idx=42",
            "UPDATE steps SET step_format=1 WHERE idx=42",
            "UPDATE steps SET step_payload=X'00' WHERE idx=42",
        ] {
            let (_dir, db, reader) = fixture(size);
            let view = reader.content();
            let mut state = drain(&view);
            for idx in 400i32..404 {
                db.execute(
                    "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
                           VALUES(?1,15,3,0,zeroblob(?2))",
                    (idx, size),
                )
                .unwrap();
                let page = view.poll_agy(&state, None, Limits::default()).unwrap();
                state = page.next;
                assert_eq!(state.step(), Some(idx as u64));
            }
            let restart = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
            db.execute_batch(change).unwrap();
            db.execute_batch(
                "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
                              VALUES(404,15,3,0,X'00')",
            )
            .unwrap();
            for cursor in [state.clone(), state, restart] {
                assert!(
                    matches!(
                        view.poll_agy(&cursor, None, Limits::default()),
                        Err(Error::Reset)
                    ),
                    "{size} {change}"
                );
            }
        }
    }
}

#[test]
fn truncating_checkpoint_and_rollback_do_not_pin_or_confuse_follow() {
    let (_dir, db, reader) = fixture(3912);
    let view = reader.content();
    let state = drain(&view);
    db.execute_batch("BEGIN; UPDATE steps SET status=5 WHERE idx=0;")
        .unwrap();
    let page = view.poll_agy(&state, None, Limits::default()).unwrap();
    assert!(page.records.is_empty());
    db.execute_batch("ROLLBACK; UPDATE steps SET status=5 WHERE idx=2;")
        .unwrap();
    let busy: i32 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(busy, 0);
    db.execute_batch("UPDATE steps SET status=4 WHERE idx=398")
        .unwrap();
    assert!(matches!(
        view.poll_agy(&page.next, None, Limits::default()),
        Err(Error::Reset)
    ));
}

#[test]
fn release_drops_shared_locks_without_losing_the_checkpoint() {
    let (_dir, db, reader) = fixture(30);
    let view = reader.content();
    let state = drain(&view);
    let checkpoint = serde_json::to_vec(&state).unwrap();
    let clone = state.clone();
    db.busy_timeout(std::time::Duration::ZERO).unwrap();
    assert!(db.execute_batch("PRAGMA journal_mode=DELETE").is_err());
    clone.release_cache();
    state.release_cache();
    let mode: String = db
        .query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    assert_eq!(serde_json::to_vec(&state).unwrap(), checkpoint);
    let idle = view.poll_agy(&state, None, Limits::default()).unwrap();
    assert!(idle.records.is_empty());
    db.execute_batch("UPDATE steps SET status=5 WHERE idx=0")
        .unwrap();
    assert!(matches!(
        view.poll_agy(&clone, None, Limits::default()),
        Err(Error::Reset)
    ));
}

#[cfg(unix)]
#[test]
fn replacing_main_bytes_without_a_sqlite_commit_invalidates_cached_shapes() {
    let (dir, db, reader) = fixture(30);
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    let view = reader.content();
    let state = drain(&view);
    let path = dir.path().join("live.db");
    let other = dir.path().join("other.db");
    std::fs::copy(&path, &other).unwrap();
    let replacement = Connection::open(&other).unwrap();
    replacement
        .execute_batch("UPDATE steps SET status=5 WHERE idx=0; PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(replacement);
    let bytes = std::fs::read(&other).unwrap();
    assert_eq!(bytes.len() as u64, std::fs::metadata(&path).unwrap().len());
    std::fs::write(&path, bytes).unwrap();
    assert!(matches!(
        view.poll_agy(&state, None, Limits::default()),
        Err(Error::Reset)
    ));
}

#[test]
fn settled_overflow_format_change_after_pending_page_reuse_resets() {
    for through in [None, Some(394)] {
        let (_dir, db, reader) = fixture(9000);
        db.execute_batch(
            "UPDATE steps SET step_format=3 WHERE idx=42;
             UPDATE steps SET status=1 WHERE idx>=360;",
        )
        .unwrap();
        let view = reader.content();
        let mut state = drain(&view);
        if through.is_some() {
            db.execute_batch(
                "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
                              VALUES(400,15,3,0,zeroblob(9000))",
            )
            .unwrap();
        }
        for size in [13000, 6000] {
            for idx in (360..400).step_by(2) {
                db.execute(
                    "UPDATE steps SET step_payload=zeroblob(?1) WHERE idx=?2",
                    [size, idx],
                )
                .unwrap();
                let page = view.poll_agy(&state, through, Limits::default()).unwrap();
                assert_eq!(page.revised, 1);
                assert_eq!(page.records[0].event.position, idx as u64 * 2);
                state = page.next;
            }
        }
        // Both values use one byte. The format follows the large blob, so
        // SQLite can change just the overflow page and leave its leaf intact.
        db.execute_batch("UPDATE steps SET step_format=4 WHERE idx=42")
            .unwrap();
        assert!(matches!(
            view.poll_agy(&state, through, Limits::default()),
            Err(Error::Reset)
        ));
    }
}

#[test]
fn auto_checkpoint_rebuild_keeps_historical_checks() {
    let (_dir, db, reader) = fixture(3912);
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(400) UNION ALL SELECT i+1 FROM n WHERE i<999)
         INSERT INTO steps(idx,step_type,status,step_format,step_payload)
         SELECT i,15,3,0,zeroblob(3912) FROM n;
         PRAGMA wal_autocheckpoint=1;",
    )
    .unwrap();
    let view = reader.content();
    let mut state = drain(&view);
    for idx in 1000..1004 {
        db.execute(
            "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
                    VALUES(?1,15,3,0,zeroblob(3912))",
            [idx],
        )
        .unwrap();
        let page = view.poll_agy(&state, None, Limits::default()).unwrap();
        assert_eq!(page.records.len(), 1);
        state = page.next;
    }
    db.execute_batch("UPDATE steps SET status=5 WHERE idx=42")
        .unwrap();
    assert!(matches!(
        view.poll_agy(&state, None, Limits::default()),
        Err(Error::Reset)
    ));
}

// Unread steps beyond `through` or the page must not weaken the checks.
#[test]
fn partial_catch_up_still_detects_historical_changes() {
    for size in [30, 3912, 9000] {
        for change in [
            "",
            "UPDATE steps SET status=5 WHERE idx=390",
            "DELETE FROM steps WHERE idx=390",
            "DELETE FROM steps WHERE idx=42",
            "UPDATE steps SET idx=43 WHERE idx=42",
            "UPDATE steps SET idx=401 WHERE idx=42",
            "INSERT INTO steps(idx,step_type,status,step_format) VALUES(43,15,3,0)",
            "UPDATE steps SET status=5 WHERE idx=42",
            "UPDATE steps SET step_payload=X'00' WHERE idx=42",
        ] {
            for bounded in [true, false] {
                let (_dir, db, reader) = fixture(size);
                let view = reader.content();
                let limits = Limits {
                    records: if bounded { 256 } else { 10 },
                    ..Limits::default()
                };
                let through = bounded.then_some(300);
                let mut state = view.agy_follow(Some(200), limits).unwrap();
                // The writer keeps appending while steps remain unread.
                for idx in 400i32..404 {
                    let page = view.poll_agy(&state, through, limits).unwrap();
                    state = page.next;
                    db.execute(
                        "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
                         VALUES(?1,15,3,0,zeroblob(?2))",
                        (idx * 2, size),
                    )
                    .unwrap();
                }
                assert!(state.step().unwrap() < 390);
                db.execute_batch(change).unwrap();
                db.execute_batch(
                    "INSERT INTO steps(idx,step_type,status,step_format) VALUES(900,15,3,0)",
                )
                .unwrap();
                let restart = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
                let harmless = change.is_empty() || change.ends_with("=390");
                for (which, cursor) in [state.clone(), state, restart].into_iter().enumerate() {
                    let result = view.poll_agy(&cursor, through, limits);
                    assert!(
                        if harmless {
                            result.is_ok()
                        } else {
                            matches!(result, Err(Error::Reset))
                        },
                        "{size} {bounded} {change} cursor {which}: {:?}",
                        result.as_ref().map(|p| p.records.len())
                    );
                }
            }
        }
    }
}

/// `cargo test --release --all-features --test agy_follow_live -- --ignored --nocapture`
#[test]
#[ignore = "release microbenchmark for appends with unread steps"]
fn measure_partial_catch_up() {
    for steps in [2_000i64, 10_000] {
        let (_dir, db, reader) = fixture(30);
        db.execute_batch(&format!(
            "DELETE FROM steps;
             WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<{})
             INSERT INTO steps(idx,step_type,status,step_format,step_payload)
             SELECT i,15,3,0,zeroblob(3900) FROM n;",
            steps - 1
        ))
        .unwrap();
        let view = reader.content();
        let through = Some(steps as u64 - 100);
        let mut state = view.agy_follow(through, Limits::default()).unwrap();
        let mut times = Vec::new();
        for i in 0..50 {
            db.execute(
                "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
                 VALUES(?1,15,3,0,zeroblob(3900))",
                [steps + i],
            )
            .unwrap();
            let start = std::time::Instant::now();
            state = view
                .poll_agy(&state, through, Limits::default())
                .unwrap()
                .next;
            times.push(start.elapsed());
        }
        let first = times[0];
        times.sort();
        println!(
            "{steps} steps: first {first:?}, median {:?}, total {:?}",
            times[25],
            times.iter().sum::<std::time::Duration>()
        );
    }
}
