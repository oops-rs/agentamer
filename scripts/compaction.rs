//! Spawned once per observed boundary, then again to verify an idle restart.
use agentamer::transcript::*;
use std::{env, fs, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    let codex = args[1] == "codex";
    let source = if codex {
        Source::codex(&args[2])
    } else {
        Source::claude(&args[2])
    };
    let reader = Transcript::open(source.expect_session(&args[3]))?;
    let path = Path::new(&args[4]);
    let round: u64 = args[5].parse()?;
    let (mut cursor, mut stats): (Cursor, ContextSnapshot) = if round == 1 {
        Default::default()
    } else {
        serde_json::from_slice(&fs::read(path)?)?
    };
    let expected = if codex { 5 } else { 3 };
    let limits = Limits {
        records: 1,
        ..Limits::default()
    };
    loop {
        let batch = reader.poll(&cursor, limits)?;
        if round == 4 {
            assert!(batch.events.is_empty());
        }
        for e in &batch.events {
            stats.observe(e);
            if let Kind::Compaction(k) = e.kind {
                assert_eq!(k, CompactionKind::Full);
                assert_eq!(stats.compactions, round);
                assert_eq!(stats.requests, if codex { round * 2 } else { round });
                assert_eq!(stats.recorded.input, Some(stats.requests * 37));
                println!(
                    "boundary {round} position={} requests={}",
                    e.position, stats.requests
                );
            }
        }
        cursor = batch.next;
        if stats.compactions == round || !batch.more {
            break;
        }
    }
    assert_eq!(stats.compactions, round.min(2));
    if round >= 3 {
        let full = reader.context_snapshot()?;
        assert!(stats == full, "incremental aggregate differs");
        assert!(stats.session_id.as_deref() == Some(&args[3]));
        assert_eq!(stats.requests, expected);
        assert_eq!(stats.recorded.input, Some(expected * 37));
        assert_eq!(stats.recorded.output, Some(expected * 3));
        assert_eq!(stats.counter_resets, 0);
        let last = stats.last_compaction.as_ref().unwrap();
        assert_eq!((last.before, last.after), (Some(37), Some(37)));
        println!(
            "round {round}: requests={} input={} diagnostics={}",
            stats.requests,
            expected * 37,
            stats.diagnostics
        );
    }
    fs::write(path, serde_json::to_vec(&(cursor, stats))?)?;
    Ok(())
}
