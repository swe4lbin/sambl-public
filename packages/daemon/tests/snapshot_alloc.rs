//! The full snapshot over `POST /cmd` on a large synthetic journal, with
//! the counting allocator of `src/alloc_probe.rs` installed for this test
//! binary only: the answer is streamed, so no single block comes near the
//! size of its JSON, and a resent request shares the first one's build
//! instead of building a second copy beside it
//! (`docs/investigations/daemon-big-allocations.md`).
use sambl_daemon::Daemon;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;

#[allow(dead_code)]
#[path = "../src/alloc_probe.rs"]
mod alloc_probe;

// With the feature the module installs it itself.
#[cfg(not(feature = "alloc-probe"))]
#[global_allocator]
static PROBE: alloc_probe::Probe = alloc_probe::Probe;

const TOKEN: &str = "snapshot-alloc-token";

/// Messages in the synthetic journal and the body of each: about 41 MB
/// of snapshot JSON, past the 32 MiB step of a doubling buffer.
const MESSAGES: usize = 10_000;
const BODY: usize = 4_000;

/// The largest block a streamed full snapshot may need: its decoded rows
/// (a `Vec` of 10 000 messages is about 3 MB) and the 64 KiB write
/// buffer, never the JSON (41 MB) in one piece.
const MAX_BLOCK: usize = 32 << 20;

/// The probe counts every thread of the process: one measurement at a time.
static PROBE_TURN: Mutex<()> = Mutex::new(());

/// A daemon serving an in-memory journal of its own with [`MESSAGES`] big
/// messages.
fn big_daemon() -> SocketAddr {
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = {
        let mut journal = sambl_journal::Journal::open_in_memory().unwrap();
        let body = "m".repeat(BODY);
        let events: Vec<sambl_wire::Event> = (0..MESSAGES)
            .map(|n| sambl_wire::Event::MessageCreated {
                message: sambl_wire::OrchestrationMessage {
                    id: format!("message-{n}"),
                    run_id: sambl_wire::RunId(format!("run-{}", n % 20)),
                    from: "agent-1".into(),
                    to: "agent-2".into(),
                    message_type: "message".into(),
                    subject: String::new(),
                    body: body.clone(),
                    stage_id: None,
                    attempt_id: None,
                    created_at: "2026-11-30T00:00:00Z".into(),
                    attention_id: None,
                    queued_for: None,
                    delivered_at: None,
                    undeliverable: None,
                    route: None,
                },
            })
            .collect();
        journal.append_all(&events).unwrap();
        Daemon::over_journal(journal).unwrap()
    };
    daemon.set_api_token(Some(TOKEN.into()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || sambl_daemon::http::serve_on(listener, daemon));
    addr
}

fn snapshot_request(addr: SocketAddr, request_id: &str) -> String {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "cmd",
        "params": {"kind": "snapshot"},
        "request_id": request_id,
    })
    .to_string();
    format!(
        "POST /cmd HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Send a snapshot request; its answer is not read yet.
fn send(addr: SocketAddr, request_id: &str) -> TcpStream {
    let mut stream = None;
    for _ in 0..100 {
        match TcpStream::connect(addr) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    let mut stream = stream.expect("the daemon listens");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(120)))
        .unwrap();
    stream
        .write_all(snapshot_request(addr, request_id).as_bytes())
        .unwrap();
    stream
}

/// The head of an answer; its body stays unread.
fn head(stream: TcpStream) -> (BufReader<TcpStream>, String) {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "closed: {head}");
        if line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    (reader, head)
}

/// Read the rest of an answer, counted and dropped: the client allocates
/// nothing as big as the answer. Returns its length and its first bytes.
fn drain(mut reader: BufReader<TcpStream>) -> (u64, String) {
    let start = String::from_utf8_lossy(reader.fill_buf().unwrap())
        .chars()
        .take(40)
        .collect();
    let len = std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
    (len, start)
}

