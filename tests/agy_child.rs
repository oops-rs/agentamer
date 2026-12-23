#![cfg(feature = "transcript-agy")]
use agentamer::transcript::*;
use rusqlite::{Connection, params};

fn field(tag: u8, value: &str) -> Vec<u8> {
    [&[tag << 3 | 2, value.len() as u8], value.as_bytes()].concat()
}

/// Sub-agent `demo` started by `parent` under `origin`, with one user step.
fn child() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    db.execute_batch(
        "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
         VALUES(0,14,3,X'1804',X'080E20039A010412026869',0)",
    )
    .unwrap();
    ancestry(&db, "parent", "origin");
    (dir, path, db)
}

fn ancestry(db: &Connection, parent: &str, root: &str) {
    let mut data = vec![];
    for (tag, id) in [(5, parent), (6, root)] {
        if !id.is_empty() {
            data.extend(field(tag, id));
        }
    }
    db.execute("UPDATE trajectory_metadata_blob SET data=?", params![data])
        .unwrap();
}

fn poll(source: Source) -> Result<Batch, Error> {
    Transcript::open(source)?.poll(&Cursor::default(), Limits::default())
}

#[test]
fn a_child_needs_its_own_id_and_its_recorded_parent() {
    let (_dir, path, db) = child();
    let source = || Source::agy_database(&path);
    let declared = |id: &str, parent: &str| source().expect_session(id).agy_child_of(parent);
    // Undeclared children stay closed, even when their own ID is pinned.
    assert_eq!(poll(source()).err(), Some(Error::Unsupported));
    assert_eq!(
        poll(source().expect_session("demo")).err(),
        Some(Error::Unsupported)
    );
    // The root is not the direct parent.
    for (id, parent) in [("demo", "origin"), ("demo", "other"), ("other", "parent")] {
        assert_eq!(
            poll(declared(id, parent)).err(),
            Some(Error::SessionMismatch)
        );
    }
    for invalid in [source().agy_child_of("parent"), declared("demo", "demo")] {
        assert_eq!(poll(invalid).err(), Some(Error::InvalidSource));
    }

    let batch = poll(declared("demo", "parent")).unwrap();
    assert_eq!(batch.next.session_id(), Some("demo"));
    assert_eq!(batch.events.len(), 2);
    assert!(batch.events.iter().all(|e| e.sidechain));
    assert_eq!(batch.events[0].parent_id.as_deref(), Some("parent"));
    assert_eq!(batch.events[1].kind, Kind::Message(Role::User));

    // A cursor belongs to the declared relation.
    let other = Transcript::open(declared("demo", "origin")).unwrap();
    assert_eq!(
        other.poll(&batch.next, Limits::default()).err(),
        Some(Error::Reset)
    );
    // The relation is checked on every read, not only on the first.
    let reader = Transcript::open(declared("demo", "parent")).unwrap();
    ancestry(&db, "other", "origin");
    assert_eq!(
        reader.poll(&batch.next, Limits::default()).err(),
        Some(Error::SessionMismatch)
    );
    for (parent, root) in [
        ("parent", ""),
        ("demo", "origin"),
        ("parent", "demo"),
        ("a/b", "origin"),
    ] {
        ancestry(&db, parent, root);
        assert_eq!(
            poll(declared("demo", "parent")).err(),
            Some(Error::Unsupported),
            "{parent} {root}"
        );
    }
    // A main conversation cannot be opened as a child.
    ancestry(&db, "", "demo");
    assert_eq!(
        poll(declared("demo", "parent")).err(),
        Some(Error::SessionMismatch)
    );
    assert!(poll(source()).is_ok_and(|b| b.events.iter().all(|e| !e.sidechain)));
}

#[test]
fn lineage_reports_recorded_ids_only() {
    let (_dir, path, db) = child();
    let source = Source::agy_database(&path);
    let lineage = source.agy_lineage().unwrap();
    assert_eq!(lineage.session, "demo");
    assert_eq!(lineage.parent.as_deref(), Some("parent"));
    assert_eq!(lineage.root.as_deref(), Some("origin"));
    assert_eq!(
        source.clone().expect_session("x").agy_lineage().err(),
        Some(Error::SessionMismatch)
    );
    ancestry(&db, "", "demo");
    let main = source.agy_lineage().unwrap();
    assert!(main.parent.is_none() && main.root.is_none());
}

#[cfg(feature = "transcript-content")]
#[test]
fn every_content_reader_applies_the_same_rule() {
    let (_dir, path, _db) = child();
    let limits = Limits::default();
    let source = Source::agy_database(&path).expect_session("demo");
    let closed = Transcript::open(source.clone()).unwrap();
    let view = closed.content();
    let start = ContentCursor::default();
    assert_eq!(view.poll(&start, limits).err(), Some(Error::Unsupported));
    assert_eq!(view.latest(limits).err(), Some(Error::Unsupported));
    assert_eq!(
        view.agy_follow(Some(0), limits).err(),
        Some(Error::Unsupported)
    );
    assert_eq!(
        view.poll_agy(&AgyFollow::default(), None, limits).err(),
        Some(Error::Unsupported)
    );
    assert_eq!(
        view.poll_both(&BothCursor::default(), limits).err(),
        Some(Error::Unsupported)
    );

    let open = Transcript::open(source.agy_child_of("parent")).unwrap();
    let view = open.content();
    let both = view.poll_both(&BothCursor::default(), limits).unwrap();
    assert!(both.metadata.events.iter().all(|e| e.sidechain));
    let follow = view.poll_agy(&AgyFollow::default(), None, limits).unwrap();
    for records in [
        view.poll(&start, limits).unwrap().records,
        view.latest(limits).unwrap().records,
        follow.records,
        both.content.records,
    ] {
        assert_eq!(records.len(), 1);
        assert!(records[0].event.sidechain);
        assert_eq!(records[0].blocks, [Block::Text("hi".into())]);
    }
}
