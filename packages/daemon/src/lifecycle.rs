//! Start, shutdown and panic lines on stderr, which is the daemon log when
//! `sambl` starts the daemon in the background. A start line without a
//! shutdown or panic line after it is a daemon that ended abruptly.

use sambl_natives::daemon_log::{PANIC_MARKER, SHUTDOWN_MARKER, START_MARKER, SUPERVISOR_MARKER};
use std::io::Write;

/// Short commit the binary was built from (`unknown` outside Git).
pub const COMMIT: &str = env!("SAMBL_COMMIT");

/// Write the panic message, thread name and a backtrace to stderr, then run
/// the default hook. Captured regardless of `RUST_BACKTRACE`.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".into());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".into());
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::force_capture();
        // One write, so other threads' lines don't land inside the entry.
        let entry = format!(
            "{} {PANIC_MARKER}pid={} thread '{}' at {location}: {message}\nbacktrace:\n{backtrace}\n",
            timestamp(),
            std::process::id(),
            thread.name().unwrap_or("<unnamed>"),
        );
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(entry.as_bytes());
        let _ = err.flush();
        drop(err);
        default(info);
    }));
}

/// `sambld: start pid=… version=… commit=… mode=… port=… build=…`.
/// `build=debug` is a development build, 10-30x slower at JSON and
/// rendering than `build=release` (docs/daemon-ops.md, "Release build").
pub fn log_start(mode: &str, endpoint: &str) {
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    line(&format!(
        "{START_MARKER}pid={} version={} commit={COMMIT} mode={mode} port={endpoint} build={build}",
        std::process::id(),
        env!("CARGO_PKG_VERSION"),
    ));
}

/// `sambld: shutdown pid=… reason=…`, for every clean end of the process.
pub fn log_shutdown(reason: &str) {
    line(&format!(
        "{SHUTDOWN_MARKER}pid={} reason={reason}",
        std::process::id()
    ));
}

/// `sambld: supervisor …`: a line from `sambld supervise`.
pub fn log_supervisor(text: &str) {
    line(&format!("{SUPERVISOR_MARKER}{text}"));
}

fn line(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{} {text}", timestamp());
    let _ = err.flush();
}

/// UTC `YYYY-MM-DDTHH:MM:SS.mmmZ`, matching the tracing lines around it.
fn timestamp() -> String {
    timestamp_at(std::time::SystemTime::now())
}

/// [`timestamp`] of another moment.
pub fn timestamp_at(at: std::time::SystemTime) -> String {
    let now = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn timestamp_is_utc_iso() {
        let ts = super::timestamp();
        assert_eq!(ts.len(), 24, "{ts}");
        assert!(ts.starts_with("20") && ts.ends_with('Z'), "{ts}");
        assert_eq!(&ts[10..11], "T");
    }
}
