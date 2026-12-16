#[cfg(feature = "allocations")]
mod allocations;
#[cfg(feature = "projection")]
mod content;
mod reference;
use agentamer::transcript::*;
use rusqlite::{Connection, params};
use std::{
    fs::{File, OpenOptions},
    hint::black_box,
    io::{BufWriter, Write},
    time::Instant,
};

struct Case {
    format: String,
    n: usize,
    width: usize,
    tools: bool,
}

fn varint(mut n: usize) -> Vec<u8> {
    let mut v = vec![];
    while n >= 128 {
        v.push(n as u8 | 128);
        n >>= 7;
    }
    v.push(n as u8);
    v
}

fn field(tag: usize, value: &[u8]) -> Vec<u8> {
    [varint(tag * 8 + 2), varint(value.len()), value.to_owned()].concat()
}
impl Case {
    fn source(&self) -> Source {
        match self.format.as_str() {
            "agy" => Source::agy_database("demo.db"),
            "codex" => Source::codex("demo.jsonl"),
            "claude" => Source::claude("demo.jsonl"),
            _ => panic!(),
        }
    }
    // Width zero selects mixed messages and results around common boundaries.
    fn is_tool(&self, i: usize) -> bool {
        self.tools || (self.width == 0 && i % 2 == 1)
    }
    fn payload(&self, i: usize) -> String {
        let width = if self.width == 0 {
            [16, 31, 64, 257, 4095, 8193, 32767, 65537][i % 8]
        } else {
            self.width
        };
        format!("{i:08}{}", "x".repeat(width - 8))
    }
    fn fixture(&self, append: bool) {
        let range = if append {
            self.n..self.n + 1
        } else {
            0..self.n
        };
        if self.format == "agy" {
            let mut db = Connection::open("demo.db").unwrap();
            if !append {
                db.execute_batch(include_str!("../../../tests/agy_schema.sql"))
                    .unwrap();
            }
            let tx = db.transaction().unwrap();
            for i in range {
                let payload = self.payload(i);
                let (kind, meta, data) = if self.is_tool(i) {
                    let call = [field(1, format!("c{i}").as_bytes()), field(2, b"demo")].concat();
                    (
                        132,
                        field(4, &call),
                        [
                            vec![8, 132, 1, 32, 3],
                            field(140, &field(2, &field(1, payload.as_bytes()))),
                        ]
                        .concat(),
                    )
                } else {
                    (
                        14,
                        vec![24, 4],
                        [vec![8, 14, 32, 3], field(19, &field(2, payload.as_bytes()))].concat(),
                    )
                };
                tx.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES (?,?,3,?,?,0)",params![i as i64,kind,meta,data]).unwrap();
            }
            tx.commit().unwrap();
        } else {
            let mut f = BufWriter::new(
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(!append)
                    .append(append)
                    .open("demo.jsonl")
                    .unwrap(),
            );
            if !append && self.format == "codex" {
                writeln!(
                    f,
                    r#"{{"type":"session_meta","payload":{{"id":"thread"}}}}"#
                )
                .unwrap();
            }
            for i in range {
                let s = self.payload(i);
                if self.is_tool(i) && self.format == "codex" {
                    writeln!(f,r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"c{i}","output":"{s}"}}}}"#).unwrap();
                } else if self.is_tool(i) {
                    writeln!(f,r#"{{"type":"user","sessionId":"thread","uuid":"m{i}","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"c{i}","content":"{s}"}}]}}}}"#).unwrap();
                } else if self.format == "codex" {
                    writeln!(f,r#"{{"type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{s}"}}]}}}}"#).unwrap();
                } else {
                    writeln!(f,r#"{{"type":"user","sessionId":"thread","uuid":"m{i}","message":{{"role":"user","content":[{{"type":"text","text":"{s}"}}]}}}}"#).unwrap();
                }
            }
            f.flush().unwrap();
        }
    }
    fn truncate(&self) {
        if self.format == "agy" {
            Connection::open("demo.db")
                .unwrap()
                .execute("DELETE FROM steps WHERE idx>0", [])
                .unwrap();
        } else {
            File::create("demo.jsonl").unwrap();
        }
    }
}
#[derive(Default)]
struct Stats {
    count: usize,
    bytes: u64,
}
fn rss() -> u64 {
    // SAFETY: getrusage initializes this plain C struct on success.
    unsafe {
        let mut r = std::mem::MaybeUninit::uninit();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, r.as_mut_ptr()), 0);
        r.assume_init().ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 }
    }
}
fn measure<T>(op: &str, reps: usize, expected: usize, mut f: impl FnMut() -> (Stats, T)) -> T {
    let mut last = None;
    for i in 0..reps {
        drop(last.take());
        #[cfg(feature = "allocations")]
        allocations::start();
        let t = Instant::now();
        let (stats, result) = black_box(f());
        let ns = t.elapsed().as_nanos();
        assert_eq!(stats.count, expected);
        print!("{op},{i},{ns},{},{},{}", stats.count, stats.bytes, rss());
        #[cfg(feature = "allocations")]
        allocations::report();
        println!();
        last = Some(result);
    }
    last.unwrap()
}
fn metadata(c: &Case) {
    let reader = Transcript::open(c.source()).unwrap();
    let scan = |start: &Cursor| {
        let mut cursor = start.clone();
        let mut stats = Stats::default();
        loop {
            let b = reader.poll(&cursor, Limits::default()).unwrap();
            stats.bytes += b.bytes_read;
            for e in black_box(&b.events) {
                match e.kind {
                    Kind::Message(Role::User) if !c.is_tool(stats.count) => stats.count += 1,
                    Kind::ToolResult if c.is_tool(stats.count) => stats.count += 1,
                    Kind::ToolCall if c.is_tool(stats.count) && c.format == "agy" => (),
                    Kind::SessionStarted | Kind::Metadata => (),
                    _ => panic!("unexpected event {:?} at {}", e.kind, e.position),
                }
            }
            cursor = b.next;
            if !b.more {
                return (stats, cursor);
            }
        }
    };
    let end = measure("replay", 21, c.n, || scan(&Cursor::default()));
    measure("idle", 51, 0, || scan(&end));
    c.fixture(true);
    let stale = measure("append", 51, 1, || scan(&end));
    c.truncate();
    measure("reset", 51, 0, || {
        assert!(matches!(
            reader.poll(&stale, Limits::default()),
            Err(Error::Reset)
        ));
        (Stats::default(), ())
    });
}
fn main() {
    assert_eq!(
        std::env::current_dir().unwrap(),
        std::path::PathBuf::from(std::env::var_os("CONTENT_BENCH_TMP").expect("use run.py"))
    );
    let args: Vec<_> = std::env::args().collect();
    let c = Case {
        format: args[2].clone(),
        n: args[3].parse().unwrap(),
        width: args[4].parse().unwrap(),
        tools: args[5] == "tools",
    };
    match args[1].as_str() {
        #[cfg(feature = "projection")]
        "content" => content::run(&c),
        "generate" => c.fixture(false),
        "reference" => reference::run(&c),
        "metadata" => metadata(&c),
        _ => panic!(),
    }
}
