//! A fake Scaleway Instances API (ADR-007 section 9) for tests of check
//! host power: a std `TcpListener` HTTP server on a free port serving
//! `GET /instance/v1/zones/{zone}/servers/{id}` and `POST .../action`, with
//! a server that is stopped, starting, running or stopping. A `poweron`
//! makes it start and run after a few state reads; a `poweroff` makes it
//! stop. Tied to a fake ssh host's folder ([`FakeScaleway::with_host`]), it
//! keeps that host's `unreachable` marker while the server is not running,
//! so the fake ssh answers only once it runs.
//!
//! It records every request (method, path, action) and whether it carried
//! the right `X-Auth-Token`, never the token itself. The daemon reaches it
//! through `SAMBL_SCALEWAY_API_URL` (or `CheckRunner::scaleway_api`
//! in-process); in test mode it refuses the real API.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// One request the fake answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeRequest {
    pub method: String,
    pub path: String,
    /// `poweron`, `poweroff`, ... for an action.
    pub action: Option<String>,
    /// It carried the expected `X-Auth-Token`.
    pub token_ok: bool,
}

struct Server {
    zone: String,
    server_id: String,
    token: String,
    state: String,
    /// State reads while starting (or stopping) before it runs (stops).
    boot_reads: u32,
    stop_reads: u32,
    left: u32,
    host_dir: Option<PathBuf>,
    /// Every request answers this status and body.
    fail: Option<(u16, String)>,
    requests: Vec<FakeRequest>,
}

impl Server {
    fn set_state(&mut self, state: &str) {
        self.state = state.to_string();
        if let Some(dir) = &self.host_dir {
            let marker = dir.join("unreachable");
            if state == "running" {
                let _ = std::fs::remove_file(marker);
            } else {
                let _ = std::fs::write(marker, "");
            }
        }
    }
}

/// The fake API; it stops when dropped.
pub struct FakeScaleway {
    port: u16,
    server: Arc<Mutex<Server>>,
    stop: Arc<AtomicBool>,
}

fn json_reply(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

fn handle(stream: TcpStream, server: &Mutex<Server>) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut length = 0usize;
    let mut token = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "x-auth-token" => token = Some(value.trim().to_string()),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; length];
    let _ = reader.read_exact(&mut body);
    let body = String::from_utf8_lossy(&body).into_owned();
    let mut stream = reader.into_inner();
    let action = serde_action(&body);
    let mut server = server.lock().unwrap_or_else(|p| p.into_inner());
    let token_ok = token.as_deref() == Some(server.token.as_str());
    server.requests.push(FakeRequest {
        method: method.clone(),
        path: path.clone(),
        action: action.clone(),
        token_ok,
    });
    if let Some((status, body)) = server.fail.clone() {
        return json_reply(&mut stream, status, &body);
    }
    if !token_ok {
        return json_reply(
            &mut stream,
            401,
            r#"{"message":"authentication is denied","type":"denied_authentication"}"#,
        );
    }
    let base = format!(
        "/instance/v1/zones/{}/servers/{}",
        server.zone, server.server_id
    );
    if method == "GET" && path == base {
        let left = server.left;
        match server.state.as_str() {
            "starting" | "stopping" if left > 0 => server.left = left - 1,
            "starting" => server.set_state("running"),
            "stopping" => server.set_state("stopped"),
            _ => {}
        }
        let reply = format!(
            r#"{{"server":{{"id":"{}","name":"sambl-check-host","state":"{}","state_detail":""}}}}"#,
            server.server_id, server.state
        );
        return json_reply(&mut stream, 200, &reply);
    }
    if method == "POST" && path == format!("{base}/action") {
        let accepted = match action.as_deref() {
            Some("poweron") if server.state == "stopped" => {
                server.left = server.boot_reads;
                server.set_state("starting");
                true
            }
            Some("poweroff") if server.state == "running" => {
                server.left = server.stop_reads;
                server.set_state("stopping");
                true
            }
            _ => false,
        };
        return if accepted {
            json_reply(
                &mut stream,
                202,
                r#"{"task":{"id":"task-1","status":"pending"}}"#,
            )
        } else {
            json_reply(
                &mut stream,
                400,
                &format!(
                    r#"{{"message":"action {} is not allowed while the server is {}","type":"invalid_request_error"}}"#,
                    action.as_deref().unwrap_or("?"),
                    server.state
                ),
            )
        };
    }
    json_reply(
        &mut stream,
        404,
        r#"{"message":"resource is not found","type":"not_found"}"#,
    );
}

