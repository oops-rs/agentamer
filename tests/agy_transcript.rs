#![cfg(feature = "transcript-agy")]
use agentamer::transcript::*;
use rusqlite::{Connection, OpenFlags, params};
use std::{fs, path::PathBuf};
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, PathBuf, Connection) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("example.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    (dir, path, db)
}

fn block(key: &[u8], bytes: &[u8]) -> Vec<u8> {
    assert!(bytes.len() < 128);
    [key, &[bytes.len() as u8], bytes].concat()
}

fn usage(id: u8, input: u8, provider: u8, index: u8) -> Vec<u8> {
    let stats = [
        16, input, 24, 9, 32, 2, 40, 3, 48, provider, 72, 4, 80, 5, 90, 1, id,
    ];
    [block(&[10], &block(&[34], &stats)), vec![18, 1, index]].concat()
}

fn poll(reader: &Transcript, cursor: &Cursor) -> Result<Batch, Error> {
    reader.poll(cursor, Limits::default())
}

#[test]
fn root_golden_merge_replay_and_repeated_generation() {
    let (_dir, path, db) = fixture();
    db.execute_batch("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (3,23,3,X'0A02082A',X'08172003F20100',0)").unwrap();
    for (idx, gen_data) in [
        usage(b'a', 97, 24, 1),
        usage(b'a', 97, 24, 1),
        usage(b'b', 8, 24, 4),
        usage(b'c', 50, 26, 6),
    ]
    .iter()
    .enumerate()
    {
        db.execute(
            "INSERT INTO gen_metadata(idx,data) VALUES (?,?)",
            params![idx as i64 * 2, gen_data],
        )
        .unwrap();
    }
    let reader = Transcript::open(Source::agy_database(path).expect_session("demo")).unwrap();
    let full = poll(&reader, &Cursor::default()).unwrap();
    assert_eq!(
        full.events
            .iter()
            .map(|e| (e.position, e.kind))
            .collect::<Vec<_>>(),
        [
            (0, Kind::Metadata),
            (1, Kind::Usage),
            (6, Kind::Compaction(CompactionKind::Checkpoint)),
            (9, Kind::Usage),
            (13, Kind::Diagnostic(Diagnostic::UnsupportedProvider))
        ]
    );
    let tokens = full.events[1].usage.unwrap();
    assert_eq!(
        (
            tokens.input,
            tokens.creation,
            tokens.cached,
            tokens.reasoning,
            tokens.visible,
            tokens.output
        ),
        (Some(102), Some(2), Some(3), Some(4), Some(5), Some(9))
    );
    assert_eq!(full.events[1].timestamp, None);
    assert_eq!(full.events[2].timestamp.as_deref(), Some("42.000000000"));
    assert_eq!(full.events[3].usage.unwrap().input, Some(13));
    assert_eq!(full.events[4].usage, None);
    assert_eq!(
        poll(&reader, &Cursor::default()).unwrap().events,
        full.events
    );
    assert!(poll(&reader, &full.next).unwrap().events.is_empty());
    let mut cursor = Cursor::default();
    let mut events = vec![];
    for _ in 0..10 {
        let batch = reader
            .poll(
                &cursor,
                Limits {
                    records: 1,
                    bytes: 1,
                    ..Limits::default()
                },
            )
            .unwrap();
        events.extend(batch.events);
        cursor = serde_json::from_slice(&serde_json::to_vec(&batch.next).unwrap()).unwrap();
        if !batch.more {
            break;
        }
    }
    assert_eq!(events, full.events);
}

