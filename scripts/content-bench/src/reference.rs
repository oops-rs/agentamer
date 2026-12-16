use super::*;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};

// Independent decoder for the generated type-14 and type-132 step layouts.
fn length(input: &mut &[u8]) -> usize {
    let mut n = 0;
    for shift in (0..32).step_by(7) {
        let (&b, tail) = input.split_first().unwrap();
        *input = tail;
        n |= ((b & 127) as usize) << shift;
        if b < 128 {
            return n;
        }
    }
    panic!("invalid length")
}
fn inner<'a>(data: &'a [u8], tag: &[u8]) -> &'a [u8] {
    let mut nested = data.strip_prefix(tag).unwrap();
    assert_eq!(length(&mut nested), nested.len());
    nested
}
fn decode(data: &[u8], tools: bool) -> String {
    let text = if tools {
        inner(
            inner(inner(data, &[8, 132, 1, 32, 3, 226, 8]), &[18]),
            &[10],
        )
    } else {
        inner(inner(data, &[8, 14, 32, 3, 154, 1]), &[18])
    };
    std::str::from_utf8(text).unwrap().to_owned()
}
pub fn run(c: &Case) {
    let scan = |verify: bool, hash: bool, copy: bool| {
        let mut stats = Stats::default();
        let mut emit = |text: String| {
            if verify {
                assert!(text == c.payload(stats.count));
            }
            black_box(text);
            stats.count += 1;
        };
        if c.format == "agy" {
            let db =
                Connection::open_with_flags("demo.db", rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            let mut query = db
                .prepare("SELECT step_payload FROM steps ORDER BY idx")
                .unwrap();
            let mut rows = query.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let data = row.get_ref(0).unwrap().as_blob().unwrap();
                stats.bytes += data.len() as u64;
                if hash {
                    black_box(Sha256::digest(data));
                }
                if copy {
                    emit(decode(&black_box(data.to_owned()), c.tools));
                } else {
                    emit(decode(data, c.tools));
                }
            }
        } else {
            let mut file = BufReader::new(File::open("demo.jsonl").unwrap());
            let mut line = Vec::new();
            while file.read_until(b'\n', &mut line).unwrap() != 0 {
                stats.bytes += line.len() as u64;
                let mut v: serde_json::Value = serde_json::from_slice(&line).unwrap();
                line.clear();
                if v["type"] == "session_meta" {
                    continue;
                }
                let field = if c.format == "claude" {
                    "message"
                } else {
                    "payload"
                };
                let value = if c.tools && c.format == "codex" {
                    v[field]["output"].take()
                } else if c.tools {
                    v[field]["content"][0]["content"].take()
                } else {
                    assert_eq!(v[field]["role"], "user");
                    v[field]["content"][0]["text"].take()
                };
                let serde_json::Value::String(text) = value else {
                    panic!()
                };
                emit(text);
            }
        }
        (stats, ())
    };
    measure("replay", 21, c.n, || scan(false, false, false));
    if c.format == "agy" {
        measure("copy", 21, c.n, || scan(false, false, true));
        measure("hash", 21, c.n, || scan(false, true, false));
    }
    assert_eq!(scan(true, false, false).0.count, c.n);
}
