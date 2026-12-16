//! The daemon's emergency memory reserve (`docs/investigations/oom-2026-12-04.md`,
//! stage 5 point 1). Rust aborts on any failed allocation, and on 2026-12-04
//! the daemon aborted four times asking for 1-4 MiB when the machine's free
//! commit reached zero. sambld installs [`ReserveAlloc`] as its global
//! allocator and [`arm`]s a [`RESERVE`] block at start: when an allocation
//! fails, the block is freed and the allocation tried once more, so the
//! daemon goes on and the maintenance thread sees [`used`] (low-memory mode,
//! `Daemon::watch_low_memory`), logs the rescue ([`take_rescue`]) and takes
//! the block again once commit is back ([`rearm`]). Only when the retry
//! fails too does it abort as before, after one line that says the reserve
//! was already used.
//!
//! Nothing here allocates on the failing path: counters are atomics, the
//! thread name is copied into a fixed buffer, and the last line goes out
//! through unbuffered stderr from a stack buffer. Lib tests and the alloc
//! probe keep their own allocators; only `main.rs` installs this one.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicU8, AtomicUsize, Ordering};

/// Size of the reserve block: commit charged at start, given back on the
/// first failed allocation.
pub const RESERVE: usize = 64 << 20;

fn reserve_layout() -> Layout {
    // A constant, valid layout: a power-of-two alignment and a size far below isize::MAX.
    Layout::from_size_align(RESERVE, 4096).expect("reserve layout")
}

static BLOCK: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
/// Set from the first rescue until [`rearm`] takes the block back.
static USED: AtomicBool = AtomicBool::new(false);
/// Rescues not yet reported by [`take_rescue`], and the last one's size.
static RESCUES: AtomicU64 = AtomicU64::new(0);
static LAST_SIZE: AtomicUsize = AtomicUsize::new(0);
const NAME_CAP: usize = 48;
static LAST_THREAD: [AtomicU8; NAME_CAP] = [const { AtomicU8::new(0) }; NAME_CAP];
static LAST_THREAD_LEN: AtomicUsize = AtomicUsize::new(0);

/// The global allocator of sambld: [`System`], plus the reserve.
pub struct ReserveAlloc;

unsafe impl GlobalAlloc for ReserveAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let block = System.alloc(layout);
        if !block.is_null() {
            return block;
        }
        rescue(layout.size(), || System.alloc(layout))
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let block = System.alloc_zeroed(layout);
        if !block.is_null() {
            return block;
        }
        rescue(layout.size(), || System.alloc_zeroed(layout))
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        System.dealloc(block, layout);
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = System.realloc(block, layout, new_size);
        if !moved.is_null() {
            return moved;
        }
        // A failed realloc leaves `block` as it was: retry the same call.
        rescue(new_size, || System.realloc(block, layout, new_size))
    }
}

/// Take the reserve block (at start, and again after a rescue). False when
/// it is already held or could not be had.
pub fn arm() -> bool {
    if !BLOCK.load(Ordering::SeqCst).is_null() {
        return false;
    }
    // SAFETY: a valid non-zero layout; freed only with the same layout.
    let block = unsafe { System.alloc(reserve_layout()) };
    if block.is_null() {
        return false;
    }
    if BLOCK
        .compare_exchange(
            std::ptr::null_mut(),
            block,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_err()
    {
        // SAFETY: allocated just above with this layout, never shared.
        unsafe { System.dealloc(block, reserve_layout()) };
        return false;
    }
    true
}

/// [`arm`] after a rescue: the reserve is held again and [`used`] clears.
pub fn rearm() -> bool {
    let armed = arm() || held();
    if armed {
        USED.store(false, Ordering::SeqCst);
    }
    armed
}

/// Whether the reserve block is held now.
pub fn held() -> bool {
    !BLOCK.load(Ordering::SeqCst).is_null()
}

/// Whether a rescue gave the reserve up and it was not taken back yet.
pub fn used() -> bool {
    USED.load(Ordering::SeqCst)
}

/// Rescues since the last call: how many, the last one's size and thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rescue {
    pub count: u64,
    pub size: usize,
    pub thread: String,
}

/// The rescues since the last call, if any (the maintenance thread logs them).
pub fn take_rescue() -> Option<Rescue> {
    let count = RESCUES.swap(0, Ordering::SeqCst);
    (count > 0).then(|| {
        let len = LAST_THREAD_LEN.load(Ordering::SeqCst).min(NAME_CAP);
        let bytes: Vec<u8> = LAST_THREAD[..len]
            .iter()
            .map(|b| b.load(Ordering::Relaxed))
            .collect();
        Rescue {
            count,
            size: LAST_SIZE.load(Ordering::SeqCst),
            thread: String::from_utf8_lossy(&bytes).into_owned(),
        }
    })
}

