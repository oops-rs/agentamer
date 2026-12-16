#![cfg(feature = "transcript-agy")]
use agentamer::transcript::*;
use rusqlite::Connection;
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, Connection, Transcript) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("example.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    let reader = Transcript::open(Source::agy_database(path).expect_session("demo")).unwrap();
    (dir, db, reader)
}

#[test]
fn late_duplicate_cannot_hide_a_crossing() {
    let (_dir, db, reader) = fixture();
    db.execute_batch(
        "
        INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
        VALUES (3,23,3,X'',X'08172003F20100',0);
        INSERT INTO gen_metadata(idx,data) VALUES (0,X'0A092207100130185A01611001');
    ",
    )
    .unwrap();
    let limits = Limits::default();
    let first = reader.poll(&Cursor::default(), limits).unwrap();
    assert_eq!(first.events[1].kind, Kind::Usage);
    assert_eq!(
        first.events[2].kind,
        Kind::Compaction(CompactionKind::Checkpoint)
    );
    // Replay the first request, then append an unanchored usage record.
    db.execute_batch(
        "
        INSERT INTO gen_metadata(idx,data) SELECT 1,data FROM gen_metadata WHERE idx=0;
        INSERT INTO gen_metadata(idx,data) VALUES (2,X'0A092207100130185A0162');
    ",
    )
    .unwrap();
    let fresh = reader.poll(&Cursor::default(), limits).unwrap();
    assert_eq!(fresh.events[2].request_id.as_deref(), Some("b"));
    assert_eq!(fresh.events[3], first.events[2]);
    assert!(matches!(
        reader.poll(&first.next, limits),
        Err(Error::Reset)
    ));
}

#[test]
fn malformed_generation_discards_partial_identity() {
    let (_dir, db, reader) = fixture();
    // Valid counters and response ID followed by a bytes field for numeric model.
    db.execute_batch("INSERT INTO gen_metadata(idx,data) VALUES (0,X'0A0B2209100130185A01610A00')")
        .unwrap();
    let batch = reader.poll(&Cursor::default(), Limits::default()).unwrap();
    assert_eq!(
        batch.events[1].kind,
        Kind::Diagnostic(Diagnostic::Malformed)
    );
    assert!(batch.events[1].request_id.is_none());
}

#[cfg(feature = "transcript-content")]
#[test]
fn reverse_restart_bounds_and_partial_projection() {
    let (_dir, db, reader) = fixture();
    // Planner text "hidden" followed by a media field with the wrong wire type.
    db.execute_batch(
        "
        INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
        SELECT column1,15,3,X'',X'080F2003A2010B0A0668696464656EA00101',0
        FROM (VALUES(0),(2),(4),(6),(8));
    ",
    )
    .unwrap();
    let view = reader.content();
    let limits = Limits {
        bytes: 1,
        record_bytes: 18,
        ..Limits::default()
    };
    let latest = view.latest(limits).unwrap();
    let saved = serde_json::to_string(&latest.earlier.unwrap()).unwrap();
    assert!(!saved.contains("hidden"));
    let cursor = serde_json::from_str(&saved).unwrap();
    let page = view.before(&cursor, limits).unwrap();
    // Two verified anchors, one accepted row, one lookahead and one predecessor.
    assert_eq!(page.bytes_read, 5 * 18);
    assert_eq!(page.records.len(), 1);
    let record = &page.records[0];
    assert_eq!(record.event.position, 12);
    assert_eq!(record.event.kind, Kind::Diagnostic(Diagnostic::Malformed));
    assert_eq!(record.event.bytes, None);
    assert_eq!(record.blocks, [Block::Unsupported]);
    assert!(!format!("{record:?}").contains("hidden"));
    assert_eq!(
        view.poll(&page.next, limits).unwrap().records,
        latest.records
    );
    db.execute_batch("INSERT INTO steps SELECT 7,step_type,status,NULL,metadata,NULL,NULL,NULL,NULL,step_payload,step_format FROM steps WHERE idx=6").unwrap();
    assert!(matches!(view.before(&cursor, limits), Err(Error::Reset)));
}

