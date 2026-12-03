//! Whether this process runs elevated (as administrator). A pane runs with
//! its daemon's token, so from a pane this says whether the daemon does.

/// This process's token is elevated; `false` when that cannot be read.
#[cfg(windows)]
pub fn elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process; `token` is an out param.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut size = 0u32;
    // SAFETY: `elevation` is a TOKEN_ELEVATION of the size passed.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(token) };
    read != 0 && elevation.TokenIsElevated != 0
}

#[cfg(not(windows))]
pub fn elevated() -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn elevation_reads_without_failing() {
        // Either answer is fine; it must not panic or hang.
        let _ = super::elevated();
    }
}
