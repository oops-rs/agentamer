// Independent consumer. Allocation instrumentation lives outside the SDK.

use agentamer::portable::*;
use agentamer::transcript::*;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

struct Counting;
static LIVE: AtomicU64 = AtomicU64::new(0);
static COUNT: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        LIVE.fetch_add(l.size() as u64, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as u64, Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;
fn stats() -> (i64, i64) {
    let mut r = std::mem::MaybeUninit::uninit();
    // getrusage initializes the whole structure on success.
    let r = unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, r.as_mut_ptr()), 0);
        r.assume_init()
    };
    let us = |t: libc::timeval| t.tv_sec * 1000000 + t.tv_usec as i64;
    (us(r.ru_utime) + us(r.ru_stime), r.ru_maxrss)
}

const S: Scope = Scope {
    conversation: 1,
    branch: 1,
    epoch: 1,
};

struct AllowFixture;

impl Policy for AllowFixture {
    fn approve(&self, _: Target, i: &Item) -> bool {
        i.slot().key.id % 97 != 0
    }
}

#[derive(Default)]
struct Scan {
    cursor: ContentCursor,
    count: u64,
    epoch: u64,

    index: Option<HandoffIndex>,
}
impl Scan {
    fn read(&mut self, t: &Transcript, end: u64) -> u64 {
        let mut bytes = 0;
        while self.count < end {
            let limit = Limits {
                records: ((end - self.count) as usize).min(512),
                ..Default::default()
            };
            let page = t.content().poll(&self.cursor, limit).expect("page");
            assert!(!page.records.is_empty());
            self.cursor = page.next;
            bytes += page.bytes_read;
            for r in page.records {
                self.count += 1;

                {
                    let id = self.count;
                    let slot = Slot {
                        scope: Scope {
                            epoch: self.epoch,
                            ..S
                        },
                        key: Key { id, revision: 1 },
                        order: id,
                        turn: id.div_ceil(2),
                        completion: Completion::Completed,
                    };
                    assert_eq!(
                        self.index
                            .get_or_insert_with(|| HandoffIndex::new(slot.scope))
                            .observe(slot, 1, 1, &r, Mapping::Original),
                        Change::Inserted
                    );
                }
                std::hint::black_box(r);
            }
        }
        bytes
    }
}

