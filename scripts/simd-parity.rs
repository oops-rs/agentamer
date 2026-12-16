// One public API call per process. Preserve serde's original field order on the wire.
use agentamer::transcript::*;
use serde_json::{Value, json};
use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    if let Err(error) = run(&input) {
        println!("{}", json!({"error":format!("{error:?}")}));
    }
}

fn run(input: &str) -> Result<(), Error> {
    let args: Vec<_> = std::env::args().collect();
    let path = &args[2];
    let source = match args[1].as_str() {
        "codex" => Source::codex(path),
        "claude" => Source::claude(path),
        "agy" => Source::agy_database(path).expect_session("demo"),
        _ => unreachable!(),
    };
    let t = Transcript::open(source.fingerprints([42; 32]))?;
    let limits = Limits {
        records: args[4].parse().unwrap(),
        ..Limits::default()
    };
    let event = |e: &Event| json!([e.position, e.index, format!("{:?}", e.kind), e.fingerprint]);
    if args[3] == "meta" {
        let cursor = serde_json::from_str(input).unwrap_or_else(|_| {
            assert!(input.is_empty());
            Cursor::default()
        });
        let p = t.poll(&cursor, limits)?;
        println!(
            "{}",
            serde_json::to_string(&(
                p.next,
                None::<Cursor>,
                p.more,
                p.pending,
                p.bytes_read,
                p.events.iter().map(event).collect::<Vec<_>>()
            ))
            .unwrap()
        );
        return Ok(());
    }
    let reader = t.content();
    let p = match (args[3].as_str(), input.is_empty()) {
        ("reverse", true) => reader.latest(limits),
        ("reverse", false) => reader.before(&serde_json::from_str(input).unwrap(), limits),
        ("forward", true) => reader.poll(&ContentCursor::default(), limits),
        ("forward", false) => reader.poll(&serde_json::from_str(input).unwrap(), limits),
        _ => unreachable!(),
    }?;
    let rows: Vec<Value> = p
        .records
        .iter()
        .map(|r| {
            let blocks: Vec<_> = r
                .blocks
                .iter()
                .map(|b| match b {
                    Block::Text(s) => ("text", s),
                    Block::Arguments(s) => ("args", s),
                    _ => panic!("unexpected fixture block"),
                })
                .collect();
            json!([event(&r.event), blocks])
        })
        .collect();
    println!(
        "{}",
        serde_json::to_string(&(p.next, p.earlier, p.more, p.pending, p.bytes_read, rows)).unwrap()
    );
    Ok(())
}
