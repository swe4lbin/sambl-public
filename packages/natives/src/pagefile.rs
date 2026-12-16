//! The page files and how far Windows may still grow them: their size now
//! and their maximum from the memory manager, how they are set (system
//! managed or custom, from the `PagingFiles` setting) and the free space
//! of their volume. Slow next to a memory status (a registry read and a
//! disk query per file): read it on a cache, never per allocation.

/// How a page file's size is set (`PagingFiles` in the registry, what
/// "System managed size" and "Custom size" write).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageFileSize {
    /// Windows sizes it and grows it on demand (`AutomaticManagedPagefile`,
    /// or a "0 0" size): up to 3 x RAM or 4 GB, whichever is larger, and at
    /// most an eighth of its volume.
    SystemManaged,
    /// Set sizes, in bytes: it grows from `initial` up to `maximum`.
    Custom { initial: u64, maximum: u64 },
    /// Not named in the setting (or the setting unread).
    Unknown,
}

/// One page file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFile {
    /// `C:\pagefile.sys`.
    pub path: String,
    /// Its size on disk now, in bytes.
    pub allocated: u64,
    /// What of it holds paged-out memory now, in bytes.
    pub in_use: u64,
    /// The most the memory manager lets it grow to, in bytes, when it
    /// says (Windows 8 and later).
    pub maximum: Option<u64>,
    pub size: PageFileSize,
    /// Free bytes on its volume; `None` when unread.
    pub disk_free: Option<u64>,
    /// Its volume's size in bytes; `None` when unread.
    pub disk_size: Option<u64>,
}

impl PageFile {
    /// Its volume, `C:` (upper case), for files sharing one disk.
    pub fn volume(&self) -> String {
        self.path
            .split_once('\\')
            .map_or(self.path.as_str(), |(volume, _)| volume)
            .to_ascii_uppercase()
    }
}

/// The sizes one `PagingFiles` line sets: `C:\pagefile.sys 1024 4096`
/// (MiB; custom), `C:\pagefile.sys 0 0` or no sizes (system managed), or
/// `?:\pagefile.sys` (every volume, system managed: what "Automatically
/// manage paging file size for all drives" writes). `None` for a line of
/// another file.
pub fn setting_for(line: &str, path: &str) -> Option<PageFileSize> {
    let mut parts = line.split_whitespace();
    let file = parts.next()?;
    let every_volume = file
        .strip_prefix("?:")
        .zip(path.get(2..))
        .is_some_and(|(file, path)| file.eq_ignore_ascii_case(path));
    let same = file.eq_ignore_ascii_case(path) || every_volume;
    if !same {
        return None;
    }
    let initial = parts.next().and_then(|mb| mb.parse::<u64>().ok());
    let maximum = parts.next().and_then(|mb| mb.parse::<u64>().ok());
    Some(match (initial, maximum) {
        (Some(initial), Some(maximum)) if initial > 0 || maximum > 0 => PageFileSize::Custom {
            initial: initial << 20,
            maximum: maximum.max(initial) << 20,
        },
        _ => PageFileSize::SystemManaged,
    })
}

/// How `path` is set in `lines` (the `PagingFiles` setting): a line naming
/// it, else a `?:` line for every volume.
pub fn size_setting(lines: &[String], path: &str) -> PageFileSize {
    let named = |line: &&String| {
        line.split_whitespace()
            .next()
            .is_some_and(|file| file.eq_ignore_ascii_case(path))
    };
    lines
        .iter()
        .find(named)
        .and_then(|line| setting_for(line, path))
        .or_else(|| lines.iter().find_map(|line| setting_for(line, path)))
        .unwrap_or(PageFileSize::Unknown)
}

/// The page files now; `None` when they cannot be read. Empty off
/// Windows (no page file growth to count) and with no page file.
#[cfg(windows)]
pub fn page_files() -> Option<Vec<PageFile>> {
    let mut files = windows::kernel_page_files()?;
    let lines = windows::paging_files_setting().unwrap_or_default();
    for file in &mut files {
        file.size = size_setting(&lines, &file.path);
        if let Some((free, size)) = windows::volume_space(&file.volume()) {
            file.disk_free = Some(free);
            file.disk_size = Some(size);
        }
    }
    Some(files)
}

#[cfg(unix)]
pub fn page_files() -> Option<Vec<PageFile>> {
    Some(Vec::new())
}

#[cfg(windows)]
mod windows {
    use super::{PageFile, PageFileSize};
    use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;

    /// `SystemPageFileInformationEx`: per file its sizes with the minimum
    /// and maximum (pages), Windows 8 and later.
    const PAGE_FILE_INFORMATION_EX: i32 = 144;
    /// `SystemPageFileInformation`: the same without minimum and maximum.
    const PAGE_FILE_INFORMATION: i32 = 18;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

    /// `SYSTEM_PAGEFILE_INFORMATION(_EX)`, 64-bit layout.
    #[repr(C)]
    struct Entry {
        next_entry_offset: u32,
        total_size: u32,
        total_in_use: u32,
        peak_usage: u32,
        name_length: u16,
        name_maximum_length: u16,
        name_buffer: *const u16,
        // `_EX` only:
        minimum_size: u32,
        maximum_size: u32,
    }

