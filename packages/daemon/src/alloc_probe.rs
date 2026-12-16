//! Test-only allocation probe: the largest single block and the peak of
//! live bytes while one operation runs, and where each block of
//! [`BIG_BLOCK`] or more was asked for (its stack, captured on the spot).
//! The counting allocator is installed only in the lib test binary built
//! with the `alloc-probe` feature, never in sambld:
//!
//!   cargo test -p sambl-daemon --lib --features alloc-probe -j 2 -- \
//!     --ignored --nocapture a_live_journal_copy_alloc_probe
//!
//! (`http::alloc_probe_tests`, `docs/investigations/daemon-big-allocations.md`).
//! Without the feature [`measure`] still runs the operation but reports
//! nothing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Blocks at least this big get their stack captured, unless
/// [`set_big_block`] lowered it (the per-tick steps, whose blocks are
/// 1-4 MiB).
pub(crate) const BIG_BLOCK: usize = 32 << 20;
static BIG: AtomicUsize = AtomicUsize::new(BIG_BLOCK);

/// Capture stacks from `size` bytes on; returns the old threshold.
#[cfg_attr(not(feature = "alloc-probe"), allow(dead_code))]
pub(crate) fn set_big_block(size: usize) -> usize {
    BIG.swap(size, Ordering::SeqCst)
}

/// Bytes allocated and not freed, process-wide (negative after frees of
/// blocks from before the probe was installed: only differences count).
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static LARGEST: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static BIGS: Mutex<Vec<Big>> = Mutex::new(Vec::new());

thread_local! {
    /// Set while this thread captures a stack: its own allocations are
    /// counted but never captured again.
    static CAPTURING: Cell<bool> = const { Cell::new(false) };
}

/// One block at or above the stack threshold.
pub(crate) struct Big {
    pub size: usize,
    pub thread: String,
    pub stack: std::backtrace::Backtrace,
}

/// The counting allocator: [`System`] plus the counters above.
#[cfg_attr(not(feature = "alloc-probe"), allow(dead_code))]
pub(crate) struct Probe;

#[cfg(feature = "alloc-probe")]
#[global_allocator]
static PROBE: Probe = Probe;

#[cfg_attr(not(feature = "alloc-probe"), allow(dead_code))]
impl Probe {
    fn note(new: usize, old: usize) {
        let delta = new as isize - old as isize;
        let live = LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
        PEAK.fetch_max(live, Ordering::Relaxed);
        if !ON.load(Ordering::Relaxed) {
            return;
        }
        LARGEST.fetch_max(new, Ordering::Relaxed);
        if new < BIG.load(Ordering::Relaxed) {
            return;
        }
        let _ = CAPTURING.try_with(|capturing| {
            if capturing.replace(true) {
                return;
            }
            let thread = std::thread::current();
            let big = Big {
                size: new,
                thread: thread
                    .name()
                    .map_or_else(|| format!("{:?}", thread.id()), str::to_owned),
                stack: std::backtrace::Backtrace::force_capture(),
            };
            BIGS.lock().unwrap_or_else(|p| p.into_inner()).push(big);
            capturing.set(false);
        });
    }
}

unsafe impl GlobalAlloc for Probe {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let block = System.alloc(layout);
        if !block.is_null() {
            Self::note(layout.size(), 0);
        }
        block
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let block = System.alloc_zeroed(layout);
        if !block.is_null() {
            Self::note(layout.size(), 0);
        }
        block
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        System.dealloc(block, layout);
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = System.realloc(block, layout, new_size);
        if !moved.is_null() {
            // A grown Vec asks for `new_size` in one block: that size is
            // what an out-of-memory abort names.
            Self::note(new_size, layout.size());
        }
        moved
    }
}

/// What one operation allocated.
pub(crate) struct Report {
    pub label: String,
    /// The largest single block (or grown block) asked for.
    pub largest: usize,
    /// Peak of live bytes above what was live when it started.
    pub peak: usize,
    pub bigs: Vec<Big>,
    pub ms: u128,
}

/// Whether the counting allocator is installed (`alloc-probe` feature).
pub(crate) fn installed() -> bool {
    cfg!(feature = "alloc-probe")
}

/// Run `op` with the probe on. Process-wide: other threads' blocks count
/// too (each big one names its thread), so run one at a time.
pub(crate) fn measure<T>(label: &str, op: impl FnOnce() -> T) -> (T, Report) {
    BIGS.lock().unwrap_or_else(|p| p.into_inner()).clear();
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    LARGEST.store(0, Ordering::Relaxed);
    let started = std::time::Instant::now();
    ON.store(true, Ordering::SeqCst);
    let out = op();
    ON.store(false, Ordering::SeqCst);
    let ms = started.elapsed().as_millis();
    let report = Report {
        label: label.to_owned(),
        largest: LARGEST.load(Ordering::Relaxed),
        peak: (PEAK.load(Ordering::Relaxed) - base).max(0) as usize,
        bigs: std::mem::take(&mut *BIGS.lock().unwrap_or_else(|p| p.into_inner())),
        ms,
    };
    (out, report)
}

/// `n` bytes as "212379326 B (202.5 MiB)".
pub(crate) fn bytes(n: usize) -> String {
    format!("{n} B ({:.1} MiB)", n as f64 / (1u64 << 20) as f64)
}

/// The frames of `stack` worth reading: this workspace's code and the
/// serde_json, rusqlite and alloc frames right around it (the first 8:
/// a deep serializer must not hide the daemon frame that called it).
pub(crate) fn frames(stack: &std::backtrace::Backtrace) -> Vec<String> {
    let text = stack.to_string();
    let lines: Vec<&str> = text.lines().collect();
    let (mut out, mut library) = (Vec::new(), 0);
    for (i, line) in lines.iter().enumerate() {
        let symbol = line.trim_start();
        let Some((_, name)) = symbol.split_once(": ") else {
            continue;
        };
        let keep = [
            "sambl_",
            "serde_json::",
            "rusqlite::",
            "alloc::fmt::",
            "alloc::vec::",
            "std::io::",
            "std::fs::",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix) || name.contains(&format!("<{prefix}")));
        if !keep || name.contains("alloc_probe") {
            continue;
        }
        if !name.starts_with("sambl_") {
            library += 1;
            if library > 8 {
                continue;
            }
        }
        let at = lines
            .get(i + 1)
            .map(|next| next.trim())
            .filter(|next| next.starts_with("at "))
            .map(|at| {
                // Path from `packages\` on: short and repo-relative.
                let at = at.trim_start_matches("at ");
                at.find("packages\\")
                    .or_else(|| at.find("packages/"))
                    .map_or(at, |start| &at[start..])
                    .to_owned()
            })
            .unwrap_or_default();
        out.push(format!("{name}  {at}"));
        if out.len() >= 14 {
            break;
        }
    }
    out
}

impl Report {
    pub(crate) fn print(&self) {
        println!(
            "== {}: largest block {}, peak live +{}, {} ms",
            self.label,
            bytes(self.largest),
            bytes(self.peak),
            self.ms
        );
        // The biggest few: a low threshold catches many alike.
        let mut bigs: Vec<&Big> = self.bigs.iter().collect();
        bigs.sort_by_key(|big| std::cmp::Reverse(big.size));
        if bigs.len() > 4 {
            println!(
                "   {} blocks over the threshold, the 4 largest:",
                bigs.len()
            );
        }
        for big in bigs.into_iter().take(4) {
            println!("   block {} on thread {}:", bytes(big.size), big.thread);
            for frame in frames(&big.stack) {
                println!("      {frame}");
            }
        }
    }
}
