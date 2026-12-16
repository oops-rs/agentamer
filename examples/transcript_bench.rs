//! Local synthetic benchmark. See docs/transcript-benchmarks.md.
use agentamer::transcript::*;
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    hint::black_box,
    io::{BufWriter, Write},
    path::Path,
    time::Instant,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn generate(path: &Path, pairs: usize) -> Result<()> {
    let mut f = BufWriter::new(File::create(path)?);
    writeln!(
        f,
        r#"{{"type":"session_meta","payload":{{"id":"thread"}}}}"#
    )?;
    let output = "x".repeat(3860);
    for i in 0..pairs {
        writeln!(
            f,
            r#"{{"type":"token_usage_record","payload":{{"response_id":"r{i}","thread_id":"thread","usage":{{"input_tokens":10,"output_tokens":4}}}}}}"#
        )?;
        writeln!(
            f,
            r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"c{i}","output":"{output}"}}}}"#
        )?;
    }
    f.flush()?;
    Ok(())
}

#[derive(Default)]
struct Sample {
    cursor: Cursor,
    polls: usize,
    bytes: u64,
    events: usize,
    hashes: usize,
    diagnostics: usize,
}

fn scan(reader: &Transcript, start: &Cursor, mut observe: impl FnMut(&Event)) -> Result<Sample> {
    let mut s = Sample {
        cursor: start.clone(),
        ..Sample::default()
    };
    loop {
        let batch = reader.poll(&s.cursor, Limits::default())?;
        s.bytes += batch.bytes_read;
        s.polls += 1;
        s.events += batch.events.len();
        for event in &batch.events {
            observe(event);
            s.hashes += usize::from(event.fingerprint.is_some());
            s.diagnostics += usize::from(matches!(event.kind, Kind::Diagnostic(_)));
        }
        s.cursor = batch.next;
        if !batch.more {
            return Ok(s);
        }
        assert!(s.polls < 100_000);
    }
}

fn timed(name: &str, repeats: usize, mut f: impl FnMut() -> Result<Sample>) -> Result<Cursor> {
    let mut times = Vec::new();
    let mut last = Sample::default();
    for _ in 0..repeats {
        let now = Instant::now();
        last = black_box(f()?);
        times.push(now.elapsed().as_nanos());
    }
    times.sort_unstable();
    println!(
        "{name} {repeats} {:.2} {} {} {} {} {} {}",
        times[repeats / 2] as f64 / 1000.,
        last.polls,
        last.bytes,
        last.events,
        last.hashes,
        last.diagnostics,
        serde_json::to_vec(&last.cursor)?.len()
    );
    Ok(last.cursor)
}

