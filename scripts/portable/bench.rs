// Independent consumer. Allocation instrumentation lives outside the SDK.
#[cfg(feature = "candidate")]
use agentamer::portable::*;
use agentamer::transcript::*;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

struct Counting;
static COUNT: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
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

#[cfg(feature = "candidate")]
const S: Scope = Scope {
    conversation: 1,
    branch: 1,
    epoch: 1,
};
#[cfg(feature = "candidate")]
struct AllowFixture;
#[cfg(feature = "candidate")]
impl Policy for AllowFixture {
    fn allow_inline(&self, _: Target) -> bool {
        true
    }
    fn approve(&self, _: Target, _: &Item) -> bool {
        true
    }
}

#[derive(Default)]
struct Scan {
    cursor: ContentCursor,
    count: u64,
    #[cfg(feature = "candidate")]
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
                #[cfg(feature = "candidate")]
                {
                    let id = self.count;
                    let slot = Slot {
                        scope: S,
                        key: Key { id, revision: 1 },
                        order: id,
                        turn: id.div_ceil(2),
                        completion: Completion::Completed,
                    };
                    assert_eq!(
                        self.index
                            .get_or_insert_with(|| HandoffIndex::new(S))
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
fn main() {
    let a: Vec<_> = std::env::args().collect();
    let n = a[2].parse::<u64>().expect("n");
    let t = Transcript::open(Source::codex(&a[1])).expect("open");
    for i in 0..a[4].parse::<usize>().expect("reps") {
        let mut scan = Scan::default();
        if a[3] == "delta" {
            scan.read(&t, n * 2 - 2);
        }
        let cpu = stats().0;
        COUNT.store(0, Relaxed);
        BYTES.store(0, Relaxed);
        let start = Instant::now();
        let read = scan.read(&t, n * 2);
        assert_eq!(scan.count, n * 2);
        #[cfg(feature = "candidate")]
        let (encoded, tokens, selected, omitted, hash, payload) = {
            let index = scan.index.as_ref().expect("index");
            let target = Target {
                scope: S,
                instance: 2,
                generation: 1,
            };
            let channel = if a[5] == "native" {
                Channel::Native
            } else {
                Channel::Inline
            };
            let p = index
                .plan(
                    target,
                    &Coverage::empty(target),
                    channel,
                    "本轮 👋",
                    Budget::default(),
                    &AllowFixture,
                )
                .expect("plan");
            assert_eq!(p.selected().len() + p.omitted().len(), 2 * n as usize);
            assert!(p.bytes() <= 64000 && p.tokens() <= 16000);
            let hash = p
                .encoded()
                .bytes()
                .fold(0u64, |v, b| v.wrapping_mul(31).wrapping_add(b as u64));
            (
                p.bytes(),
                p.tokens(),
                p.selected().len(),
                p.omitted().len(),
                hash,
                p,
            )
        };
        #[cfg(not(feature = "candidate"))]
        let (encoded, tokens, selected, omitted, hash) = (0, 0, 0, 0, 0);
        let elapsed = start.elapsed().as_nanos();
        let allocations = COUNT.load(Relaxed);
        let allocated = BYTES.load(Relaxed);
        let (end, rss) = stats();
        #[cfg(feature = "candidate")]
        if i == 0 {
            std::fs::write(&a[6], payload.encoded()).expect("oracle");
        }
        println!(
            "{i},{elapsed},{},{allocations},{allocated},{rss},{read},{encoded},{tokens},{selected},{omitted},{hash}",
            end - cpu
        );
    }
}
