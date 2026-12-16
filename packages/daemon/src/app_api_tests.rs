//! The app API over the remote listener (docs/remote-access.md, "App
//! API"): device auth with Bearer and revoked tokens, page sizes, gzip and
//! ETags, stream resume and reset, and resent commands applied once.

use super::*;
use sambl_wire::{Event, OrchestrationMessage, Run, RunId};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::time::Duration;

const HOST: &str = "Host: desk.example.ts.net\r\n";

struct Remote {
    shared: Arc<Mutex<Daemon>>,
    addr: SocketAddr,
    local: SocketAddr,
    path: std::path::PathBuf,
    _dir: sambl_natives::scratch::TempGuard,
}

/// A daemon on a journal file with its remote listener on, serving.
fn serve_remote(name: &str) -> Remote {
    let dir = sambl_natives::scratch::TempGuard::new(name);
    let path = dir.join("j.db");
    let mut daemon = Daemon::open(&path).unwrap();
    daemon
        .execute(sambl_wire::Command::RemoteSetSettings {
            settings: sambl_wire::RemoteSettings {
                enabled: true,
                listen: "127.0.0.1:0".into(),
                public_url: "https://desk.example.ts.net".into(),
            },
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let local = listener.local_addr().unwrap();
    let shared = Arc::new(Mutex::new(daemon));
    let serving = Arc::clone(&shared);
    std::thread::spawn(move || serve_on_shared(listener, serving));
    let mut addr = None;
    for _ in 0..250 {
        addr = shared.lock().unwrap().remote.listening.clone();
        if addr.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Remote {
        shared,
        addr: addr.expect("remote listener").parse().unwrap(),
        local,
        path,
        _dir: dir,
    }
}

fn connect(addr: SocketAddr) -> (TcpStream, BufReader<TcpStream>) {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let reader = BufReader::new(stream.try_clone().unwrap());
    (stream, reader)
}

/// One request; the answer's head and raw body.
fn send(addr: SocketAddr, head_lines: &str, body: &str) -> (String, Vec<u8>) {
    let (mut stream, mut reader) = connect(addr);
    let req = format!(
        "{head_lines}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut head = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "closed mid-head");
        if line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).unwrap();
    (head, body)
}

fn get(addr: SocketAddr, path: &str, headers: &str) -> (String, Vec<u8>) {
    send(addr, &format!("GET {path} HTTP/1.1\r\n{HOST}{headers}"), "")
}

fn get_json(addr: SocketAddr, path: &str, headers: &str) -> serde_json::Value {
    let (head, body) = get(addr, path, headers);
    assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
    serde_json::from_slice(&body).unwrap()
}

fn status(head: &str) -> u16 {
    head.split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

/// Pair a device; its token.
fn pair(remote: &Remote) -> String {
    let code = remote
        .shared
        .lock()
        .unwrap()
        .remote_pair_start()
        .unwrap()
        .code;
    let (head, body) = send(
        remote.addr,
        &format!("POST /pair HTTP/1.1\r\n{HOST}"),
        &format!(r#"{{"code":"{code}","name":"iPhone"}}"#),
    );
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let paired: serde_json::Value = serde_json::from_slice(&body).unwrap();
    paired["token"].as_str().unwrap().to_owned()
}

fn bearer(token: &str) -> String {
    format!("Authorization: Bearer {token}\r\n")
}

/// A paused plan (nothing dispatches or launches for it) journaled as is.
fn add_plan(remote: &Remote, id: &str, title: &str) -> RunId {
    let run: Run = serde_json::from_value(serde_json::json!({
        "id": id, "title": title, "status": "running", "pipeline": {"stages": []},
        "root": "C:/work/acme-web", "paused": true,
    }))
    .unwrap();
    remote
        .shared
        .lock()
        .unwrap()
        .journal
        .append(&Event::RunCreated { run })
        .unwrap();
    RunId(id.into())
}

fn message(id: &str, run: &str, from: &str, to: &str, body: &str) -> OrchestrationMessage {
    serde_json::from_value(serde_json::json!({
        "id": id, "run_id": run, "from": from, "to": to, "message_type": "message",
        "subject": "", "body": body, "stage_id": null, "attempt_id": null,
        "created_at": "1700000000000",
    }))
    .unwrap()
}

fn append_messages(remote: &Remote, messages: Vec<OrchestrationMessage>) {
    let events: Vec<Event> = messages
        .into_iter()
        .map(|message| Event::MessageCreated { message })
        .collect();
    remote
        .shared
        .lock()
        .unwrap()
        .journal
        .append_all(&events)
        .unwrap();
}

/// Every `/app/` read wants a paired device's token, as a Bearer header or
/// the PWA's cookie; a wrong or revoked one gets 401, and a revoked
/// device's open stream ends. Capabilities are open on both listeners.
#[test]
fn app_reads_take_bearer_tokens_and_refuse_revoked_ones() {
    let remote = serve_remote("app-auth");
    let addr = remote.addr;
    let caps = get_json(addr, "/app/capabilities", "");
    assert_eq!(caps["app_api_version"], sambl_wire::APP_API_VERSION);
    assert_eq!(caps["protocol_version"], sambl_wire::PROTOCOL_VERSION);
    let features: Vec<&str> = caps["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f.as_str())
        .collect();
    for feature in [
        "stream-resume",
        "stream-slim",
        "durable-request-replay",
        "app-reads",
    ] {
        assert!(features.contains(&feature), "{features:?}");
    }
    let (head, _) = send(
        remote.local,
        &format!(
            "GET /app/capabilities HTTP/1.1\r\nHost: {}\r\n",
            remote.local
        ),
        "",
    );
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");

    for path in [
        "/app/inbox",
        "/app/conversations",
        "/app/plans",
        "/app/agents",
        "/app/conversations/run-x/messages",
        "/app/plans/run-x",
        "/stream?slim=1",
    ] {
        assert_eq!(
            status(&get(addr, path, "").0),
            401,
            "{path} without a token"
        );
        assert_eq!(
            status(&get(addr, path, &bearer("not-a-device")).0),
            401,
            "{path} with a wrong token"
        );
    }
    let token = pair(&remote);
    let inbox = get_json(addr, "/app/inbox", &bearer(&token));
    assert!(
        inbox["briefs"].is_array() && inbox["cursor"].as_u64().unwrap() > 0,
        "{inbox}"
    );
    let cookie = format!("Cookie: sambl_device={token}\r\n");
    get_json(addr, "/app/plans", &cookie);
    // An unknown run is a 404, not an empty page.
    assert_eq!(
        status(&get(addr, "/app/plans/run-x", &bearer(&token)).0),
        404
    );
    // `/cmd` with the Bearer header.
    let (head, body) = send(
        addr,
        &format!("POST /cmd HTTP/1.1\r\n{HOST}{}", bearer(&token)),
        r#"{"jsonrpc":"2.0","id":1,"method":"cmd","params":{"kind":"message-list","run_id":"run-x"}}"#,
    );
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(!String::from_utf8_lossy(&body).contains("not paired"));

    // A stream open while the device is revoked ends.
    let (mut stream, mut reader) = connect(addr);
    let req = format!(
        "GET /stream?slim=1 HTTP/1.1\r\n{HOST}{}\r\n",
        bearer(&token)
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with("HTTP/1.1 200"), "{line}");
    let device_id = remote.shared.lock().unwrap().remote_status().devices[0]
        .id
        .clone();
    remote
        .shared
        .lock()
        .unwrap()
        .execute(sambl_wire::Command::RemoteDeviceRevoke { device_id })
        .unwrap();
    let mut rest = String::new();
    let started = std::time::Instant::now();
    while reader.read_line(&mut rest).is_ok_and(|n| n > 0) {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "stream outlived revoke"
        );
    }
    for path in ["/app/inbox", "/app/conversations", "/stream?slim=1"] {
        assert_eq!(
            status(&get(addr, path, &bearer(&token)).0),
            401,
            "{path} revoked"
        );
    }
    assert_eq!(status(&get(addr, "/app/inbox", &cookie).0), 401);
}

/// A conversation pages back by `before`, `limit` caps at the page
/// maximum, the user's lines carry their delivery state, and other
/// agents' messages to each other stay out. Answers are gzipped for a
/// client that takes it and carry an ETag that survives new events.
#[test]
fn conversations_page_by_before_with_capped_sizes() {
    let remote = serve_remote("app-pages");
    let addr = remote.addr;
    let token = pair(&remote);
    let auth = bearer(&token);
    let run = add_plan(&remote, "run-pages", "Paged plan");
    let mut messages = Vec::new();
    for n in 0..130 {
        messages.push(if n % 2 == 0 {
            message(
                &format!("m-{n:03}"),
                &run.0,
                "user",
                "orchestrator",
                &format!("line {n}"),
            )
        } else {
            message(
                &format!("m-{n:03}"),
                &run.0,
                "agent-o",
                "user",
                &format!("line {n}"),
            )
        });
        // Not chat: agents talking to each other.
        messages.push(message(
            &format!("x-{n:03}"),
            &run.0,
            "agent-o",
            "agent-w",
            "work",
        ));
    }
    append_messages(&remote, messages);
    let path = format!("/app/conversations/{}/messages", run.0);
    let ids = |page: &serde_json::Value| -> Vec<String> {
        page["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["message"]["id"].as_str().unwrap().to_owned())
            .collect()
    };

    let page = get_json(addr, &path, &auth);
    let first = ids(&page);
    assert_eq!(first.len(), crate::app_api::MESSAGES_PAGE_DEFAULT as usize);
    assert_eq!(first.first().unwrap(), "m-080");
    assert_eq!(first.last().unwrap(), "m-129");
    assert_eq!(page["more_before"], true);
    let line = &page["lines"][0];
    assert_eq!(
        (line["side"].as_str(), line["delivery"].as_str()),
        (Some("user"), Some("sent"))
    );
    assert_eq!(page["lines"][1]["side"], "agent");
    assert!(page["lines"][1]["delivery"].is_null());

    let older = get_json(addr, &format!("{path}?before=m-080&limit=30"), &auth);
    let older_ids = ids(&older);
    assert_eq!(older_ids.len(), 30);
    assert_eq!(
        (older_ids[0].as_str(), older_ids[29].as_str()),
        ("m-050", "m-079")
    );
    let oldest = get_json(addr, &format!("{path}?before=m-050&limit=60"), &auth);
    assert_eq!(ids(&oldest).len(), 50);
    assert_eq!(oldest["more_before"], false);
    // `limit` never goes past the maximum.
    let all = get_json(addr, &format!("{path}?limit=100000"), &auth);
    assert_eq!(ids(&all).len(), 130);
    const { assert!(crate::app_api::MESSAGES_PAGE_MAX >= 130) };
    let one = get_json(addr, &format!("{path}?limit=0"), &auth);
    assert_eq!(ids(&one), ["m-129"]);
    // With a partner: the user's lines to someone else stay out.
    append_messages(
        &remote,
        vec![message("m-to-worker", &run.0, "user", "agent-w", "psst")],
    );
    let with = get_json(addr, &format!("{path}?with=orchestrator&limit=2"), &auth);
    assert_eq!(ids(&with), ["m-128", "m-129"]);
    let any = get_json(addr, &format!("{path}?limit=1"), &auth);
    assert_eq!(ids(&any), ["m-to-worker"]);

    // The conversation list names the plan with its newest line.
    let list = get_json(addr, "/app/conversations", &auth);
    let plan = list["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["run_id"] == run.0)
        .unwrap();
    assert_eq!(plan["kind"], "plan");
    assert_eq!(plan["recipient"], "orchestrator");
    assert_eq!(plan["last"]["message"]["id"], "m-129");
    let plans = get_json(addr, "/app/plans", &auth);
    assert_eq!(plans["plans"][0]["run_id"], run.0);
    let detail = get_json(addr, &format!("/app/plans/{}", run.0), &auth);
    assert_eq!(detail["run"]["title"], "Paged plan");

    // gzip for a client that takes it; the same JSON inside.
    let (head, body) = get(addr, &path, &format!("{auth}Accept-Encoding: gzip, br\r\n"));
    assert!(head.contains("Content-Encoding: gzip"), "{head}");
    let mut plain = String::new();
    flate2::read::GzDecoder::new(&body[..])
        .read_to_string(&mut plain)
        .unwrap();
    let unpacked: serde_json::Value = serde_json::from_str(&plain).unwrap();
    assert_eq!(ids(&unpacked), first_after(&first));
    let (head, _) = get(addr, &path, &format!("{auth}Accept-Encoding: gzip;q=0\r\n"));
    assert!(!head.contains("Content-Encoding"), "{head}");

    // An unchanged read answers 304, even after unrelated events.
    let (head, _) = get(addr, &path, &auth);
    let tag = head
        .lines()
        .find_map(|l| l.strip_prefix("ETag: "))
        .unwrap()
        .trim()
        .to_owned();
    remote
        .shared
        .lock()
        .unwrap()
        .journal
        .append(&Event::AttentionUpserted {
            item: sambl_wire::AttentionItem {
                id: "unrelated".into(),
                label: "unrelated".into(),
                ..Default::default()
            },
        })
        .unwrap();
    let (head, body) = get(addr, &path, &format!("{auth}If-None-Match: {tag}\r\n"));
    assert_eq!(status(&head), 304, "{head}");
    assert!(body.is_empty());
    append_messages(
        &remote,
        vec![message("m-new", &run.0, "agent-o", "user", "news")],
    );
    let (head, _) = get(addr, &path, &format!("{auth}If-None-Match: {tag}\r\n"));
    assert_eq!(status(&head), 200, "{head}");
}

/// The page the gzip read must match: the default page after `m-to-worker`
/// joined it (the newest 50 lines).
fn first_after(first: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = first[1..].to_vec();
    ids.push("m-to-worker".into());
    ids
}

/// A stream frame: its `event:` name (empty for an event frame), `id:` and
/// data.
#[derive(Debug, Default)]
struct Frame {
    name: String,
    id: Option<u64>,
    data: serde_json::Value,
}

fn next_frame(reader: &mut impl BufRead) -> Frame {
    let mut frame = Frame::default();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "stream closed");
        let line = line.trim_end();
        if line.is_empty() {
            if frame.data.is_null() && frame.name.is_empty() {
                continue;
            }
            return frame;
        }
        if let Some(name) = line.strip_prefix("event: ") {
            frame.name = name.to_owned();
        } else if let Some(id) = line.strip_prefix("id: ") {
            frame.id = id.parse().ok();
        } else if let Some(data) = line.strip_prefix("data: ") {
            frame.data = serde_json::from_str(data).unwrap();
        }
    }
}

/// Open `/stream` with `query` and `headers`; past the response head.
fn open_stream(addr: SocketAddr, query: &str, headers: &str) -> BufReader<TcpStream> {
    let (mut stream, mut reader) = connect(addr);
    let req = format!("GET /stream?{query} HTTP/1.1\r\n{HOST}{headers}\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        assert!(!line.starts_with("HTTP/1.1 4"), "{line}");
    }
    std::mem::forget(stream);
    reader
}

/// A reopen with `Last-Event-ID` gets exactly the events it missed, as
/// slim hints with their ids; a cursor past the journal or too far behind
/// gets `event: reset` to the head instead; quiet streams ping.
#[test]
fn a_stream_resumes_after_a_gap_and_resets_when_it_cannot() {
    let remote = serve_remote("app-stream");
    let addr = remote.addr;
    let token = pair(&remote);
    let auth = bearer(&token);
    let run = add_plan(&remote, "run-stream", "Streamed plan");
    let head = remote.shared.lock().unwrap().journal.latest_seq().unwrap();

    // The client saw everything up to `head`, then dropped; 5 messages came.
    append_messages(
        &remote,
        (0..5)
            .map(|n| message(&format!("s-{n}"), &run.0, "agent-o", "user", "hi"))
            .collect(),
    );
    let mut reader = open_stream(
        addr,
        "slim=1&since=1",
        &format!("{auth}Last-Event-ID: {head}\r\n"),
    );
    let hello = next_frame(&mut reader);
    assert_eq!(hello.name, "hello");
    assert_eq!(hello.data["cursor"], head, "Last-Event-ID wins over since=");
    for n in 0..5 {
        let frame = next_frame(&mut reader);
        assert_eq!(frame.name, "", "{frame:?}");
        assert_eq!(frame.id, Some(head + 1 + n));
        assert_eq!(frame.data["seq"], head + 1 + n);
        assert_eq!(frame.data["kind"], "message-created");
        assert_eq!(frame.data["scope"], "chat");
        assert_eq!(frame.data["run_id"], run.0);
        assert_eq!(frame.data["id"], format!("s-{n}"));
    }
    // Live events follow, still slim.
    remote
        .shared
        .lock()
        .unwrap()
        .journal
        .append(&Event::AttentionUpserted {
            item: sambl_wire::AttentionItem {
                id: "item-live".into(),
                label: "live".into(),
                ..Default::default()
            },
        })
        .unwrap();
    let live = next_frame(&mut reader);
    assert_eq!(
        (live.id, live.data["scope"].as_str()),
        (Some(head + 6), Some("inbox"))
    );
    assert_eq!(live.data["id"], "item-live");

    // A full stream resumes the same way, with whole events and ids.
    let mut full = open_stream(
        addr,
        "cursor=0",
        &format!("{auth}Last-Event-ID: {}\r\n", head + 4),
    );
    let frame = next_frame(&mut full);
    assert_eq!(frame.id, Some(head + 5));
    assert_eq!(frame.data["event"]["message"]["id"], "s-4");

    // A cursor past the head: reset to the head, on full streams too.
    let now = head + 6;
    let mut ahead = open_stream(addr, &format!("cursor={}", now + 100), &auth);
    let reset = next_frame(&mut ahead);
    assert_eq!(reset.name, "reset");
    assert_eq!(
        (reset.data["reason"].as_str(), reset.data["cursor"].as_u64()),
        (Some("ahead"), Some(now))
    );

    // Too far behind for a slim stream: reset, no replay of the gap.
    let filler: Vec<Event> = (0..crate::http::RESUME_MAX_GAP + 5)
        .map(|n| Event::AttentionUpserted {
            item: sambl_wire::AttentionItem {
                id: format!("filler-{n}"),
                label: "filler".into(),
                ..Default::default()
            },
        })
        .collect();
    remote
        .shared
        .lock()
        .unwrap()
        .journal
        .append_all(&filler)
        .unwrap();
    let latest = remote.shared.lock().unwrap().journal.latest_seq().unwrap();
    let mut behind = open_stream(addr, &format!("slim=1&since={head}&heartbeat=5"), &auth);
    let reset = next_frame(&mut behind);
    assert_eq!(reset.name, "reset");
    assert_eq!(
        (reset.data["reason"].as_str(), reset.data["cursor"].as_u64()),
        (Some("gap"), Some(latest))
    );
    let hello = next_frame(&mut behind);
    assert_eq!(
        (hello.name.as_str(), hello.data["heartbeat_secs"].as_u64()),
        ("hello", Some(5))
    );
    // Nothing more happens: a ping within the heartbeat.
    let started = std::time::Instant::now();
    let ping = next_frame(&mut behind);
    assert_eq!(ping.name, "ping", "{ping:?}");
    assert_eq!(ping.data["head"], latest);
    assert!(started.elapsed() < Duration::from_secs(8));
}

/// A phone resending a command whose answer it lost (same `request_id`)
/// gets the first answer and no second message, also from a daemon
/// restarted on the same journal.
#[test]
fn a_resent_send_is_applied_once_even_across_a_restart() {
    let remote = serve_remote("app-resend");
    let addr = remote.addr;
    let token = pair(&remote);
    let run = add_plan(&remote, "run-resend", "Resend plan");
    let request_id = format!("phone-{}", std::process::id());
    let send_cmd = |id: u64| {
        let rpc = serde_json::json!({
            "jsonrpc": "2.0", "id": id, "method": "cmd", "request_id": request_id,
            "params": {
                "kind": "message-send", "run_id": run.0, "from": "user", "to": "orchestrator",
                "message_type": "message", "subject": "Ship it", "body": "Ship it tonight.",
                "stage_id": null, "attempt_id": null,
            },
        })
        .to_string();
        let (head, body) = send(
            addr,
            &format!("POST /cmd HTTP/1.1\r\n{HOST}{}", bearer(&token)),
            &rpc,
        );
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()
    };
    let first = send_cmd(1);
    assert!(first["error"].is_null(), "{first}");
    let again = send_cmd(2);
    assert_eq!(again["id"], 2);
    assert_eq!(again["result"], first["result"]);
    let sent = |journal: &sambl_journal::Journal| {
        journal
            .messages_of_run(&run)
            .unwrap()
            .into_iter()
            .filter(|m| m.body == "Ship it tonight.")
            .count()
    };
    assert_eq!(sent(&remote.shared.lock().unwrap().journal), 1);

    // The answer is in the journal under the device's key...
    let device_id = remote.shared.lock().unwrap().remote_status().devices[0]
        .id
        .clone();
    let key = crate::replay::durable_key(&device_id, &request_id);
    // ...so a daemon opened afresh on it answers the resend as well.
    let restarted = Daemon::open(&remote.path).unwrap();
    let kept = restarted.durable_answer(&key, 7).expect("kept answer");
    assert_eq!(kept.id, 7);
    assert_eq!(
        kept.result,
        serde_json::from_value(first["result"].clone()).unwrap()
    );
    assert!(restarted
        .durable_answer("request-replay:other:x", 1)
        .is_none());
    assert_eq!(sent(&restarted.journal), 1);
}

/// A long command holding the daemon lock no longer stalls a phone: its
/// token check, its `/app/` reads and its stream's events need no lock
/// (docs/mobile/phone-diagnosis.md, cause 4).
#[test]
fn a_phone_reads_and_streams_while_the_daemon_lock_is_held() {
    let remote = serve_remote("app-lock");
    let addr = remote.addr;
    let token = pair(&remote);
    let auth = bearer(&token);
    let run = add_plan(&remote, "run-lock", "Locked plan");
    let head = remote.shared.lock().unwrap().journal.latest_seq().unwrap();
    let mut reader = open_stream(addr, &format!("slim=1&since={head}"), &auth);
    assert_eq!(next_frame(&mut reader).name, "hello");

    let (held, wait) = std::sync::mpsc::channel();
    let shared = Arc::clone(&remote.shared);
    let holder = std::thread::spawn(move || {
        let _guard = shared.lock().unwrap();
        held.send(()).unwrap();
        std::thread::sleep(Duration::from_secs(4));
    });
    wait.recv().unwrap();
    let started = std::time::Instant::now();
    get_json(addr, "/app/inbox", &auth);
    get_json(addr, "/app/conversations", &auth);
    get_json(
        addr,
        &format!("/app/conversations/{}/messages", run.0),
        &auth,
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "reads waited for the lock: {:?}",
        started.elapsed()
    );
    // Another writer of the journal (as the daemon's own appends are, to
    // a stream's reader): the event reaches the phone while the lock is held.
    let mut writer = sambl_journal::Journal::open(&remote.path).unwrap();
    writer
        .append(&Event::MessageCreated {
            message: message("held-1", &run.0, "agent-o", "user", "still here"),
        })
        .unwrap();
    let frame = next_frame(&mut reader);
    assert_eq!(frame.data["id"], "held-1", "{frame:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the event waited for the lock: {:?}",
        started.elapsed()
    );
    holder.join().unwrap();
}

/// The UI bundle's files carry an ETag, so the phone's launch-time
/// revalidation of `index.html` costs a 304, and come gzipped to a remote
/// client that takes it (diagnosis cause 5).
#[test]
fn static_files_revalidate_with_etags_and_come_gzipped() {
    let dir = sambl_natives::scratch::TempGuard::new("app-static");
    let html = format!(
        "<html><head></head><body>{}</body></html>",
        "x".repeat(4000)
    );
    std::fs::write(dir.join("index.html"), &html).unwrap();
    let endpoint = RemoteEndpoint {
        ui: Some(dir.to_path_buf()),
        ..RemoteEndpoint::default()
    };
    let serve = |gzip: bool, if_none_match: Option<&str>| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        GZIP_OK.set(gzip);
        serve_static(&mut server, &endpoint, "/", false, if_none_match, false);
        GZIP_OK.set(false);
        drop(server);
        let mut raw = Vec::new();
        BufReader::new(client).read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8_lossy(&raw[..split]).into_owned(),
            raw[split + 4..].to_vec(),
        )
    };
    let (head, body) = serve(false, None);
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(String::from_utf8_lossy(&body).contains("sambl-remote"));
    let tag = head
        .lines()
        .find_map(|l| l.strip_prefix("ETag: "))
        .unwrap()
        .to_owned();
    let (head, body) = serve(false, Some(&tag));
    assert!(head.starts_with("HTTP/1.1 304"), "{head}");
    assert!(body.is_empty());
    let (head, body) = serve(true, None);
    assert!(head.contains("Content-Encoding: gzip"), "{head}");
    assert!(body.len() < html.len() / 4, "{} bytes", body.len());
}

/// An agent card carries its PTY's own size, and a desktop resize
/// (`pane-resized`) shows on the next read: the phone draws the terminal at
/// that size and never resizes it.
#[test]
fn agent_cards_carry_the_pty_size() {
    let remote = serve_remote("app-agent-size");
    let token = pair(&remote);
    let run = add_plan(&remote, "run-size", "Sized");
    let spawned: Event = serde_json::from_value(serde_json::json!({
        "kind": "agent-spawned",
        "agent": {"id": "agent-size", "profile": "claude", "run_id": run.0, "pane_id": "pane-size"},
        "pane": {"id": "pane-size", "run_id": run.0, "title": "Orchestrator", "restart": {
            "cwd": "C:/work/acme-web", "cols": 120, "rows": 40,
            "profile": {"name": "claude", "binary": "claude", "args": [], "profile": ""},
        }},
    }))
    .unwrap();
    let journal = |event: Event| {
        remote
            .shared
            .lock()
            .unwrap()
            .journal
            .append(&event)
            .unwrap();
    };
    journal(spawned);
    let card = |agents: serde_json::Value| {
        let card = agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|card| card["agent_id"] == "agent-size")
            .cloned()
            .expect("the agent's card");
        (card["cols"].as_u64(), card["rows"].as_u64())
    };
    let agents = get_json(remote.addr, "/app/agents", &bearer(&token));
    assert_eq!(card(agents), (Some(120), Some(40)));
    journal(Event::PaneResized {
        pane_id: sambl_wire::PaneId("pane-size".into()),
        cols: 100,
        rows: 30,
    });
    let agents = get_json(remote.addr, "/app/agents", &bearer(&token));
    assert_eq!(card(agents), (Some(100), Some(30)));
}

/// A sleeping pane has no agent, but the phone lists it so the user can
/// find and wake it: a card marked sleeping, its pane id as `agent_id`,
/// its CLI's name and since when it sleeps. Woken, the live agent's card
/// takes its place.
#[test]
fn a_sleeping_pane_keeps_a_card_and_cards_name_their_cli() {
    let remote = serve_remote("app-agent-sleeping");
    let token = pair(&remote);
    let run = add_plan(&remote, "run-sleep", "Sleepy");
    let spawned = |agent: &str| -> Event {
        serde_json::from_value(serde_json::json!({
            "kind": "agent-spawned",
            "agent": {"id": agent, "profile": "claude", "run_id": run.0, "pane_id": "pane-orchestrator-1"},
            "pane": {"id": "pane-orchestrator-1", "run_id": run.0, "title": "orchestrator · claude", "restart": {
                "cwd": "C:/work/acme-web", "cols": 120, "rows": 40,
                "profile": {"name": "orchestrator · claude", "binary": "C:/work/tools/claude.exe", "args": [], "profile": ""},
            }},
        }))
        .unwrap()
    };
    let journal = |event: Event| {
        remote
            .shared
            .lock()
            .unwrap()
            .journal
            .append(&event)
            .unwrap();
    };
    let cards = || {
        get_json(remote.addr, "/app/agents", &bearer(&token))["agents"]
            .as_array()
            .unwrap()
            .clone()
    };
    journal(spawned("agent-o1"));
    let live = cards();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["cli"], "claude");
    assert_eq!(live[0]["sleeping"], false);

    journal(Event::AgentExited {
        agent_id: sambl_wire::AgentId("agent-o1".into()),
        code: 0,
    });
    journal(Event::PaneSlept {
        pane_id: sambl_wire::PaneId("pane-orchestrator-1".into()),
        sleep: serde_json::from_value(serde_json::json!({
            "reason": "idle", "at": "1700000000000", "screen": "",
        }))
        .unwrap(),
    });
    let asleep = cards();
    assert_eq!(asleep.len(), 1, "{asleep:?}");
    let card = &asleep[0];
    assert_eq!(card["sleeping"], true);
    assert_eq!(card["agent_id"], "pane-orchestrator-1");
    assert_eq!(card["pane_id"], "pane-orchestrator-1");
    assert_eq!(card["role"], "orchestrator");
    assert_eq!(card["run_title"], "Sleepy");
    assert_eq!(card["cli"], "claude");
    assert_eq!(card["activity_since"], 1_700_000_000_000u64);
    // The plan's own view lists it too.
    let detail = get_json(remote.addr, "/app/plans/run-sleep", &bearer(&token));
    assert_eq!(detail["agents"][0]["sleeping"], true);

    journal(spawned("agent-o2"));
    journal(
        serde_json::from_value(serde_json::json!({
            "kind": "pane-woken", "pane_id": "pane-orchestrator-1", "at": "1700000060000",
        }))
        .unwrap(),
    );
    let woken = cards();
    assert_eq!(woken.len(), 1, "{woken:?}");
    assert_eq!(woken[0]["agent_id"], "agent-o2");
    assert_eq!(woken[0]["sleeping"], false);
}

/// A plan card says which step runs now, with its worker, how many steps
/// wait for acceptance and the failing command of its newest check;
/// `/app/checks` lists running checks first, then the newest finished ones
/// of plans that are not archived, with their plan's and stage's titles.
#[test]
fn plan_cards_say_what_runs_now_and_checks_list_running_then_recent() {
    let remote = serve_remote("app-api-plan-now");
    let token = pair(&remote);
    let auth = bearer(&token);
    let run = add_plan(&remote, "run-now", "WF Migration");
    let gone = add_plan(&remote, "run-gone", "Archived plan");
    let stage = |id: &str, title: &str, status: &str, accepted: bool| -> Event {
        Event::StageAdded {
            run_id: run.clone(),
            stage: serde_json::from_value(serde_json::json!({
                "id": id, "title": title, "kind": "implementor", "status": status,
                "accepted": accepted, "gate": false, "done_items": 0, "total_items": 0,
                "progress": 0.0, "proposed_by": if accepted { "human" } else { "agent" },
            }))
            .unwrap(),
            after: None,
        }
    };
    let check = |id: &str, run: &str, stage: Option<&str>, status: &str, failing: Option<&str>| {
        Event::CheckStarted {
            check: serde_json::from_value(serde_json::json!({
                "id": id, "run_id": run, "stage_id": stage, "status": status,
                "commands": [{"command": "cargo test", "dir": "C:/work/acme-web"}],
                "failing_command": failing, "log_path": "C:/work/check.log",
                "purpose": "attempt", "started_at": "1700000000000", "started_by": "agent-w",
                "timeout_secs": 600,
            }))
            .unwrap(),
        }
    };
    let attempt: sambl_wire::StageAttempt = serde_json::from_value(serde_json::json!({
        "id": "attempt-2", "number": 1, "run_id": run.0, "stage_id": "stage-2",
        "status": "running", "agent_id": "agent-w", "started_at": "1700000000500",
    }))
    .unwrap();
    {
        let mut daemon = remote.shared.lock().unwrap();
        daemon
            .journal
            .append_all(&[
                stage("stage-1", "Survey retry literals", "done", true),
                stage("stage-2", "Replace literals", "running", true),
                stage("stage-3", "Review handler diffs", "queued", true),
                stage("stage-4", "Browser smoke", "queued", false),
                Event::AttemptCreated { attempt },
                check("check-1", "run-now", Some("stage-2"), "pass", None),
                check("check-2", "run-gone", None, "fail", Some("ng test")),
                check("check-3", "run-now", Some("stage-2"), "running", None),
                check(
                    "check-4",
                    "run-now",
                    None,
                    "fail",
                    Some("cargo test -p handlers"),
                ),
            ])
            .unwrap();
        daemon
            .journal
            .append(&Event::RunArchived {
                run_id: gone.clone(),
                archived: true,
            })
            .unwrap();
    }

    let plans = get_json(remote.addr, "/app/plans", &auth);
    let card = plans["plans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["run_id"] == run.0)
        .unwrap();
    assert_eq!(card["stages_total"], 4);
    assert_eq!(card["stages_done"], 1);
    assert_eq!(card["stages_proposed"], 1);
    assert_eq!(card["now"]["stage_id"], "stage-2");
    assert_eq!(card["now"]["number"], 2);
    assert_eq!(card["now"]["status"], "running");
    assert_eq!(card["now"]["agent_id"], "agent-w");
    assert_eq!(card["now"]["since"], "1700000000500");
    assert_eq!(card["check_failed"], "cargo test -p handlers");

    let checks = get_json(remote.addr, "/app/checks", &auth);
    let ids: Vec<&str> = checks["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["check"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["check-3", "check-4", "check-1"]);
    assert_eq!(checks["checks"][0]["run_title"], "WF Migration");
    assert_eq!(checks["checks"][0]["stage_title"], "Replace literals");
    assert!(checks["checks"][1]["stage_title"].is_null());
    let caps = get_json(remote.addr, "/app/capabilities", "");
    assert!(caps["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "app-checks"));
}

/// A plan card carries its latest news (newest message or attempt start or
/// finish, never a heartbeat; `null` without any) for the app to order the
/// list as the desktop does, and a subplan of an archived plan leaves the
/// list with it.
#[test]
fn plan_cards_carry_latest_news_and_drop_subplans_of_archived_plans() {
    let remote = serve_remote("app-api-plan-news");
    let token = pair(&remote);
    let auth = bearer(&token);
    let busy = add_plan(&remote, "run-busy", "Busy plan");
    add_plan(&remote, "run-quiet", "Quiet plan");
    let gone = add_plan(&remote, "run-gone", "Archived plan");
    let child: Run = serde_json::from_value(serde_json::json!({
        "id": "run-gone-child", "title": "Its subplan", "status": "running",
        "pipeline": {"stages": []}, "root": "C:/work/acme-web", "paused": true,
        "parent": "run-gone",
    }))
    .unwrap();
    let attempt: sambl_wire::StageAttempt = serde_json::from_value(serde_json::json!({
        "id": "attempt-1", "number": 1, "run_id": busy.0, "stage_id": "stage-1",
        "status": "running", "agent_id": "agent-w", "started_at": "1700000000500",
        "heartbeat_at": "1700000009000",
    }))
    .unwrap();
    {
        let mut daemon = remote.shared.lock().unwrap();
        daemon
            .journal
            .append_all(&[
                Event::RunCreated { run: child },
                Event::AttemptCreated { attempt },
                Event::RunArchived {
                    run_id: gone.clone(),
                    archived: true,
                },
            ])
            .unwrap();
    }
    append_messages(
        &remote,
        vec![message("m-1", &busy.0, "orchestrator", "user", "Started")],
    );

    let plans = get_json(remote.addr, "/app/plans", &auth);
    let cards = plans["plans"].as_array().unwrap();
    let ids: Vec<&str> = cards
        .iter()
        .map(|c| c["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["run-busy", "run-quiet"]);
    // The message (1700000000000) is older than the attempt's start; the heartbeat is not news.
    assert_eq!(cards[0]["news_at"], "1700000000500");
    assert!(cards[1].get("news_at").is_some_and(|at| at.is_null()));
    assert!(cards[0].get("unlanded").is_none());
}

/// Each workspace's Coordinator reaches the phone: its conversation on top
/// of `/app/conversations` (its run ID filled as on `/snapshot`; the journal
/// stores the role without one), and its pane on `/app/agents` as a
/// `coordinator` card, awake and asleep, although a role's run has no Run
/// record.
#[test]
fn the_coordinator_reaches_the_conversations_and_the_agents() {
    let remote = serve_remote("app-coordinator");
    let token = pair(&remote);
    let run = add_plan(&remote, "run-coord", "A plan");
    let workspace = sambl_wire::workspace_key("C:/work/acme-web", &run);
    remote
        .shared
        .lock()
        .unwrap()
        .ensure_coordinator(&workspace)
        .unwrap();
    let role_run = crate::role_panes::role_run_id(&workspace, sambl_wire::COORDINATOR_ROLE);
    let pane_id = crate::role_panes::role_pane_id(&workspace, sambl_wire::COORDINATOR_ROLE);
    let journal = |event: Event| {
        remote
            .shared
            .lock()
            .unwrap()
            .journal
            .append(&event)
            .unwrap();
    };
    let conversations = || {
        get_json(remote.addr, "/app/conversations", &bearer(&token))["conversations"]
            .as_array()
            .unwrap()
            .clone()
    };
    let coordinator_cards = || -> Vec<serde_json::Value> {
        get_json(remote.addr, "/app/agents", &bearer(&token))["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|card| card["run_id"] == role_run.0.as_str())
            .cloned()
            .collect()
    };

    let list = conversations();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["kind"], "role");
    assert_eq!(list[0]["run_id"], role_run.0.as_str());
    assert_eq!(list[0]["recipient"], sambl_wire::COORDINATOR_ROLE);
    assert_eq!(list[0]["workspace_id"], workspace.as_str());
    assert_eq!(list[1]["run_id"], run.0.as_str());
    assert!(coordinator_cards().is_empty());

    journal(
        serde_json::from_value(serde_json::json!({
            "kind": "agent-spawned",
            "agent": {"id": "agent-coord", "profile": "claude", "run_id": role_run.0, "pane_id": pane_id.0},
            "pane": {"id": pane_id.0, "run_id": role_run.0, "title": "Coordinator · claude", "restart": {
                "cwd": "C:/work/acme-web", "cols": 120, "rows": 40,
                "profile": {"name": "Coordinator", "binary": "claude", "args": [], "profile": ""},
            }},
        }))
        .unwrap(),
    );
    assert_eq!(conversations()[0]["agent_id"], "agent-coord");
    let awake = coordinator_cards();
    assert_eq!(awake.len(), 1, "{awake:?}");
    assert_eq!(awake[0]["role"], "coordinator");
    assert_eq!(awake[0]["agent_id"], "agent-coord");
    assert_eq!(awake[0]["pane_id"], pane_id.0.as_str());
    assert_eq!(awake[0]["run_title"], "Coordinator");
    assert_eq!(awake[0]["sleeping"], false);

    journal(Event::AgentExited {
        agent_id: sambl_wire::AgentId("agent-coord".into()),
        code: 0,
    });
    journal(Event::PaneSlept {
        pane_id: pane_id.clone(),
        sleep: serde_json::from_value(serde_json::json!({
            "reason": "idle", "at": "1700000000000", "screen": "",
        }))
        .unwrap(),
    });
    let asleep = coordinator_cards();
    assert_eq!(asleep.len(), 1, "{asleep:?}");
    assert_eq!(asleep[0]["role"], "coordinator");
    assert_eq!(asleep[0]["agent_id"], pane_id.0.as_str());
    assert_eq!(asleep[0]["sleeping"], true);
}

/// A Coordinator's conversation reads like a plan's, though a role run has
/// no Run record: the user's message to it, its `message send --to user`
/// reply and its turn summary come back in order, paged and tagged alike;
/// an id that is neither a run nor a role is still 404.
#[test]
fn a_coordinator_conversation_reads_its_messages() {
    let remote = serve_remote("app-coordinator-messages");
    let addr = remote.addr;
    let token = pair(&remote);
    let auth = bearer(&token);
    let run = add_plan(&remote, "run-coord-msgs", "A plan");
    let workspace = sambl_wire::workspace_key("C:/work/acme-web", &run);
    remote
        .shared
        .lock()
        .unwrap()
        .ensure_coordinator(&workspace)
        .unwrap();
    let role_run = crate::role_panes::role_run_id(&workspace, sambl_wire::COORDINATOR_ROLE);
    let mut summary = message(
        "m-summary",
        &role_run.0,
        "agent-coord",
        "user",
        "Done: plan started.",
    );
    summary.message_type = sambl_wire::AGENT_REPLY_MESSAGE.into();
    append_messages(
        &remote,
        vec![
            message(
                "m-ask",
                &role_run.0,
                "user",
                "role:coordinator",
                "Start the plan",
            ),
            // Not chat: the Coordinator writing to an orchestrator.
            message("m-aside", &role_run.0, "agent-coord", "agent-o", "go"),
            message(
                "m-reply",
                &role_run.0,
                "agent-coord",
                "user",
                "Starting it now.",
            ),
            summary,
            // Another conversation's line.
            message("m-plan", &run.0, "user", "orchestrator", "hi"),
        ],
    );
    let path = format!("/app/conversations/{}/messages", role_run.0);
    let ids = |page: &serde_json::Value| -> Vec<String> {
        page["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["message"]["id"].as_str().unwrap().to_owned())
            .collect()
    };

    let page = get_json(addr, &path, &auth);
    assert_eq!(ids(&page), ["m-ask", "m-reply", "m-summary"]);
    assert_eq!(page["run_id"], role_run.0.as_str());
    assert_eq!(page["more_before"], false);
    let sides: Vec<&str> = page["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["side"].as_str().unwrap())
        .collect();
    assert_eq!(sides, ["user", "agent", "agent"]);
    assert_eq!(page["lines"][0]["delivery"], "sent");
    assert_eq!(page["lines"][2]["message"]["message_type"], "agent_reply");
    let with = get_json(addr, &format!("{path}?with=role:coordinator"), &auth);
    assert_eq!(ids(&with), ["m-ask", "m-reply", "m-summary"]);

    // Paging and ETags as for a plan.
    let newest = get_json(addr, &format!("{path}?limit=2"), &auth);
    assert_eq!(ids(&newest), ["m-reply", "m-summary"]);
    assert_eq!(newest["more_before"], true);
    let older = get_json(addr, &format!("{path}?limit=2&before=m-reply"), &auth);
    assert_eq!(ids(&older), ["m-ask"]);
    assert_eq!(older["more_before"], false);
    let (head, _) = get(addr, &path, &auth);
    let tag = head
        .lines()
        .find_map(|l| l.strip_prefix("ETag: "))
        .unwrap()
        .trim()
        .to_owned();
    let (head, _) = get(addr, &path, &format!("{auth}If-None-Match: {tag}\r\n"));
    assert_eq!(status(&head), 304, "{head}");
    append_messages(
        &remote,
        vec![message(
            "m-more",
            &role_run.0,
            "agent-coord",
            "user",
            "And done.",
        )],
    );
    let (head, _) = get(addr, &path, &format!("{auth}If-None-Match: {tag}\r\n"));
    assert_eq!(status(&head), 200, "{head}");

    for unknown in ["role-coordinator-00000000", "run-nope"] {
        let (head, _) = get(
            addr,
            &format!("/app/conversations/{unknown}/messages"),
            &auth,
        );
        assert_eq!(status(&head), 404, "{unknown}: {head}");
    }
}

/// A Coordinator's chat takes files from the phone like a plan's: the
/// upload for its role run (no Run record) is saved and its image served
/// back, over the remote listener with the device's token.
#[test]
fn a_coordinator_conversation_takes_an_attachment() {
    let remote = serve_remote("app-coordinator-attachment");
    let addr = remote.addr;
    let auth = bearer(&pair(&remote));
    let run = add_plan(&remote, "run-coord-files", "A plan");
    let workspace = sambl_wire::workspace_key("C:/work/acme-web", &run);
    remote
        .shared
        .lock()
        .unwrap()
        .ensure_coordinator(&workspace)
        .unwrap();
    let role_run = crate::role_panes::role_run_id(&workspace, sambl_wire::COORDINATOR_ROLE);
    let upload = |run: &str| {
        let (head, body) = send(
            addr,
            &format!(
                "POST /app/attachments?run={run} HTTP/1.1\r\n{HOST}{auth}Content-Type: image/jpeg\r\nX-Sambl-File-Name: shot.jpg\r\n"
            ),
            "jpeg-bytes",
        );
        let json = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        (head, json)
    };

    let (head, saved) = upload(&role_run.0);
    assert_eq!(status(&head), 200, "{head} {saved}");
    let path = std::path::PathBuf::from(saved["path"].as_str().unwrap());
    assert!(path.is_absolute(), "{path:?}");
    let chat_root = remote.shared.lock().unwrap().chat_files_root();
    assert_eq!(
        path.parent().unwrap(),
        chat_root.join(crate::scratch::owner_dir(&role_run.0))
    );
    let url = saved["url"].as_str().unwrap().to_owned();
    assert_eq!(url, format!("/app/attachments/{}/shot.jpg", role_run.0));
    let (head, body) = get(addr, &url, &auth);
    assert_eq!(status(&head), 200, "{head}");
    assert!(head.contains("Content-Type: image/jpeg"), "{head}");
    assert_eq!(body, b"jpeg-bytes");

    // A role-looking id of no role: still no conversation.
    let (head, refused) = upload("role-coordinator-00000000");
    assert_eq!(status(&head), 404, "{head} {refused}");
    let _ = std::fs::remove_dir_all(&chat_root);
}

/// `/app/plans` carries the slim usage off the lock: the readings, and at
/// most `USAGE_PLANS_MAX` plan shares per account, largest first.
#[test]
fn plans_carry_the_slim_usage_bounded() {
    use crate::usage::{Limits, Reading, SessionOwner, SessionSpend, Spend, View};
    let remote = serve_remote("app-api-usage");
    let token = pair(&remote);
    let auth = bearer(&token);
    let plans = get_json(remote.addr, "/app/plans", &auth);
    assert!(plans.get("usage").is_none(), "no reading yet: {plans}");
    let now = {
        let daemon = remote.shared.lock().unwrap();
        daemon.now()
    };
    let sessions = (0..12u64)
        .map(|i| SessionSpend {
            session: format!("s{i}"),
            owner: Some(SessionOwner {
                session: format!("s{i}"),
                run_id: format!("run-{i}"),
                pane_id: format!("pane-{i}"),
                role: "worker".into(),
                agent_id: format!("agent-{i}"),
                at: 1,
                ..SessionOwner::default()
            }),
            folder: None,
            windows: [
                Spend {
                    tokens: sambl_harness_claude::usage::Tokens {
                        input: 100 + i,
                        ..Default::default()
                    },
                    usd: None,
                },
                Spend::default(),
                Spend::default(),
            ],
        })
        .collect();
    {
        let mut daemon = remote.shared.lock().unwrap();
        let account = daemon.usage_account();
        daemon.set_usage_views(vec![View {
            account,
            limits: Limits {
                five_hour: Some(Reading {
                    used_percentage: 42.0,
                    resets_at_ms: now + 3_600_000,
                    observed_at_ms: now - 60_000,
                    agent_id: "agent-1".into(),
                }),
                seven_day: None,
            },
            since: [now - 5 * 3_600_000, now - 7 * 86_400_000],
            scanned_at: Some(now),
            sessions,
            ..View::default()
        }]);
    }
    let plans = get_json(remote.addr, "/app/plans", &auth);
    let account = &plans["usage"]["accounts"][0];
    assert_eq!(account["limits"]["five_hour"]["used_percentage"], 42.0);
    assert!(
        account["limits"]["seven_day"].is_null(),
        "unknown, never 0%"
    );
    let shares = account["plans_five_hour"].as_array().unwrap();
    assert_eq!(shares.len(), crate::app_api::USAGE_PLANS_MAX);
    assert_eq!(shares[0]["run_id"], "run-11", "largest share first");
}
