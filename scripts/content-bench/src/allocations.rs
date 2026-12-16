//! Separate diagnostic build. Counting perturbs the hot path.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);
struct Tracker;
#[global_allocator]
static TRACKER: Tracker = Tracker;

fn record(bytes: usize) {
    CALLS.fetch_add(1, Relaxed);
    PEAK.fetch_max(LIVE.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}
// SAFETY: all requests are forwarded unchanged to System. Counters allocate nothing.
unsafe impl GlobalAlloc for Tracker {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            record(l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let new = unsafe { System.realloc(p, l, n) };
        if !new.is_null() {
            LIVE.fetch_sub(l.size(), Relaxed);
            record(n);
        }
        new
    }
}
pub fn start() {
    CALLS.store(0, Relaxed);
    PEAK.store(LIVE.load(Relaxed), Relaxed);
}
pub fn report() {
    print!(
        ",{},{},{}",
        CALLS.load(Relaxed),
        PEAK.load(Relaxed),
        LIVE.load(Relaxed)
    );
}
