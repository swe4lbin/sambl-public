//! The Windows kernel token leak, read without admin rights: the kernel's
//! pool tag counters (`NtQuerySystemInformation`, class 22,
//! `SystemPoolTagInformation`). A child process created by Git for
//! Windows' launcher or by an MSYS program leaves an access token behind
//! in the paged pool, tagged `Toke`, with companions tagged `SeAt`, `SeTd`
//! and `SeDt`; only a restart of Windows frees them
//! (docs/investigations/oom-2026-12-04.md). `None` off Windows.

/// What the leaked tokens hold now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenLeak {
    /// Live paged `Toke` allocations (allocs minus frees): mostly leaked
    /// tokens once they run into the hundreds of thousands.
    pub tokens: u64,
    /// Paged pool bytes the `Toke` tag uses.
    pub token_bytes: u64,
    /// Paged pool bytes of the companion tags `SeAt`, `SeTd`, `SeDt`.
    pub companion_bytes: u64,
}

impl TokenLeak {
    /// The paged pool the tokens and their companions hold, for the GiB
    /// estimate.
    pub fn bytes(&self) -> u64 {
        self.token_bytes.saturating_add(self.companion_bytes)
    }
}

/// The token tag.
const TOKEN_TAG: [u8; 4] = *b"Toke";
/// Tags allocated alongside each token.
const COMPANION_TAGS: [[u8; 4]; 3] = [*b"SeAt", *b"SeTd", *b"SeDt"];
/// `SYSTEM_POOLTAG` on 64-bit Windows: tag `[u8; 4]`, paged allocs `u32`,
/// paged frees `u32`, padding `u32`, paged used `usize`, nonpaged allocs
/// `u32`, nonpaged frees `u32`, nonpaged used `usize`.
const ENTRY_SIZE: usize = 40;
/// The array starts after the count (`u32`) and its padding.
const ENTRIES_AT: usize = 8;

/// The token counters in a `SYSTEM_POOLTAG_INFORMATION` buffer as the
/// kernel fills it (64-bit layout); `None` if it is cut short or has no
/// `Toke` tag.
pub fn parse(buf: &[u8]) -> Option<TokenLeak> {
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(buf.get(at..at + 4)?.try_into().ok()?))
    };
    let u64_at = |at: usize| -> Option<u64> {
        Some(u64::from_le_bytes(buf.get(at..at + 8)?.try_into().ok()?))
    };
    let count = u32_at(0)? as usize;
    let mut leak = None;
    let mut companion_bytes = 0u64;
    for index in 0..count {
        let at = ENTRIES_AT.checked_add(index.checked_mul(ENTRY_SIZE)?)?;
        let tag: [u8; 4] = buf.get(at..at + 4)?.try_into().ok()?;
        if tag == TOKEN_TAG {
            // The counters are 32 bits and wrap: their difference does not.
            let live = u32_at(at + 4)?.wrapping_sub(u32_at(at + 8)?);
            leak = Some((u64::from(live), u64_at(at + 16)?));
        } else if COMPANION_TAGS.contains(&tag) {
            companion_bytes = companion_bytes.saturating_add(u64_at(at + 16)?);
        }
    }
    leak.map(|(tokens, token_bytes)| TokenLeak {
        tokens,
        token_bytes,
        companion_bytes,
    })
}

