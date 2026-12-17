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