fn json(dir: &Path, mib: usize) -> Result<()> {
    let path = dir.join("bench.jsonl");
    let pairs = mib * 256;
    generate(&path, pairs)?;
    let reader = Transcript::open(Source::codex(&path))?;
    println!("# JSONL {} bytes", path.metadata()?.len());
    let empty = Cursor::default();
    timed("first", 1, || scan(&reader, &empty, |_| {}))?;
    let end = timed("warm", 3, || scan(&reader, &empty, |_| {}))?;
    let now = Instant::now();
    let snapshot = reader.context_snapshot()?;
    println!(
        "# snapshot {} us {} requests",
        now.elapsed().as_micros(),
        snapshot.requests
    );
    assert_eq!(snapshot.requests, pairs as u64);
    timed("idle", 101, || scan(&reader, &end, |_| {}))?;
    retained()?;
    if mib != 100 {
        return Ok(());
    }
    let keyed = Transcript::open(Source::codex(&path).fingerprints([42; 32]))?;
    let keyed_end = scan(&keyed, &empty, |_| {})?.cursor;
    let mut f = OpenOptions::new().append(true).open(&path)?;
    let line = format!(
        r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"c","output":"{}"}}}}"#,
        "x".repeat(3860)
    );
    writeln!(f, "{line}")?;
    timed("one", 101, || scan(&reader, &end, |_| {}))?;
    for i in 0..99 {
        if i % 2 == 0 {
            writeln!(
                f,
                r#"{{"type":"token_usage_record","payload":{{"response_id":"new{}","thread_id":"thread","usage":{{"input_tokens":10,"output_tokens":4}}}}}}"#,
                i / 4
            )?;
        } else {
            writeln!(f, "{line}")?;
        }
    }
    let after = timed("hundred", 51, || scan(&reader, &end, |_| {}))?;
    let mut ids: HashSet<String> = (0..pairs).map(|i| format!("r{i}")).collect();
    // Remove only appended IDs between replays, outside the timed operation.
    let mut samples = Vec::new();
    for _ in 0..51 {
        for i in 0..25 {
            ids.remove(&format!("new{i}"));
        }
        let t = Instant::now();
        scan(&reader, &end, |e| {
            if e.kind == Kind::Usage
                && let Some(id) = &e.request_id
            {
                ids.insert(id.clone());
            }
        })?;
        samples.push(t.elapsed().as_nanos());
        assert_eq!(ids.len(), pairs + 25);
    }
    samples.sort_unstable();
    println!("# hundred + exact IDs {:.2} us", samples[25] as f64 / 1000.);
    timed("aggregate", 51, || {
        let mut state = snapshot.clone();
        let s = scan(&reader, &end, |e| {
            state.observe(e);
        })?;
        assert_eq!(black_box(state.requests), pairs as u64 + 25);
        Ok(s)
    })?;
    timed("keyed", 51, || scan(&keyed, &keyed_end, |_| {}))?;
    writeln!(
        f,
        r#"{{"type":"compacted","payload":{{"message":"summary","replacement_history":["{}"]}}}}"#,
        "x".repeat(4 << 20)
    )?;
    let next = timed("compacted", 5, || scan(&reader, &after, |_| {}))?;
    retained()?;
    writeln!(f, "{}", "x".repeat(9 << 20))?;
    let stale = timed("oversize", 5, || scan(&reader, &next, |_| {}))?;
    generate(&path, 1)?;
    timed("recover", 51, || {
        assert!(matches!(
            reader.poll(&stale, Limits::default()),
            Err(Error::Reset)
        ));
        scan(&reader, &empty, |_| {})
    })?;
    Ok(())
}
fn multi(dir: &Path) -> Result<()> {
    let mut sources = Vec::new();
    for i in 0..25 {
        let path = dir.join(format!("source{i}"));
        generate(&path, 256)?;
        let reader = Transcript::open(Source::codex(&path))?;
        let end = scan(&reader, &Cursor::default(), |_| {})?.cursor;
        sources.push((reader, end));
    }
    timed("idle25", 21, || {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = sources
                .iter()
                .map(|(r, c)| scope.spawn(|| r.poll(c, Limits::default())))
                .collect();
            let mut s = Sample::default();
            for job in jobs {
                let batch = job.join().expect("observer thread failed")?;
                s.polls += 1;
                s.events += batch.events.len();
                s.bytes += batch.bytes_read;
                s.cursor = batch.next;
            }
            Ok(s)
        })
    })?;
    Ok(())
}
// Optional OS sample between workloads. Never part of a timed poll.
fn retained() -> Result<()> {
    #[cfg(target_os = "macos")]
    if std::env::var_os("BENCH_RSS").is_some() {
        let output = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()?;
        if output.status.success() {
            println!(
                "# retained RSS {} KiB",
                std::str::from_utf8(&output.stdout)?.trim()
            );
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    println!("case repeats median_us polls bytes events hashes diagnostics cursor_bytes");
    for mib in [1, 10, 50, 100] {
        json(dir.path(), mib)?;
    }
    retained()?;
    multi(dir.path())?;
    database(dir.path())?;
    retained()?;
    Ok(())
}

fn database(dir: &Path) -> Result<()> {
    let path = dir.join("demo.db");
    // Only the synthetic producer opens writable connections.
    let mut writer = rusqlite::Connection::open(&path)?;
    writer.execute_batch("PRAGMA journal_mode=WAL;")?;
    writer.execute_batch(include_str!("../tests/agy_schema.sql"))?;
    // Step type 14, status 3, field 19 containing 65536 ASCII bytes in field 2.
    let mut payload = vec![8u8, 14, 32, 3, 154, 1, 132, 128, 4, 18, 128, 128, 4];
    payload.resize(payload.len() + 65536, b'x');
    let sql = "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (?,14,3,X'1804',?,0)";
    let tx = writer.transaction()?;
    for i in 0..1600 {
        tx.execute(sql, rusqlite::params![i, payload])?;
    }
    tx.commit()?;
    let reader = Transcript::open(Source::agy_database(path))?;
    let empty = Cursor::default();
    timed("db-first", 1, || scan(&reader, &empty, |_| {}))?;
    let end = timed("db-warm", 3, || scan(&reader, &empty, |_| {}))?;
    timed("db-idle", 51, || scan(&reader, &end, |_| {}))?;
    writer.execute(sql, rusqlite::params![1600, payload])?;
    timed("db-wal", 51, || scan(&reader, &end, |_| {}))?;
    Ok(())
}
