//! HTTP sidecar proof over real TCP against the production `serve_on`.
//! Raw HTTP/1.1 client so no HTTP dependency leaks into the workspace.
use sambl_daemon::Daemon;
use sambl_natives::scratch::TempGuard;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{LazyLock, Mutex};

/// This daemon's API token; [`round`] sends it, [`round_raw`] does not.
const TOKEN: &str = "roundtrip-token";

fn addr() -> String {
    static ADDR: LazyLock<String> = LazyLock::new(|| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        // Tests never run real agents: bare agent names launch fakes.
        sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
        std::thread::spawn(move || {
            let mut daemon = Daemon::in_memory().unwrap();
            daemon.set_api_token(Some(TOKEN.into()));
            sambl_daemon::http::serve_on(listener, daemon);
        });
        // The accept loop may not be up yet; callers retry (see `round`).
        addr
    });
    ADDR.clone()
}
static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// The plans' workspace root: an empty folder of its own. The temp dir
/// itself holds other tests' repos, which would make it a multi-repo
/// workspace. Shared by every test of the (process-wide) daemon, so never
/// dropped: its marker lets the janitor remove it once this process is gone.
fn test_root() -> String {
    static ROOT: LazyLock<TempGuard> = LazyLock::new(|| TempGuard::new("http-root"));
    ROOT.to_string_lossy().into_owned()
}

/// One request/response exchange with the API token. Retries while the
/// server thread starts.
fn round(req: &str) -> String {
    let (line, rest) = req.split_once("\r\n").expect("request line");
    round_raw(&format!(
        "{line}\r\nAuthorization: Bearer {TOKEN}\r\n{rest}"
    ))
}

/// [`round`] sending `req` exactly as given.
fn round_raw(req: &str) -> String {
    let addr = addr();
    let mut last = String::new();
    for _ in 0..50 {
        match TcpStream::connect(&addr) {
            Ok(mut s) => {
                s.write_all(req.as_bytes()).unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).unwrap();
                return out;
            }
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    panic!("http sidecar never came up: {last}");
}

fn post_cmd(id: u64, params: serde_json::Value) -> String {
    let frame = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "cmd",
        "params": params,
        "trace_id": format!("t-ui-test-{id}"),
    })
    .to_string();
    round(&format!(
        "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        frame.len(), frame
    ))
}

