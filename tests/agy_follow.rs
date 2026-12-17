#![cfg(all(feature = "transcript-agy", feature = "transcript-content"))]
use agentamer::transcript::*;
use rusqlite::{Connection, params};
use tempfile::{TempDir, tempdir};

// A planner step with response text. Metadata holds no projected field.
fn planner(db: &Connection, idx: i64, status: u8, text: &[u8], meta: &[u8]) {
    let mut body = vec![10, text.len() as u8];
    body.extend_from_slice(text);
    let mut data = vec![8, 15, 32, status, 162, 1, body.len() as u8];
    data.extend(body);
    db.execute(
        "INSERT OR REPLACE INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES(?,15,?,?,?,0)",
        params![idx, status, meta, data],
    )
    .unwrap();
}

fn fixture(steps: i64) -> (TempDir, Connection, Transcript) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("follow.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    for idx in 0..steps {
        planner(&db, idx, 3, b"done", &[]);
    }
    let reader = Transcript::open(Source::agy_database(path).expect_session("demo")).unwrap();
    (dir, db, reader)
}

fn texts(records: &[ContentRecord]) -> Vec<(u64, String)> {
    records
        .iter()
        .flat_map(|r| {
            r.blocks.iter().filter_map(move |b| match b {
                Block::Text(t) => Some((r.event.position / 2, t.clone())),
                _ => None,
            })
        })
        .collect()
}

fn resume(follow: &AgyFollow) -> AgyFollow {
    let bytes = serde_json::to_vec(follow).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("done"));
    serde_json::from_slice(&bytes).unwrap()
}

fn all(view: &ContentReader<'_>) -> AgyFollow {
    view.poll_agy(&AgyFollow::default(), None, Limits::default())
        .unwrap()
        .next
}

#[test]
fn pending_completion_is_delivered_without_reset() {
    let (_dir, db, reader) = fixture(3);
    planner(&db, 3, 2, b"par", &[]);
    let view = reader.content();
    let first = view
        .poll_agy(&AgyFollow::default(), None, Limits::default())
        .unwrap();
    assert_eq!(first.revised, 0);
    assert_eq!(first.records.last().unwrap().agy_step_pending, Some(true));
    // Pending steps stay tracked even once later rows push them out of W.
    planner(&db, 4, 3, b"after", &[]);
    planner(&db, 5, 3, b"after", &[]);
    let quiet = view
        .poll_agy(&resume(&first.next), None, Limits::default())
        .unwrap();
    assert_eq!(quiet.revised, 0);
    assert_eq!(
        texts(&quiet.records),
        [(4, "after".into()), (5, "after".into())]
    );
    planner(&db, 3, 3, b"partial and complete", &[]);
    planner(&db, 6, 3, b"next", &[]);
    let page = view
        .poll_agy(&resume(&quiet.next), None, Limits::default())
        .unwrap();
    assert_eq!(
        texts(&page.records),
        [(3, "partial and complete".into()), (6, "next".into())]
    );
    assert_eq!(page.revised, 1);
    assert_eq!(page.records[0].agy_step_pending, Some(false));
    // Nothing changed: no records, no reset.
    let idle = view.poll_agy(&page.next, None, Limits::default()).unwrap();
    assert!(idle.records.is_empty() && !idle.more);
    assert_eq!(idle.next.step(), Some(6));
}

#[test]
fn settled_rewrite_before_the_window_resets() {
    let (_dir, db, reader) = fixture(10);
    let view = reader.content();
    let first = all(&view);
    planner(&db, 2, 3, b"rewritten", &[]);
    planner(&db, 10, 3, b"next", &[]);
    assert!(matches!(
        view.poll_agy(&first, None, Limits::default()),
        Err(Error::Reset)
    ));
}

