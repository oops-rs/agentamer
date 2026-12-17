use agentamer::transcript::*;
use std::{
    env,
    ffi::CString,
    io::{self, Write},
    time::Instant,
};

#[repr(C)]
#[derive(Default)]
struct Counts {
    reads: u64,
    bytes: u64,
    allocations: u64,
    requested: u64,
    live_delta: i64,
    peak_delta: i64,
}

#[derive(Default)]
struct Scan {
    logical: u64,
    events: usize,
    records: usize,
    text: usize,
    pages: usize,
    reset: bool,
}

impl Scan {
    fn content(&mut self, records: &[ContentRecord]) {
        self.records += records.len();
        for record in records {
            for block in &record.blocks {
                if let Block::Text(t) = block {
                    self.text += t.len();
                }
            }
        }
    }
}

fn pair(reader: &Transcript) -> Scan {
    let mut scan = Scan::default();
    let mut cursor = Cursor::default();
    loop {
        let page = reader.poll(&cursor, Limits::default()).unwrap();
        scan.events += page.events.len();
        scan.logical += page.bytes_read;
        scan.pages += 1;
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    let mut cursor = ContentCursor::default();
    loop {
        let page = reader.content().poll(&cursor, Limits::default()).unwrap();
        scan.content(&page.records);
        scan.logical += page.bytes_read;
        scan.pages += 1;
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    scan
}

#[cfg(feature = "joint")]
fn joint(reader: &Transcript) -> Scan {
    let mut scan = Scan::default();
    let mut cursor = BothCursor::default();
    loop {
        let page = reader
            .content()
            .poll_both(&cursor, Limits::default())
            .unwrap();
        scan.events += page.metadata.events.len();
        scan.content(&page.content.records);
        scan.logical += page.bytes_read;
        scan.pages += 1;
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    scan
}

// Untimed, separate process. Compare whole projections even if page boundaries differ.
#[cfg(feature = "joint")]
fn verify(reader: &Transcript) {
    let limits = Limits::default();
    let mut cursor = BothCursor::default();
    let (mut events, mut records) = (Vec::new(), Vec::new());
    loop {
        let page = reader.content().poll_both(&cursor, limits).unwrap();
        events.extend(page.metadata.events);
        records.extend(page.content.records);
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    let mut events = events.into_iter();
    let mut cursor = Cursor::default();
    loop {
        let page = reader.poll(&cursor, limits).unwrap();
        for event in page.events {
            assert!(events.next() == Some(event));
        }
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    assert!(events.next().is_none());
    let mut records = records.into_iter();
    let mut cursor = ContentCursor::default();
    loop {
        let page = reader.content().poll(&cursor, limits).unwrap();
        for record in page.records {
            assert!(records.next() == Some(record));
        }
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    assert!(records.next().is_none());
}

fn follow(reader: &Transcript, cursor: &mut AgyFollow) -> Scan {
    let mut scan = Scan::default();
    loop {
        scan.pages += 1;
        match reader.content().poll_agy(cursor, None, Limits::default()) {
            Ok(page) => {
                scan.logical += page.bytes_read;
                scan.content(&page.records);
                *cursor = page.next;
                if !page.more {
                    break;
                }
            }
            Err(Error::Reset) => {
                scan.reset = true;
                break;
            }
            Err(err) => panic!("{err:?}"),
        }
    }
    scan
}

fn usage() -> (i64, i64) {
    unsafe {
        let mut u = std::mem::zeroed::<libc::rusage>();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut u), 0);
        let micros = |v: libc::timeval| v.tv_sec * 1_000_000 + i64::from(v.tv_usec);
        (micros(u.ru_utime) + micros(u.ru_stime), u.ru_maxrss)
    }
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let path = &args[1];
    let op = args[3].as_str();
    let reader = Transcript::open(match args[2].as_str() {
        "agy" => Source::agy_database(path),
        "claude" => Source::claude(path),
        "codex" => Source::codex(path),
        _ => unreachable!(),
    })
    .unwrap();
    #[cfg(feature = "joint")]
    if op == "verify" {
        return verify(&reader);
    }
    let mut cursor = AgyFollow::default();
    if !matches!(op, "catchup" | "joint" | "pair") {
        let initial = follow(&reader, &mut cursor);
        assert!(!initial.reset && initial.records == args[4].parse::<usize>().unwrap());
        if op == "restart" {
            cursor = serde_json::from_slice(&serde_json::to_vec(&cursor).unwrap()).unwrap();
        }
    }
    let repeats = if op == "churn" { 40 } else { 1 };
    for _ in 0..repeats {
        if !matches!(op, "catchup" | "joint" | "pair") {
            println!("ready");
            io::stdout().flush().unwrap();
            assert!(io::stdin().read_line(&mut String::new()).unwrap() > 0);
        }
        measure(&reader, &mut cursor, path, op);
    }
}

fn measure(reader: &Transcript, cursor: &mut AgyFollow, path: &str, op: &str) {
    let path = CString::new(path.as_bytes()).unwrap();
    let mut counts = Counts::default();
    type Phase = unsafe extern "C" fn(*mut Counts, *const libc::c_char);
    // counters.c borrows these pointers only until the second call.
    let phase = unsafe {
        let sym = libc::dlsym(libc::RTLD_DEFAULT, c"plan_c_count_phase".as_ptr());
        (!sym.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Phase>(sym))
    };
    let cpu = usage().0;
    let start = Instant::now();
    if let Some(mark) = phase {
        unsafe { mark(&mut counts, path.as_ptr()) }
    }
    let scan = match op {
        "pair" => pair(reader),
        #[cfg(feature = "joint")]
        "joint" => joint(reader),
        _ => follow(reader, cursor),
    };
    if let Some(mark) = phase {
        unsafe { mark(std::ptr::null_mut(), std::ptr::null()) }
    }
    let elapsed = start.elapsed().as_nanos() as u64;
    let (end, rss) = usage();
    println!(
        "{}",
        serde_json::json!({
            "wall_ns":elapsed,"cpu_us":end-cpu,"rss":rss,"logical":scan.logical,
            "events":scan.events,"records":scan.records,"text":scan.text,"pages":scan.pages,
            "reset":scan.reset,"reads":counts.reads,"bytes":counts.bytes,
            "allocations":counts.allocations,"requested":counts.requested,"peak_delta":counts.peak_delta,"counted":phase.is_some()
        })
    );
}
