#![cfg(all(feature = "transcript-agy", feature = "transcript-content"))]
use agentamer::transcript::*;
use rusqlite::{Connection, params};
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, Connection, Transcript) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    let reader = Transcript::open(Source::agy_database(path).expect_session("demo")).unwrap();
    (dir, db, reader)
}
fn var(mut n: usize) -> Vec<u8> {
    let mut bytes = vec![];
    while n >= 128 {
        bytes.push(n as u8 | 128);
        n >>= 7;
    }
    bytes.push(n as u8);
    bytes
}
fn field(tag: usize, b: &[u8]) -> Vec<u8> {
    [var(tag * 8 + 2), var(b.len()), b.to_vec()].concat()
}
fn insert(db: &Connection, idx: i64, kind: usize, status: u8, meta: &[u8], body: &[u8]) {
    let step = [vec![8], var(kind), vec![32, status], body.to_vec()].concat();
    db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES(?,?,?,?,?,0)",params![idx,kind as i64,status,meta,step]).unwrap();
}
fn one() -> Limits {
    Limits {
        records: 1,
        ..Limits::default()
    }
}
#[test]
fn benchmark_user_and_empty_resume() {
    let (_dir, db, reader) = fixture();
    let read = reader.content();
    let empty = read.latest(one()).unwrap();
    assert!(empty.earlier.is_none());
    assert_eq!(empty.next.session_id(), Some("demo"));
    let mut payload = vec![8u8, 14, 32, 3, 154, 1, 132, 128, 4, 18, 128, 128, 4];
    payload.resize(payload.len() + 65536, b'x');
    db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (0,14,3,X'1804',?,0)",[payload]).unwrap();
    db.execute_batch("INSERT INTO gen_metadata(idx,data) VALUES(0,X'ff')")
        .unwrap();
    let page = read.poll(&empty.next, one()).unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].event.kind, Kind::Message(Role::User));
    assert_eq!(page.records[0].blocks, [Block::Text("x".repeat(65536))]);
    assert!(!page.more && page.earlier.is_none());
    assert_eq!(read.latest(one()).unwrap().records, page.records);
    assert!(!format!("{:?}", page.records).contains("xxxx"));
}
#[test]
fn ordered_sparse_edges_and_mutation_window() {
    let (_dir, db, reader) = fixture();
    let read = reader.content();
    for idx in [0, 4, 9, 15] {
        insert(
            &db,
            idx,
            15,
            6,
            &[],
            &field(
                20,
                &[
                    field(1, b"old"),
                    field(3, b"private"),
                    field(8, b"visible"),
                    vec![96, 3],
                ]
                .concat(),
            ),
        );
    }
    let all = read
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    assert_eq!(all.records.len(), 8);
    assert_eq!(
        all.records[0].blocks,
        [Block::Text("visible".into()), Block::Stop("agy:3".into())]
    );
    let limits = Limits {
        records: 2,
        ..Limits::default()
    };
    let last = read.latest(limits).unwrap();
    assert_eq!(last.records, all.records[4..]);
    assert!(!last.more);
    let earlier = last.earlier.unwrap();
    assert_eq!(earlier.session_id(), Some("demo"));
    let encoded = serde_json::to_string(&earlier).unwrap();
    assert!(!encoded.contains("visible"));
    let first = read
        .before(&serde_json::from_str(&encoded).unwrap(), limits)
        .unwrap();
    assert!(first.more && first.earlier.is_none());
    assert_eq!(first.records, all.records[..4]);
    assert_eq!(
        read.poll(&first.next, limits).unwrap().records,
        last.records
    );
    assert_eq!(read.poll(&earlier, limits).unwrap().records, last.records);
    let small = read.latest(Limits { bytes: 1, ..limits }).unwrap();
    assert_eq!(small.records, all.records[6..]);
    assert_eq!(small.records[0].event.position, 30);
    assert_eq!(small.records[1].event.index, 1);
    assert_eq!(small.records[1].event.kind, Kind::TurnInterrupted);
    db.execute_batch("UPDATE steps SET status=5 WHERE idx=0")
        .unwrap();
    assert!(read.poll(&last.next, one()).unwrap().records.is_empty());
    db.execute_batch("UPDATE steps SET status=5 WHERE idx=9")
        .unwrap();
    assert!(matches!(read.before(&earlier, one()), Err(Error::Reset)));
    assert!(matches!(read.poll(&last.next, one()), Err(Error::Reset)));
}
#[test]
fn tool_call_and_result_stay_together() {
    let (_dir, db, reader) = fixture();
    let meta = [
        field(
            4,
            &[field(1, b"id"), field(2, b"run_command"), field(3, b"old")].concat(),
        ),
        field(29, &field(3, b"{}")),
    ]
    .concat();
    let any = [
        field(1, b"type.googleapis.com/exa.cortex.core.tools.RunCommand"),
        field(2, &[vec![8, 1], field(6, b"false")].concat()),
    ]
    .concat();
    let result = [
        field(1, b"out"),
        field(6, &any),
        field(7, b"file:///missing"),
    ]
    .concat();
    insert(
        &db,
        4,
        132,
        4,
        &meta,
        &[
            field(140, &field(2, &result)),
            field(31, &field(1, b"failed")),
        ]
        .concat(),
    );
    let page = reader.content().latest(one()).unwrap();
    assert_eq!(
        page.records[0].blocks,
        [
            Block::Arguments("{}".into()),
            Block::Command("false".into())
        ]
    );
    assert_eq!(
        page.records[1].blocks,
        [
            Block::Output("out".into()),
            Block::Attachment {
                reference: "file:///missing".into(),
                media_type: None
            },
            Block::Error("failed".into())
        ]
    );
    assert_eq!(page.records[1].event.exit_code, Some(1));
    let metadata = reader.poll(&Cursor::default(), one()).unwrap();
    assert_eq!(metadata.events[1], page.records[0].event);
    assert_eq!(metadata.events[2], page.records[1].event);
}
#[test]
fn references_visible_errors_and_diagnostics() {
    let (_dir, db, reader) = fixture();
    let media = [
        field(1, b"image/png"),
        field(2, b"private"),
        field(5, b"uri"),
    ]
    .concat();
    insert(
        &db,
        0,
        14,
        3,
        &[24, 4],
        &field(
            19,
            &[
                field(2, b"duplicated"),
                field(3, &field(1, b"text")),
                field(9, &media),
            ]
            .concat(),
        ),
    );
    for i in 1..=2 {
        insert(
            &db,
            i,
            17,
            3,
            &[],
            &field(
                24,
                &[vec![40, (i == 1) as u8], field(3, &field(1, b"problem"))].concat(),
            ),
        );
    }
    insert(&db, 3, 23, 3, &[], &field(30, &field(5, b"summary")));
    insert(&db, 4, 15, 3, &[], &field(20, &field(1, &[255])));
    insert(&db, 5, 44, 3, &[], &[]);
    let read = reader.content();
    let page = read.latest(Limits::default()).unwrap();
    assert_eq!(
        page.records[0].blocks,
        [
            Block::Text("text".into()),
            Block::Attachment {
                reference: "uri".into(),
                media_type: Some("image/png".into())
            }
        ]
    );
    assert_eq!(page.records[1].blocks, [Block::Error("problem".into())]);
    assert!(page.records[2].blocks.is_empty());
    assert_eq!(page.records[3].blocks, [Block::Text("summary".into())]);
    assert_eq!(
        page.records[4].event.kind,
        Kind::Diagnostic(Diagnostic::Malformed)
    );
    assert_eq!(page.records[5].blocks, [Block::Unsupported]);
    let capped = read
        .latest(Limits {
            record_bytes: 1,
            ..Limits::default()
        })
        .unwrap();
    assert_eq!(capped.bytes_read, 0);
    assert!(
        capped
            .records
            .iter()
            .all(|r| r.event.kind == Kind::Diagnostic(Diagnostic::Oversized))
    );
}