fn receipt(scope: Scope, n: u64, case: &str) -> Receipt {
    let mut r = Receipt::new(Target {
        scope,
        instance: 2,
        generation: 1,
    });
    if matches!(case, "sparse" | "populated" | "revision") {
        let keys: Vec<_> = (1..=2 * n - 2)
            .filter(|i| {
                i % 97 != 0
                    && if case == "sparse" {
                        i % 10 == 0
                    } else {
                        i % 50 != 0
                    }
            })
            .map(|id| Key { id, revision: 1 })
            .collect();
        r.confirm_native(r.fence(), &keys).expect("coverage");
    }
    r
}
fn revise(index: &mut HandoffIndex, rev: u64) {
    let slot = Slot {
        scope: index.scope(),
        key: Key {
            id: 1,
            revision: rev,
        },
        order: 1,
        turn: 1,
        completion: Completion::Interrupted,
    };
    let item = Item::V1 {
        slot,
        origin: Origin {
            source: 1,
            generation: 1,
            position: 0,
            index: 0,
        },
        body: Body::Visible(Speaker::User, format!("edited 修订 {rev}")),
    };
    assert_eq!(index.apply(item, Mapping::Original), Change::Revised)
}
fn hash(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0u64, |v, b| v.wrapping_mul(31).wrapping_add(*b as u64))
}
fn main() {
    let a: Vec<_> = std::env::args().collect();
    let n = a[2].parse::<u64>().expect("turns");
    let case = a[3].as_str();
    let mode = a[4].as_str();
    let reader = Transcript::open(Source::codex(&a[1])).expect("open");
    let mut scan = Scan::default();
    let append = !matches!(case, "reset" | "revision" | "static");
    scan.read(&reader, 2 * n - if append { 2 } else { 0 });
    let mut r = receipt(scan.index.as_ref().unwrap().scope(), n, case);
    for iteration in 0..6 {
        let start_cpu = stats().0;
        COUNT.store(0, Relaxed);
        BYTES.store(0, Relaxed);
        let start = Instant::now();
        let logical = match case {
            "reset" => {
                let scope = scan.index.as_mut().unwrap().reset().unwrap();
                scan.epoch = scope.epoch;
                scan.cursor = ContentCursor::default();
                scan.count = 0;
                r = receipt(scope, n, case);
                scan.read(&reader, 2 * n)
            }
            "revision" => {
                revise(scan.index.as_mut().unwrap(), iteration + 2);
                0
            }
            "static" => 0,
            _ => scan.read(&reader, 2 * (n + iteration)),
        };
        let prep = (
            start.elapsed().as_nanos(),
            stats().0 - start_cpu,
            COUNT.load(Relaxed),
            BYTES.load(Relaxed),
        );
        let index = scan.index.as_ref().unwrap();
        let target = r.fence().target;
        #[cfg(feature = "new")]
        let mut payloads = Vec::with_capacity(1);
        for mut c in [0, 1] {
            c ^= iteration % 2;
            let channel = if c == 0 {
                Channel::Native
            } else {
                Channel::Inline
            };
            let live = LIVE.load(Relaxed);
            let cpu = stats().0;
            COUNT.store(0, Relaxed);
            BYTES.store(0, Relaxed);
            let start = Instant::now();
            #[cfg(feature = "new")]
            let (p, omitted) = {
                let (p, iter) = index
                    .select(
                        target,
                        r.coverage(),
                        channel,
                        "本轮 👋",
                        Budget::default(),
                        &AllowFixture,
                    )
                    .unwrap();
                let o = match mode {
                    "lazy" => None,
                    "stream" => Some(iter.map(std::hint::black_box).count()),
                    "eager" => {
                        let list: Vec<_> = iter.collect();
                        let n = list.len();
                        payloads.push(list);
                        Some(n)
                    }
                    _ => panic!(),
                };
                (p, o)
            };
            #[cfg(not(feature = "new"))]
            let (p, omitted) = {
                let p = index
                    .plan(
                        target,
                        r.coverage(),
                        channel,
                        "本轮 👋",
                        Budget::default(),
                        &AllowFixture,
                    )
                    .unwrap();
                let count = p.omitted().len();
                (p, Some(count))
            };
            let wall = start.elapsed().as_nanos();
            let retained = LIVE.load(Relaxed) - live;
            let calls = COUNT.load(Relaxed);
            let bytes = BYTES.load(Relaxed);
            let (cpu_end, rss) = stats();
            assert_eq!(p.bytes(), p.encoded().len());
            assert!(p.bytes() <= 64000 && p.tokens() <= 16000);
            let selected = p.selected();
            assert!(
                selected
                    .iter()
                    .all(|k| k.id % 97 != 0 && !r.coverage().contains(*k))
            );
            let hash = hash(p.encoded().as_bytes());
            let nitems = selected.len();
            let wire = p.bytes();
            let missing = omitted.map_or(-1, |v| v as i64);
            println!(
                "{n},{case},{mode},{iteration},{channel:?},{wall},{},{calls},{bytes},{retained},{live},{rss},{logical},{wire},{nitems},{missing},{hash},{},{},{},{}",
                cpu_end - cpu,
                prep.0,
                prep.1,
                prep.2,
                prep.3
            );
            #[cfg(feature = "new")]
            payloads.clear();
            // Rebuild from scratch after both timers on the final iteration below.
        }
    }
    let mut rebuilt = Scan {
        epoch: scan.epoch,
        ..Default::default()
    };
    rebuilt.read(&reader, scan.count);
    if case == "revision" {
        revise(rebuilt.index.as_mut().unwrap(), 7)
    }
    for c in [Channel::Native, Channel::Inline] {
        let full = |s: &Scan| {
            s.index
                .as_ref()
                .unwrap()
                .plan(
                    r.fence().target,
                    r.coverage(),
                    c,
                    "本轮 👋",
                    Budget::default(),
                    &AllowFixture,
                )
                .unwrap()
        };
        let x = full(&scan);
        let y = full(&rebuilt);
        assert_eq!(x.encoded(), y.encoded());
        assert_eq!(x.selected(), y.selected());
        assert_eq!(x.omitted(), y.omitted());
        let mut expected = (1..=scan.count).filter_map(|id| {
            let k = Key {
                id,
                revision: if case == "revision" && id == 1 { 7 } else { 1 },
            };
            (id % 97 != 0 && !r.coverage().contains(k)).then_some(k)
        });
        let mut selected = x.selected().iter().peekable();
        let mut omitted = x.omitted().iter();
        for k in &mut expected {
            if selected.peek() == Some(&&k) {
                selected.next();
            } else {
                assert_eq!(
                    omitted.next(),
                    Some(&Omission {
                        target: r.fence().target,
                        key: k
                    })
                );
            }
        }
        assert!(selected.next().is_none() && omitted.next().is_none());
    }
}