    fn page_size() -> u64 {
        use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
        // SAFETY: plain-data out-parameter.
        let info = unsafe {
            let mut info: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&mut info);
            info
        };
        match info.dwPageSize {
            0 => 4096,
            size => size as u64,
        }
    }

    /// The page files the memory manager has, `\??\C:\pagefile.sys` named
    /// `C:\pagefile.sys`, with their size setting not read yet.
    pub(super) fn kernel_page_files() -> Option<Vec<PageFile>> {
        query(PAGE_FILE_INFORMATION_EX, true).or_else(|| query(PAGE_FILE_INFORMATION, false))
    }

    fn query(class: i32, ex: bool) -> Option<Vec<PageFile>> {
        let mut buf = vec![0u64; 512];
        loop {
            let bytes = (buf.len() * 8) as u32;
            let mut needed = 0u32;
            // SAFETY: `buf` holds `bytes` writable, 8-aligned bytes.
            let status = unsafe {
                NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), bytes, &mut needed)
            };
            if status == STATUS_INFO_LENGTH_MISMATCH && buf.len() < 1 << 16 {
                buf.resize((needed as usize / 8 + 1).max(buf.len() * 2), 0);
                continue;
            }
            if status < 0 {
                return None;
            }
            if needed == 0 {
                return Some(Vec::new());
            }
            break;
        }
        let page = page_size();
        let base = buf.as_ptr().cast::<u8>();
        let total = buf.len() * 8;
        let entry_size = if ex {
            std::mem::size_of::<Entry>()
        } else {
            std::mem::offset_of!(Entry, minimum_size)
        };
        let mut files = Vec::new();
        let mut offset = 0usize;
        while offset + entry_size <= total {
            // SAFETY: the entry lies within `buf` (checked above); the
            // kernel aligns entries to 8 bytes. `_EX` fields are read only
            // for the `_EX` class.
            let entry = unsafe { &*base.add(offset).cast::<Entry>() };
            let name = if entry.name_buffer.is_null() {
                String::new()
            } else {
                // SAFETY: the kernel points the name into `buf`.
                let name = unsafe {
                    std::slice::from_raw_parts(entry.name_buffer, entry.name_length as usize / 2)
                };
                String::from_utf16_lossy(name)
            };
            let path = name.strip_prefix(r"\??\").unwrap_or(&name).to_string();
            files.push(PageFile {
                path,
                allocated: entry.total_size as u64 * page,
                in_use: entry.total_in_use as u64 * page,
                maximum: (ex && entry.maximum_size > 0).then(|| entry.maximum_size as u64 * page),
                size: PageFileSize::Unknown,
                disk_free: None,
                disk_size: None,
            });
            if entry.next_entry_offset == 0 {
                break;
            }
            offset += entry.next_entry_offset as usize;
        }
        Some(files)
    }

    /// The `PagingFiles` setting, one line per page file.
    pub(super) fn paging_files_setting() -> Option<Vec<String>> {
        use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
        use windows_sys::Win32::System::Registry::{
            RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ,
        };
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management");
        let name = wide("PagingFiles");
        let mut buf = vec![0u16; 512];
        loop {
            let mut bytes = (buf.len() * 2) as u32;
            // SAFETY: valid strings; `buf` holds `bytes` bytes.
            let code = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    key.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_MULTI_SZ,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            match code {
                0 => {
                    let len = (bytes as usize / 2).min(buf.len());
                    return Some(
                        String::from_utf16_lossy(&buf[..len])
                            .split('\0')
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .map(str::to_string)
                            .collect(),
                    );
                }
                ERROR_MORE_DATA if buf.len() < 1 << 16 => buf.resize(bytes as usize / 2 + 1, 0),
                _ => return None,
            }
        }
    }

    /// Free bytes and size of `volume` (`C:`).
    pub(super) fn volume_space(volume: &str) -> Option<(u64, u64)> {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let root: Vec<u16> = format!("{volume}\\").encode_utf16().chain([0]).collect();
        let (mut free, mut size) = (0u64, 0u64);
        // SAFETY: `root` is NUL-terminated; the out pointers are valid or
        // null as the API allows. The page file grows with the system's
        // rights, so the volume's free bytes count, not this user's quota.
        let ok = unsafe {
            GetDiskFreeSpaceExW(root.as_ptr(), std::ptr::null_mut(), &mut size, &mut free)
        };
        (ok != 0).then_some((free, size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paging_files_setting_says_managed_or_custom() {
        let path = r"C:\pagefile.sys";
        let lines = |lines: &[&str]| {
            lines
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            size_setting(&lines(&[r"?:\pagefile.sys"]), path),
            PageFileSize::SystemManaged
        );
        assert_eq!(
            size_setting(&lines(&[r"c:\pagefile.sys 0 0"]), path),
            PageFileSize::SystemManaged
        );
        assert_eq!(
            size_setting(
                &lines(&[r"D:\pagefile.sys 0 0", r"C:\pagefile.sys 1024 4096"]),
                path
            ),
            PageFileSize::Custom {
                initial: 1 << 30,
                maximum: 4 << 30
            }
        );
        assert_eq!(
            size_setting(&lines(&[r"D:\pagefile.sys 0 0"]), path),
            PageFileSize::Unknown
        );
        assert_eq!(size_setting(&[], path), PageFileSize::Unknown);
    }

    #[test]
    fn a_page_file_is_on_the_volume_of_its_path() {
        let file = PageFile {
            path: r"c:\pagefile.sys".into(),
            allocated: 0,
            in_use: 0,
            maximum: None,
            size: PageFileSize::Unknown,
            disk_free: None,
            disk_size: None,
        };
        assert_eq!(file.volume(), "C:");
    }

    /// Prints what this machine reads (`cargo test -p sambl-natives --lib
    /// -- pagefile --ignored --nocapture`): read only.
    #[test]
    #[ignore]
    fn print_the_page_files_of_this_machine() {
        println!("{:#?}", page_files());
    }
}