/// The token leak now: a few hundred KiB of counters, read in a
/// millisecond or so. For a slow tick, not every poll.
#[cfg(all(windows, target_pointer_width = "64"))]
pub fn read() -> Option<TokenLeak> {
    use windows_sys::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS,
    };
    const SYSTEM_POOL_TAG_INFORMATION: SYSTEM_INFORMATION_CLASS = 22;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const MAX_SIZE: usize = 64 << 20;
    // About 3,000 tags on a busy PC: 120 KiB.
    let mut size = 256 << 10;
    loop {
        // u64 words keep the buffer 8-byte aligned, as the kernel wants.
        let mut buf = vec![0u64; size / 8];
        let mut needed = 0u32;
        // SAFETY: the buffer holds `size` writable bytes; `needed` is a
        // plain out-parameter.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_POOL_TAG_INFORMATION,
                buf.as_mut_ptr().cast(),
                size as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH && size < MAX_SIZE {
            size = (size * 2).max(needed as usize + 4096).min(MAX_SIZE);
            size = size.next_multiple_of(8);
            continue;
        }
        if status != 0 {
            return None;
        }
        // SAFETY: the kernel filled at most `size` bytes of `buf`, which
        // stays alive for the borrow.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), size) };
        return parse(bytes);
    }
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
pub fn read() -> Option<TokenLeak> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `SYSTEM_POOLTAG` entry, 64-bit layout.
    fn entry(tag: &[u8; 4], paged_allocs: u32, paged_frees: u32, paged_used: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(ENTRY_SIZE);
        out.extend_from_slice(tag);
        out.extend_from_slice(&paged_allocs.to_le_bytes());
        out.extend_from_slice(&paged_frees.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&paged_used.to_le_bytes());
        // Nonpaged counters: never read.
        out.extend_from_slice(&7u32.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&999u64.to_le_bytes());
        assert_eq!(out.len(), ENTRY_SIZE);
        out
    }

    fn buffer(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut out = (entries.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&[0; 4]);
        for entry in entries {
            out.extend_from_slice(entry);
        }
        out
    }

    #[test]
    fn reads_the_token_tag_and_its_companions_from_a_kernel_buffer() {
        let buf = buffer(&[
            entry(b"Proc", 500, 100, 1 << 20),
            entry(b"SeAt", 10, 1, 300 << 20),
            entry(b"Toke", 2_100_000, 100_000, 1_500 << 20),
            entry(b"SeTd", 10, 1, 200 << 20),
            entry(b"SeDt", 10, 1, 100 << 20),
            entry(b"File", 10, 1, 5 << 30),
        ]);
        let leak = parse(&buf).unwrap();
        assert_eq!(
            leak,
            TokenLeak {
                tokens: 2_000_000,
                token_bytes: 1_500 << 20,
                companion_bytes: 600 << 20,
            }
        );
        assert_eq!(leak.bytes(), 2_100 << 20);
    }

    #[test]
    fn wrapped_counters_still_give_the_live_count() {
        let buf = buffer(&[entry(b"Toke", 5, u32::MAX - 9, 1 << 20)]);
        assert_eq!(parse(&buf).unwrap().tokens, 15);
    }

    #[test]
    fn a_short_buffer_or_no_token_tag_reads_as_none() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&buffer(&[entry(b"Proc", 1, 0, 1)])), None);
        // Says two entries, holds one and a half.
        let mut buf = buffer(&[entry(b"Proc", 1, 0, 1), entry(b"Toke", 9, 1, 1)]);
        buf.truncate(ENTRIES_AT + ENTRY_SIZE + 20);
        assert_eq!(parse(&buf), None);
        // Trailing bytes past the count are ignored.
        let mut buf = buffer(&[entry(b"Toke", 9, 1, 64)]);
        buf.extend_from_slice(&[0xAB; 100]);
        assert_eq!(parse(&buf).unwrap().tokens, 8);
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn reads_the_live_counters_on_windows() {
        let leak = read().expect("Windows always has a Toke tag");
        eprintln!(
            "live token leak reading: {leak:?}, {} bytes in all",
            leak.bytes()
        );
        // Every process holds tokens, and each takes pool.
        assert!(leak.tokens > 0, "{leak:?}");
        assert!(leak.token_bytes > 0, "{leak:?}");
    }

    #[cfg(not(all(windows, target_pointer_width = "64")))]
    #[test]
    fn reads_nothing_elsewhere() {
        assert_eq!(read(), None);
    }
}
