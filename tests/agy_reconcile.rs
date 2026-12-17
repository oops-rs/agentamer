#![cfg(feature = "transcript-agy")]

use agentamer::transcript::*;
use rusqlite::{Connection, params};
use tempfile::{TempDir, tempdir};

fn db(count: i64) -> (TempDir, Connection, Source) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("synthetic.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    for idx in 1..=count {
        put(&db, idx * 5, 3, b'a');
    }
    (dir, db, Source::agy_database(path).expect_session("demo"))
}

fn put(db: &Connection, idx: i64, status: u8, text: u8) {
    // Completed and streaming planner steps use equal-length bodies.
    let data = [8, 15, 32, status, 162, 1, 3, 10, 1, text];
    db.execute(
        "INSERT OR REPLACE INTO steps(idx, step_type, status, metadata, step_payload, step_format)
                VALUES (?,15,?,X'',?,0)",
        params![idx, status, data.as_slice()],
    )
    .unwrap();
}

fn limit(records: usize) -> Limits {
    Limits {
        records,
        ..Limits::default()
    }
}

#[test]
fn legacy_window_misses_both_completion_and_same_size_edit() {
    for status in [2, 3] {
        let (_dir, db, source) = db(6);
        put(&db, 20, status, b'a');
        let reader = Transcript::open(source).unwrap();
        let m = reader.poll(&Cursor::default(), limit(6)).unwrap();
        #[cfg(feature = "transcript-content")]
        let old = reader.content().latest(limit(6)).unwrap();
        put(&db, 20, 3, b'b');
        assert!(reader.poll(&m.next, limit(6)).unwrap().events.is_empty());
        #[cfg(feature = "transcript-content")]
        {
            assert!(
                reader
                    .content()
                    .poll(&old.next, limit(6))
                    .unwrap()
                    .records
                    .is_empty()
            );
            let fresh = reader.content().latest(limit(6)).unwrap();
            assert_eq!(old.records[3].blocks, [Block::Text("a".into())]);
            assert_eq!(fresh.records[3].blocks, [Block::Text("b".into())]);
        }
    }
}

#[test]
fn step_window_checks_consumed_rows_regardless_of_batch_size() {
    for status in [1, 2, 8, 9, 11, 3] {
        let (_dir, db, source) = db(6);
        put(&db, 20, status, b'a');
        let reader = Transcript::open(source.clone().agy_step_window(3)).unwrap();
        let mut cursor = Cursor::default();
        for _ in 0..6 {
            let batch = reader.poll(&cursor, limit(1)).unwrap();
            cursor = serde_json::from_slice(&serde_json::to_vec(&batch.next).unwrap()).unwrap();
        }
        let old = reader.poll(&Cursor::default(), limit(8)).unwrap();
        assert_eq!(
            serde_json::to_vec(&cursor).unwrap(),
            serde_json::to_vec(&old.next).unwrap()
        );
        let idle = reader.poll(&cursor, limit(1)).unwrap();
        assert!(idle.events.is_empty());
        assert_eq!(idle.bytes_read, 30);
        let wider = Transcript::open(source.agy_step_window(5)).unwrap();
        assert!(matches!(wider.poll(&cursor, limit(1)), Err(Error::Reset)));
        let protected = wider.poll(&Cursor::default(), limit(8)).unwrap();
        put(&db, 10, 3, b'z');
        assert!(reader.poll(&cursor, limit(1)).unwrap().events.is_empty());
        assert!(matches!(
            wider.poll(&protected.next, limit(1)),
            Err(Error::Reset)
        ));
        put(&db, 20, 3, b'b');
        put(&db, 41, 3, b'c');
        assert!(matches!(reader.poll(&cursor, limit(1)), Err(Error::Reset)));
    }
}

#[cfg(feature = "transcript-content")]
#[test]
fn content_edges_carry_the_whole_window_and_check_old_bookmarks() {
    for width in [2, 3, 5, 8] {
        let (_dir, db, source) = db(15);
        let t = Transcript::open(source.agy_step_window(width)).unwrap();
        let read = t.content();
        let full = read.poll(&ContentCursor::default(), limit(20)).unwrap();
        let expected = serde_json::to_vec(&full.next).unwrap();
        for n in [1, 2, 3, 5, 12] {
            let last = read.latest(limit(n)).unwrap();
            assert_eq!(serde_json::to_vec(&last.next).unwrap(), expected);
            let earlier = last.earlier.unwrap();
            let prior = read.before(&earlier, limit(n)).unwrap();
            assert_eq!(
                prior.records,
                full.records[15usize.saturating_sub(2 * n)..15 - n]
            );
            let replay = read.poll(&earlier, limit(n)).unwrap();
            assert_eq!(replay.records, last.records);
            assert_eq!(serde_json::to_vec(&replay.next).unwrap(), expected);
            let mut cursor = ContentCursor::default();
            loop {
                let page = read.poll(&cursor, limit(n)).unwrap();
                cursor = page.next;
                if !page.more {
                    break;
                }
            }
            assert_eq!(serde_json::to_vec(&cursor).unwrap(), expected);
        }
        // Even when a past page is now far outside the tail, its saved
        // forward edge can still detect changes to that page.
        let early = read.poll(&ContentCursor::default(), limit(width)).unwrap();
        let saved = serde_json::to_vec(&early.next).unwrap();
        put(&db, 5, 3, b'c');
        assert!(read.poll(&full.next, limit(1)).unwrap().records.is_empty());
        assert!(matches!(
            read.poll(&serde_json::from_slice(&saved).unwrap(), limit(1)),
            Err(Error::Reset)
        ));
        let idx = (16 - width as i64) * 5;
        put(&db, idx, 3, b'b');
        assert!(matches!(read.poll(&full.next, limit(2)), Err(Error::Reset)));
    }
}