#[test]
fn native_ids_system_and_tail_replacement() {
    let (_dir, db, reader) = fixture();
    insert(
        &db,
        1,
        14,
        3,
        &[24, 4],
        &field(19, &[field(19, b"client"), field(2, b"hi")].concat()),
    );
    insert(
        &db,
        2,
        15,
        3,
        &[],
        &field(20, &[field(6, b"reply"), field(1, b"hello")].concat()),
    );
    insert(&db, 3, 101, 3, &[], &field(114, &field(1, b"notice")));
    let read = reader.content();
    let page = read.latest(Limits::default()).unwrap();
    assert_eq!(page.records[0].event.native_id.as_deref(), Some("client"));
    assert_eq!(page.records[1].event.native_id.as_deref(), Some("reply"));
    assert_eq!(page.records[2].blocks, [Block::Text("notice".into())]);
    db.execute_batch("DELETE FROM steps WHERE idx=3").unwrap();
    insert(&db, 3, 101, 3, &[], &field(114, &field(1, b"edited")));
    assert!(matches!(read.poll(&page.next, one()), Err(Error::Reset)));
}

#[test]
fn reverse_anchor_keeps_the_last_two_adjacent_rows() {
    let (_dir, db, reader) = fixture();
    let view = reader.content();
    for i in 0..12 {
        insert(
            &db,
            i * 2,
            14,
            3,
            &[24, 4],
            &field(19, &field(2, b"message")),
        );
        let page = view.latest(Limits::default()).unwrap();
        assert!(view.poll(&page.next, one()).unwrap().records.is_empty());
    }
    let limits = Limits {
        records: 6,
        ..Limits::default()
    };
    let latest = view.latest(limits).unwrap();
    let prior = view
        .before(latest.earlier.as_ref().unwrap(), limits)
        .unwrap();
    assert_eq!(
        view.poll(&prior.next, limits).unwrap().records,
        latest.records
    );
    db.execute_batch("UPDATE steps SET status=5 WHERE idx=20")
        .unwrap();
    assert!(matches!(view.poll(&latest.next, one()), Err(Error::Reset)));
}

#[test]
fn content_reader_surfaces_busy_and_observes_only_committed_wal_rows() {
    let (_dir, db, reader) = fixture();
    let r = reader.content();
    db.execute_batch("BEGIN EXCLUSIVE").unwrap();
    assert!(matches!(r.latest(one()), Err(Error::Busy)));
    db.execute_batch("ROLLBACK; PRAGMA journal_mode=WAL; BEGIN IMMEDIATE")
        .unwrap();
    insert(&db, 3, 14, 3, &[24, 4], &field(19, &field(2, b"committed")));
    let edge = r.latest(one()).unwrap();
    assert!(edge.records.is_empty());
    db.execute_batch("COMMIT").unwrap();
    let p = r.poll(&edge.next, one()).unwrap();
    assert_eq!(p.records[0].blocks, [Block::Text("committed".into())]);
}