#[test]
fn wal_commit_visibility_and_update_discontinuity() {
    let (_dir, path, db) = fixture();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; BEGIN IMMEDIATE")
        .unwrap();
    db.execute(
        "INSERT INTO gen_metadata(idx,data) VALUES (1,?)",
        [usage(b'a', 40, 24, 2)],
    )
    .unwrap();
    let reader = Transcript::open(Source::agy_database(&path)).unwrap();
    let before = poll(&reader, &Cursor::default()).unwrap();
    assert_eq!(before.events.len(), 1);
    db.execute_batch("COMMIT").unwrap();
    let after = poll(&reader, &before.next).unwrap();
    assert_eq!(after.events[0].usage.unwrap().input, Some(45));
    // Immutable mode intentionally observes only checkpointed pages.
    let frozen = Connection::open_with_flags(
        format!("file:{}?immutable=1", path.display()),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .unwrap();
    assert_eq!(
        frozen
            .query_row("SELECT count(*) FROM gen_metadata", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(frozen);
    db.execute("UPDATE gen_metadata SET data=?", [usage(b'a', 43, 24, 2)])
        .unwrap();
    assert!(matches!(poll(&reader, &after.next), Err(Error::Reset)));
    assert_eq!(
        poll(&reader, &Cursor::default()).unwrap().events[1]
            .usage
            .unwrap()
            .input,
        Some(48)
    );
    db.execute_batch("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (3,23,2,X'',X'08172002F20100',0)").unwrap();
    let pending = poll(&reader, &Cursor::default()).unwrap();
    assert!(
        !pending
            .events
            .iter()
            .any(|e| matches!(e.kind, Kind::Compaction(_)))
    );
    db.execute_batch("UPDATE steps SET status=3,step_payload=X'08172003F20100'")
        .unwrap();
    assert!(matches!(poll(&reader, &pending.next), Err(Error::Reset)));
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}

#[test]
fn malformed_and_oversize_advance_without_exposing_data() {
    let (_dir, path, db) = fixture();
    db.execute_batch("INSERT INTO gen_metadata(idx,data) VALUES (0,X'0A80'),(1,zeroblob(4096)),(4,X'0A0422023018')").unwrap();
    let reader = Transcript::open(Source::agy_database(&path)).unwrap();
    let batch = reader
        .poll(
            &Cursor::default(),
            Limits {
                record_bytes: 32,
                ..Limits::default()
            },
        )
        .unwrap();
    assert_eq!(batch.bytes_read, 8);
    assert_eq!(
        batch.events[1].kind,
        Kind::Diagnostic(Diagnostic::Malformed)
    );
    assert_eq!(
        batch.events[2].kind,
        Kind::Diagnostic(Diagnostic::Oversized)
    );
    assert_eq!(
        batch.events[3].kind,
        Kind::Diagnostic(Diagnostic::MissingIdentity)
    );
    drop(db);
    let bytes = fs::read(&path).unwrap();
    let _ = poll(&reader, &Cursor::default()).unwrap();
    assert_eq!(bytes, fs::read(path).unwrap());
}

#[test]
fn ambiguous_or_foreign_trajectory_is_rejected() {
    let (_dir, path, db) = fixture();
    let other = Transcript::open(Source::agy_database(&path).expect_session("other")).unwrap();
    assert!(matches!(
        poll(&other, &Cursor::default()),
        Err(Error::SessionMismatch)
    ));
    let reader = Transcript::open(Source::agy_database(path)).unwrap();
    for sql in [
        "UPDATE trajectory_meta SET trajectory_type=2",
        "UPDATE trajectory_metadata_blob SET data=X'2A0161'",
        "INSERT INTO parent_references VALUES(1,X'')",
        "PRAGMA user_version=2",
        "DROP TABLE steps",
    ] {
        db.execute_batch("BEGIN").unwrap();
        db.execute_batch(sql).unwrap();
        db.execute_batch("COMMIT").unwrap();
        assert!(matches!(
            poll(&reader, &Cursor::default()),
            Err(Error::Unsupported)
        ));
        db.execute_batch("PRAGMA user_version=1; UPDATE trajectory_meta SET trajectory_type=1; UPDATE trajectory_metadata_blob SET data=X''; DELETE FROM parent_references").unwrap();
    }
}

#[test]
fn inline_tool_result_and_keyed_fingerprint() {
    let (_dir, path, db) = fixture();
    let metadata = block(&[34], b"\x0a\x01a\x12\x09read_file\x1a\x02{}");
    let result = block(&[18], &block(&[10], b"private-result"));
    let step = [vec![8, 132, 1, 32, 3], block(&[226, 8], &result)].concat();
    db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (0,132,3,?,?,0)",params![metadata,step]).unwrap();
    let reader = Transcript::open(Source::agy_database(&path)).unwrap();
    let batch = poll(&reader, &Cursor::default()).unwrap();
    assert_eq!(batch.events[1].kind, Kind::ToolCall);
    let result = &batch.events[2];
    assert_eq!(result.call_id.as_deref(), Some("a"));
    assert_eq!(result.tool_name.as_deref(), Some("read_file"));
    assert_eq!(result.kind, Kind::ToolResult);
    assert_eq!(result.status, Some(Status::Success));
    assert_eq!(result.bytes, Some(14));
    assert!(result.fingerprint.is_none());
    assert!(!format!("{result:?}").contains("private-result"));
    let keyed = Transcript::open(Source::agy_database(path).fingerprints([1; 32])).unwrap();
    assert!(
        poll(&keyed, &Cursor::default()).unwrap().events[2]
            .fingerprint
            .is_some()
    );
}

#[test]
fn late_step_before_generation_requires_rebuild() {
    let (_dir, path, db) = fixture();
    db.execute_batch(
        "UPDATE trajectory_meta SET trajectory_type=4; DELETE FROM trajectory_metadata_blob",
    )
    .unwrap();
    db.execute(
        "INSERT INTO gen_metadata(idx,data) VALUES (1,?)",
        [usage(b'a', 97, 24, 4)],
    )
    .unwrap();
    let reader = Transcript::open(Source::agy_database(path)).unwrap();
    let before = poll(&reader, &Cursor::default()).unwrap();
    db.execute_batch("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (3,23,3,X'',X'08172003F20100',0)").unwrap();
    assert!(matches!(poll(&reader, &before.next), Err(Error::Reset)));
    let snapshot = reader.context_snapshot().unwrap();
    let boundary = snapshot.last_compaction.as_ref().unwrap();
    assert_eq!((boundary.before, boundary.after), (None, Some(102)));
}

#[test]
fn optional_timestamp_does_not_gate_accounting() {
    let (_dir, path, db) = fixture();
    for (idx, time) in [[32, 42], [34, 99]].iter().enumerate() {
        let stats = [16, 4, 24, 8, 48, 24, 90, 1, b'a' + idx as u8];
        let chat = [block(&[34], &stats), block(&[74], time)].concat();
        db.execute(
            "INSERT INTO gen_metadata(idx,data) VALUES (?,?)",
            params![idx as i64, block(&[10], &chat)],
        )
        .unwrap();
    }
    let reader = Transcript::open(Source::agy_database(path)).unwrap();
    let batch = poll(&reader, &Cursor::default()).unwrap();
    assert_eq!(batch.events[1].timestamp.as_deref(), Some("42.000000000"));
    assert!(batch.events[2].timestamp.is_none());
    assert_eq!(reader.context_snapshot().unwrap().requests, 2);
}

#[test]
fn unanchored_generation_follows_previous_generation_across_poll_boundaries() {
    let (_dir, path, db) = fixture();
    db.execute_batch("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (3,23,3,X'',X'08172003F20100',0)").unwrap();
    db.execute(
        "INSERT INTO gen_metadata(idx,data) VALUES (1,?)",
        [usage(b'a', 97, 24, 4)],
    )
    .unwrap();
    let mut unanchored = usage(b'b', 81, 24, 7);
    unanchored.truncate(unanchored.len() - 3);
    db.execute(
        "INSERT INTO gen_metadata(idx,data) VALUES (2,?)",
        [unanchored],
    )
    .unwrap();
    let reader = Transcript::open(Source::agy_database(path)).unwrap();
    let full = poll(&reader, &Cursor::default()).unwrap();
    let mut cursor = Cursor::default();
    let mut events = Vec::new();
    for _ in 0..3 {
        let batch = reader
            .poll(
                &cursor,
                Limits {
                    records: 1,
                    ..Limits::default()
                },
            )
            .unwrap();
        events.extend(batch.events);
        cursor = batch.next;
    }
    assert_eq!(events, full.events);
    assert!(events[3].native_id.is_none());
}

#[test]
fn changed_history_outside_reconciliation_requires_fresh_scan() {
    let (_dir, path, db) = fixture();
    for idx in 1..=3 {
        db.execute(
            "INSERT INTO gen_metadata(idx,data) VALUES (?,?)",
            params![idx, usage(b'a' + idx, 10, 24, idx)],
        )
        .unwrap();
    }
    let reader = Transcript::open(Source::agy_database(path)).unwrap();
    let first = poll(&reader, &Cursor::default()).unwrap();
    let old = reader.context_snapshot().unwrap().recorded.input;
    db.execute(
        "UPDATE gen_metadata SET data=? WHERE idx=1",
        [usage(b'b', 40, 24, 1)],
    )
    .unwrap();
    assert!(poll(&reader, &first.next).unwrap().events.is_empty());
    assert_eq!(
        reader.context_snapshot().unwrap().recorded.input,
        old.map(|n| n + 30)
    );
    db.execute(
        "UPDATE gen_metadata SET data=? WHERE idx=2",
        [usage(b'c', 40, 24, 2)],
    )
    .unwrap();
    assert!(matches!(poll(&reader, &first.next), Err(Error::Reset)));
}