#[test]
fn a_duplicate_cannot_mask_an_order_change_even_if_the_batch_ends_there() {
    let (_dir, db, reader) = fixture();
    db.execute_batch(
        "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
        VALUES (3,23,3,X'',X'08172003F20100',0);
        INSERT INTO gen_metadata(idx,data) VALUES (0,X'0A092207100130185A01611001');",
    )
    .unwrap();
    let first = reader.poll(&Cursor::default(), Limits::default()).unwrap();
    db.execute_batch(
        "INSERT INTO gen_metadata(idx,data) SELECT 1,data FROM gen_metadata WHERE idx=0",
    )
    .unwrap();
    assert!(matches!(
        reader.poll(
            &first.next,
            Limits {
                records: 1,
                ..Limits::default()
            }
        ),
        Err(Error::Reset)
    ));
    // The same generation anchored after the completed step is a harmless replay.
    db.execute_batch("UPDATE gen_metadata SET data=X'0A092207100130185A01611004' WHERE idx=1")
        .unwrap();
    let next = reader.poll(&first.next, Limits::default()).unwrap();
    assert!(next.events.is_empty());
    assert_eq!(reader.context_snapshot().unwrap().requests, 1);
}

#[cfg(feature = "transcript-content")]
#[test]
fn append_reads_each_tail_row_once_and_keeps_both_anchors() {
    let (_dir, db, t) = fixture();
    let reader = t.content();
    let add = |idx: i64| {
        db.execute(
            "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
            VALUES (?,23,3,X'',X'08172003F20100',0)",
            [idx],
        )
        .unwrap();
    };
    add(1);
    add(9);
    let old = reader.latest(Limits::default()).unwrap();
    let saved = serde_json::to_vec(&old.next).unwrap();
    add(14);
    let page = reader
        .poll(&serde_json::from_slice(&saved).unwrap(), Limits::default())
        .unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.bytes_read, 3 * 7); // Both old rows and the new row.
    let earlier = page.earlier.unwrap();
    let replay = reader.poll(&earlier, Limits::default()).unwrap();
    assert_eq!(replay.records, page.records);
    assert_eq!(
        reader.before(&earlier, Limits::default()).unwrap().records,
        old.records
    );
    // Same width, changed bytes inside the penultimate step.
    db.execute_batch("UPDATE steps SET step_payload=X'08172003F20101' WHERE idx=9")
        .unwrap();
    for bookmark in [page.next, replay.next, earlier] {
        assert!(matches!(
            reader.poll(&bookmark, Limits::default()),
            Err(Error::Reset)
        ));
    }
}

#[test]
fn agy_cursor_hashes_match_sha256_padding_vectors() {
    let (_dir, db, t) = fixture();
    // Independent hashlib.sha256 over five little-endian i64 values and
    // the payload. Keep the first 16 bytes, exactly as in 0.2 cursors.
    let vectors: [(usize, [u8; 16]); 6] = [
        (
            15,
            [
                233, 65, 129, 50, 111, 207, 206, 242, 182, 174, 122, 118, 241, 179, 103, 201,
            ],
        ),
        (
            16,
            [
                201, 97, 192, 216, 144, 99, 61, 239, 141, 213, 172, 127, 92, 224, 206, 25,
            ],
        ),
        (
            23,
            [
                219, 30, 144, 96, 214, 157, 236, 24, 253, 79, 184, 78, 62, 113, 88, 146,
            ],
        ),
        (
            24,
            [
                53, 12, 93, 100, 42, 115, 204, 52, 39, 67, 94, 113, 187, 86, 122, 121,
            ],
        ),
        (
            25,
            [
                27, 57, 201, 33, 153, 240, 33, 173, 78, 139, 227, 147, 109, 134, 204, 184,
            ],
        ),
        (
            80,
            [
                171, 16, 183, 229, 167, 1, 152, 222, 162, 191, 239, 155, 31, 184, 120, 116,
            ],
        ),
    ];
    let mut cursor = Cursor::default();
    for (idx, (size, expected)) in vectors.into_iter().enumerate() {
        db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (?,14,3,X'',zeroblob(?),0)",rusqlite::params![idx as i64,size as i64]).unwrap();
        let batch = t.poll(&cursor, Limits::default()).unwrap();
        let wire = serde_json::to_value(&batch.next).unwrap();
        let last = wire["agy"]["steps"].as_array().unwrap().last().unwrap();
        assert_eq!(last[0], idx);
        assert_eq!(last[1], serde_json::json!(expected));
        cursor = serde_json::from_value(wire).unwrap();
    }
}
