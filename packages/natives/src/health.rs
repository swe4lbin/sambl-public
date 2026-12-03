//! Asking a local port whether `sambld` serves it: `GET /health`, which the
//! daemon answers under its lock, so a deadlocked daemon does not answer.
//! Used by the supervisor's liveness probe and by the desktop shell, which
//! must not take any program on the port for the daemon.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// `"service"` in the daemon's `/health` answer.
pub const SERVICE: &str = "sambld";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// `sambld` answered, with its pid.
    Sambld { pid: u32 },
    /// `sambld` answered, but these background threads of it (the wake
    /// pump, maintenance) finished no round for longer than their limit:
    /// dead or stuck, so it no longer delivers messages, wakes panes or
    /// polls exits. A failed check for the supervisor.
    Stalled { pid: u32, threads: Vec<String> },
    /// Something answered that is not `sambld` (or no HTTP at all).
    Other(String),
    /// Connected, but no complete answer within the timeout: busy or hung.
    NoAnswer,
    /// Nothing listens (connection refused or unreachable).
    Down,
}

impl Probe {
    /// A `sambld` from before `/health` (2026-10-01): it answers unknown
    /// paths with this 404. Still a daemon, so nothing must start another.
    pub fn is_older_sambld(&self) -> bool {
        matches!(self, Probe::Other(text)
            if text.starts_with("HTTP/1.1 404") && text.ends_with(r#"{"error":"not found"}"#))
    }
}
/// `GET /health` on `addr`, all of it within `timeout`.
pub fn probe(addr: SocketAddr, timeout: Duration) -> Probe {
    let deadline = Instant::now() + timeout;
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return Probe::Down;
    };
    let request = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return Probe::NoAnswer;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > 64 * 1024 {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return Probe::NoAnswer;
    }
    parse(&String::from_utf8_lossy(&buf))
}

/// Classify a raw HTTP answer to `GET /health`.
pub fn parse(response: &str) -> Probe {
    let status = response.lines().next().unwrap_or("").trim().to_string();
    let Some((_, body)) = response.split_once("\r\n\r\n") else {
        return if status.starts_with("HTTP/") {
            Probe::NoAnswer
        } else {
            Probe::Other(status)
        };
    };
    let full = body.trim();
    let body: String = full.chars().take(200).collect();
    if !status.contains(" 200 ") && !status.ends_with(" 200") {
        return Probe::Other(format!("{status}: {body}"));
    }
    match body_fields(full) {
        Some(pid) => match stalled_threads(full) {
            threads if threads.is_empty() => Probe::Sambld { pid },
            threads => Probe::Stalled { pid, threads },
        },
        None => Probe::Other(format!("{status}: {body}")),
    }
}

/// The names in `"stalled":["wake-pump",...]`; empty when the list is, or
/// for a daemon from before it.
fn stalled_threads(body: &str) -> Vec<String> {
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let Some(rest) = compact.split("\"stalled\":[").nth(1) else {
        return Vec::new();
    };
    rest.split(']')
        .next()
        .unwrap_or("")
        .split(',')
        .map(|name| name.trim_matches('"'))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// The pid of a `{"service":"sambld","pid":N,...}` body. Hand-parsed so
/// this crate needs no JSON dependency.
fn body_fields(body: &str) -> Option<u32> {
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    if !compact.contains(&format!("\"service\":\"{SERVICE}\"")) {
        return None;
    }
    let rest = compact.split("\"pid\":").nth(1)?;
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_the_daemon_answer() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"service\":\"sambld\",\"pid\":4242,\"version\":\"0.1.0\"}";
        assert_eq!(parse(ok), Probe::Sambld { pid: 4242 });
        let other = "HTTP/1.1 200 OK\r\n\r\n<html>hello</html>";
        assert!(matches!(parse(other), Probe::Other(_)));
        // An older sambld without /health.
        let old = "HTTP/1.1 404 Not Found\r\n\r\n{\"error\":\"not found\"}";
        assert!(parse(old).is_older_sambld());
        assert!(!parse(other).is_older_sambld());
        assert!(matches!(parse("SSH-2.0-OpenSSH_9.0\r\n"), Probe::Other(_)));
    }

    #[test]
    fn stalled_background_threads_are_their_own_answer() {
        let healthy = "HTTP/1.1 200 OK\r\n\r\n{\"pid\":7,\"service\":\"sambld\",\"stalled\":[],\"threads\":[{\"name\":\"wake-pump\"}]}";
        assert_eq!(parse(healthy), Probe::Sambld { pid: 7 });
        // Further in than the 200 characters kept for messages.
        let padding = "x".repeat(300);
        let stalled = format!("HTTP/1.1 200 OK\r\n\r\n{{\"features\":[\"{padding}\"],\"pid\":7,\"service\":\"sambld\",\"stalled\":[\"wake-pump\", \"maintenance\"]}}");
        assert_eq!(
            parse(&stalled),
            Probe::Stalled {
                pid: 7,
                threads: vec!["wake-pump".into(), "maintenance".into()]
            }
        );
    }

    #[test]
    fn a_listener_that_never_answers_is_no_answer_and_a_closed_port_is_down() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Accepted by the OS backlog, never read: a hung daemon.
        let started = Instant::now();
        assert_eq!(probe(addr, Duration::from_millis(300)), Probe::NoAnswer);
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(listener);
        assert_eq!(probe(addr, Duration::from_millis(300)), Probe::Down);
    }

    #[test]
    fn a_foreign_server_is_other() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi");
        });
        assert!(matches!(
            probe(addr, Duration::from_secs(5)),
            Probe::Other(_)
        ));
        server.join().unwrap();
    }
}
