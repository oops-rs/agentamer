// Built as an isolated consumer by differential.sh.
use agentamer::transcript::{ContextSnapshot, Cursor, Kind, Limits, Source, Transcript};
use std::path::PathBuf;
use std::time::Instant;
fn main() {
    let dir = PathBuf::from(std::env::var_os("DIFFERENTIAL_DIR").unwrap());
    for (source, requests, last, expected, components) in [
        (
            Source::codex(dir.join("codex.jsonl")),
            2,
            (50, 15),
            (150, 35),
            (None, None),
        ),
        (
            Source::claude(dir.join("claude.jsonl")),
            1,
            (20, 9),
            (20, 9),
            (Some(2), Some(8)),
        ),
        (
            Source::agy_database(dir.join("1da2c199-0000-4000-a000-000000000001.db")),
            1,
            (56, 8),
            (56, 8),
            (Some(2), Some(4)),
        ),
    ] {
        let reader = Transcript::open(source).unwrap();
        let snap = reader.context_snapshot().unwrap();
        assert_eq!(snap.requests, requests);
        assert_eq!(
            (snap.recorded.input, snap.recorded.output),
            (Some(expected.0), Some(expected.1))
        );
        let usage = snap.last_request.unwrap();
        assert_eq!((usage.input, usage.output), (Some(last.0), Some(last.1)));
        let mut cursor = Cursor::default();
        let mut compactions = 0;
        let mut incremental = ContextSnapshot::default();
        let limits = Limits {
            records: 1,
            ..Default::default()
        };

        loop {
            let batch = reader.poll(&cursor, limits).unwrap();
            for event in &batch.events {
                incremental.observe(event);
            }

            compactions += batch
                .events
                .iter()
                .filter(|e| matches!(e.kind, Kind::Compaction(_)))
                .count();
            cursor = serde_json::from_slice(&serde_json::to_vec(&batch.next).unwrap()).unwrap();
            if !batch.more {
                break;
            }
        }
        assert_eq!(compactions, 1);
        assert!(reader.poll(&cursor, limits).unwrap().events.is_empty());
        assert!(snap == incremental);
        assert_eq!((snap.recorded.creation, snap.recorded.cached), components);
    }
    // Missing last usage or a missing cache component cannot establish a charge.
    let totals = Transcript::open(Source::codex(dir.join("totals.jsonl")))
        .unwrap()
        .context_snapshot()
        .unwrap();
    assert_eq!(totals.requests, 0);
    assert_eq!(totals.recorded.input, None);
    assert_eq!(totals.reported.unwrap().input, Some(150));
    let partial = Transcript::open(Source::claude(dir.join("partial.jsonl")))
        .unwrap()
        .context_snapshot()
        .unwrap();
    assert_eq!(partial.recorded.uncached, Some(12));
    assert_eq!(partial.recorded.input, None);
    assert_eq!(partial.recorded.output, Some(9));
    assert_eq!(partial.recorded.cached, Some(8));
    assert_eq!(partial.recorded.creation, None);
    println!("three full and incremental comparisons and two partial-data controls passed");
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
