use agentamer::transcript::*;
use std::{io::Write, time::Instant};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let mib: usize = args[1].parse().unwrap();
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let row = format!(
        "{{\"type\":\"user\",\"message\":{{\"content\":\"{}\"}}}}\n",
        "z".repeat(960)
    );
    let batch = row.repeat(1024);
    for _ in 0..mib {
        file.write_all(batch.as_bytes()).unwrap();
    }
    let source = Source::claude(file.path());
    #[cfg(feature = "strict")]
    let source = source.verify_jsonl_prefix();
    let t = Transcript::open(source).unwrap();
    let view = t.content();
    let limits = Limits::default();
    let mut cursor = view.at_end(limits).unwrap();
    println!("mode,bytes,iteration,micros,logical");
    for i in 0..31 {
        for mode in ["idle", "append"] {
            if mode == "append" {
                file.write_all(row.as_bytes()).unwrap();
            }
            let start = Instant::now();
            let page = view.poll(&cursor, limits).unwrap();
            let us = start.elapsed().as_secs_f64() * 1e6;
            assert_eq!(page.records.len(), usize::from(mode == "append"));
            println!(
                "{mode},{},{i},{us:.3},{}",
                cursor.line_boundary().unwrap(),
                page.bytes_read
            );
            cursor = page.next;
        }
    }
}