/// The `action` of a JSON body like `{"action":"poweron"}`.
fn serde_action(body: &str) -> Option<String> {
    let at = body.find("\"action\"")?;
    let rest = &body[at + "\"action\"".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

impl FakeScaleway {
    /// A server `server_id` in `zone` in `state` ("stopped", "running",
    /// ...) that takes `token`.
    pub fn start(zone: &str, server_id: &str, token: &str, state: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the fake Scaleway API");
        let port = listener.local_addr().expect("its address").port();
        let server = Arc::new(Mutex::new(Server {
            zone: zone.into(),
            server_id: server_id.into(),
            token: token.into(),
            state: state.into(),
            boot_reads: 1,
            stop_reads: 0,
            left: 0,
            host_dir: None,
            fail: None,
            requests: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let serving = Arc::clone(&server);
        let stopping = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("fake-scaleway".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(stream) = stream {
                        handle(stream, &serving);
                    }
                }
            })
            .expect("spawn the fake Scaleway API");
        FakeScaleway { port, server, stop }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Server) -> T) -> T {
        f(&mut self.server.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// The base URL, for `SAMBL_SCALEWAY_API_URL`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Keep the fake ssh host in `dir` unreachable while the server does
    /// not run.
    pub fn with_host(self, dir: impl Into<PathBuf>) -> Self {
        self.with(|server| {
            server.host_dir = Some(dir.into());
            let state = server.state.clone();
            server.set_state(&state);
        });
        self
    }

    /// State reads while starting before it runs (default 1).
    pub fn boot_after_reads(&self, reads: u32) {
        self.with(|server| server.boot_reads = reads);
    }

    pub fn set_state(&self, state: &str) {
        self.with(|server| server.set_state(state));
    }

    pub fn state(&self) -> String {
        self.with(|server| server.state.clone())
    }

    /// Answer every request with `status` and `body` (`None`: back to normal).
    pub fn fail_with(&self, fail: Option<(u16, &str)>) {
        self.with(|server| server.fail = fail.map(|(status, body)| (status, body.to_string())));
    }

    pub fn requests(&self) -> Vec<FakeRequest> {
        self.with(|server| server.requests.clone())
    }

    /// The actions sent, in order ("poweron", "poweroff").
    pub fn actions(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter_map(|request| request.action)
            .collect()
    }
}

impl Drop for FakeScaleway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(url: &str, method: &str, path: &str, token: &str, body: &str) -> (u16, String) {
        let address = url.trim_start_matches("http://");
        let mut stream = TcpStream::connect(address).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nX-Auth-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap();
        let body = text
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_default()
            .to_string();
        (status, body)
    }

    #[test]
    fn the_fake_server_starts_runs_and_stops() {
        let fake = FakeScaleway::start("nl-ams-1", "srv-1", "tok", "stopped");
        let path = "/instance/v1/zones/nl-ams-1/servers/srv-1";
        let url = fake.url();
        assert_eq!(call(&url, "GET", path, "wrong", "").0, 401);
        let (status, body) = call(&url, "GET", path, "tok", "");
        assert_eq!(status, 200);
        assert!(body.contains(r#""state":"stopped""#), "{body}");
        let action = format!("{path}/action");
        assert_eq!(
            call(&url, "POST", &action, "tok", r#"{"action":"poweron"}"#).0,
            202
        );
        assert_eq!(
            call(&url, "POST", &action, "tok", r#"{"action":"poweron"}"#).0,
            400
        );
        assert!(call(&url, "GET", path, "tok", "").1.contains("starting"));
        assert!(call(&url, "GET", path, "tok", "").1.contains("running"));
        assert_eq!(
            call(&url, "POST", &action, "tok", r#"{"action":"poweroff"}"#).0,
            202
        );
        assert!(call(&url, "GET", path, "tok", "").1.contains("stopped"));
        assert_eq!(fake.actions(), ["poweron", "poweron", "poweroff"]);
        assert!(!fake.requests()[0].token_ok);
        assert!(fake.requests()[1].token_ok);
        fake.fail_with(Some((500, r#"{"message":"boom"}"#)));
        assert_eq!(call(&url, "GET", path, "tok", "").0, 500);
    }
}