#[test]
fn status_change_deletion_and_backfill_reset() {
    for change in [
        "UPDATE steps SET status=5 WHERE idx=1",
        "DELETE FROM steps WHERE idx=1",
        "UPDATE steps SET step_type=14 WHERE idx=1",
    ] {
        let (_dir, db, reader) = fixture(10);
        let view = reader.content();
        let first = all(&view);
        db.execute_batch(change).unwrap();
        assert!(matches!(
            view.poll_agy(&first, None, Limits::default()),
            Err(Error::Reset)
        ));
    }
    let (_dir, db, reader) = fixture(0);
    for idx in [0, 4, 8] {
        planner(&db, idx, 3, b"done", &[]);
    }
    let view = reader.content();
    let first = all(&view);
    planner(&db, 2, 3, b"late", &[]);
    assert!(matches!(
        view.poll_agy(&first, None, Limits::default()),
        Err(Error::Reset)
    ));
}

#[test]
fn metadata_written_after_completion_does_not_reset() {
    let (_dir, db, reader) = fixture(4);
    let view = reader.content();
    let first = all(&view);
    // An unprojected metadata field written after completion, on a recent
    // step and on an older one.
    planner(&db, 3, 3, b"done", &[0x62, 2, 8, 1]);
    planner(&db, 0, 3, b"done", &[0x62, 2, 8, 1]);
    planner(&db, 4, 3, b"next", &[]);
    let page = view.poll_agy(&first, None, Limits::default()).unwrap();
    // The recent step is reread and returned unchanged in content.
    assert_eq!(page.revised, 1);
    assert_eq!(
        texts(&page.records),
        [(3, "done".into()), (4, "next".into())]
    );
}

#[test]
fn joining_at_the_tail_still_detects_an_early_rewrite() {
    let (_dir, db, reader) = fixture(50);
    planner(&db, 50, 2, b"streaming", &[]);
    let view = reader.content();
    let joined = view.agy_follow(Some(50), Limits::default()).unwrap();
    assert_eq!(joined.step(), Some(50));
    let first = view.poll_agy(&joined, None, Limits::default()).unwrap();
    // The first poll returns the last W steps, including the pending one.
    assert_eq!(first.revised, 2);
    assert_eq!(
        texts(&first.records),
        [(49, "done".into()), (50, "streaming".into())]
    );
    planner(&db, 1, 3, b"rewritten", &[]);
    planner(&db, 51, 3, b"next", &[]);
    assert!(matches!(
        view.poll_agy(&first.next, None, Limits::default()),
        Err(Error::Reset)
    ));
}

#[test]
fn append_cost_does_not_read_old_payloads() {
    let mut cost = vec![];
    for steps in [10, 400] {
        let (_dir, db, reader) = fixture(steps);
        let view = reader.content();
        let first = view
            .agy_follow(Some(steps as u64 - 1), Limits::default())
            .unwrap();
        let caught_up = view.poll_agy(&first, None, Limits::default()).unwrap();
        planner(&db, steps, 3, b"next", &[]);
        let page = view
            .poll_agy(&caught_up.next, None, Limits::default())
            .unwrap();
        assert_eq!(texts(&page.records), [(steps as u64, "next".into())]);
        cost.push(page.bytes_read);
    }
    // Two tracked rows and the new row, regardless of session length.
    assert_eq!(cost[0], cost[1]);
    assert_eq!(cost[0], 3 * 13);
}

#[test]
fn through_bounds_new_steps_and_limits_page() {
    let (_dir, _db, reader) = fixture(10);
    let view = reader.content();
    let page = view
        .poll_agy(&AgyFollow::default(), Some(4), Limits::default())
        .unwrap();
    assert_eq!(page.next.step(), Some(4));
    assert!(!page.more);
    let small = Limits {
        records: 3,
        ..Limits::default()
    };
    let page = view.poll_agy(&page.next, None, small).unwrap();
    assert_eq!(page.next.step(), Some(7));
    assert!(page.more);
    let page = view.poll_agy(&page.next, None, small).unwrap();
    assert_eq!(page.next.step(), Some(9));
    assert!(!page.more);
}

#[test]
fn follow_is_bound_to_its_source() {
    let (_dir, _db, reader) = fixture(3);
    let follow = all(&reader.content());
    let (_other_dir, _other_db, other) = fixture(3);
    assert!(matches!(
        other.content().poll_agy(&follow, None, Limits::default()),
        Err(Error::Reset)
    ));
}
