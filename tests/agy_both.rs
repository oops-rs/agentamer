#![cfg(all(feature = "transcript-agy", feature = "transcript-content"))]
use agentamer::transcript::*;
use rusqlite::Connection;

fn fixture() -> (tempfile::TempDir, Connection, Transcript) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("joint.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    // Two identical usage generations, then a planner with a content-only
    // invalid UTF-8 ID, an interrupted reply and an oversized step.
    db.execute_batch(
        "
        INSERT INTO gen_metadata(idx,data) VALUES
        (0,X'0A092207100130185A0161120101'),
        (1,X'0A092207100130185A0161120101');
        INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES
        (2,15,3,X'',X'080F2003A201064201613201FF',0),
        (4,15,6,X'',X'080F2006A20103420162',0),
        (6,15,3,X'',zeroblob(100),0),
        (8,23,3,X'',X'08172003F20100',0);
    ",
    )
    .unwrap();
    let reader = Transcript::open(
        Source::agy_database(path)
            .expect_session("demo")
            .agy_step_window(3),
    )
    .unwrap();
    (dir, db, reader)
}

#[test]
fn joint_sparse_resume_matches_independent_projections() {
    let (_dir, _db, reader) = fixture();
    let limits = Limits {
        record_bytes: 64,
        ..Limits::default()
    };
    let metadata = reader.poll(&Cursor::default(), limits).unwrap();
    let content = reader
        .content()
        .poll(&ContentCursor::default(), limits)
        .unwrap();
    assert_eq!(
        metadata.events.iter().filter(|e| e.usage.is_some()).count(),
        1
    );
    assert_eq!(metadata.events[2].kind, Kind::Message(Role::Assistant));
    assert_eq!(
        content.records[0].event.kind,
        Kind::Diagnostic(Diagnostic::Malformed)
    );
    let tiny = Limits {
        records: 1,
        bytes: 1,
        ..limits
    };
    let mut cursor = BothCursor::default();
    let mut events = Vec::new();
    let mut records = Vec::new();
    for n in 0..6 {
        let joint = reader.content().poll_both(&cursor, tiny).unwrap();
        assert_eq!(joint.more, n < 5);
        assert_eq!(joint.content.more, n < 5);
        if n < 2 {
            assert!(joint.content.records.is_empty());
        }
        if n == 3 {
            assert_eq!(joint.content.records.len(), 2);
        }
        if !records.is_empty() {
            let earlier = joint.content.earlier.as_ref().unwrap();
            assert_eq!(
                reader.content().before(earlier, limits).unwrap().records,
                records
            );
        }
        events.extend(joint.metadata.events);
        records.extend(joint.content.records);
        assert_eq!(
            reader.poll(&joint.metadata.next, limits).unwrap().events,
            metadata.events[events.len()..]
        );
        assert_eq!(
            reader
                .content()
                .poll(&joint.content.next, limits)
                .unwrap()
                .records,
            content.records[records.len()..]
        );
        cursor = serde_json::from_slice(&serde_json::to_vec(&joint.next).unwrap()).unwrap();
    }
    assert_eq!(events, metadata.events);
    assert_eq!(records, content.records);
}

#[test]
fn joint_counts_shared_steps_once_and_checks_the_predecessor_gap() {
    let (_dir, db, reader) = fixture();
    let limits = Limits::default();
    let full = reader
        .content()
        .poll_both(&BothCursor::default(), limits)
        .unwrap();
    assert_eq!(
        full.bytes_read,
        reader.poll(&Cursor::default(), limits).unwrap().bytes_read
    );
    assert_eq!(full.content.bytes_read, 130);
    let idle = reader.content().poll_both(&full.next, limits).unwrap();
    assert!(!idle.more);
    assert_eq!(idle.content.bytes_read, 117);
    assert_eq!(idle.bytes_read, 117 + 2 * 14);
    db.execute_batch("INSERT INTO steps SELECT 3,step_type,status,has_subtrajectory,metadata,error_details,permissions,task_details,render_info,step_payload,step_format FROM steps WHERE idx=2").unwrap();
    assert!(matches!(
        reader.content().poll_both(&idle.next, limits),
        Err(Error::Reset)
    ));
}

#[test]
fn joint_append_can_have_only_generations_remaining() {
    let (_dir, db, reader) = fixture();
    let limits = Limits::default();
    let full = reader
        .content()
        .poll_both(&BothCursor::default(), limits)
        .unwrap();
    db.execute_batch(
        "
        INSERT INTO steps(idx,step_type,status,step_payload,step_format)
        VALUES (9,23,3,X'08172003F20100',0);
        INSERT INTO gen_metadata(idx,data) VALUES (2,X'0A092207100130185A016212010A');
    ",
    )
    .unwrap();
    let one = Limits {
        records: 1,
        ..limits
    };
    let step = reader.content().poll_both(&full.next, one).unwrap();
    assert!(step.more && step.metadata.more && !step.content.more);
    assert_eq!(step.content.records.len(), 1);
    let generation = reader.content().poll_both(&step.next, one).unwrap();
    assert!(!generation.more);
    assert!(generation.content.records.is_empty());
    assert_eq!(
        generation.metadata.events[0].request_id.as_deref(),
        Some("b")
    );
    db.execute_batch("UPDATE gen_metadata SET data=X'' WHERE idx=2")
        .unwrap();
    assert!(matches!(
        reader.content().poll_both(&generation.next, limits),
        Err(Error::Reset)
    ));
}