/// `json` without the snapshot's `"memory":{...}` object (flat), if any.
fn without_memory(json: &[u8]) -> Vec<u8> {
    let key = b"\"memory\":{";
    match json.windows(key.len()).position(|w| w == key) {
        Some(at) => {
            let end = at + json[at..].iter().position(|&b| b == b'}').unwrap() + 1;
            [&json[..at], &json[end..]].concat()
        }
        None => json.to_vec(),
    }
}

fn content_length(head: &str) -> u64 {
    head.lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|n| n.trim().parse().unwrap())
        })
        .expect("Content-Length")
}

#[test]
fn a_full_snapshot_over_cmd_never_needs_a_block_as_big_as_its_json() {
    // The probe counts every thread: the other test waits, even to set up.
    let _turn = PROBE_TURN.lock().unwrap_or_else(|p| p.into_inner());
    let addr = big_daemon();
    let ((len, start, declared), report) = alloc_probe::measure("POST /cmd Snapshot", || {
        let (reader, head) = head(send(addr, "one-request"));
        let (len, start) = drain(reader);
        (len, start, content_length(&head))
    });
    report.print();
    assert_eq!(len, declared, "the body is as long as announced");
    assert!(
        start.starts_with("{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{"),
        "{start}"
    );
    assert!(
        len > (MESSAGES * BODY) as u64,
        "{len} bytes: too small a test"
    );
    assert!(
        report.largest < MAX_BLOCK,
        "largest single block {} for a {len}-byte answer (bound {})",
        alloc_probe::bytes(report.largest),
        alloc_probe::bytes(MAX_BLOCK)
    );

    // The wire format is unchanged: the RPC envelope around exactly what
    // `GET /snapshot?full=1` sends.
    let whole = |request: String| {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = Vec::new();
        std::io::Read::read_to_end(&mut stream, &mut answer).unwrap();
        let at = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        answer.split_off(at + 4)
    };
    let cmd = whole(snapshot_request(addr, "format-check"));
    let full = whole(format!(
        "GET /snapshot?full=1 HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n"
    ));
    let mut expected = b"{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":".to_vec();
    expected.extend_from_slice(&full);
    expected.push(b'}');
    // Two reads: the machine's free memory may differ between them.
    assert!(
        without_memory(&cmd) == without_memory(&expected),
        "the /cmd answer wraps the full snapshot"
    );
    drop((cmd, full, expected));

    // What the CLI's verbs ask for leaves the messages out.
    let lean = serde_json::json!({
        "jsonrpc": "2.0", "id": 8, "method": "cmd", "params": {"kind": "snapshot-lean"},
    })
    .to_string();
    let lean = whole(format!(
        "POST /cmd HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{lean}",
        lean.len()
    ));
    let lean: serde_json::Value = serde_json::from_slice(&lean).unwrap();
    assert_eq!(lean["result"]["messages"], serde_json::json!([]), "{lean}");
    assert!(lean["result"]["runs"].is_array(), "{lean}");
}

#[test]
fn a_resent_snapshot_does_not_double_the_peak() {
    let _turn = PROBE_TURN.lock().unwrap_or_else(|p| p.into_inner());
    // One request alone, on a daemon of its own (nothing to share).
    let single = big_daemon();
    // The first request and its resend, on another one.
    let resent = big_daemon();
    let (_, alone) = alloc_probe::measure("one Snapshot", || {
        let (reader, _) = head(send(single, "single-request"));
        drain(reader)
    });
    alone.print();
    // The CLI gives up reading after 8 s and sends the same request (same
    // request id) again while the daemon still works on the first one:
    // both arrive before either is answered.
    let (lens, both) = alloc_probe::measure("a Snapshot and its resend", || {
        let first = send(resent, "resent-request");
        let second = send(resent, "resent-request");
        let first = drain(head(first).0).0;
        (first, drain(head(second).0).0)
    });
    both.print();
    assert_eq!(lens.0, lens.1, "both get the same answer");
    // A shared build adds next to nothing; a second build beside the first
    // (the old code) added half a request or more even on this in-memory
    // journal, whose reads take turns under the daemon lock.
    assert!(
        both.peak * 4 < alone.peak * 5,
        "a resend peaked at {} against {} for one request",
        alloc_probe::bytes(both.peak),
        alloc_probe::bytes(alone.peak)
    );
}
