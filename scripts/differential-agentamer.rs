// Built as an isolated consumer by differential.sh.
use agentamer::transcript::{Cursor, Kind, Limits, Source, Transcript};
use std::path::PathBuf;
use std::time::Instant;
fn main() {
    let dir = PathBuf::from(std::env::var_os("DIFFERENTIAL_DIR").unwrap());
    for (source, requests, last) in [
        (Source::codex(dir.join("codex.jsonl")), 2, (50, 15)),
        (Source::claude(dir.join("claude.jsonl")), 1, (20, 9)),
        (
            Source::agy_database(dir.join("1da2c199-0000-4000-a000-000000000001.db")),
            1,
            (56, 8),
        ),
    ] {
        let reader = Transcript::open(source).unwrap();
        let snap = reader.context_snapshot().unwrap();
        assert_eq!(snap.requests, requests);
        let expected = if requests == 2 { (150, 35) } else { last };
        assert_eq!(
            (snap.recorded.input, snap.recorded.output),
            (Some(expected.0), Some(expected.1))
        );
        let usage = snap.last_request.unwrap();
        assert_eq!((usage.input, usage.output), (Some(last.0), Some(last.1)));
        let mut cursor = Cursor::default();
        let mut compactions = 0;
        loop {
            let batch = reader.poll(&cursor, Limits::default()).unwrap();
            compactions += batch
                .events
                .iter()
                .filter(|e| matches!(e.kind, Kind::Compaction(_)))
                .count();
            cursor = batch.next;
            if !batch.more {
                break;
            }
        }
        assert_eq!(compactions, 1);
    }
    for _ in 0..3 {
        let start = Instant::now();
        let reader = Transcript::open(Source::codex(dir.join("large.jsonl"))).unwrap();
        let mut cursor = Cursor::default();
        let mut requests = 0;
        loop {
            let batch = reader.poll(&cursor, Limits::default()).unwrap();
            requests += batch
                .events
                .iter()
                .filter(|e| matches!(e.kind, Kind::Usage))
                .count();
            cursor = batch.next;
            if !batch.more {
                break;
            }
        }
        assert_eq!(requests, 10000);
        println!("Agentamer {:?}", start.elapsed());
    }
}
