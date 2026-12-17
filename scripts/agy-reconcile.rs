// Both libraries inspect the same committed synthetic WAL database.
use rusqlite::Connection;
use std::time::Instant;

fn var(mut n: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while n >= 128 {
        bytes.push(n as u8 | 128);
        n >>= 7;
    }
    bytes.push(n as u8);
    bytes
}

fn planner(size: usize) -> Vec<u8> {
    let len = var(size);
    let mut payload = vec![8, 15, 32, 3, 162, 1];
    payload.extend(var(size + len.len() + 1));
    payload.push(10);
    payload.extend(len);
    payload.resize(payload.len() + size, b'x');
    payload
}

type Run = Box<dyn Fn() -> u64>;

fn trial(count: usize, size: usize) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;BEGIN").unwrap();
    let data = planner(size);
    let insert = |idx: usize| {
        db.execute(
            "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
                       VALUES (?,15,3,X'',?,0)",
            (idx as i64, &data),
        )
        .unwrap();
    };
    for i in 0..count {
        insert(i);
    }
    db.execute_batch("COMMIT").unwrap();
    type Case = (&'static str, usize, usize, Run, Option<Run>);
    let mut cases: Vec<Case> = vec![];
    let data_len = data.len();
    macro_rules! reader {
        ($lib:ident, $w:expr, $src:expr, $audit:expr) => {{
            use $lib::transcript::*;
            let t = Transcript::open($src).unwrap();
            let limits = Limits {
                records: $w,
                ..Limits::default()
            };
            let early = t.content().poll(&ContentCursor::default(), limits).unwrap();
            let last = t.content().latest(limits).unwrap();
            assert_eq!(last.records.len(), $w);
            assert!(last.records.iter().all(|r|
                matches!(r.blocks.as_slice(), [Block::Text(s)] if s.len() == size)));
            let cursor_len = serde_json::to_vec(&last.next).unwrap().len();
            let audit: Option<Run> = $audit(&path, early.next, limits);
            let poll: Run = Box::new(move || {
                let page = t.content().poll(&last.next, limits).unwrap();
                let len = page.records.len();
                assert!(len <= 1 && !page.more);
                if len == 1 {
                    assert_eq!(page.records[0].event.position, 2 * count as u64);
                    assert!(matches!(page.records[0].blocks.as_slice(),
                        [Block::Text(s)] if s.len() == size));
                }
                assert_eq!(page.bytes_read, (($w + len) * data_len) as u64);
                page.bytes_read
            });
            cases.push((stringify!($lib), $w, cursor_len, poll, audit));
        }}
    }
    reader!(control, 2, Source::agy_database(&path), |_, _, _| None);
    for width in [2, 3, 4, 8] {
        reader!(
            candidate,
            width,
            Source::agy_database(&path).agy_step_window(width),
            |p: &std::path::Path, edge, limits| -> Option<Run> {
                let t = Transcript::open(Source::agy_database(p).agy_step_window(width)).unwrap();
                Some(Box::new(move || {
                    t.content().verify_agy_steps(&edge, limits).unwrap()
                }))
            }
        );
    }
    for op in ["audit", "idle", "append"] {
        if op == "append" {
            insert(count);
        }
        // Reverse each pass to balance order. First two passes warm caches.
        for pass in 0..43 {
            for (name, width, cursor, poll, audit) in &cases {
                let run = if op == "audit" {
                    let Some(check) = audit else { continue };
                    check
                } else {
                    poll
                };
                let start = Instant::now();
                let bytes = run();
                let ns = start.elapsed().as_nanos();
                assert_eq!(
                    bytes,
                    ((width + usize::from(op == "append")) * data.len()) as u64
                );
                if pass >= 2 {
                    println!("{count},{size},{op},{name},{width},{cursor},{bytes},{pass},{ns}");
                }
            }
            cases.reverse();
        }
    }
}

fn main() {
    println!("rows,text_bytes,operation,build,width,cursor_bytes,blob_bytes,pass,ns");
    for (n, size) in [(32, 1024), (32768, 1024), (16, 1 << 20)] {
        trial(n, size);
    }
}