fn create_run(name: &str) -> (String, u64) {
    let root = test_root();
    let out = post_cmd(
        100,
        serde_json::json!({"kind": "run-create", "name": name, "root": root}),
    );
    assert!(out.contains(r#""seqs":["#), "run-create response: {out}");
    let response_body = out.split("\r\n\r\n").nth(1).expect("run-create body");
    let response: serde_json::Value = serde_json::from_str(response_body).expect("run-create json");
    let cursor = response["result"]["seqs"][0]
        .as_u64()
        .expect("run-create sequence");

    let snapshot = round("GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    let body = snapshot.split("\r\n\r\n").nth(1).expect("snapshot body");
    let value: serde_json::Value = serde_json::from_str(body).expect("snapshot json");
    let run_id = value["runs"]
        .as_array()
        .expect("runs array")
        .iter()
        .find(|run| run["title"] == name)
        .and_then(|run| run["id"].as_str())
        .expect("created run id")
        .to_string();
    (run_id, cursor)
}

#[test]
fn origin_and_host_gate() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for origin in [
        "http://localhost:5199",
        "http://127.0.0.1:5199",
        "tauri://localhost",
        "http://tauri.localhost",
    ] {
        let out = round(&format!(
            "GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {origin}\r\nConnection: close\r\n\r\n"
        ));
        assert!(out.contains("200 OK"), "allowed origin {origin}: {out}");
        assert!(
            out.contains(&format!("Access-Control-Allow-Origin: {origin}\r\n")),
            "origin echoed for {origin}: {out}"
        );
        assert!(!out.contains("Allow-Origin: *"), "never wildcard: {out}");
    }
    for origin in [
        "https://evil.example",
        "http://localhost.evil.example",
        "http://127.0.0.1.evil.example",
        "null",
        // Other loopback pages: dev servers workers run (ng serve, vite).
        "http://localhost:4200",
        "http://127.0.0.1:5173",
        "http://localhost",
    ] {
        let frame = r#"{"jsonrpc":"2.0","id":9,"method":"cmd","params":{"kind":"run-create","name":"csrf","root":"/tmp"},"trace_id":"t-csrf"}"#;
        let out = round(&format!(
            "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {origin}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{frame}",
            frame.len()
        ));
        assert!(
            out.contains("403 Forbidden"),
            "foreign origin {origin}: {out}"
        );
        assert!(!out.contains("Access-Control-Allow-Origin"), "{out}");
        assert!(
            !out.contains("seqs"),
            "foreign origin must not dispatch: {out}"
        );
    }
    // No page stops the daemon, not even an allowed origin. (A request
    // without `Origin` would end this test process; see daemon_log.rs.)
    for origin in ["http://localhost:5199", "tauri://localhost"] {
        let out = round(&format!(
            "POST /shutdown HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {origin}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        assert!(
            out.contains("403 Forbidden"),
            "shutdown from {origin}: {out}"
        );
    }
    // DNS rebinding: a loopback socket reached under an attacker hostname.
    let out =
        round("GET /snapshot HTTP/1.1\r\nHost: evil.example:4499\r\nConnection: close\r\n\r\n");
    assert!(out.contains("403 Forbidden"), "rebinding host: {out}");
    for host in ["localhost:4499", "[::1]:4499", "127.0.0.1"] {
        let out = round(&format!(
            "GET /snapshot HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        ));
        assert!(out.contains("200 OK"), "loopback host {host}: {out}");
    }
}

#[test]
fn snapshot_cmd_and_errors_round_trip() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let out = round("GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    assert!(out.contains("200 OK"), "snapshot status: {out}");
    assert!(
        !out.contains("Access-Control-Allow-Origin"),
        "no CORS headers without an Origin: {out}"
    );
    // Sibling test POSTs concurrently on the shared daemon — cursor value
    // races, but the projection shape is stable.
    assert!(
        out.contains(r#""cursor":"#) && out.contains(r#""runs":"#),
        "snapshot shape: {out}"
    );

    let (run_id, _) = create_run("http-roundtrip-run");
    let out = post_cmd(
        1,
        serde_json::json!({
            "kind": "plan-add-stage",
            "run_id": run_id,
            "stage_kind": "implementor",
            "title": "http-stage",
            "after": null,
        }),
    );
    assert!(
        out.contains(r#""seqs":["#),
        "one durable event per cmd: {out}"
    );
    let root = test_root();
    let workspace_id = format!(
        "root:{}",
        root.replace('\\', "/").trim_end_matches('/').to_lowercase()
    );
    for (id, archived) in [(3, true), (4, false)] {
        let out = post_cmd(
            id,
            serde_json::json!({
                "kind": "workspace-set-archived",
                "workspace_id": workspace_id,
                "archived": archived,
            }),
        );
        assert!(
            out.contains("200 OK"),
            "workspace archival HTTP status: {out}"
        );
        let response: serde_json::Value =
            serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(
            response["result"]["seqs"].is_array(),
            "workspace command response: {out}"
        );

        let snapshot =
            round("GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let value: serde_json::Value =
            serde_json::from_str(snapshot.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(
            value["workspaces"]
                .as_array()
                .unwrap()
                .iter()
                .any(|workspace| workspace["id"] == workspace_id
                    && workspace["archived"] == archived),
            "workspace state after archived={archived}: {snapshot}"
        );
    }

    let rejected = post_cmd(
        5,
        serde_json::json!({
            "kind": "workspace-set-archived",
            "workspace_id": "root:missing-workspace",
            "archived": true,
        }),
    );
    assert!(
        rejected.contains("200 OK"),
        "command rejection is still HTTP 200: {rejected}"
    );
    let response: serde_json::Value =
        serde_json::from_str(rejected.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert!(
        response["error"]["message"].as_str().is_some(),
        "RPC rejection: {rejected}"
    );

    let out = round("GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    assert!(out.contains("404"), "unknown route: {out}");

    let bad = "{not json";
    let out = round(&format!(
        "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        bad.len(),
        bad
    ));
    assert!(out.contains("400"), "malformed rpc: {out}");
    let body: serde_json::Value =
        serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).expect("400 body is JSON");
    assert!(
        body["error"].as_str().unwrap().starts_with("bad rpc: "),
        "{out}"
    );
}

/// The 400 body is real JSON even when serde's error quotes the input, and
/// a command this daemon does not know says the client is newer.
#[test]
fn unknown_command_is_a_clear_json_error() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let frame = r#"{"jsonrpc":"2.0","id":1,"method":"cmd","params":{"kind":"from-the-\"future"},"trace_id":"t"}"#;
    let out = round(&format!(
        "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{frame}",
        frame.len()
    ));
    assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    let body: serde_json::Value =
        serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).expect("400 body is JSON");
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("from-the-\"future"), "{error}");
    assert!(error.contains("does not know this command"), "{error}");
    assert!(error.contains("client is newer than the daemon"), "{error}");
    assert!(error.contains("sambl daemon stop"), "{error}");
}

/// Every route but `/health` and preflights wants the token, from the
/// header or (browsers) the query.
#[test]
fn api_token_gate() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let frame = r#"{"jsonrpc":"2.0","id":9,"method":"cmd","params":{"kind":"snapshot"},"trace_id":"t-auth"}"#;
    let cmd = |auth: &str, query: &str| {
        round_raw(&format!(
            "POST /cmd{query} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{frame}",
            frame.len()
        ))
    };
    for (auth, query, what) in [
        ("", "", "missing API token"),
        ("Authorization: Bearer nope\r\n", "", "wrong API token"),
        (
            "Authorization: Basic roundtrip-token\r\n",
            "",
            "missing API token",
        ),
        ("", "?token=nope", "wrong API token"),
    ] {
        let out = cmd(auth, query);
        assert!(out.starts_with("HTTP/1.1 401"), "{auth}{query}: {out}");
        let body: serde_json::Value =
            serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let error = body["error"].as_str().unwrap();
        assert!(error.starts_with(what), "{error}");
        assert!(error.contains("SAMBL_DAEMON_TOKEN"), "{error}");
        assert!(!out.contains("\"seqs\""), "no dispatch: {out}");
    }
    for (auth, query) in [
        (format!("Authorization: Bearer {TOKEN}\r\n"), String::new()),
        (format!("authorization: bearer {TOKEN}\r\n"), String::new()),
        (String::new(), format!("?token={TOKEN}")),
    ] {
        let out = cmd(&auth, &query);
        assert!(out.starts_with("HTTP/1.1 200"), "{auth}{query}: {out}");
        assert!(out.contains("\"result\""), "{out}");
    }
    for route in ["GET /snapshot", "GET /stream?cursor=0", "POST /shutdown"] {
        let out = round_raw(&format!(
            "{route} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        assert!(out.starts_with("HTTP/1.1 401"), "{route}: {out}");
    }
    // Liveness and the handshake need no token; nor does a preflight,
    // which browsers send without credentials.
    let out = round_raw("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    let health: serde_json::Value =
        serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(health["service"], "sambld");
    assert_eq!(health["protocol_version"], sambl_wire::PROTOCOL_VERSION);
    assert_eq!(
        health["features"],
        serde_json::json!(["bearer-token", "briefs", "remote-access", "request-replay"])
    );
    let out = round_raw(
        "OPTIONS /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: tauri://localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(out.starts_with("HTTP/1.1 204"), "{out}");
    assert!(
        out.contains("Access-Control-Allow-Headers: Content-Type, Authorization, X-Sambl-Protocol"),
        "{out}"
    );
}

/// A client naming another protocol version is told which side is too
/// old; one naming this daemon's, or none, is served; every response names
/// the daemon's version.
#[test]
fn protocol_handshake() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let ours = sambl_wire::PROTOCOL_VERSION;
    let snapshot = |extra: &str, query: &str| {
        round(&format!(
            "GET /snapshot{query} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Connection: close\r\n\r\n"
        ))
    };
    for (extra, query, says) in [
        (
            format!("X-Sambl-Protocol: {}\r\n", ours + 1),
            String::new(),
            "daemon is too old",
        ),
        (
            String::new(),
            format!("?protocol={}", ours - 1),
            "daemon is too new",
        ),
        (
            "X-Sambl-Protocol: two\r\n".to_string(),
            String::new(),
            "unreadable protocol version",
        ),
    ] {
        let out = snapshot(&extra, &query);
        assert!(out.starts_with("HTTP/1.1 409"), "{extra}{query}: {out}");
        let body: serde_json::Value =
            serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(body["error"].as_str().unwrap().contains(says), "{out}");
        assert_eq!(body["protocol_version"], ours);
    }
    for (extra, query) in [
        (format!("X-Sambl-Protocol: {ours}\r\n"), String::new()),
        (String::new(), format!("?protocol={ours}")),
        (String::new(), String::new()),
    ] {
        let out = snapshot(&extra, &query);
        assert!(out.starts_with("HTTP/1.1 200"), "{extra}{query}: {out}");
        assert!(
            out.contains(&format!("X-Sambl-Protocol: {ours}\r\n")),
            "{out}"
        );
    }
    // `/health` answers any version: it is where a client finds out.
    let out = round_raw(&format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Sambl-Protocol: {}\r\nConnection: close\r\n\r\n",
        ours + 1
    ));
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
}

#[test]
fn stream_replays_then_lives() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Seed an event through the sidecar itself.
    let (run_id, _) = create_run("http-stream-run");
    let out = post_cmd(
        7,
        serde_json::json!({
            "kind": "plan-add-stage",
            "run_id": run_id,
            "stage_kind": "brief",
            "title": "stream-seed",
            "after": null,
        }),
    );
    // Replay from just before the seed's own events. The daemon is shared
    // by every test of this binary, and it journals on its own too (a run's
    // no-repos attention item, maintenance): what follows another sequence
    // number, such as the run's, is not this test's to predict.
    let body = out.split("\r\n\r\n").nth(1).expect("plan-add-stage body");
    let response: serde_json::Value = serde_json::from_str(body).expect("plan-add-stage json");
    let seqs: Vec<u64> = response["result"]["seqs"]
        .as_array()
        .unwrap_or_else(|| panic!("plan-add-stage seqs: {out}"))
        .iter()
        .filter_map(serde_json::Value::as_u64)
        .collect();
    let cursor = seqs.iter().min().expect("the seed's sequence") - 1;
    let addr = addr();
    let mut s = TcpStream::connect(&addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    write!(
        s,
        "GET /stream?cursor={cursor}&token={TOKEN} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(s);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        head.push_str(&line);
    }
    assert!(head.contains("text/event-stream"), "stream head: {head}");
    // The seed's events are replayed in order, the stage itself among
    // them; anything journaled between them is skipped, not asserted on.
    let mut frames = Vec::new();
    let mut expected = seqs.clone();
    expected.sort_unstable();
    let last = *expected.last().unwrap();
    while frames
        .last()
        .and_then(|f: &serde_json::Value| f["seq"].as_u64())
        .is_none_or(|seq| seq < last)
    {
        // One frame: its lines up to a blank one. The stream opens with a
        // `retry:` frame; each event frame is `id: <seq>` then `data:`.
        let (mut id, mut data) = (None, None);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("id: ") {
                id = value.parse::<u64>().ok();
            } else if let Some(value) = line.strip_prefix("data: ") {
                data = Some(value.to_owned());
            }
        }
        let Some(data) = data else { continue };
        let frame: serde_json::Value =
            serde_json::from_str(&data).unwrap_or_else(|e| panic!("frame json ({e}): {data}"));
        assert_eq!(id, frame["seq"].as_u64(), "the frame's id is its seq");
        frames.push(frame);
    }
    let replayed: Vec<u64> = frames.iter().filter_map(|f| f["seq"].as_u64()).collect();
    assert_eq!(
        replayed.first(),
        expected.first(),
        "replay starts at the seed: {frames:?}"
    );
    assert!(
        expected.iter().all(|seq| replayed.contains(seq)),
        "replay carries every seed event: {frames:?}"
    );
    assert!(
        frames.iter().any(|f| f.to_string().contains("stream-seed")),
        "replay carries the seed: {frames:?}"
    );
}