#[cfg(feature = "transcript-content")]
#[test]
fn independent_cursors_detect_pending_completion_backfill_and_deletion() {
    for change in [0, 1, 2] {
        let (_dir, db, source) = db(8);
        put(&db, 30, 2, b'a');
        let t = Transcript::open(source.agy_step_window(4)).unwrap();
        let m = t.poll(&Cursor::default(), limit(20)).unwrap();
        let r = t.content();
        let edge = r.latest(limit(1)).unwrap();
        let prior = edge.earlier.unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        match change {
            0 => put(&db, 30, 3, b'a'),
            1 => put(&db, 27, 3, b'c'),
            _ => {
                db.execute("DELETE FROM steps WHERE idx=30", []).unwrap();
            }
        }
        assert!(t.poll(&m.next, limit(1)).unwrap().events.is_empty());
        assert!(r.poll(&edge.next, limit(1)).unwrap().records.is_empty());
        db.execute_batch("COMMIT").unwrap();
        assert!(matches!(t.poll(&m.next, limit(1)), Err(Error::Reset)));
        assert!(matches!(r.poll(&edge.next, limit(1)), Err(Error::Reset)));
        assert!(matches!(r.before(&prior, limit(2)), Err(Error::Reset)));
    }
}

#[test]
fn invalid_windows_fail_without_reading_steps() {
    let (_dir, _db, source) = db(0);
    for n in [0, 1, 65, usize::MAX] {
        assert!(matches!(
            Transcript::open(source.clone().agy_step_window(n)),
            Err(Error::InvalidLimits)
        ));
    }
    let t = Transcript::open(source.agy_step_window(64)).unwrap();
    assert!(matches!(
        t.poll(&Cursor::default(), limit(1)),
        Err(Error::InvalidLimits)
    ));
    assert!(
        t.poll(
            &Cursor::default(),
            Limits {
                record_bytes: 1 << 20,
                ..limit(1)
            }
        )
        .is_ok()
    );
}

#[cfg(feature = "transcript-content")]
#[test]
fn audit_retained_edges_without_replaying_or_reading_later_steps() {
    for status in [1, 2, 8, 9, 11, 3, 99] {
        let (_dir, db, source) = db(60);
        put(&db, 10, status, b'x');
        let transcript = Transcript::open(source.clone().agy_step_window(3)).unwrap();
        let reader = transcript.content();
        let first = reader.poll(&ContentCursor::default(), limit(3)).unwrap();
        let saved = serde_json::to_vec(&first.next).unwrap();
        assert_eq!(
            first.records[1].agy_step_pending,
            match status {
                99 => None,
                3 => Some(false),
                _ => Some(true),
            }
        );
        let last = reader.latest(limit(3)).unwrap();
        assert!(matches!(
            reader.verify_agy_steps(last.earlier.as_ref().unwrap(), limit(3)),
            Err(Error::InvalidCursor)
        ));
        assert!(matches!(
            reader.verify_agy_steps(&ContentCursor::default(), limit(3)),
            Err(Error::InvalidCursor)
        ));
        let cursor = serde_json::from_slice(&saved).unwrap();
        let legacy = Transcript::open(source).unwrap();
        assert!(matches!(
            legacy.content().verify_agy_steps(&cursor, limit(3)),
            Err(Error::Reset)
        ));
        // Exactly three 10-byte records, even though there are 57 successors.
        assert_eq!(reader.verify_agy_steps(&cursor, limit(3)).unwrap(), 30);
        put(&db, 10, 3, b'y');
        assert!(matches!(
            reader.verify_agy_steps(&cursor, limit(3)),
            Err(Error::Reset)
        ));
        assert_eq!(reader.verify_agy_steps(&last.next, limit(3)).unwrap(), 30);
        assert!(
            reader
                .poll(&last.next, limit(1))
                .unwrap()
                .records
                .is_empty()
        );
        assert_eq!(serde_json::to_vec(&cursor).unwrap(), saved);
    }
}

#[cfg(feature = "transcript-content")]
#[test]
fn extended_windows_reject_insertions_between_full_pages() {
    for (width, count) in [(3, 3), (4, 3)] {
        for idx in [1, 17] {
            let (_dir, db, source) = db(6);
            let t = Transcript::open(source.agy_step_window(width)).unwrap();
            let r = t.content();
            let first = r.poll(&ContentCursor::default(), limit(count)).unwrap();
            let second = r.poll(&first.next, limit(count)).unwrap();
            let last = r.latest(limit(count)).unwrap();
            let earlier = r
                .before(last.earlier.as_ref().unwrap(), limit(count))
                .unwrap();
            put(&db, idx, 3, b'x');
            let check = |cursor| r.verify_agy_steps(cursor, limit(count));
            for edge in if idx == 1 {
                [&first.next, &earlier.next]
            } else {
                [&second.next, &last.next]
            } {
                assert_eq!(check(edge), Err(Error::Reset));
            }
            assert_eq!(r.latest(limit(10)).unwrap().records.len(), 7);
        }
    }
}
