// Copied by differential.sh into a temporary, pinned Senate source archive.
use super::*;
use serde_json::json;
use std::io::Write;
use std::time::Instant;
#[allow(dead_code)]
#[path = "fixture.rs"]
mod fixture;

fn jsonl(path: &Path, records: Vec<Value>) {
    let mut f = File::create(path).unwrap();
    for mut value in records {
        value["timestamp"] = json!("2026-01-01T00:00:00Z");
        writeln!(f, "{value}").unwrap();
    }
}

fn check(points: Vec<crate::stats::Usage>, expected: (i64, i64)) {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(crate::stats::SCHEMA).unwrap();
    let mut scan = crate::stats::Scan::default();
    for point in points {
        scan.usage(&db, "fixture", point).unwrap();
    }
    let actual = db
        .query_row(
            "SELECT sum(input),sum(output) FROM stat_points",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(expected, actual);
}

#[test]
fn synthetic() {
    let dir = PathBuf::from(std::env::var_os("DIFFERENTIAL_DIR").unwrap());
    let path = dir.join("codex.jsonl");
    let count = |input, output, last, out| json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":output},"last_token_usage":{"input_tokens":last,"output_tokens":out}}}});
    jsonl(
        &path,
        vec![
            json!({"type":"session_meta","payload":{"id":fixture::ID}}),
            count(100, 20, 100, 20),
            count(100, 20, 100, 20),
            json!({"type":"compacted","payload":{"message":"summary"}}),
            json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
            count(150, 35, 50, 15),
        ],
    );
    let path = dir.join("claude.jsonl");
    let assistant = |id, out, side| json!({"type":"assistant","sessionId":fixture::ID,"isSidechain":side,"uuid":id,"message":{"id":"msg_fixture","model":"example","content":[{"type":"text","text":"example"}],"usage":{"input_tokens":10,"cache_creation_input_tokens":2,"cache_read_input_tokens":8,"output_tokens":out}}});
    jsonl(
        &path,
        vec![
            assistant("a", 6, false),
            assistant("b", 9, false),
            assistant("c", 30, true),
            json!({"type":"system","sessionId":fixture::ID,"subtype":"compact_boundary"}),
            json!({"type":"user","sessionId":fixture::ID,"isCompactSummary":true,"message":{"content":"summary"}}),
        ],
    );
    for (file, runtime, expected) in [
        ("codex.jsonl", Runtime::Codex, (150, 35)),
        ("claude.jsonl", Runtime::Claude, (20, 9)),
    ] {
        let mut t = Transcript::open(dir.join(file), runtime).unwrap();
        t.usage = Some(vec![]);
        let page = t.page(TimelineDirection::Tail, None, 100).unwrap();
        assert_eq!(
            page.items
                .iter()
                .filter(|i| matches!(i.kind, TimelineKind::Notice { .. }))
                .count(),
            2
        );
        check(t.usage.unwrap(), expected);
    }
    // Negative controls from the shapes in tests/suite/stats.rs.
    let mut totals = count(150, 35, 50, 15);
    totals["payload"]["info"]
        .as_object_mut()
        .unwrap()
        .remove("last_token_usage");
    let mut partial = assistant("d", 9, false);
    partial["message"]["usage"]["input_tokens"] = json!(12); // Match suite/stats.rs.
    partial["message"]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("cache_creation_input_tokens");
    for (name, record, runtime, expected) in [
        ("totals.jsonl", totals, Runtime::Codex, (150, 35)),
        ("partial.jsonl", partial, Runtime::Claude, (20, 9)),
    ] {
        let path = dir.join(name);
        jsonl(&path, vec![record]);
        let mut t = Transcript::open(path, runtime).unwrap();
        t.usage = Some(vec![]);
        t.page(TimelineDirection::Tail, None, 100).unwrap();
        check(t.usage.unwrap(), expected);
    }
    use fixture::{field, number};
    let path = dir.join(format!("{}.db", fixture::ID));
    let db = fixture::create(&path);
    fixture::user(&db, 0, 4, "fixture");
    fixture::step(&db, 1, 23, 3, 2, vec![], field(30, ""));
    let counts = [
        number(2, 50),
        number(3, 8),
        number(4, 2),
        number(5, 4),
        number(6, 24),
        number(9, 3),
        number(10, 5),
        field(11, "gen"),
    ]
    .concat();
    let generation = [field(1, field(4, counts)), number(2, 0)].concat();
    db.execute(
        "INSERT INTO gen_metadata(idx,data) VALUES(0,?1)",
        [generation],
    )
    .unwrap();
    check(agy::stats_usage(&path, &mut None).unwrap(), (56, 8));
    let page = agy::page_for(&path, TimelineDirection::Tail, None, 100, None).unwrap();
    assert_eq!(page.items.len(), 2);
    let path = dir.join("large.jsonl");
    let mut f = std::io::BufWriter::new(File::create(&path).unwrap());
    writeln!(
        f,
        "{}",
        json!({"type":"session_meta","payload":{"id":fixture::ID}})
    )
    .unwrap();
    for i in 1..=10000 {
        let mut record = count(i * 100, i * 20, 100, 20);
        record["timestamp"] = json!("2026-01-01T00:00:00Z");
        record["padding"] = json!("x".repeat(1000));
        writeln!(f, "{record}").unwrap();
    }
    drop(f);
    for _ in 0..3 {
        let start = Instant::now();
        let mut t = Transcript::open(path.clone(), Runtime::Codex).unwrap();
        t.usage = Some(vec![]);
        let end = t.snapshot_len().unwrap();
        assert!(t.next(end).unwrap().is_none());
        assert_eq!(t.usage.unwrap().len(), 10000);
        println!("Senate {end} bytes {:?}", start.elapsed());
    }
}
