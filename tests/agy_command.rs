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

const TYPE: &[u8] = b"type.googleapis.com/exa.cortex.core.tools.RunCommand";
const ARGS: &str = r#"{"Cwd":"/argument","CommandLine":"requested"}"#;

fn read(name: &[u8], url: &[u8], status: u8, value: &[u8]) -> Vec<ContentRecord> {
    let (_dir, db, reader) = fixture();
    let meta = [
        field(
            4,
            &[field(1, b"id"), field(2, b"run_command"), field(3, b"old")].concat(),
        ),
        field(29, &[field(2, name), field(3, ARGS.as_bytes())].concat()),
    ]
    .concat();
    let any = [field(1, url), field(2, value)].concat();
    let result = [field(1, b"out"), field(6, &any)].concat();
    insert(&db, 0, 132, status, &meta, &field(140, &field(2, &result)));
    let page = reader.content().latest(Limits::default()).unwrap();
    let metadata = reader.poll(&Cursor::default(), Limits::default()).unwrap();
    assert_eq!(
        metadata.events[1..],
        page.records
            .iter()
            .map(|r| r.event.clone())
            .collect::<Vec<_>>()
    );
    let public = format!(
        "{:?} {:?} {}",
        page.records,
        metadata.events,
        serde_json::to_string(&page.next).unwrap()
    );
    for secret in ["/native", "actual", "/argument"] {
        assert!(!public.contains(secret));
    }
    page.records
}

#[test]
fn typed_fields_override_requested_values_on_call_only() {
    let value = [field(6, b"actual"), field(7, b"/native")].concat();
    let rows = read(b"run_command", TYPE, 3, &value);
    assert_eq!(
        rows[0].blocks,
        [
            Block::Arguments(ARGS.into()),
            Block::Command("actual".into()),
            Block::WorkingDirectory("/native".into())
        ]
    );
    assert_eq!(rows[1].blocks, [Block::Output("out".into())]);
    assert_eq!(rows[1].event.exit_code, Some(0));
    assert_eq!(rows[1].event.status, Some(Status::Success));
}

#[test]
fn malformed_optional_directory_preserves_command_and_failure() {
    for cwd in [
        vec![],
        vec![56, 1],
        field(7, &[255]),
        [field(7, b"/native"), field(7, b"other")].concat(),
    ] {
        let value = [vec![8, 9], field(6, b"actual"), cwd].concat();
        let rows = read(b"run_command", TYPE, 3, &value);
        assert_eq!(
            rows[0].blocks,
            [
                Block::Arguments(ARGS.into()),
                Block::Command("actual".into())
            ]
        );
        assert_eq!(rows[1].event.exit_code, Some(9));
        assert_eq!(rows[1].event.status, Some(Status::Failure));
    }
}

#[test]
fn directory_is_independent_of_command_and_exit_status() {
    for (status, flags, expected, exit) in [
        (6, vec![64, 1], Status::Interrupted, None),
        (3, vec![16, 1], Status::Failure, Some(0)),
        (4, vec![], Status::Failure, Some(0)),
    ] {
        let rows = read(
            b"run_command",
            TYPE,
            status,
            &[flags, field(7, b"/native")].concat(),
        );
        assert_eq!(
            rows[0].blocks,
            [
                Block::Arguments(ARGS.into()),
                Block::WorkingDirectory("/native".into())
            ]
        );
        assert_eq!(rows[1].event.status, Some(expected));
        assert_eq!(rows[1].event.exit_code, exit);
    }
}

#[test]
fn exact_type_effective_name_and_terminal_status_are_required() {
    let value = [field(6, b"actual"), field(7, b"/native")].concat();
    for (name, url, status) in [
        (b"read_file".as_slice(), TYPE, 3),
        (b"run_command", b"RunCommand", 3),
        (b"run_command", TYPE, 1),
    ] {
        let rows = read(name, url, status, &value);
        assert_eq!(rows[0].blocks, [Block::Arguments(ARGS.into())]);
        if status == 1 {
            assert_eq!(rows.len(), 1);
        } else {
            assert_eq!(rows[1].event.exit_code, None);
        }
    }
}

#[test]
fn requested_details_are_separate_from_typed_execution_evidence() {
    let rows = read(b"run_command", TYPE, 3, &field(7, b"/native"));
    let [Block::Arguments(raw), Block::WorkingDirectory(actual)] = &rows[0].blocks[..] else {
        panic!("missing command evidence")
    };
    let args: AgyToolArguments = serde_json::from_str(raw)
        .map_err(|_| ())
        .expect("synthetic arguments");
    assert_eq!(args.command_line.as_deref(), Some("requested"));
    assert_eq!(args.cwd.as_deref(), Some("/argument"));
    assert_eq!(actual, "/native");
    let details = r#"{"Path":"secret","Target":"before","Replacement":"after","query":"query","URL":"url","Prompt":"task","Role":"role","Unknown":1}"#;
    let args: AgyToolArguments = serde_json::from_str(details)
        .map_err(|_| ())
        .expect("synthetic arguments");
    assert_eq!(args.path.as_deref(), Some("secret"));
    assert_eq!(args.target.as_deref(), Some("before"));
    assert_eq!(args.replacement.as_deref(), Some("after"));
    assert_eq!(args.query.as_deref(), Some("query"));
    assert_eq!(args.url.as_deref(), Some("url"));
    assert_eq!(args.prompt.as_deref(), Some("task"));
    assert_eq!(args.role.as_deref(), Some("role"));
    assert!(args.cwd.is_none());
    assert_eq!(format!("{args:?}"), "AgyToolArguments(..)");
    for bad in [
        r#"{"Cwd":false}"#,
        r#"{"Query":"a","query":"b"}"#,
        r#"{"Cwd":"a","Cwd":"b"}"#,
    ] {
        assert!(serde_json::from_str::<AgyToolArguments>(bad).is_err());
    }
}
