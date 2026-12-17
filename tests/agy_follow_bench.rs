#![cfg(all(feature = "transcript-agy", feature = "transcript-content"))]
//! Synthetic per-append cost of following an agy database. Run with
//! `cargo test --release --no-default-features --features
//! transcript-agy,transcript-content --test agy_follow_bench -- --ignored --nocapture`.
use agentamer::transcript::*;
use rusqlite::{Connection, params};
use std::time::{Duration, Instant};

fn var(mut n: usize, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn field(tag: usize, body: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    var(tag * 8 + 2, &mut out);
    var(body.len(), &mut out);
    out.extend_from_slice(body);
    out
}

// A completed user step with a 4,096-byte prompt, like the Senate workload.
fn user(db: &Connection, idx: i64) {
    let text = format!("{idx:08}").repeat(512);
    let payload = [vec![8, 14, 32, 3], field(19, &field(2, text.as_bytes()))].concat();
    db.execute(
        "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES(?,14,3,X'1804',?,0)",
        params![idx, payload],
    )
    .unwrap();
}

const PAGE: Limits = Limits {
    records: 64,
    bytes: 16 << 20,
    record_bytes: 8 << 20,
};

#[derive(Clone, Copy, Debug)]
enum Mode {
    // 0.3.1: reopen from a default cursor and page through every step.
    Rescan,
    // 0.3.1: poll from the retained cursor. Checks only the step window.
    Retained,
    // 0.3.2: poll_agy from the retained follow, including the prefix check.
    Follow,
}

fn measure(steps: i64, mode: Mode) -> (Duration, u64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    db.execute_batch("BEGIN").unwrap();
    for idx in 0..steps {
        user(&db, idx);
    }
    db.execute_batch("COMMIT").unwrap();
    let reader = Transcript::open(Source::agy_database(&path).expect_session("demo")).unwrap();
    let view = reader.content();
    let mut cursor = ContentCursor::default();
    loop {
        let page = view.poll(&cursor, PAGE).unwrap();
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    let mut follow = view.agy_follow(Some(steps as u64 - 1), PAGE).unwrap();
    follow = view.poll_agy(&follow, None, PAGE).unwrap().next;
    let rounds = 20;
    let mut total = Duration::ZERO;
    let mut bytes = 0;
    for round in 0..rounds {
        user(&db, steps + round);
        let start = Instant::now();
        let mut seen = 0;
        match mode {
            Mode::Rescan => {
                let mut scan = ContentCursor::default();
                loop {
                    let page = view.poll(&scan, PAGE).unwrap();
                    seen += page.records.len();
                    bytes += page.bytes_read;
                    scan = page.next;
                    if !page.more {
                        break;
                    }
                }
            }
            Mode::Retained => {
                let page = view.poll(&cursor, PAGE).unwrap();
                seen += page.records.len();
                bytes += page.bytes_read;
                cursor = page.next;
            }
            Mode::Follow => {
                let page = view.poll_agy(&follow, None, PAGE).unwrap();
                seen += page.records.len() - page.revised;
                bytes += page.bytes_read;
                follow = page.next;
            }
        }
        total += start.elapsed();
        assert!(seen >= 1);
    }
    (total / rounds as u32, bytes / rounds as u64)
}

#[test]
#[ignore = "timing"]
fn agy_append_cost() {
    for steps in [500, 2000] {
        for mode in [Mode::Rescan, Mode::Retained, Mode::Follow] {
            // Warm up once, then report the mean of a second run.
            measure(steps, mode);
            let (mean, bytes) = measure(steps, mode);
            println!(
                "steps={steps} mode={mode:?} mean_us={:.1} bytes_per_append={bytes}",
                mean.as_secs_f64() * 1e6
            );
        }
    }
}