/// An allocation of `size` failed: give the reserve up and `retry` once.
/// Returns what the retry returned; null means the caller aborts (Rust's
/// allocation error handler), after one line saying the reserve was gone.
fn rescue(size: usize, retry: impl FnOnce() -> *mut u8) -> *mut u8 {
    let block = BLOCK.swap(std::ptr::null_mut(), Ordering::SeqCst);
    if !block.is_null() {
        USED.store(true, Ordering::SeqCst);
        // SAFETY: the block came from `arm` with this layout and was taken
        // out of `BLOCK` atomically, so it is freed once.
        unsafe { System.dealloc(block, reserve_layout()) };
    }
    // Retried even when another thread freed the block a moment ago.
    let retried = retry();
    if retried.is_null() {
        write_failure(size);
        return retried;
    }
    LAST_SIZE.store(size, Ordering::SeqCst);
    note_thread();
    RESCUES.fetch_add(1, Ordering::SeqCst);
    retried
}

/// The current thread's name into [`LAST_THREAD`]. Runs after a successful
/// retry, so the reserve's 64 MiB are free should `thread::current` need a
/// few bytes.
fn note_thread() {
    let current = std::thread::current();
    let name = current.name().unwrap_or("unnamed").as_bytes();
    let len = name.len().min(NAME_CAP);
    for (slot, byte) in LAST_THREAD.iter().zip(&name[..len]) {
        slot.store(*byte, Ordering::Relaxed);
    }
    LAST_THREAD_LEN.store(len, Ordering::SeqCst);
}

/// "memory allocation of N bytes failed (reserve already used)" on stderr
/// (the daemon log), formatted on the stack: nothing is left to allocate.
fn write_failure(size: usize) {
    use std::io::Write;
    let mut line = [0u8; 96];
    let text = failure_line(size, &mut line);
    let _ = std::io::stderr().write_all(text);
}

/// The failure line for `size` written into `buf`, without allocating.
fn failure_line(size: usize, buf: &mut [u8; 96]) -> &[u8] {
    const HEAD: &[u8] = b"memory allocation of ";
    const TAIL: &[u8] = b" bytes failed (reserve already used)\n";
    let mut digits = [0u8; 20];
    let mut n = size;
    let mut count = 0;
    loop {
        digits[count] = b'0' + (n % 10) as u8;
        n /= 10;
        count += 1;
        if n == 0 {
            break;
        }
    }
    let mut at = 0;
    for byte in HEAD
        .iter()
        .chain(digits[..count].iter().rev())
        .chain(TAIL.iter())
    {
        buf[at] = *byte;
        at += 1;
    }
    &buf[..at]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_allocation_spends_the_reserve_once_and_is_retried() {
        // One test for the process-wide state: arm, rescue, report, rearm.
        assert!(arm() || held());
        assert!(held() && !used());
        let mut freed_first = false;
        let block = rescue(4_259_840, || {
            freed_first = !held();
            std::ptr::NonNull::<u8>::dangling().as_ptr()
        });
        assert!(!block.is_null(), "the retry's block is handed back");
        assert!(freed_first, "the reserve is freed before the retry");
        assert!(used() && !held());
        let rescued = take_rescue().expect("one rescue to report");
        assert_eq!(rescued.count, 1);
        assert_eq!(rescued.size, 4_259_840);
        assert!(!rescued.thread.is_empty());
        assert_eq!(take_rescue(), None, "reported once");

        // With the reserve gone, a failing retry gives up: null, and no rescue.
        assert!(rescue(1 << 20, std::ptr::null_mut).is_null());
        assert_eq!(take_rescue(), None);

        assert!(rearm());
        assert!(held() && !used());
        assert!(!arm(), "held already");
    }

    #[test]
    fn the_failure_line_names_the_size_without_allocating() {
        let mut buf = [0u8; 96];
        assert_eq!(
            failure_line(4_259_840, &mut buf),
            b"memory allocation of 4259840 bytes failed (reserve already used)\n"
        );
        assert_eq!(
            failure_line(0, &mut buf),
            b"memory allocation of 0 bytes failed (reserve already used)\n"
        );
        let mut buf = [0u8; 96];
        assert!(failure_line(usize::MAX, &mut buf).ends_with(b"used)\n"));
    }
}
