//! HTTP sidecar: the browser/Tauri-readable face of the daemon.
//!
//! Routes (all std-only, HTTP/1.1 keep-alive; `/stream` keeps its connection):
//! - `GET /snapshot` → recent projection snapshot as JSON
//!   (`Snapshot::recent`: archived runs' details and older messages left
//!   out, listed in `omitted`); `GET /snapshot?full=1` → the full one.
//! - `GET /stream?cursor=N` → `text/event-stream`; replays events after N,
//!   then emits live ones. One `data: <SequencedEvent>` frame per line.
//!   Each `pane=<key>.<cursor>.<agent id>` parameter also subscribes to that
//!   session's output from byte `cursor`: `event: output` frames carry a
//!   `StreamDelta` plus `key`. Pane output rides the event stream so a
//!   window holds one long-lived connection, never one per pane: WebViews
//!   allow six connections per host, and a parked stream counts.
//!   With `activity=1`, `event: activity` frames carry what each live
//!   agent is doing (`activity`): the whole map on open and on changes.
//! - `POST /cmd` with an `RpcRequest` JSON body → `RpcResponse` JSON.
//! - `POST /panes/<pane>/attachments` with a file as the raw body (name in
//!   `X-Sambl-File-Name`, percent-encoded, or `name=`) → `{path, name,
//!   bytes}`: saved in the pane's scratch `attachments/` (`attachments`).
//! - `POST /app/attachments?run=<run>` with a file as the raw body (name as
//!   above) → `{path, name, bytes, url}`: a file sent with a chat message,
//!   saved in `<data dir>/chat-files/<run>/` (`chat_files`); any paired
//!   device may. `GET <url>` serves it back when it is an image.
//! - `POST /shutdown` → logs a shutdown line and ends the process
//!   (`sambl daemon stop`); refused for any request carrying `Origin`.
//!
//! This is the transport the objective names (`GET /snapshot` +
//! `WS /stream` + writes-only-`/cmd`); the stream is Server-Sent Events
//! rather than WebSocket so the server stays dependency-free — same
//! one-way semantics (server→client events, client→server via `POST /cmd`).
//!
//! On the loopback listener every route but `GET /health`, the static
//! `/brief-frame` page (and CORS preflights) wants the
//! per-install bearer token (`sambl_natives::token`) when the daemon has one:
//! `Authorization: Bearer <token>`, or a `token=` query parameter for
//! browsers (`EventSource` cannot send headers, and a header would need a
//! preflight older daemons refuse). Without it the answer is 401.
//!
//! Browser access is also origin-gated. A request carrying `Origin` must come
//! from the app itself: the Tauri shell, or the UI's dev server on port 5199
//! (plus any `SAMBL_ALLOWED_ORIGINS`, comma-separated), never any other
//! loopback page; CORS headers echo only that origin, never `*`. The `Host`
//! header must name loopback, which defeats DNS rebinding. Non-browser
//! clients (the CLI) send no `Origin` and pass.
//!
//! Version skew: `GET /health` reports the daemon's protocol version and
//! features (`sambl_wire::Hello`). A client names its own in
//! `X-Sambl-Protocol` (browsers: `protocol=`), and another version gets a 409
//! saying which side is too old; every response names the daemon's in the
//! same header. A command this daemon does not know is a 400 saying the
//! client is newer than the daemon.
//! Remote access (docs/remote-access.md) is a second, opt-in listener
//! (`RemoteSettings`), bound and rebound by its own thread as the settings
//! change, so it follows the journal in every mode the daemon starts in.
//! There `Host` and `Origin` must name the configured public host or the
//! listen address (or loopback, for a local proxy), every API request needs
//! a paired device's token (`Authorization: Bearer`, or the cookie
//! `POST /pair` sets), `/cmd` is limited to the device's scope and its writes
//! are journaled with the device id, `/shutdown` is refused, and any other
//! `GET` serves the built UI bundle. `POST /pair` exchanges a pairing code
//! (`{code, name}`) for a token; `GET /remote/whoami` names the device.
use crate::remote::{self, Grant};
use crate::snapshot_flight::View;
use crate::{background, Daemon};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Which listener a connection came in on.
#[derive(Clone)]
enum Via {
    /// The loopback listener, with the API token it wants (if any) and the
    /// background threads' heartbeats `/health` reads without the lock.
    Local(Arc<Option<String>>, Option<Arc<background::Liveness>>),
    Remote(Arc<RemoteEndpoint>),
}

/// What remote connections are checked against, as of their accept.
#[derive(Default)]
struct RemoteEndpoint {
    /// Accepted `Host`/`Origin` hosts besides loopback (`remote::remote_hosts`).
    hosts: Vec<String>,
    /// The built UI bundle (`ui_dir`).
    ui: Option<PathBuf>,
    /// Paired devices, checked without the daemon lock.
    devices: Arc<remote::DeviceDirectory>,
    /// What `/app/` reads and streams need, read without the daemon lock.
    off_lock: Option<Arc<crate::app_api::OffLock>>,
}

impl RemoteEndpoint {
    fn host_allowed(&self, host: &str) -> bool {
        let host = authority_host(host);
        is_loopback_host(host) || self.hosts.iter().any(|h| h.eq_ignore_ascii_case(host))
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))
            .is_some_and(|authority| self.host_allowed(authority))
    }
}

/// Serve forever on `addr` (e.g. `127.0.0.1:4499`). Each connection is
/// handled on its own thread behind one `Mutex<Daemon>`; the lock is held
/// only for the duration of a dispatch, except `/stream`, which holds its
/// client open and re-locks per poll tick.
///
/// Slow work stays outside the lock: `session-tail` only looks up the ring
/// under it, a landing preview runs its Git outside it, a launch's 500 ms
/// readiness wait runs after the dispatch released it, and the maintenance
/// thread sweeps worktrees and sizes folders without it, locking only to
/// read inputs and record results.
pub fn serve(daemon: Daemon, addr: &str) -> ! {
    let listener = TcpListener::bind(addr).unwrap_or_else(|e| {
        eprintln!("sambld: http bind {addr}: {e}");
        std::process::exit(1);
    });
    serve_on(listener, daemon)
}

/// Accept loop over an already-bound listener. Split out so tests can bind
/// port 0 and discover the address.
pub fn serve_on(listener: TcpListener, daemon: Daemon) -> ! {
    serve_on_shared(listener, Arc::new(Mutex::new(daemon)))
}

/// How often the daemon polls on its own, with no client connected.
const BACKGROUND_POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// How often waking panes are checked for readiness and queued messages
/// typed in (`Daemon::pump_wakes`); cheap when nothing is waking.
const WAKE_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// How often a `brief-wait` long poll looks at its brief.
const BRIEF_WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// Open streams and `/cmd` requests poll for exits at most this often
/// between them.
const STREAM_POLL: std::time::Duration = std::time::Duration::from_millis(200);

/// How often the prepare thread looks for queued worker dispatches.
const PREPARE_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Run the same HTTP transport against an existing daemon handle.
pub(crate) fn serve_on_shared(listener: TcpListener, shared: Arc<Mutex<Daemon>>) -> ! {
    let (token, liveness): (Arc<Option<String>>, _) = {
        let mut d = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Workers call back over this listener; `--port` or port 0 must not
        // leave them pointed at the default endpoint (another daemon, or none).
        if let Ok(addr) = listener.local_addr() {
            d.daemon_url = format!("http://{addr}");
        }
        d.serving = true;
        // Keep-awake role panes start from the wake pump from now on.
        d.arm_keep_awake_on_serve();
        // Claude usage readings, on a thread of their own (`usage`).
        d.start_usage();
        // The Claude accounts' folders, once before the first snapshot:
        // from now on the maintenance thread looks (`claude_setup`).
        if let Err(error) = d.claude_accounts_pass() {
            tracing::warn!(%error, "first look at the Claude accounts failed");
        }
        // The wake pump reads the clock every half second from now on, so a
        // long gap between readings means the PC slept (`clock`).
        d.clock.arm();
        (Arc::new(d.api_token.clone()), Arc::clone(&d.liveness))
    };
    // Time-based work (worker exits, deadlines, the free-space re-check
    // that resumes a stage waiting for disk space, sweeps owed since a
    // worker finished) must not depend on a client polling: `/cmd` and open
    // streams poll too, but a headless daemon may have neither.
    // Both survive a panicking round and beat for `/health` (`background`).
    let ticking = Arc::clone(&shared);
    background::spawn(
        Arc::clone(&liveness.maintenance),
        BACKGROUND_POLL,
        move || maintain(&ticking),
    );
    spawn_remote_listener(Arc::clone(&shared), RemoteListener::round);
    // Phone push: decided under the lock, sent outside it. Not in `/health`
    // (a stuck push is no reason to restart the daemon), but a panicking
    // round is caught like the others.
    let pushing = Arc::clone(&shared);
    background::spawn(
        Arc::new(background::Beat::new("push", background::PUSH_STALE)),
        crate::push::PUSH_TICK,
        move || {
            for job in lock(&pushing, |d| d.push_tick()) {
                // Failures are logged; the next brief tries again.
                let _ = send_push(&pushing, &job);
            }
        },
    );
    // Worker dispatch: Git runs outside the lock, one dispatch at a time.
    let preparing = Arc::clone(&shared);
    background::spawn(
        Arc::new(background::Beat::new("prepare", background::PUSH_STALE)),
        PREPARE_POLL,
        move || prepare_round(&preparing),
    );
    let pumping = Arc::clone(&shared);
    background::spawn(Arc::clone(&liveness.pump), WAKE_POLL, move || {
        // Agent screens are drawn outside the lock, then the pump raises
        // or clears dialog items from what they show. Likewise the old
        // conversations a keep-awake refresh carries over are read.
        let (looks, reads) = lock(&pumping, |d| (d.take_looks(), d.take_chat_reads()));
        let looked: Vec<_> = looks.into_iter().map(crate::dialog::Look::run).collect();
        let read: Vec<_> = reads
            .into_iter()
            .map(crate::recent_chat::ChatRead::run)
            .collect();
        let saves = locked(&pumping, |d| {
            for look in looked {
                d.apply_look(look);
            }
            d.apply_chat_reads(read);
            if let Err(error) = d.pump_wakes() {
                tracing::warn!(%error, "wake pump failed");
            }
            d.take_screen_saves()
        });
        for save in saves {
            save.run();
        }
    });
    debug_hold_lock(&shared);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let shared = Arc::clone(&shared);
        let via = Via::Local(Arc::clone(&token), Some(Arc::clone(&liveness)));
        serve_connection(stream, shared, via, spawn_thread);
    }
    unreachable!("listener closed");
}

/// Test-only deadlock: debug builds whose `SAMBLD_DEBUG_HOLD_LOCK` names a
/// file that exists remove it, then take the daemon lock and never let go,
/// while `/health` still answers (`busy`, then `daemon-lock` stalled past
/// `background::LOCK_STALE`). The file makes it one hold: the restarted
/// daemon serves. Release builds never compile it.
fn debug_hold_lock(_daemon: &Arc<Mutex<Daemon>>) {
    #[cfg(debug_assertions)]
    if let Some(marker) = std::env::var_os("SAMBLD_DEBUG_HOLD_LOCK") {
        if std::fs::remove_file(&marker).is_ok() {
            let daemon = Arc::clone(_daemon);
            let (held, taken) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                lock_as(&daemon, Some("SAMBLD_DEBUG_HOLD_LOCK"), |_| {
                    eprintln!("sambld: SAMBLD_DEBUG_HOLD_LOCK: holding the daemon lock");
                    let _ = held.send(());
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(3600));
                    }
                })
            });
            let _ = taken.recv();
        }
    }
}

/// Starts a connection's thread; tests pass one that fails.
type Spawner = fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()>;

fn spawn_thread(work: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    std::thread::Builder::new().spawn(work).map(drop)
}

/// Serve one accepted connection on a thread of its own. When no thread
/// can be started (out of memory or threads), the client gets a 503 and a
/// clean close instead of a reset, and the accept loop goes on: the stream
/// moves to the thread only once the thread exists.
fn serve_connection(stream: TcpStream, daemon: Arc<Mutex<Daemon>>, via: Via, spawn: Spawner) {
    let (send, receive) = std::sync::mpsc::channel::<TcpStream>();
    let work = Box::new(move || {
        if let Ok(stream) = receive.recv() {
            handle(stream, daemon, via);
        }
    });
    match spawn(work) {
        Ok(()) => {
            let _ = send.send(stream);
        }
        Err(error) => {
            tracing::warn!(%error, "no thread for a connection; answering 503");
            refuse_busy(stream);
        }
    }
}

/// Answer a whole-table read with 503 and `Retry-After` in low-memory mode.
fn refuse_low_memory(stream: &mut TcpStream, origin: Option<&str>, keep_alive: bool) -> bool {
    respond_full(
        stream,
        503,
        "application/json",
        crate::low_memory::refusal_body().as_bytes(),
        origin,
        keep_alive,
        &format!("Retry-After: {}\r\n", crate::low_memory::RETRY_AFTER_SECS),
    )
}

/// Answer 503 without a thread. The request is drained (briefly, on the
/// accept thread) before closing: closing with unread data sends a reset.
fn refuse_busy(mut stream: TcpStream) {
    let body = r#"{"error":"the daemon could not start a thread for this connection; retry"}"#;
    respond(&mut stream, 503, "application/json", body, None, false);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
    let mut drained = 0usize;
    let mut chunk = [0u8; 4096];
    while drained < 64 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

/// How often the remote listener thread re-reads its settings.
const REMOTE_CHECK: std::time::Duration = std::time::Duration::from_secs(1);
/// How long the remote accept loop sleeps when nothing is waiting.
const REMOTE_ACCEPT_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// The remote listener thread: bind, rebind or close the listener as
/// `RemoteSettings` change, and accept on it. Non-blocking accepts let a
/// settings change take effect without a connection arriving first.
///
/// Its rounds run like the other background threads' (`background::spawn`):
/// a panicking round is logged and counted, and the next one goes on with
/// the same listener. Its beat is not in `/health`: a stuck remote listener
/// is no reason to restart the daemon, whose loopback listener still serves.
fn spawn_remote_listener(
    daemon: Arc<Mutex<Daemon>>,
    mut round: impl FnMut(&mut RemoteListener, &Arc<Mutex<Daemon>>) + Send + 'static,
) -> Arc<background::Beat> {
    let beat = Arc::new(background::Beat::new(
        "remote-listener",
        background::PUSH_STALE,
    ));
    let mut listener = RemoteListener::new();
    background::spawn(Arc::clone(&beat), REMOTE_ACCEPT_POLL, move || {
        round(&mut listener, &daemon)
    });
    beat
}

/// What the remote listener thread keeps between rounds.
struct RemoteListener {
    ui: Option<PathBuf>,
    bound: Option<(String, TcpListener)>,
    endpoint: Arc<RemoteEndpoint>,
    checked: Option<std::time::Instant>,
    /// The daemon's device directory and off-lock view, taken under the
    /// lock once.
    shared: Option<(Arc<remote::DeviceDirectory>, Arc<crate::app_api::OffLock>)>,
}

impl RemoteListener {
    fn new() -> Self {
        Self {
            ui: ui_dir(),
            bound: None,
            endpoint: Arc::new(RemoteEndpoint::default()),
            checked: None,
            shared: None,
        }
    }

    /// Follow a settings change (looked at every `REMOTE_CHECK`), then
    /// accept every connection waiting.
    fn round(&mut self, daemon: &Arc<Mutex<Daemon>>) {
        if self.checked.is_none_or(|at| at.elapsed() >= REMOTE_CHECK) {
            self.checked = Some(std::time::Instant::now());
            self.follow_settings(daemon);
        }
        let Some((_, listener)) = &self.bound else {
            return;
        };
        while let Ok((stream, _)) = listener.accept() {
            // Accepted sockets inherit non-blocking mode on Windows.
            let _ = stream.set_nonblocking(false);
            let via = Via::Remote(Arc::clone(&self.endpoint));
            serve_connection(stream, Arc::clone(daemon), via, spawn_thread);
        }
    }

    /// Reads the settings off the device directory: only a change of the
    /// bound address takes the daemon lock.
    fn follow_settings(&mut self, daemon: &Arc<Mutex<Daemon>>) {
        let (devices, off_lock) = self
            .shared
            .get_or_insert_with(|| {
                lock(daemon, |d| {
                    (
                        d.device_directory(),
                        Arc::new(crate::app_api::OffLock::of(d)),
                    )
                })
            })
            .clone();
        let settings = devices.settings();
        let want = settings.enabled.then(|| settings.listen.trim().to_owned());
        if want.as_deref() != self.bound.as_ref().map(|(addr, _)| addr.as_str()) {
            self.bound = None;
            let mut status = (None, None);
            if let Some(addr) = want {
                let listener = TcpListener::bind(&addr).and_then(|listener| {
                    listener.set_nonblocking(true)?;
                    Ok(listener)
                });
                match listener {
                    Ok(listener) => {
                        let local = listener
                            .local_addr()
                            .map_or_else(|_| addr.clone(), |a| a.to_string());
                        eprintln!("sambld: remote listener on {local}");
                        let missing = self.ui.is_none().then(|| {
                            "the UI bundle was not found (build packages/ui or set SAMBL_UI_DIR); only the API is served".to_owned()
                        });
                        status = (Some(local), missing);
                        self.bound = Some((addr, listener));
                    }
                    Err(e) => status = (None, Some(format!("cannot listen on {addr}: {e}"))),
                }
            }
            lock(daemon, |d| d.set_remote_listener(status.0, status.1));
        }
        self.endpoint = Arc::new(RemoteEndpoint {
            hosts: remote::remote_hosts(&settings),
            ui: self.ui.clone(),
            devices,
            off_lock: Some(off_lock),
        });
    }
}

/// The built UI bundle the remote listener serves: `SAMBL_UI_DIR`, else
/// `ui` next to the daemon binary, else `packages/ui/dist` above it (a
/// development build in `target/`).
fn ui_dir() -> Option<PathBuf> {
    let usable = |dir: PathBuf| dir.join("index.html").is_file().then_some(dir);
    if let Some(dir) = std::env::var_os("SAMBL_UI_DIR") {
        return usable(PathBuf::from(dir));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    usable(dir.join("ui")).or_else(|| {
        dir.ancestors()
            .find_map(|up| usable(up.join("packages").join("ui").join("dist")))
    })
}

/// Largest accepted request body; RPCs are small JSON documents.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// How long an idle keep-alive connection may wait for its next request.
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Serve requests on one connection until the client closes it, asks for
/// `Connection: close`, idles past `IDLE_TIMEOUT`, or opens `/stream`.
/// Reusing connections matters: terminals poll `session-tail` often, and a
/// fresh connection per poll piles up TIME_WAIT sockets.
///
/// The reader owns the one socket and responses are written through
/// `get_mut`: no `try_clone`. On Windows a cloned socket is inheritable, so
/// any process started meanwhile (git, a pane, a check) held the
/// connection open past the response and reset it when it exited.
fn handle(stream: TcpStream, daemon: Arc<Mutex<Daemon>>, via: Via) {
    let _ = stream.set_read_timeout(Some(IDLE_TIMEOUT));
    // A client that stops reading must not pin this thread (and, on a
    // stream, a ring's `Arc`) for good: a write that cannot go on for this
    // long fails, and the connection ends.
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let mut reader = BufReader::new(stream);
    while handle_one(&mut reader, &daemon, &via) {}
}

std::thread_local! {
    /// When this connection thread's current request came in (its request
    /// line was read): handlers log how long it waited before they ran.
    static REQUEST_RECEIVED: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
}

std::thread_local! {
    /// Whether this connection thread's current answer may be gzipped: a
    /// remote client that accepts it (docs/mobile/phone-diagnosis.md,
    /// cause 5). Loopback answers stay plain: compressing a 40 MB snapshot
    /// for the desktop on the same machine costs more than it saves.
    static GZIP_OK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The ms since this thread's current request came in, `0` off a
/// connection thread (in-process calls).
fn request_waited_ms() -> u64 {
    REQUEST_RECEIVED.get().map_or(0, |at| {
        u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX)
    })
}

fn ms_since(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A landing command's repos for the logs: `all` when none are named.
fn log_repos(repos: Option<&[String]>) -> String {
    repos.map_or_else(|| "all".to_string(), |repos| repos.join(","))
}

/// Serve one request. Returns whether the connection may carry another.
fn handle_one(reader: &mut BufReader<TcpStream>, daemon: &Arc<Mutex<Daemon>>, via: &Via) -> bool {
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return false;
    }
    REQUEST_RECEIVED.set(Some(std::time::Instant::now()));
    let mut parts = request_line.split_whitespace();
    let (method, target, version) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    let mut content_length = 0usize;
    let mut chunked = false;
    let mut origin: Option<String> = None;
    let mut host: Option<String> = None;
    let mut connection: Option<String> = None;
    let mut authorization: Option<String> = None;
    let mut protocol: Option<String> = None;
    let mut cookie: Option<String> = None;
    let mut forwarded_proto: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut file_name: Option<String> = None;
    let mut asking_agent: Option<String> = None;
    let mut accept_gzip = false;
    let mut last_event_id: Option<u64> = None;
    let mut if_none_match: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return false;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().unwrap_or(0);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = true;
        } else if name.eq_ignore_ascii_case("origin") {
            origin = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("host") {
            host = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("connection") {
            connection = Some(value.to_ascii_lowercase());
        } else if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case(sambl_wire::PROTOCOL_HEADER) {
            protocol = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("cookie") {
            cookie = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("x-forwarded-proto") {
            forwarded_proto = Some(value.to_ascii_lowercase());
        } else if name.eq_ignore_ascii_case("content-type") {
            content_type = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case(crate::attachments::NAME_HEADER) {
            file_name = Some(percent_decode(value));
        } else if name.eq_ignore_ascii_case(sambl_wire::AGENT_HEADER) && !value.is_empty() {
            asking_agent = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("accept-encoding") {
            accept_gzip = accepts_gzip(value);
        } else if name.eq_ignore_ascii_case("last-event-id") {
            last_event_id = value.parse().ok();
        } else if name.eq_ignore_ascii_case("if-none-match") {
            if_none_match = Some(value.to_owned());
        }
    }
    // HTTP/1.1 defaults to persistent connections, HTTP/1.0 to close.
    let keep_alive = match connection.as_deref() {
        Some(c) if c.split(',').any(|t| t.trim() == "close") => false,
        Some(c) if c.split(',').any(|t| t.trim() == "keep-alive") => true,
        _ => version.eq_ignore_ascii_case("HTTP/1.1"),
    };
    // Rejections below leave the body unread, so they must close.
    let (remote, token) = match via {
        Via::Local(token, _) => (None, token.as_deref()),
        Via::Remote(endpoint) => (Some(endpoint.as_ref()), None),
    };
    GZIP_OK.set(remote.is_some() && accept_gzip);
    let host_ok = |h: &str| remote.map_or_else(|| host_allowed(h), |r| r.host_allowed(h));
    let origin_ok = |o: &str| remote.map_or_else(|| origin_allowed(o), |r| r.origin_allowed(o));
    if let Some(h) = host.as_deref().filter(|h| !host_ok(h)) {
        eprintln!("sambld: rejected request for host {h}");
        let body = r#"{"error":"host not allowed"}"#;
        respond(reader.get_mut(), 403, "application/json", body, None, false);
        return false;
    }
    let origin = match origin.as_deref() {
        None => None,
        Some(o) if origin_ok(o) => Some(o),
        Some(o) => {
            eprintln!("sambld: rejected cross-origin request from {o}");
            let body = r#"{"error":"origin not allowed"}"#;
            respond(reader.get_mut(), 403, "application/json", body, None, false);
            return false;
        }
    };
    let path = target.split('?').next().unwrap_or("");
    let params = query(target);
    let param = |name: &str| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    // `/health` is where a client learns the daemon's version, so it
    // answers every version.
    if path != "/health" {
        if let Some(why) = protocol_refusal(protocol.as_deref().or(param("protocol"))) {
            eprintln!("sambld: refused a client: {why}");
            let body = serde_json::json!({
                "error": why,
                "protocol_version": sambl_wire::PROTOCOL_VERSION,
            })
            .to_string();
            respond(
                reader.get_mut(),
                409,
                "application/json",
                &body,
                origin,
                false,
            );
            return false;
        }
    }
    // The html brief frame carries no data and changes nothing; asking it
    // for the token would hand the token to the agent-written page it runs.
    let open_route = method == "OPTIONS"
        || (method == "GET" && matches!(path, "/health" | CAPABILITIES_PATH))
        || (matches!(method, "GET" | "HEAD") && path == BRIEF_FRAME_PATH);
    // Loopback only (`token` is `None` on the remote listener, which checks
    // paired devices' tokens below instead).
    if let Some(expected) = token.filter(|_| !open_route) {
        let given = authorization.as_deref().and_then(bearer).or(param("token"));
        if !given.is_some_and(|given| sambl_natives::token::tokens_match(given, expected)) {
            let why = if given.is_some() {
                "wrong API token"
            } else {
                "missing API token"
            };
            eprintln!("sambld: refused {method} {path}: {why}");
            let body = serde_json::json!({ "error": unauthorized_message(why) }).to_string();
            respond(
                reader.get_mut(),
                401,
                "application/json",
                &body,
                origin,
                false,
            );
            return false;
        }
    }
    if chunked {
        // Without a length the request's end is unknown, so a following
        // request on this connection could not be framed.
        let body = r#"{"error":"length required"}"#;
        respond(
            reader.get_mut(),
            411,
            "application/json",
            body,
            origin,
            false,
        );
        return false;
    }
    // Attachments stream to disk under their own cap, not `MAX_BODY`: a
    // pane's (`/panes/<pane>/attachments`) or a chat's (`/app/attachments`).
    let chat_upload = method == "POST" && path == crate::chat_files::UPLOAD_PATH;
    let pane_upload = crate::attachments::route(path).filter(|_| method == "POST");
    if chat_upload || pane_upload.is_some() {
        let grant = match remote {
            None => None,
            Some(_) => {
                let token = device_token(authorization.as_deref(), cookie.as_deref());
                match remote_grant(remote, token.as_deref(), method, path) {
                    Some(grant) => Some(grant),
                    None => {
                        let body = r#"{"error":"this device is not paired"}"#;
                        respond(
                            reader.get_mut(),
                            401,
                            "application/json",
                            body,
                            origin,
                            false,
                        );
                        return false;
                    }
                }
            }
        };
        let name = file_name.or_else(|| param("name").map(str::to_owned));
        let len = content_length as u64;
        if chat_upload {
            let run = param("run").unwrap_or_default().to_owned();
            let upload = Upload {
                pane: run,
                name,
                content_type,
                len,
            };
            return upload_chat_file(reader, daemon, grant.as_ref(), upload, origin, keep_alive);
        }
        let upload = Upload {
            pane: percent_decode(pane_upload.unwrap_or_default()),
            name,
            content_type,
            len,
        };
        return upload_attachment(reader, daemon, grant.as_ref(), upload, origin, keep_alive);
    }
    if content_length > MAX_BODY {
        let body = r#"{"error":"body too large"}"#;
        respond(
            reader.get_mut(),
            413,
            "application/json",
            body,
            origin,
            false,
        );
        return false;
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return false;
    }
    let stream = reader.get_mut();
    if matches!(method, "GET" | "HEAD") && path == BRIEF_FRAME_PATH {
        let body = if method == "HEAD" {
            ""
        } else {
            BRIEF_FRAME_HTML
        };
        return respond_full(
            stream,
            200,
            "text/html; charset=utf-8",
            body.as_bytes(),
            None,
            keep_alive,
            BRIEF_FRAME_HEADERS,
        );
    }
    // Remote: pairing and the UI bundle need no token, everything else does.
    let mut grant: Option<Grant> = None;
    if let Some(endpoint) = remote {
        match (method, path) {
            ("OPTIONS", _) => {}
            ("POST", "/pair") => {
                let https = forwarded_proto.as_deref() == Some("https")
                    || origin.is_some_and(|o| o.starts_with("https://"));
                return pair(stream, daemon, &body, origin, https, keep_alive);
            }
            ("POST", "/shutdown") => {
                let body = r#"{"error":"shutdown is not available remotely"}"#;
                respond(stream, 403, "application/json", body, origin, false);
                return false;
            }
            ("GET", CAPABILITIES_PATH) => {}
            ("GET" | "HEAD", p)
                if !matches!(p, "/snapshot" | "/stream" | "/remote/whoami")
                    && crate::brief_files::route(p).is_none()
                    && crate::chat_files::file_route(p).is_none()
                    && crate::app_api::route(p).is_none() =>
            {
                let head_only = method == "HEAD";
                let tag = if_none_match.as_deref();
                return serve_static(stream, endpoint, path, head_only, tag, keep_alive);
            }
            _ => {
                let token = device_token(authorization.as_deref(), cookie.as_deref());
                grant = remote_grant(remote, token.as_deref(), method, path);
                if grant.is_none() {
                    let body = r#"{"error":"this device is not paired"}"#;
                    return respond(stream, 401, "application/json", body, origin, keep_alive);
                }
            }
        }
    }
    match (method, path) {
        ("GET", "/remote/whoami") => {
            let payload = grant.as_ref().map_or_else(
                || r#"{"local":true}"#.to_owned(),
                |g| {
                    // Phone push: the key to subscribe with and this device's state.
                    // The attachment cap, so the app refuses a big file before uploading it.
                    let (vapid, push_enabled, max_mb) = lock(daemon, |d| {
                        let settings = d.journal.global_settings().unwrap_or_default();
                        (
                            d.push_public_key().ok(),
                            d.push_enabled(&g.device_id),
                            settings.attachment_max_bytes() >> 20,
                        )
                    });
                    serde_json::json!({
                        "device_id": g.device_id,
                        "allow_terminal_input": g.allow_terminal_input,
                        "vapid_public_key": vapid,
                        "push_enabled": push_enabled,
                        "attachment_max_mb": max_mb,
                    })
                    .to_string()
                },
            );
            respond(
                stream,
                200,
                "application/json",
                &payload,
                origin,
                keep_alive,
            )
        }
        // A brief's image (any paired device reads briefs).
        ("GET" | "HEAD", p) if crate::brief_files::route(p).is_some() => {
            serve_brief_image(stream, daemon, p, method == "HEAD", origin, keep_alive)
        }
        // An image sent in a chat (any paired device reads chats).
        ("GET" | "HEAD", p) if crate::chat_files::file_route(p).is_some() => {
            serve_chat_image(stream, daemon, p, method == "HEAD", origin, keep_alive)
        }
        ("GET", p) if crate::app_api::route(p).is_some() => {
            let read = crate::app_api::route(p).unwrap_or(crate::app_api::AppRead::Capabilities);
            let params = crate::app_api::Params {
                before: param("before").map(str::to_owned),
                limit: param("limit").and_then(|v| v.parse().ok()),
                with: param("with").map(str::to_owned),
            };
            let started = std::time::Instant::now();
            let off_lock = remote.and_then(|r| r.off_lock.as_deref());
            let answer = crate::app_api::read(daemon, off_lock, &read, &params);
            let ms = ms_since(started);
            if ms >= SLOW_REQUEST_MS {
                let device = grant.as_ref().map(|g| g.device_id.as_str());
                tracing::info!(path, ms, device, "slow app read");
            }
            match answer {
                Ok(payload) => respond_tagged(
                    stream,
                    payload.as_bytes(),
                    if_none_match.as_deref(),
                    origin,
                    keep_alive,
                ),
                Err((code, error)) => {
                    let body = serde_json::json!({ "error": error }).to_string();
                    respond(stream, code, "application/json", &body, origin, keep_alive)
                }
            }
        }
        ("GET", "/snapshot") => {
            let view = if matches!(param("full"), Some("1" | "true")) {
                View::Full
            } else {
                View::Recent
            };
            if view == View::Full && lock(daemon, |d| d.low_memory) {
                return refuse_low_memory(stream, origin, keep_alive);
            }
            // Streamed outside the lock: the snapshot is the largest
            // payload the daemon sends.
            let started = std::time::Instant::now();
            let answer = Answer {
                envelope: None,
                origin,
                keep_alive,
                extra: "",
            };
            let answered = respond_snapshot(stream, daemon, view, answer, None);
            if let Some(g) = grant.as_ref() {
                let (full, ms) = (view == View::Full, ms_since(started));
                tracing::info!(device = %g.device_id, full, ms, "remote snapshot");
            }
            answered
        }
        // Liveness (`sambl_natives::health`): a deadlocked or stuck daemon
        // does not answer and its supervisor restarts it (`health_answer`).
        // Also how the shell tells sambld from another program on the port.
        ("GET", "/health") => {
            let liveness = match via {
                Via::Local(_, liveness) => liveness.as_deref(),
                Via::Remote(_) => None,
            };
            let payload = health_answer(daemon, liveness);
            respond(
                stream,
                200,
                "application/json",
                &payload,
                origin,
                keep_alive,
            )
        }
        // The handshake without the lock: a client whose request timed out
        // asks whether resending it is safe (`request-replay`) while the
        // daemon may still be busy with it.
        ("GET", "/hello") => {
            let hello = sambl_wire::Hello::ours(&format!("sambld {}", env!("CARGO_PKG_VERSION")));
            let payload = serde_json::to_string(&hello).unwrap_or_default();
            respond(
                stream,
                200,
                "application/json",
                &payload,
                origin,
                keep_alive,
            )
        }
        ("GET", "/stream") => {
            // Where to go on from: a browser's or app's `Last-Event-ID`
            // (the last `id:` it got) is newer than the URL's cursor.
            let resumed = last_event_id.is_some();
            let cursor = last_event_id
                .or_else(|| param("since").and_then(|v| v.parse::<u64>().ok()))
                .or_else(|| param("cursor").and_then(|v| v.parse::<u64>().ok()))
                .unwrap_or(0);
            let slim = matches!(param("slim"), Some("1" | "true"));
            let heartbeat = std::time::Duration::from_secs(u64::from(
                param("heartbeat")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(HEARTBEAT_DEFAULT_SECS)
                    .clamp(HEARTBEAT_MIN_SECS, HEARTBEAT_MAX_SECS),
            ));
            let panes = params
                .iter()
                .filter(|(k, _)| k == "pane")
                .filter_map(|(_, v)| PaneFeed::parse(v))
                .collect();
            // Clients that know `event: activity` frames ask for them.
            let activity = params.iter().any(|(k, v)| k == "activity" && v == "1");
            // The stream is open-ended and owns the connection from here.
            let device = grant
                .map(|g| g.device_id)
                .zip(remote.map(|r| Arc::clone(&r.devices)));
            let feed = StreamFeed {
                panes,
                activity,
                slim,
                heartbeat,
                resumed,
                journal: remote
                    .and_then(|r| r.off_lock.as_ref())
                    .and_then(|o| o.journal.clone()),
            };
            sse_loop(stream, Arc::clone(daemon), cursor, feed, origin, device);
            false
        }
        ("POST", "/cmd") => {
            let req: Result<sambl_wire::RpcRequest, _> = serde_json::from_slice(&body);
            // Whole-table reads wait out low-memory mode; nothing is applied,
            // so the CLI simply asks again after `Retry-After`.
            if req
                .as_ref()
                .is_ok_and(|req| crate::low_memory::refused(&req.params))
                && lock(daemon, |d| d.low_memory)
            {
                return refuse_low_memory(stream, origin, keep_alive);
            }
            match req {
                // The snapshot an agent's `sambl plan list` and its like ask
                // for: read like `GET /snapshot`, shared with a resend of
                // the same request (`snapshot_flight`) and streamed into
                // the response, never as a JSON tree or one string (several
                // hundred MB on a long-used journal) and never under the lock.
                Ok(req)
                    if req.method == "cmd"
                        && snapshot_view(&req.params).is_some()
                        && grant.as_ref().is_none_or(|grant| {
                            lock(daemon, |d| d.remote_permits(grant, &req.params)).is_ok()
                        }) =>
                {
                    let view = snapshot_view(&req.params).unwrap_or(View::Full);
                    let notice = agent_notice(daemon, asking_agent, remote.is_some());
                    respond_snapshot(
                        stream,
                        daemon,
                        view,
                        Answer {
                            envelope: Some(req.id),
                            origin,
                            keep_alive,
                            extra: &notice,
                        },
                        req.request_id.as_deref(),
                    )
                }
                Ok(req) => {
                    // Applied once per request id: a resend gets this answer.
                    // A read changes nothing, so it is simply answered again:
                    // keeping a snapshot for resends held hundreds of MB for
                    // ten minutes per agent command. Reads that run Git for
                    // seconds are kept though: a resend waits for the run
                    // under way instead of starting one more beside it.
                    let key = (!read_only(&req.params) || runs_git(&req.params))
                        .then(|| req.request_id.clone())
                        .flatten();
                    let caller = asking_agent.clone();
                    // A paired device's answer is also kept in the journal:
                    // its resend may come after a daemon restart.
                    let durable = grant
                        .as_ref()
                        .zip(key.as_deref())
                        .map(|(g, key)| crate::replay::durable_key(&g.device_id, key));
                    let kept = durable
                        .as_deref()
                        .and_then(|k| lock(daemon, |d| d.durable_answer(k, req.id)));
                    let started = std::time::Instant::now();
                    let command = command_name(&req.params);
                    let res = kept.unwrap_or_else(|| crate::replay::once(key.as_deref(), req.id, || {
                        let mut req = req;
                        // A role pane's command: attributed to the role
                        // and told to the plan it changed (ADR-008 s. 5).
                        let mut role_call = None;
                        if req.method == "cmd" {
                            lock(daemon, |d| {
                                d.stamp_role_caller(caller.as_deref(), &mut req.params);
                                role_call = (caller.is_some() && !read_only(&req.params))
                                    .then(|| d.role_caller(caller.as_deref(), &req.params))
                                    .flatten()
                                    .map(|role| (role, req.params.clone()));
                            });
                        }
                        match role_refusal(daemon, caller.as_deref(), &req) {
                            Some(refused) => refused,
                            None => {
                                // No agent header: the user's own request
                                // (desktop, phone or shell), which counts
                                // as contact with the plan it reaches.
                                let res = rpc(daemon, req, grant.as_ref(), caller.is_none());
                                if let (Some((role, params)), None) = (role_call, &res.error) {
                                    if let Err(error) =
                                        lock(daemon, |d| d.role_command_done(&role, &params))
                                    {
                                        tracing::warn!(role = %role.id, %error, "role change not told");
                                    }
                                }
                                res
                            }
                        }
                    }));
                    if let (Some(k), None) = (durable.as_deref(), &res.error) {
                        lock(daemon, |d| d.keep_durable_answer(k, &res));
                    }
                    if let Some(g) = grant.as_ref() {
                        let ms = ms_since(started);
                        if ms >= SLOW_REQUEST_MS || res.error.is_some() {
                            let error = res.error.as_ref().map(|e| e.message.as_str());
                            tracing::info!(device = %g.device_id, command, ms, error, "remote command");
                        }
                    }
                    let notice = agent_notice(daemon, asking_agent, remote.is_some());
                    respond_json(stream, 200, &res, origin, keep_alive, &notice)
                }
                Err(e) => {
                    eprintln!("sambld: bad rpc ({} bytes): {e}", body.len());
                    let payload = serde_json::json!({ "error": bad_rpc_message(&e) }).to_string();
                    respond(
                        stream,
                        400,
                        "application/json",
                        &payload,
                        origin,
                        keep_alive,
                    )
                }
            }
        }
        // `sambl daemon stop`. Browsers always send `Origin`, so no page,
        // not even an allowed one, can stop the daemon.
        ("POST", "/shutdown") if origin.is_none() => {
            respond(
                stream,
                200,
                "application/json",
                r#"{"ok":true}"#,
                None,
                false,
            );
            let _ = stream.flush();
            // Holding the locks waits out a dispatch or landing in flight
            // and keeps new ones from starting before the process ends.
            let ops = git_ops(daemon);
            let _ops = ops.lock().unwrap_or_else(|p| p.into_inner());
            lock(daemon, |_| {
                crate::lifecycle::log_shutdown("requested over http");
                std::process::exit(0)
            })
        }
        ("POST", "/shutdown") => {
            let body = r#"{"error":"shutdown is not available to browsers"}"#;
            respond(stream, 403, "application/json", body, origin, false);
            false
        }
        ("OPTIONS", _) => respond(stream, 204, "text/plain", "", origin, keep_alive),
        _ => respond(
            stream,
            404,
            "application/json",
            r#"{"error":"not found"}"#,
            origin,
            keep_alive,
        ),
    }
}

/// One `POST /panes/<pane>/attachments` request, its body still unread.
struct Upload {
    pane: String,
    name: Option<String>,
    content_type: Option<String>,
    len: u64,
}

/// Save an attachment into the pane's scratch `attachments/` folder and
/// answer `{path, name, bytes}`. A remote device needs "Allow terminal
/// input": the saved path is only useful typed into the pane. Refusals
/// before the body is read close the connection.
fn upload_attachment(
    reader: &mut BufReader<TcpStream>,
    daemon: &Arc<Mutex<Daemon>>,
    grant: Option<&Grant>,
    upload: Upload,
    origin: Option<&str>,
    keep_alive: bool,
) -> bool {
    use crate::attachments;
    let refuse = |stream: &mut TcpStream, refusal: attachments::Refusal| {
        eprintln!(
            "sambld: refused an attachment for {}: {}",
            upload.pane, refusal.message
        );
        let body = serde_json::json!({ "error": refusal.message }).to_string();
        respond(
            stream,
            refusal.status,
            "application/json",
            &body,
            origin,
            false,
        );
        false
    };
    if grant.is_some_and(|g| !g.allow_terminal_input) {
        let refusal = attachments::Refusal {
            status: 403,
            message:
                "not allowed from this device: turn on \"Allow terminal input\" for this device"
                    .into(),
        };
        return refuse(reader.get_mut(), refusal);
    }
    let raw_name = upload.name.as_deref().unwrap_or("");
    if let Err(refusal) = attachments::safe_name(raw_name, upload.content_type.as_deref()) {
        return refuse(reader.get_mut(), refusal);
    }
    let target = match lock(daemon, |d| d.attachment_target(&upload.pane)) {
        Ok(target) => target,
        Err(refusal) => return refuse(reader.get_mut(), refusal),
    };
    if upload.len > target.max_bytes {
        let refusal = attachments::too_big(raw_name, upload.len, target.max_bytes);
        return refuse(reader.get_mut(), refusal);
    }
    // Written outside the daemon lock.
    match attachments::save(
        &target,
        raw_name,
        upload.content_type.as_deref(),
        upload.len,
        reader,
    ) {
        Ok(saved) => {
            if let Some(grant) = grant {
                eprintln!(
                    "sambld: device {} attached {} ({} bytes) to {}",
                    grant.device_id, saved.name, saved.bytes, upload.pane
                );
            }
            let body = serde_json::json!({
                "path": saved.path.to_string_lossy(),
                "name": saved.name,
                "bytes": saved.bytes,
            })
            .to_string();
            respond(
                reader.get_mut(),
                200,
                "application/json",
                &body,
                origin,
                keep_alive,
            )
        }
        // The body may be partly unread: close.
        Err(refusal) => refuse(reader.get_mut(), refusal),
    }
}

/// Save a file sent with a chat message into `<data dir>/chat-files/<run>/`
/// (`chat_files`; `upload.pane` holds the run) and answer `{path, name,
/// bytes, url}`. Any paired device may: the path reaches an agent only in a
/// chat message. Refusals before the body is read close the connection.
fn upload_chat_file(
    reader: &mut BufReader<TcpStream>,
    daemon: &Arc<Mutex<Daemon>>,
    grant: Option<&Grant>,
    upload: Upload,
    origin: Option<&str>,
    keep_alive: bool,
) -> bool {
    use crate::{attachments, chat_files};
    let run = upload.pane.as_str();
    let refuse = |stream: &mut TcpStream, refusal: attachments::Refusal| {
        eprintln!("sambld: refused a chat file for {run}: {}", refusal.message);
        let body = serde_json::json!({ "error": refusal.message }).to_string();
        respond(
            stream,
            refusal.status,
            "application/json",
            &body,
            origin,
            false,
        );
        false
    };
    let raw_name = upload.name.as_deref().unwrap_or("");
    if let Err(refusal) = attachments::safe_name(raw_name, upload.content_type.as_deref()) {
        return refuse(reader.get_mut(), refusal);
    }
    let (target, folder, kept) = match lock(daemon, |d| {
        d.chat_file_target(run)
            .map(|(target, folder)| (target, folder, d.kept_chat_folders()))
    }) {
        Ok(found) => found,
        Err(refusal) => return refuse(reader.get_mut(), refusal),
    };
    if upload.len > target.max_bytes {
        let refusal = attachments::too_big(raw_name, upload.len, target.max_bytes);
        return refuse(reader.get_mut(), refusal);
    }
    // Old files go outside the daemon lock; the run's folder is made anew
    // if that emptied it.
    if let Some(root) = target.dir.parent() {
        chat_files::prune(root, std::time::SystemTime::now(), chat_files::KEEP, &kept);
        let _ = std::fs::create_dir_all(&target.dir);
    }
    match attachments::save(
        &target,
        raw_name,
        upload.content_type.as_deref(),
        upload.len,
        reader,
    ) {
        Ok(saved) => {
            if let Some(grant) = grant {
                eprintln!(
                    "sambld: device {} sent a chat file {} ({} bytes) for {run}",
                    grant.device_id, saved.name, saved.bytes
                );
            }
            let body = serde_json::json!({
                "path": saved.path.to_string_lossy(),
                "name": saved.name,
                "bytes": saved.bytes,
                "url": chat_files::file_url(&folder, &saved.name),
            })
            .to_string();
            respond(
                reader.get_mut(),
                200,
                "application/json",
                &body,
                origin,
                keep_alive,
            )
        }
        // The body may be partly unread: close.
        Err(refusal) => refuse(reader.get_mut(), refusal),
    }
}

/// `GET /app/attachments/<run folder>/<name>`: a chat file that is an
/// image (`chat_files`), typed by extension; 404 for anything else.
fn serve_chat_image(
    stream: &mut TcpStream,
    daemon: &Arc<Mutex<Daemon>>,
    path: &str,
    head_only: bool,
    origin: Option<&str>,
    keep_alive: bool,
) -> bool {
    use crate::brief_files;
    let found = crate::chat_files::file_route(path)
        .and_then(|(folder, name)| lock(daemon, |d| d.chat_image_file(&folder, &name)))
        .and_then(|(file, ext)| brief_files::read_image(&file).map(|bytes| (bytes, ext)));
    let Some((mut bytes, ext)) = found else {
        let body = r#"{"error":"no such image"}"#;
        return respond(stream, 404, "application/json", body, origin, keep_alive);
    };
    if head_only {
        bytes.clear();
    }
    respond_full(
        stream,
        200,
        brief_files::content_type(&ext),
        &bytes,
        origin,
        keep_alive,
        &brief_files::response_headers(&ext),
    )
}

/// `GET /briefs/<brief id>/images/<n>`: block `n`'s image file
/// (`brief_files`), looked up under the lock and read outside it. 404 for
/// anything but an image block with a `file://` artifact naming an
/// existing image file.
fn serve_brief_image(
    stream: &mut TcpStream,
    daemon: &Arc<Mutex<Daemon>>,
    path: &str,
    head_only: bool,
    origin: Option<&str>,
    keep_alive: bool,
) -> bool {
    use crate::brief_files;
    let found = brief_files::route(path)
        .and_then(|(id, n)| lock(daemon, |d| d.brief_image_file(&id, n)))
        .and_then(|(file, ext)| brief_files::read_image(&file).map(|bytes| (bytes, ext)));
    let Some((mut bytes, ext)) = found else {
        return respond(
            stream,
            404,
            "application/json",
            r#"{"error":"no such image"}"#,
            origin,
            keep_alive,
        );
    };
    if head_only {
        bytes.clear();
    }
    respond_full(
        stream,
        200,
        brief_files::content_type(ext),
        &bytes,
        origin,
        keep_alive,
        &brief_files::response_headers(ext),
    )
}

/// The page a desktop app frames an html brief block in. The app's own CSP
/// (`script-src 'self'`) also binds `srcdoc` frames, so the block's inline
/// scripts could not run there. This page carries no brief data and gets a
/// CSP of its own: inline script and style only, no network. The app frames
/// it with `sandbox="allow-scripts"` (an opaque origin), posts the block's
/// html once it says it is ready, and accepts only the one answer message
/// (`HtmlView` in packages/ui/src/BriefCard.tsx).
pub(crate) const BRIEF_FRAME_PATH: &str = "/brief-frame";
const BRIEF_FRAME_HEADERS: &str = "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n";
const BRIEF_FRAME_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>body{font:14px/1.45 system-ui,sans-serif;margin:8px;color:#222;background:#fff}</style></head><body><script>
(function () {
  window.sambl = { answer: function (a) { parent.postMessage({ type: "sambl-brief-answer", answer: a }, "*"); } };
  var shown = false;
  addEventListener("message", function (event) {
    var data = event.data;
    if (shown || event.source !== parent || !data || data.type !== "sambl-brief-html" || typeof data.html !== "string") return;
    shown = true;
    document.body.innerHTML = data.html;
    // Scripts set through innerHTML do not run; fresh copies do.
    Array.prototype.forEach.call(document.body.querySelectorAll("script"), function (old) {
      var script = document.createElement("script");
      Array.prototype.forEach.call(old.attributes, function (a) { script.setAttribute(a.name, a.value); });
      script.text = old.text;
      old.replaceWith(script);
    });
  });
  parent.postMessage({ type: "sambl-brief-frame-ready" }, "*");
})();
</script></body></html>"#;

/// Host part of an authority (`host[:port]`), unbracketing IPv6 literals.
pub(crate) fn authority_host(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("");
    }
    authority.rsplit_once(':').map_or(authority, |(h, _)| h)
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The device token of a remote request: `Authorization: Bearer <token>`,
/// else the pairing cookie.
fn device_token(authorization: Option<&str>, cookie: Option<&str>) -> Option<String> {
    let bearer = authorization
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim().to_owned());
    bearer.or_else(|| {
        cookie?.split(';').find_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == remote::DEVICE_COOKIE).then(|| value.trim().to_owned())
        })
    })
}

/// `POST /pair` on the remote listener: `{code, name}` → `{device_id,
/// token}`, plus the device cookie for the PWA (`Secure` behind HTTPS).
fn pair(
    stream: &mut TcpStream,
    daemon: &Arc<Mutex<Daemon>>,
    body: &[u8],
    origin: Option<&str>,
    https: bool,
    keep_alive: bool,
) -> bool {
    let request: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let code = request["code"].as_str().unwrap_or_default();
    let name = request["name"].as_str().unwrap_or_default();
    match lock(daemon, |d| d.remote_pair(code, name)) {
        Ok((device_id, token)) => {
            let payload = serde_json::json!({ "device_id": device_id, "token": token }).to_string();
            // Browsers cap cookie lifetimes at 400 days; the token itself
            // lasts until it is revoked.
            let cookie = format!(
                "Set-Cookie: {}={token}; Path=/; Max-Age=34560000; HttpOnly; SameSite=Strict{}\r\n",
                remote::DEVICE_COOKIE,
                if https { "; Secure" } else { "" }
            );
            respond_full(
                stream,
                200,
                "application/json",
                payload.as_bytes(),
                origin,
                keep_alive,
                &cookie,
            )
        }
        Err(e) => {
            let payload = serde_json::json!({ "error": e.to_string() }).to_string();
            respond(
                stream,
                403,
                "application/json",
                &payload,
                origin,
                keep_alive,
            )
        }
    }
}

/// A file of the UI bundle; paths without an extension fall back to
/// `index.html` (client-side routes). `index.html` gets a marker that tells
/// the UI to talk to the daemon that served it.
fn serve_static(
    stream: &mut TcpStream,
    endpoint: &RemoteEndpoint,
    path: &str,
    head_only: bool,
    if_none_match: Option<&str>,
    keep_alive: bool,
) -> bool {
    let not_found = |stream: &mut TcpStream, why: &str| {
        respond(
            stream,
            404,
            "text/plain; charset=utf-8",
            why,
            None,
            keep_alive,
        )
    };
    let Some(root) = &endpoint.ui else {
        return not_found(
            stream,
            "Sambl UI bundle not found: build packages/ui or set SAMBL_UI_DIR",
        );
    };
    let path = percent_decode(path);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if !parts.iter().all(|part| static_part_ok(part)) {
        return not_found(stream, "not found");
    }
    let mut file = parts.iter().fold(root.clone(), |dir, part| dir.join(part));
    if parts.is_empty() || !file.is_file() {
        if parts.last().is_some_and(|last| last.contains('.')) {
            return not_found(stream, "not found");
        }
        file = root.join("index.html");
    }
    let Ok(mut bytes) = std::fs::read(&file) else {
        return not_found(stream, "not found");
    };
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or("");
    if file.file_name().is_some_and(|name| name == "index.html") {
        let html = String::from_utf8_lossy(&bytes).replacen(
            "<head>",
            "<head>\n<meta name=\"sambl-remote\" content=\"1\">",
            1,
        );
        bytes = html.into_bytes();
    }
    let content_type = match extension {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    };
    // Vite names assets by content hash; the rest must revalidate.
    let cache = if parts.first() == Some(&"assets") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    // `index.html` and `sw.js` revalidate on every launch: an unchanged one
    // answers 304 instead of coming down again.
    let tag = app_etag(&bytes);
    let headers = format!(
        "Cache-Control: {cache}\r\nETag: {tag}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n"
    );
    let unchanged = if_none_match.is_some_and(|value| {
        value
            .split(',')
            .any(|t| t.trim().trim_start_matches("W/") == tag)
    });
    if head_only || unchanged {
        bytes.clear();
    }
    respond_full(
        stream,
        if unchanged { 304 } else { 200 },
        content_type,
        &bytes,
        None,
        keep_alive,
        &headers,
    )
}

/// Whether one decoded path segment may name a file under the UI bundle.
/// Windows reads a segment of dots alone or with trailing dots or spaces
/// as another name (`...` as `.`, `index.html.` as `index.html`) and a
/// device name (`nul`, `con.js`) as a device, so those are refused with
/// `..`, separators and `:` (drive letters, alternate data streams).
fn static_part_ok(part: &str) -> bool {
    const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = part.split('.').next().unwrap_or("").trim_end();
    let numbered = |prefix: &str| {
        stem.len() == 4
            && stem.is_char_boundary(3)
            && stem[..3].eq_ignore_ascii_case(prefix)
            && stem.as_bytes()[3].is_ascii_digit()
    };
    let device =
        DEVICES.iter().any(|d| stem.eq_ignore_ascii_case(d)) || numbered("com") || numbered("lpt");
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.contains(['\\', '/', ':', '\0'])
        && !device
}

fn host_allowed(host: &str) -> bool {
    is_loopback_host(authority_host(host))
}

/// The app's own origins: the Tauri shell (macOS/Linux, Windows) and the
/// UI's dev server (`server.port` in `packages/ui/vite.config.ts`, the
/// shell's `devUrl`). Other loopback pages, such as the dev servers workers
/// run, are refused: their dependencies' code must not drive the daemon.
const APP_ORIGINS: [&str; 5] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "http://localhost:5199",
    "http://127.0.0.1:5199",
];

/// [`APP_ORIGINS`], plus any in `SAMBL_ALLOWED_ORIGINS` (comma-separated;
/// e2e checks serve the UI on ports of their own).
fn origin_allowed(origin: &str) -> bool {
    APP_ORIGINS.contains(&origin)
        || std::env::var("SAMBL_ALLOWED_ORIGINS")
            .is_ok_and(|extra| extra.split(',').any(|o| o.trim() == origin))
}

/// The token of an `Authorization: Bearer <token>` header.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|t| !t.is_empty())
}

/// Why a client naming protocol `claimed` cannot be served, if it cannot.
/// Clients that name none (older ones) are let through.
fn protocol_refusal(claimed: Option<&str>) -> Option<String> {
    let claimed = claimed?.trim();
    match claimed.parse::<u32>() {
        Ok(theirs) => sambl_wire::Hello::negotiate(&sambl_wire::Hello {
            protocol_version: theirs,
            features: Vec::new(),
            client: String::new(),
        })
        .err(),
        Err(_) => Some(format!(
            "unreadable protocol version '{claimed}'; this daemon speaks protocol {}",
            sambl_wire::PROTOCOL_VERSION
        )),
    }
}

/// The 401 body: what is missing and where a client finds it.
fn unauthorized_message(why: &str) -> String {
    format!(
        "{why}: this daemon wants its API token (`Authorization: Bearer <token>`, or `token=` \
         for browsers). The CLI reads it from ${} or <data dir>\\{}; panes get it from the \
         daemon that started them, the desktop window from the shell. A CLI or window from \
         before the token sends none: use the one of the daemon's build",
        sambl_natives::token::TOKEN_ENV,
        sambl_natives::token::TOKEN_FILE,
    )
}

/// The 400 body for an `RpcRequest` that did not parse. An unknown command
/// means the client is newer than this daemon, so say that.
fn bad_rpc_message(error: &serde_json::Error) -> String {
    let error = error.to_string();
    if error.contains("unknown variant") {
        format!(
            "this daemon (sambld {}, protocol {}) does not know this command ({error}): \
             the client is newer than the daemon; {}",
            env!("CARGO_PKG_VERSION"),
            sambl_wire::PROTOCOL_VERSION,
            sambl_wire::RESTART_DAEMON_HINT,
        )
    } else {
        format!("bad rpc: {error}")
    }
}

/// How long `/health` waits for a busy daemon lock before it answers from
/// the wake pump's heartbeat instead.
const HEALTH_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// `/health`'s answer. A lock that is only busy is no hang: after a
/// restart on a loaded machine, requests queue behind slow polls and a
/// probe waiting its turn timed out, so the supervisor killed a working
/// daemon (and every pane resumed again). When the lock is not free within
/// [`HEALTH_LOCK_WAIT`], the answer comes from the heartbeats, with
/// `busy: true`, never waiting in the lock's queue (2026-11-01: 190 requests
/// queued behind a slow one, and the probe behind them got no answer for
/// three minutes). A lock one holder kept past `background::LOCK_STALE`
/// is named under `stalled` (`daemon-lock`), which the supervisor counts as
/// a failed check. Without `liveness` (the remote listener) it waits.
fn health_answer(daemon: &Arc<Mutex<Daemon>>, liveness: Option<&background::Liveness>) -> String {
    if let Some(liveness) = liveness {
        let deadline = std::time::Instant::now() + HEALTH_LOCK_WAIT;
        loop {
            match daemon.try_lock() {
                Ok(d) => return health_payload(&d.liveness).to_string(),
                Err(std::sync::TryLockError::Poisoned(p)) => {
                    return health_payload(&p.into_inner().liveness).to_string()
                }
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut payload = health_payload(liveness);
        payload["busy"] = true.into();
        return payload.to_string();
    }
    lock(daemon, |d| health_payload(&d.liveness).to_string())
}

/// `GET /health`: liveness plus the daemon's half of the handshake, and
/// the background threads' heartbeats (`threads`; `stalled` names the
/// started ones past their limit, which the supervisor counts as a failed
/// check).
fn health_payload(liveness: &background::Liveness) -> serde_json::Value {
    let hello = sambl_wire::Hello::ours(&format!("sambld {}", env!("CARGO_PKG_VERSION")));
    let (threads, stalled) = liveness.report();
    serde_json::json!({
        "threads": threads,
        "lock": liveness.lock.report(),
        "stalled": stalled,
        "service": sambl_natives::health::SERVICE,
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "protocol_version": hello.protocol_version,
        "features": hello.features,
        "client": hello.client,
    })
}

/// Holding the daemon lock this long is logged with its caller: everything
/// else, typing into panes included, waits meanwhile.
const LONG_HOLD: std::time::Duration = std::time::Duration::from_millis(500);

#[track_caller]
pub(crate) fn lock<T>(daemon: &Arc<Mutex<Daemon>>, f: impl FnOnce(&mut Daemon) -> T) -> T {
    lock_as(daemon, None, f)
}

/// [`lock`], naming what holds it (`what`: an RPC's command) in the long
/// hold warning and in `/health` (`background::LockWatch`). A background
/// thread waiting its turn is not stalled meanwhile, and beats once it got
/// the lock (`background::waiting_for_lock`).
#[track_caller]
fn lock_as<T>(
    daemon: &Arc<Mutex<Daemon>>,
    what: Option<&str>,
    f: impl FnOnce(&mut Daemon) -> T,
) -> T {
    let caller = std::panic::Location::caller();
    let waiting = background::waiting_for_lock();
    // Poisoned = a handler panicked mid-dispatch; the journal is the
    // durability boundary, so serving on is safer than refusing forever.
    let mut d = daemon.lock().unwrap_or_else(|p| p.into_inner());
    drop(waiting);
    let holder = match what {
        Some(what) => format!("{what} ({caller})"),
        None => caller.to_string(),
    };
    let watch = background::LockWatch::hold(&d.liveness, holder);
    let held = std::time::Instant::now();
    let out = f(&mut d);
    drop(watch);
    drop(d);
    background::progress();
    let ms = held.elapsed().as_millis();
    if ms >= LONG_HOLD.as_millis() {
        match what {
            Some(what) => tracing::warn!(%caller, what, ms, "the daemon lock was held long"),
            None => tracing::warn!(%caller, ms, "the daemon lock was held long"),
        }
    }
    out
}

/// The variant of `command` (`SessionSend`, `CheckStatus`): the start of
/// its `Debug` text, without formatting the rest (a message body).
fn command_name(command: &sambl_wire::Command) -> String {
    struct Head(String);
    impl std::fmt::Write for Head {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for c in text.chars() {
                if !(c.is_alphanumeric() || c == '_') || self.0.len() >= 48 {
                    return Err(std::fmt::Error);
                }
                self.0.push(c);
            }
            Ok(())
        }
    }
    let mut head = Head(String::new());
    let _ = std::fmt::write(&mut head, format_args!("{command:?}"));
    head.0
}

/// [`lock`] for work that may launch agents: their readiness is awaited
/// after the lock is released (`settle`).
#[track_caller]
fn locked<T>(daemon: &Arc<Mutex<Daemon>>, f: impl FnOnce(&mut Daemon) -> T) -> T {
    let (out, checks) = lock(daemon, |d| {
        let out = f(d);
        (out, d.take_ready_checks())
    });
    settle(daemon, checks);
    out
}

/// Await the launches' grace without the lock, then record the outcome.
/// Returns why the first direct launch (`agent-spawn`) failed, if one did.
fn settle(daemon: &Arc<Mutex<Daemon>>, checks: Vec<crate::ReadyCheck>) -> Option<String> {
    if checks.is_empty() {
        return None;
    }
    let outcomes: Vec<_> = checks
        .into_iter()
        .map(|check| {
            let failed = check.wait();
            (check, failed)
        })
        .collect();
    lock(daemon, |d| {
        let mut refused = None;
        for (check, failed) in &outcomes {
            match failed {
                None => d.launch_ready(check),
                Some((code, detail)) => {
                    if let Err(error) = d.fail_launch(check, *code, detail) {
                        tracing::warn!(%error, "recording a failed launch");
                    }
                    if check.is_direct() && refused.is_none() {
                        refused = Some(detail.clone());
                    }
                }
            }
        }
        refused
    })
}

/// The daemon behind its lock, taken for each look of work that runs Git
/// between looks (`prepare::Access`).
pub(crate) struct Shared<'a>(pub &'a Arc<Mutex<Daemon>>);

impl crate::prepare::Access for Shared<'_> {
    #[track_caller]
    fn with<T>(&mut self, f: impl FnOnce(&mut Daemon) -> T) -> T {
        locked(self.0, f)
    }

    fn outside_lock(&self) -> bool {
        true
    }
}

/// The daemon's Git operations lock (`PrepareState::git_ops`), to take
/// before the daemon lock, never while holding it.
fn git_ops(daemon: &Arc<Mutex<Daemon>>) -> Arc<Mutex<()>> {
    lock(daemon, |d| d.git_ops())
}

/// Run the worker dispatches queued meanwhile, each holding the Git
/// operations lock, the daemon lock taken per step only. A dispatch that
/// started a worker (or ended its attempt) lets the plan's next stages go.
fn prepare_round(daemon: &Arc<Mutex<Daemon>>) {
    // A round that panicked left its dispatch in flight.
    lock(daemon, |d| d.dispatch_done());
    let ops = git_ops(daemon);
    while let Some(queued) = lock(daemon, |d| d.next_dispatch()) {
        let _ops = ops.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(error) = crate::prepare::run_queued(&mut Shared(daemon), &queued) {
            tracing::warn!(%error, run = %queued.run_id.0, attempt = %queued.attempt_id, "worker dispatch failed");
        }
        locked(daemon, |d| {
            if let Err(error) = d.finish_dispatch(&queued) {
                tracing::warn!(%error, run = %queued.run_id.0, "reconcile after dispatch failed");
            }
        });
    }
}

/// The journal snapshot of `view` (`GET /snapshot`, `/cmd` Snapshot and
/// SnapshotLean), read through a reader of its own in one read transaction
/// outside the lock (every window polls it; it held the lock half a second
/// each time); only the daemon's own state is added under it. An in-memory
/// journal (tests) is read under the lock.
fn read_snapshot(
    daemon: &Arc<Mutex<Daemon>>,
    view: View,
) -> Result<sambl_wire::Snapshot, crate::DaemonError> {
    let reader = lock(daemon, |d| d.journal_file())
        .and_then(|path| sambl_journal::Journal::open_reader(&path).ok());
    match reader {
        Some(reader) => reader
            .read_consistent(|journal| match view {
                View::Full => journal.snapshot(),
                View::Recent => journal.recent_snapshot(sambl_wire::RECENT_MESSAGES_PER_RUN),
                View::Lean { briefs } => journal.lean_view(briefs),
            })
            .map_err(crate::DaemonError::from)
            .map(Daemon::finish_snapshot_read)
            .and_then(|read| lock(daemon, |d| d.finish_snapshot_state(read))),
        None => lock(daemon, |d| match view {
            View::Full => d.snapshot(),
            View::Recent => d.recent_snapshot(),
            View::Lean { briefs } => d.lean_view(briefs),
        }),
    }
}

/// [`read_snapshot`] of `view`, shared with the requests the same build
/// answers (`snapshot_flight`): a resend of `request_id`, or any request
/// that finds the journal where that build began.
fn shared_snapshot(
    daemon: &Arc<Mutex<Daemon>>,
    view: View,
    request_id: Option<&str>,
) -> crate::snapshot_flight::Answer {
    let flight = lock(daemon, |d| d.snapshot_flight(view));
    flight.get(
        request_id,
        || lock(daemon, |d| d.journal.latest_seq().ok()),
        || read_snapshot(daemon, view).map_err(|e| e.to_string()),
    )
}

/// How a snapshot read is answered: bare (`GET /snapshot`) or in the
/// JSON-RPC envelope of request `envelope` (`/cmd`).
struct Answer<'a> {
    envelope: Option<u64>,
    origin: Option<&'a str>,
    keep_alive: bool,
    extra: &'a str,
}

impl Answer<'_> {
    fn send<T: serde::Serialize>(&self, stream: &mut TcpStream, result: &T) -> bool {
        let Answer {
            envelope,
            origin,
            keep_alive,
            extra,
        } = *self;
        match envelope {
            Some(id) => respond_json(
                stream,
                200,
                &RpcResult {
                    jsonrpc: "2.0",
                    id,
                    result,
                },
                origin,
                keep_alive,
                extra,
            ),
            None => respond_json(stream, 200, result, origin, keep_alive, extra),
        }
    }

    fn fail(&self, stream: &mut TcpStream, message: String) -> bool {
        match self.envelope {
            Some(id) => respond_json(
                stream,
                200,
                &sambl_wire::RpcResponse {
                    jsonrpc: "2.0".into(),
                    id,
                    result: None,
                    error: Some(sambl_wire::RpcError {
                        code: -32000,
                        message,
                    }),
                },
                self.origin,
                self.keep_alive,
                self.extra,
            ),
            None => respond_json(
                stream,
                200,
                &serde_json::json!({ "error": message }),
                self.origin,
                self.keep_alive,
                self.extra,
            ),
        }
    }
}

/// Answer a snapshot read of `view`. A full snapshot of a journal file is
/// streamed ([`StreamedFull`]): its messages and checks are decoded a row
/// at a time while they are written. The other views, and an in-memory
/// journal (tests), are built whole and shared with the requests the same
/// build answers ([`shared_snapshot`]).
fn respond_snapshot(
    stream: &mut TcpStream,
    daemon: &Arc<Mutex<Daemon>>,
    view: View,
    answer: Answer<'_>,
    request_id: Option<&str>,
) -> bool {
    let reader = (view == View::Full)
        .then(|| lock(daemon, |d| d.journal_file()))
        .flatten()
        .and_then(|path| sambl_journal::Journal::open_reader(&path).ok());
    let Some(reader) = reader else {
        return match shared_snapshot(daemon, view, request_id) {
            Ok(snapshot) => answer.send(stream, &*snapshot),
            Err(message) => answer.fail(stream, message),
        };
    };
    // One read transaction for the decoded part and both streamed passes
    // (`respond_json` counts, then writes): every row is as of `cursor`.
    let streamed = reader.read_consistent(|journal| {
        let base = journal
            .snapshot_unstreamed()
            .map(Daemon::finish_snapshot_read)
            .map_err(|error| error.to_string())
            .and_then(|read| {
                lock(daemon, |d| d.finish_snapshot_state(read)).map_err(|error| error.to_string())
            });
        Ok(base.map(|base| {
            answer.send(
                stream,
                &StreamedFull {
                    base: &base,
                    journal,
                },
            )
        }))
    });
    match streamed {
        Ok(Ok(answered)) => answered,
        Ok(Err(message)) => answer.fail(stream, message),
        Err(error) => answer.fail(stream, error.to_string()),
    }
}

/// A full snapshot written as it is read: `base`
/// ([`sambl_journal::Journal::snapshot_unstreamed`], finished like any
/// snapshot) with every message and every check decoded one row at a time
/// in `journal`'s read transaction, so the largest tables (tens of MB of
/// JSON each on a long-used journal) are never decoded whole. The JSON is
/// what serializing the whole [`sambl_wire::Snapshot`] gives (test
/// `a_streamed_full_snapshot_is_the_whole_one`).
struct StreamedFull<'a> {
    base: &'a sambl_wire::Snapshot,
    journal: &'a sambl_journal::Journal,
}

impl serde::Serialize for StreamedFull<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        // Every field, in the derive's order and with its skip rules: a new
        // field fails to compile here until it is added.
        let sambl_wire::Snapshot {
            cursor,
            runs,
            workspaces,
            stages,
            agents,
            panes,
            attention,
            artifacts,
            attempts,
            messages: _,
            settings,
            workspace_settings,
            knowledge,
            knowledge_proposals,
            briefs,
            knowledge_reviews,
            checks: _,
            roles,
            releases,
            omitted,
            stage_waits,
            memory,
            previous_panes,
            usage,
            claude_accounts,
        } = self.base;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("cursor", cursor)?;
        map.serialize_entry("runs", runs)?;
        map.serialize_entry("workspaces", workspaces)?;
        map.serialize_entry("stages", stages)?;
        map.serialize_entry("agents", agents)?;
        map.serialize_entry("panes", panes)?;
        map.serialize_entry("attention", attention)?;
        map.serialize_entry("artifacts", artifacts)?;
        map.serialize_entry("attempts", attempts)?;
        let messages = |visit: &mut dyn FnMut(sambl_wire::OrchestrationMessage) -> bool| {
            self.journal.visit_messages(visit)
        };
        map.serialize_entry("messages", &Rows(&messages))?;
        map.serialize_entry("settings", settings)?;
        map.serialize_entry("workspace_settings", workspace_settings)?;
        map.serialize_entry("knowledge", knowledge)?;
        map.serialize_entry("knowledge_proposals", knowledge_proposals)?;
        map.serialize_entry("briefs", briefs)?;
        map.serialize_entry("knowledge_reviews", knowledge_reviews)?;
        let checks =
            |visit: &mut dyn FnMut(sambl_wire::Check) -> bool| self.journal.visit_checks(visit);
        map.serialize_entry("checks", &Rows(&checks))?;
        map.serialize_entry("roles", roles)?;
        if !releases.is_empty() {
            map.serialize_entry("releases", releases)?;
        }
        if let Some(omitted) = omitted {
            map.serialize_entry("omitted", omitted)?;
        }
        if !stage_waits.is_empty() {
            map.serialize_entry("stage_waits", stage_waits)?;
        }
        if let Some(memory) = memory {
            map.serialize_entry("memory", memory)?;
        }
        if let Some(previous_panes) = previous_panes {
            map.serialize_entry("previous_panes", previous_panes)?;
        }
        if let Some(usage) = usage {
            map.serialize_entry("usage", usage)?;
        }
        if !claude_accounts.is_empty() {
            map.serialize_entry("claude_accounts", claude_accounts)?;
        }
        map.end()
    }
}

/// A JSON array of a journal table's rows, decoded and written one at a
/// time by a visitor (`Journal::visit_messages` and its like).
struct Rows<'a, T>(&'a Visitor<'a, T>);

type Visitor<'a, T> =
    dyn Fn(&mut dyn FnMut(T) -> bool) -> Result<(), sambl_journal::JournalError> + 'a;

impl<T: serde::Serialize> serde::Serialize for Rows<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error, SerializeSeq};
        let mut seq = serializer.serialize_seq(None)?;
        let mut failed = None;
        (self.0)(&mut |row: T| match seq.serialize_element(&row) {
            Ok(()) => true,
            Err(error) => {
                failed = Some(error);
                false
            }
        })
        .map_err(S::Error::custom)?;
        if let Some(error) = failed {
            return Err(error);
        }
        seq.end()
    }
}

/// The notice header line for a `/cmd` from `agent`'s own CLI on this
/// machine (`sambl_wire::AGENT_HEADER`): its knowledge digest, if one
/// waits, taken once; else nothing.
fn agent_notice(daemon: &Arc<Mutex<Daemon>>, agent: Option<String>, remote: bool) -> String {
    let Some(agent) = agent.filter(|_| !remote && crate::knowledge_digest::any_pending()) else {
        return String::new();
    };
    match lock(daemon, |d| {
        d.take_knowledge_digest(&sambl_wire::AgentId(agent))
    }) {
        Some(notice) => {
            let line: String = notice
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect();
            format!("{}: {line}\r\n", sambl_wire::NOTICE_HEADER)
        }
        None => String::new(),
    }
}

/// The snapshot view a `/cmd` command reads, if it is a snapshot read.
fn snapshot_view(command: &sambl_wire::Command) -> Option<View> {
    match command {
        sambl_wire::Command::Snapshot => Some(View::Full),
        sambl_wire::Command::SnapshotLean { briefs } => Some(View::Lean { briefs: *briefs }),
        _ => None,
    }
}

/// A JSON-RPC success answer around a borrowed result: serialized as
/// `{"jsonrpc":"2.0","id":N,"result":...}`, exactly what an
/// [`sambl_wire::RpcResponse`] with that result gives, without first
/// turning the result into a `serde_json::Value`.
#[derive(serde::Serialize)]
struct RpcResult<'a, T: serde::Serialize> {
    jsonrpc: &'static str,
    id: u64,
    result: &'a T,
}

/// Commands that change nothing (the daemon refuses them on its mutating
/// path): answering one again is as safe as the first time, so their
/// answers are not kept for resends (`replay`).
fn read_only(command: &sambl_wire::Command) -> bool {
    use sambl_wire::Command as C;
    matches!(
        command,
        C::Snapshot
            | C::SnapshotLean { .. }
            | C::WorktreeList { .. }
            | C::SessionTail { .. }
            | C::CheckLog { .. }
            | C::CheckStatus { .. }
            | C::KnowledgeLint { .. }
            | C::KnowledgeShow { .. }
            | C::KnowledgeSearch { .. }
            | C::KnowledgePreview { .. }
            | C::RoleList { .. }
            | C::RoleShow { .. }
            | C::RoleStateHistory { .. }
            | C::MessageList { .. }
            | C::MessageShow { .. }
            | C::RepoBranches { .. }
            | C::RunBranchTips { .. }
            | C::RunLandPreview { .. }
            | C::ScratchList { .. }
            | C::Usage { .. }
            | C::ReleaseStatus { .. }
            | C::ReleaseLast { .. }
            | C::DecisionList { .. }
            | C::WorkspaceProdShow { .. }
            | C::ProdLog { .. }
    )
}

/// Reads that run Git for seconds on a loaded machine, more than the CLI's
/// 8 s read timeout: answered once per request id like a change (`replay`),
/// so the CLI's resends wait for the run under way. Before 2026-11-24 each
/// resend of `RunLandPreview` started another preview, about twenty at
/// once, all queued on std's process-start lock, and none answered.
fn runs_git(command: &sambl_wire::Command) -> bool {
    use sambl_wire::Command as C;
    matches!(
        command,
        C::RunLandPreview { .. } | C::RepoBranches { .. } | C::ReleaseStatus { .. }
    )
}

/// Commands whose Git work under the lock must not overlap a dispatch or
/// landing running outside it: they hold the Git operations lock too.
fn needs_git_ops(params: &sambl_wire::Command) -> bool {
    use sambl_wire::Command;
    matches!(params, Command::WorkerDone { .. })
}

/// A role pane may not run this command (ADR-008 section 5): its refusal.
/// The caller is the agent the CLI's header names, or one the command
/// itself names as its issuer.
fn role_refusal(
    daemon: &Arc<Mutex<Daemon>>,
    agent: Option<&str>,
    req: &sambl_wire::RpcRequest,
) -> Option<sambl_wire::RpcResponse> {
    if req.method != "cmd" {
        return None;
    }
    let why = lock(daemon, |d| d.check_role_caller(agent, &req.params)).err()?;
    Some(sambl_wire::RpcResponse {
        jsonrpc: "2.0".into(),
        id: req.id,
        result: None,
        error: Some(sambl_wire::RpcError {
            code: -32000,
            message: why.to_string(),
        }),
    })
}

/// Serve one `/cmd` RPC. Read-only peeks that are polled often or run Git
/// take the lock only to read what they need; everything else is one
/// dispatch under it, after an exit poll.
fn rpc(
    daemon: &Arc<Mutex<Daemon>>,
    mut req: sambl_wire::RpcRequest,
    grant: Option<&Grant>,
    from_user: bool,
) -> sambl_wire::RpcResponse {
    // A remote device: refuse what its scope lacks, journal every write.
    let audit = match grant {
        Some(grant) => {
            remote::stamp_device(grant, &mut req.params);
            let write = remote::access(&req.params) != remote::Access::Read;
            if let Err(why) = lock(daemon, |d| d.remote_permits(grant, &req.params)) {
                if write {
                    let trace = req.trace_id.clone();
                    lock(daemon, |d| {
                        d.remote_audit(grant, &req.params, false, Some(why.clone()), trace)
                    });
                }
                return sambl_wire::RpcResponse {
                    jsonrpc: "2.0".into(),
                    id: req.id,
                    result: None,
                    error: Some(sambl_wire::RpcError {
                        code: -32000,
                        message: why,
                    }),
                };
            }
            write.then(|| (grant, req.params.clone(), req.trace_id.clone()))
        }
        None => None,
    };
    let res = rpc_dispatch_from(daemon, req, from_user);
    if let Some((grant, cmd, trace)) = audit {
        let error = res.error.as_ref().map(|e| e.message.clone());
        lock(daemon, |d| d.remote_audit(grant, &cmd, true, error, trace));
    }
    res
}

#[cfg(test)]
pub(crate) fn rpc_dispatch(
    daemon: &Arc<Mutex<Daemon>>,
    req: sambl_wire::RpcRequest,
) -> sambl_wire::RpcResponse {
    rpc_dispatch_from(daemon, req, false)
}

/// [`rpc_dispatch`]; `from_user`: the request is the user's own (no agent
/// header), so what it does counts as the user's contact (`contact`).
fn rpc_dispatch_from(
    daemon: &Arc<Mutex<Daemon>>,
    mut req: sambl_wire::RpcRequest,
    from_user: bool,
) -> sambl_wire::RpcResponse {
    // A brief's local images are copied outside the lock; `create_brief`
    // adopts the copies (`brief_files`).
    let staged = match &mut req.params {
        sambl_wire::Command::BriefCreate { blocks, .. } if req.method == "cmd" => {
            let staging = lock(daemon, |d| d.brief_images_staging(blocks));
            staging.inspect(|staging| {
                staging.run(blocks);
            })
        }
        _ => None,
    };
    let res = rpc_dispatch_staged(daemon, req, from_user);
    if let Some(staging) = staged.filter(|_| res.error.is_some()) {
        staging.discard();
    }
    res
}

fn rpc_dispatch_staged(
    daemon: &Arc<Mutex<Daemon>>,
    req: sambl_wire::RpcRequest,
    from_user: bool,
) -> sambl_wire::RpcResponse {
    use sambl_wire::Command;
    let reply = |result: Result<serde_json::Value, crate::DaemonError>| {
        let (result, error) = match result {
            Ok(value) => (Some(value), None),
            Err(error) => (
                None,
                Some(sambl_wire::RpcError {
                    code: -32000,
                    message: error.to_string(),
                }),
            ),
        };
        sambl_wire::RpcResponse {
            jsonrpc: "2.0".into(),
            id: req.id,
            result,
            error,
        }
    };
    if req.method == "cmd" {
        match &req.params {
            // Every open terminal polls this: no exit poll, no copy under the lock.
            Command::SessionTail {
                agent_id,
                max_bytes,
                after,
            } => {
                let source = lock(daemon, |d| d.tail_source(agent_id));
                return reply(source.and_then(|source| source.read(*max_bytes, *after)));
            }
            // Reads the journal over its own connection, without the lock.
            command @ Command::KnowledgeSearch { .. } => {
                let query =
                    crate::knowledge_search::SearchQuery::of(command).expect("a knowledge search");
                let found = match lock(daemon, |d| d.journal.reader()) {
                    Ok(Some(reader)) => crate::knowledge_search::search(&reader, &query),
                    Ok(None) => lock(daemon, |d| {
                        crate::knowledge_search::search(&d.journal, &query)
                    }),
                    Err(e) => Err(e.into()),
                };
                return reply(found);
            }
            // A long poll: re-locks per look, never holding the lock to wait.
            Command::BriefWait {
                brief_id,
                timeout_ms,
            } => {
                let wait =
                    std::time::Duration::from_millis((*timeout_ms).min(crate::briefs::MAX_WAIT_MS));
                let deadline = std::time::Instant::now() + wait;
                loop {
                    match lock(daemon, |d| d.poll_brief_wait(brief_id)) {
                        Ok(brief) if brief.is_open() && std::time::Instant::now() < deadline => {
                            std::thread::sleep(BRIEF_WAIT_POLL);
                        }
                        result => {
                            return reply(result.map(|brief| {
                                serde_json::to_value(brief).unwrap_or(serde_json::Value::Null)
                            }))
                        }
                    }
                }
            }
            // The Tailscale CLI and the network: never under the lock.
            Command::RemoteTailscale => {
                let (settings, listening) = lock(daemon, |d| d.remote_listener_view());
                let status = crate::tailscale::status_now(&settings.listen);
                let report = crate::tailscale::report(&settings, listening.as_deref(), status);
                return reply(Ok(serde_json::to_value(report).unwrap_or_default()));
            }
            Command::RemoteSetupTailscale { replace } => {
                let (settings, _) = lock(daemon, |d| d.remote_listener_view());
                let setup = crate::tailscale::setup_now(&settings.listen, *replace);
                return reply(
                    lock(daemon, |d| d.remote_finish_tailscale(setup))
                        .map(|report| serde_json::to_value(report).unwrap_or_default()),
                );
            }
            Command::RemoteCheck => {
                let (settings, _) = lock(daemon, |d| d.remote_listener_view());
                let result = crate::tailscale::check(&settings.public_url);
                return reply(Ok(serde_json::to_value(result).unwrap_or_default()));
            }
            // ssh to a check host: never under the lock.
            Command::CheckHostTest { pin_fingerprint } => {
                let job = lock(daemon, |d| d.check_host_test_job(pin_fingerprint.clone()));
                return reply(job.and_then(|job| {
                    let host = job.host().clone();
                    let result = job.run();
                    lock(daemon, |d| d.check_host_test_finish(result, host))
                        .map(|probe| serde_json::to_value(probe).unwrap_or_default())
                }));
            }
            // The provider's API: never under the lock.
            Command::CheckHostPower { action }
            | Command::WorkspaceCheckHostPower { action, .. } => {
                let call = lock(daemon, |d| d.check_host_power_job(*action));
                return reply(call.and_then(|call| {
                    call.run();
                    lock(daemon, |d| d.check_host_power_finish(call))
                        .map(|power| serde_json::to_value(power).unwrap_or_default())
                }));
            }
            // Runs ssh-keygen.
            Command::CheckHostKey { generate } => {
                return reply(
                    lock(daemon, |d| d.check_host_key(*generate))
                        .map(|key| serde_json::to_value(key).unwrap_or_default()),
                );
            }
            // A network round trip: never under the lock.
            Command::PushTest { device_id } => {
                let job = lock(daemon, |d| d.push_test_job(device_id.clone()));
                return reply(job.and_then(|job| {
                    send_push(daemon, &job)
                        .map(|()| serde_json::json!({ "sent": true }))
                        .map_err(|e| crate::DaemonError::Rejected(e.to_string()))
                }));
            }
            // Starts Explorer: never under the lock.
            // Big checkouts take minutes to delete: never under the lock.
            Command::WorktreePrune { paths } => {
                return reply(
                    prune_outside_lock(daemon, paths)
                        .map(|seqs| serde_json::json!({ "seqs": seqs })),
                );
            }
            Command::PathOpen { path, base, reveal } => {
                let (opener, repos) = lock(daemon, |d| {
                    (d.path_opener(), d.path_repo_folders(base.as_deref()))
                });
                return reply(crate::path_open::run(
                    &*opener,
                    path,
                    base.as_deref(),
                    &repos,
                    *reveal,
                ));
            }
            Command::ReleaseStatus {
                workspace_id,
                repo,
                fetch,
                by,
            } => {
                return reply(
                    crate::release::status(
                        &mut Shared(daemon),
                        workspace_id,
                        repo.as_deref(),
                        *fetch,
                        by.as_deref(),
                    )
                    .map(|states| serde_json::to_value(states).unwrap_or(serde_json::Value::Null)),
                );
            }
            // Its Git between looks at the daemon; it only reads Git.
            Command::ReleasePropose {
                workspace_id,
                repo,
                by,
            } => {
                return reply(
                    crate::release::propose(
                        &mut Shared(daemon),
                        workspace_id,
                        repo.as_deref(),
                        by.as_deref(),
                    )
                    .map(|(briefs, seqs)| serde_json::json!({ "briefs": briefs, "seqs": seqs })),
                );
            }
            // Git and the fetch between looks at the daemon.
            Command::ReleaseProposeSha {
                workspace_id,
                pins,
                by,
            } => {
                return reply(
                    crate::prod::propose_sha(
                        &mut Shared(daemon),
                        workspace_id,
                        pins,
                        by.as_deref(),
                    )
                    .map(|(briefs, seqs)| serde_json::json!({ "briefs": briefs, "seqs": seqs })),
                );
            }
            // The command runs without the lock.
            Command::ProdCheckRun {
                workspace_id,
                name,
                by,
            } => {
                return reply(
                    crate::prod::run_check(&mut Shared(daemon), workspace_id, name, by.as_deref())
                        .map(
                            |(run, output, _)| serde_json::json!({ "run": run, "output": output }),
                        ),
                );
            }
            Command::WorkspaceProdShow { workspace_id } => {
                return reply(
                    lock(daemon, |d| d.prod_show(workspace_id))
                        .map(|show| serde_json::to_value(show).unwrap_or(serde_json::Value::Null)),
                );
            }
            Command::ProdLog { workspace_id } => {
                return reply(
                    lock(daemon, |d| d.prod_log(workspace_id.as_deref()))
                        .map(|log| serde_json::to_value(log).unwrap_or(serde_json::Value::Null)),
                );
            }
            Command::ReleaseLast { workspace_id, repo } => {
                return reply(
                    lock(daemon, |d| d.last_releases(workspace_id, repo.as_deref()))
                        .map(|last| serde_json::to_value(last).unwrap_or(serde_json::Value::Null)),
                );
            }
            // The journal read off the lock (`keep`).
            Command::PlanArchiveSuggestions { workspace_id, days } => {
                return reply(
                    crate::keep::archive_suggestions_shared(daemon, workspace_id.as_deref(), *days)
                        .map(|found| {
                            serde_json::to_value(found).unwrap_or(serde_json::Value::Null)
                        }),
                );
            }
            // Only the user's answer to a release brief pushes.
            Command::ReleasePush { .. } | Command::ReleasePushSha { .. } => {
                return reply(Err(crate::DaemonError::Rejected(
                    crate::release::DIRECT_PUSH_REFUSED.into(),
                )));
            }
            // Only the user's Allow on the push approval brief approves.
            Command::CloudPushApprove { .. } => {
                return reply(Err(crate::DaemonError::Rejected(
                    crate::cloud::DIRECT_APPROVE_REFUSED.into(),
                )));
            }
            Command::RunLandPreview { run_id, repos } => {
                // Start, per-repo (`LandingInputs::preview`) and end lines:
                // a preview that never answers shows where its time went.
                let started = std::time::Instant::now();
                let repos_named = log_repos(repos.as_deref());
                tracing::info!(
                    run = %run_id.0,
                    repos = %repos_named,
                    request = req.request_id.as_deref().unwrap_or("-"),
                    waited_ms = request_waited_ms(),
                    "land preview started"
                );
                let job = lock(daemon, |d| d.land_preview_job(run_id, repos.as_deref()));
                let inputs_ms = ms_since(started);
                let preview = job.and_then(|job| job.preview());
                match &preview {
                    Ok(preview) => tracing::info!(
                        run = %run_id.0,
                        repos = %repos_named,
                        ms = ms_since(started),
                        inputs_ms,
                        previewed = preview.repos.len(),
                        failed = preview.failed.len(),
                        "land preview done"
                    ),
                    Err(error) => tracing::warn!(
                        run = %run_id.0,
                        repos = %repos_named,
                        ms = ms_since(started),
                        inputs_ms,
                        %error,
                        "land preview failed"
                    ),
                }
                return reply(preview.map(|preview| {
                    serde_json::to_value(preview).unwrap_or(serde_json::Value::Null)
                }));
            }
            _ => {}
        }
    }
    // Landing, forks, session land/discard/promote and a worker's repo add
    // run their Git between short looks at the daemon, holding the Git
    // operations lock.
    if req.method == "cmd" && crate::landing::runs_outside_lock(&req.params) {
        let started = std::time::Instant::now();
        let landing = match &req.params {
            Command::RunLand { run_id, repos, .. } => {
                Some((run_id.0.clone(), log_repos(repos.as_deref())))
            }
            _ => None,
        };
        if let Some((run, repos)) = &landing {
            tracing::info!(
                run = %run,
                repos = %repos,
                request = req.request_id.as_deref().unwrap_or("-"),
                waited_ms = request_waited_ms(),
                "land started"
            );
        }
        let ops = git_ops(daemon);
        let _ops = ops.lock().unwrap_or_else(|p| p.into_inner());
        let ops_wait_ms = ms_since(started);
        let trace = req.trace_id.clone().unwrap_or_else(sambl_wire::fresh_trace);
        let span = tracing::info_span!("rpc", method = %req.method, id = req.id, trace_id = %trace);
        let _guard = span.enter();
        locked(daemon, |d| {
            if d.last_poll.is_none_or(|at| at.elapsed() >= STREAM_POLL) {
                let _ = d.poll_exits();
            }
        });
        let result = crate::landing::execute(&mut Shared(daemon), req.params.clone());
        if let Some((run, repos)) = &landing {
            match &result {
                Ok(_) => tracing::info!(
                    run = %run,
                    repos = %repos,
                    ms = ms_since(started),
                    ops_wait_ms,
                    "land done"
                ),
                Err(error) => tracing::warn!(
                    run = %run,
                    repos = %repos,
                    ms = ms_since(started),
                    ops_wait_ms,
                    %error,
                    "land failed"
                ),
            }
        }
        return reply(result.map(|seqs| serde_json::json!({ "seqs": seqs })));
    }
    // Archiving stops agents and runs Git between looks too. It only reads
    // Git, so it takes no Git operations lock: archives run side by side.
    if let (true, Command::RunSetArchived { run_id, archived }) = (req.method == "cmd", &req.params)
    {
        let trace = req.trace_id.clone().unwrap_or_else(sambl_wire::fresh_trace);
        let span = tracing::info_span!("rpc", method = %req.method, id = req.id, trace_id = %trace);
        let _guard = span.enter();
        let result = crate::archive::set_archived(&mut Shared(daemon), run_id, *archived);
        return reply(result.map(|seqs| serde_json::json!({ "seqs": seqs })));
    }
    if let (true, Command::RunsSetArchived { run_ids, archived }) =
        (req.method == "cmd", &req.params)
    {
        let trace = req.trace_id.clone().unwrap_or_else(sambl_wire::fresh_trace);
        let span = tracing::info_span!("rpc", method = %req.method, id = req.id, trace_id = %trace);
        let _guard = span.enter();
        let result = crate::archive::set_archived_many(&mut Shared(daemon), run_ids, *archived);
        return reply(
            result.map(|done| serde_json::json!({ "seqs": done.seqs, "plans": done.plans })),
        );
    }
    // So does an answer that carries one of them out (the land brief's
    // Land, a daemon item's action): first, stepwise, then the answer is
    // recorded under the lock without running it again. Refused, it
    // leaves the brief open. Meanwhile the poll leaves its land brief be.
    let (mut ran_ahead, mut seqs_ahead) = (Vec::new(), Vec::new());
    let answering = match &req.params {
        Command::BriefAnswer { brief_id, .. } if req.method == "cmd" => Some(brief_id.as_str()),
        _ => None,
    };
    if let (Some(brief_id), Command::BriefAnswer { answer, by_id, .. }) = (answering, &req.params) {
        let ahead = lock(daemon, |d| {
            let ahead = d.brief_answer_outside_lock(brief_id, answer, by_id.as_deref());
            if ahead.as_ref().is_ok_and(|ahead| !ahead.is_empty()) {
                d.set_brief_answering(brief_id, true);
            }
            ahead
        });
        let ahead = match ahead {
            Ok(ahead) => ahead,
            Err(error) => return reply(Err(error)),
        };
        if !ahead.is_empty() {
            // A prune takes no Git operations lock, as when sent directly:
            // removing a big checkout would hold up every landing.
            let ops = ahead
                .iter()
                .any(|command| !matches!(command, Command::WorktreePrune { .. }))
                .then(|| git_ops(daemon));
            let _ops = ops
                .as_ref()
                .map(|ops| ops.lock().unwrap_or_else(|p| p.into_inner()));
            let trace = req.trace_id.clone().unwrap_or_else(sambl_wire::fresh_trace);
            let span =
                tracing::info_span!("rpc", method = %req.method, id = req.id, trace_id = %trace);
            let _guard = span.enter();
            for command in &ahead {
                match crate::landing::execute(&mut Shared(daemon), command.clone()) {
                    Ok(seqs) => seqs_ahead.extend(seqs),
                    Err(error) => {
                        lock(daemon, |d| d.set_brief_answering(brief_id, false));
                        return reply(Err(error));
                    }
                }
            }
            ran_ahead = ahead;
        }
    }
    let answering = answering.map(str::to_string);
    // Worker done checks the attempt's diff against the risky paths: the
    // diff runs Git, so it is taken here, without the lock.
    let risky_diff = match &req.params {
        Command::WorkerDone {
            attempt_id,
            outcome: sambl_wire::AttemptStatus::Succeeded,
            ..
        } if req.method == "cmd" => {
            lock(daemon, |d| d.risky_diff_job(attempt_id)).map(|job| job.run())
        }
        _ => None,
    };
    // A reused worker's next attempt starts where its checkout is now:
    // its HEADs are read here, without the lock.
    let start_heads = match &req.params {
        Command::WorkerDone {
            attempt_id,
            outcome: sambl_wire::AttemptStatus::Succeeded,
            ..
        } if req.method == "cmd" => lock(daemon, |d| d.start_heads_job(attempt_id))
            .map(|job| (job.attempt_id.clone(), job.run())),
        _ => None,
    };
    // A worker's check reuses passes by the work trees of its checkout:
    // hashing them runs Git, so it is done here, without the lock.
    let check_trees = match &req.params {
        Command::CheckStart {
            run_id, attempt_id, ..
        } if req.method == "cmd" => {
            lock(daemon, |d| d.check_trees_job(run_id, attempt_id)).map(|job| job.run())
        }
        _ => None,
    };
    let ops = (req.method == "cmd" && needs_git_ops(&req.params)).then(|| git_ops(daemon));
    let _ops = ops
        .as_ref()
        .map(|ops| ops.lock().unwrap_or_else(|p| p.into_inner()));
    // Keystrokes never wait for an exit poll: one batch is in flight at a
    // time, so a slow poll held up everything typed behind it. Streams and
    // the maintenance thread poll anyway.
    let keystrokes = req.method == "cmd"
        && matches!(
            &req.params,
            sambl_wire::Command::SessionSend { raw: true, .. }
        );
    let name = command_name(&req.params);
    let (mut res, checks) = lock_as(daemon, Some(&name), |d| {
        // One exit poll per `STREAM_POLL`, shared with streams and other
        // requests: most commands are cheap and need not pay for it.
        if !keystrokes && d.last_poll.is_none_or(|at| at.elapsed() >= STREAM_POLL) {
            let _ = d.poll_exits();
        }
        d.set_risky_diff(risky_diff);
        d.set_start_heads(start_heads);
        d.set_check_trees(check_trees);
        d.set_brief_ran_ahead(ran_ahead);
        d.set_user_request(from_user);
        let res = d.handle_rpc(req);
        d.set_user_request(false);
        d.set_risky_diff(None);
        d.set_start_heads(None);
        d.set_check_trees(None);
        d.set_brief_ran_ahead(Vec::new());
        if let Some(brief_id) = &answering {
            d.set_brief_answering(brief_id, false);
        }
        (res, d.take_ready_checks())
    });
    if let Some(serde_json::Value::Array(seqs)) = res
        .result
        .as_mut()
        .and_then(|result| result.get_mut("seqs"))
        .filter(|_| !seqs_ahead.is_empty())
    {
        seqs.splice(0..0, seqs_ahead.into_iter().map(serde_json::Value::from));
    }
    if let Some(message) = settle(daemon, checks) {
        if res.error.is_none() {
            res.result = None;
            res.error = Some(sambl_wire::RpcError {
                code: -32000,
                message,
            });
        }
    }
    res
}

/// Send one push; a subscription the push service no longer knows is dropped.
fn send_push(
    daemon: &Arc<Mutex<Daemon>>,
    job: &crate::push::PushJob,
) -> Result<(), crate::push::DeliverError> {
    let result = crate::push::deliver(job);
    match &result {
        Ok(()) => {}
        Err(crate::push::DeliverError::Gone(_)) => lock(daemon, |d| {
            d.push_gone(&job.device_id, &job.subscription.endpoint)
        }),
        Err(error) => eprintln!(
            "sambld: push to {} failed: {error} ({:?} {})",
            job.device_id,
            job.payload.kind,
            job.payload.brief_ids.join(",")
        ),
    }
    result
}

/// `WorktreePrune` (`disk::prune`): the selection, each claim and the
/// report update under the lock, each tree removed outside it while
/// claimed (nothing recycles or re-attaches it meanwhile), the sweep it
/// owes left to the maintenance thread.
pub(crate) fn prune_outside_lock(
    daemon: &Arc<Mutex<Daemon>>,
    paths: &[String],
) -> Result<Vec<u64>, crate::DaemonError> {
    crate::disk::prune(&mut Shared(daemon), paths)
}

/// Claims on paths a sweep outside the lock removes (`Daemon::claim_removal`).
struct Claims<'a>(&'a Arc<Mutex<Daemon>>);

impl crate::disk::RemovalClaims for Claims<'_> {
    fn claim(&mut self, path: &std::path::Path) -> bool {
        lock(self.0, |d| d.claim_removal(path))
    }

    fn release(&mut self, path: &std::path::Path) {
        lock(self.0, |d| d.release_removal(path));
    }
}

/// One round of the maintenance thread: poll exits, then the sweep owed
/// since a worker finished, the due free-space check, the knowledge origin
/// sync and the land briefs' previews, each read under the lock, run
/// without it, and recorded under it again; then the journal upkeep when
/// due (`upkeep`).
fn maintain(daemon: &Arc<Mutex<Daemon>>) {
    locked(daemon, |d| {
        // Low-memory mode and the emergency reserve (`low_memory`).
        d.watch_low_memory();
        d.stop_orphaned_setups();
        if let Err(error) = d.poll_exits() {
            tracing::warn!(%error, "background poll failed");
        }
        // The budget follows the machine's commit (`memory`).
        if let Err(error) = d.resize_memory_budget() {
            tracing::warn!(%error, "sizing the memory budget failed");
        }
        // Stages waiting for memory start once a worker fits.
        if let Err(error) = d.retry_memory_waits() {
            tracing::warn!(%error, "retrying stages waiting for memory failed");
        }
        // A long wait for memory raises one brief (`memory_wait`).
        if let Err(error) = d.sync_memory_wait_brief() {
            tracing::warn!(%error, "the memory-wait brief failed");
        }
        if let Err(error) = d.retry_lifted_waits() {
            tracing::warn!(%error, "retrying stages whose wait lifted failed");
        }
        // Cloud pushes that failed transiently, on their timer
        // (`cloud_push_retry`).
        if let Err(error) = d.retry_cloud_pushes() {
            tracing::warn!(%error, "retrying cloud pushes failed");
        }
    });
    // The kernel token leak, every 5 awake minutes: read outside the lock,
    // the reading and its brief under it (`token_leak`).
    if lock(daemon, |d| d.token_leak_read_due()) {
        let reading = crate::token_leak::read_now();
        locked(daemon, |d| {
            if let Err(error) = d.apply_token_leak(reading) {
                tracing::warn!(%error, "the kernel token leak reading failed");
            }
        });
    }
    // The Claude account folders' readiness, every few seconds: their
    // `.claude.json` stat (and read, when it changed) outside the lock,
    // what it means under it (`claude_setup`).
    if let Some(due) = lock(daemon, |d| d.claude_account_looks_due()) {
        let looks = due
            .into_iter()
            .map(|(path, known)| {
                let seen = crate::claude_setup::look(&path, known);
                (path, seen)
            })
            .collect();
        locked(daemon, |d| {
            if let Err(error) = d.apply_claude_account_looks(looks) {
                tracing::warn!(%error, "taking the Claude accounts' readiness failed");
            }
        });
    }
    // Cloud workers' status branches and follow-ups: Git and `claude -p`
    // between looks at the daemon (`cloud_mailbox`).
    if let Err(error) = crate::cloud_mailbox::round(&mut Shared(daemon), false) {
        tracing::warn!(%error, "cloud mailbox round failed");
    }
    if let Some(sweep) = lock(daemon, |d| d.take_sweep()) {
        let outcome = sweep.run(&mut Claims(daemon));
        locked(daemon, |d| {
            d.apply_sweep(outcome);
            // Freed space or checkouts may let waiting stages start.
            if let Err(error) = d.reconcile_waiting_stages() {
                tracing::warn!(%error, "reconcile after sweep failed");
            }
        });
    }
    // Low on memory: the upkeep that can wait does (`low_memory`).
    let calm = !lock(daemon, |d| d.low_memory);
    if let Some(sizing) = lock(daemon, |d| d.take_sizing()).filter(|_| calm) {
        let sized = sizing.run();
        locked(daemon, |d| {
            if let Err(error) = d.apply_sizing(sized) {
                tracing::warn!(%error, "free-space check failed");
            }
        });
    }
    // Knowledge origins: the snapshot and the Git checks (dozens with many
    // entries pending landing) outside the lock, the outcome under it.
    let origin_sync = if calm {
        lock(daemon, |d| d.take_origin_sync())
    } else {
        Ok(None)
    };
    let origin_sync = origin_sync.and_then(|sync| match sync {
        Some(sync) => {
            let settled = sync.run()?;
            lock(daemon, |d| d.apply_origin_sync(settled)).map(|_| ())
        }
        None => Ok(()),
    });
    if let Err(error) = origin_sync {
        tracing::warn!(%error, "syncing knowledge origins failed");
    }
    // Land briefs' previews: their Git outside the lock, the brief raised
    // under it once the plan tips still match.
    let previews = if calm {
        lock(daemon, |d| d.take_land_previews())
    } else {
        Vec::new()
    };
    for job in previews {
        let taken = job.run();
        if let Err(error) = locked(daemon, |d| d.apply_land_preview(taken)) {
            tracing::warn!(%error, "raising a land brief failed");
        }
    }
    // The user's last contact: the one-time backfill's scan off the lock,
    // and pane input the throttle held back.
    if let Some(job) = lock(daemon, |d| d.take_contact_backfill()) {
        let found = job.run();
        if let Err(error) = locked(daemon, |d| d.apply_contact_backfill(found)) {
            tracing::warn!(%error, "backfilling the user's last contact failed");
        }
    }
    if let Err(error) = locked(daemon, |d| d.flush_pane_contacts()) {
        tracing::warn!(%error, "journaling held-back pane input failed");
    }
    // Plan tips for the daemon's briefs: their ref files read off the lock.
    if let Some(job) = lock(daemon, |d| d.take_plan_tips()) {
        let read = job.run();
        lock(daemon, |d| d.apply_plan_tips(read));
    }
    // Release states: tips from ref files under the lock, Git off it.
    let releases = if calm {
        lock(daemon, |d| d.take_release_jobs())
    } else {
        Vec::new()
    };
    if !releases.is_empty() {
        let done = releases
            .into_iter()
            .map(crate::release::ReleaseJob::run)
            .collect();
        lock(daemon, |d| d.apply_release_states(done));
    }
    // Check host power: idle power-off and state, the API off the lock.
    for job in lock(daemon, |d| d.power_round()) {
        let _ = std::thread::Builder::new()
            .name("sambl-check-host-power".into())
            .spawn(move || job.run());
    }
    // Check host trim: hourly while the host is up, off the lock.
    if let Some(job) = lock(daemon, |d| d.check_host_trim()) {
        let _ = std::thread::Builder::new()
            .name("sambl-check-host-trim".into())
            .spawn(move || {
                if let Err(error) = job.run() {
                    tracing::warn!(%error, "trimming the check host failed");
                }
            });
    }
    // Dead panes, compaction and the WAL checkpoint, every few minutes.
    locked(daemon, |d| d.maintain_journal());
}

/// Query parameters of a request target, percent-decoded.
fn query(target: &str) -> Vec<(String, String)> {
    let Some((_, query)) = target.split_once('?') else {
        return Vec::new();
    };
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = match bytes.get(i..i + 3) {
            Some([b'%', h, l]) => hex(*h).zip(hex(*l)).map(|(h, l)| (h * 16 + l) as u8),
            _ => None,
        };
        match escaped {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One pane output subscription of a `/stream`.
#[derive(Debug, PartialEq)]
struct PaneFeed {
    /// The client's name for the subscription, echoed in each frame.
    key: String,
    agent_id: String,
    cursor: u64,
    /// Since when output waits for its burst to end (`OUTPUT_QUIET`).
    held_since: Option<std::time::Instant>,
}

impl PaneFeed {
    /// `<key>.<cursor>.<agent id>`; the agent id may itself contain dots.
    fn parse(value: &str) -> Option<PaneFeed> {
        let mut parts = value.splitn(3, '.');
        let key = parts.next()?.to_owned();
        let cursor = parts.next()?.parse().ok()?;
        let agent_id = parts.next()?.to_owned();
        (!key.is_empty() && !agent_id.is_empty()).then_some(PaneFeed {
            key,
            agent_id,
            cursor,
            held_since: None,
        })
    }
}

/// Output is pushed once its pane wrote nothing for this long, so a repaint
/// read in several pieces goes out whole instead of half drawn for a frame.
const OUTPUT_QUIET: std::time::Duration = std::time::Duration::from_millis(4);
/// Longest output waits for a quiet moment: a pane printing nonstop still
/// streams.
const OUTPUT_HOLD_MAX: std::time::Duration = std::time::Duration::from_millis(50);

/// How often subscribed pane output is checked. Rings are read without the
/// daemon lock, so this adds no `/cmd` latency.
const OUTPUT_POLL: std::time::Duration = std::time::Duration::from_millis(25);
/// How often journal events are read.
const EVENT_POLL: std::time::Duration = std::time::Duration::from_millis(250);
/// Events per read while a stream catches up; reads repeat in the same
/// tick until it has caught up, so a client at cursor 0 gets a long journal
/// in one go instead of 100 events per tick.
const REPLAY_BATCH: u64 = 2000;
/// How long one write to a client may block before the connection is
/// dropped (`handle`).
const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// A quiet stream writes a heartbeat this often by default (`: keepalive`,
/// or `event: ping` on a slim stream), so a half-open client is noticed and
/// its thread ends, and a client can tell a dead link from a quiet one.
/// `heartbeat=<secs>` picks another, within the bounds below.
pub(crate) const HEARTBEAT_DEFAULT_SECS: u32 = 15;
pub(crate) const HEARTBEAT_MIN_SECS: u32 = 5;
pub(crate) const HEARTBEAT_MAX_SECS: u32 = 60;
/// Most events a slim stream replays from its cursor; further behind it
/// sends `event: reset` and goes on from the head, and the client refetches
/// its reads instead (`StreamReset`).
pub(crate) const RESUME_MAX_GAP: u64 = REPLAY_BATCH;
/// The reconnect delay a stream announces (`retry:`).
pub(crate) const STREAM_RETRY_MS: u32 = 3000;
/// A remote request this slow is logged with its device.
const SLOW_REQUEST_MS: u64 = 1000;
/// `GET /app/capabilities`: open, like `/health`.
const CAPABILITIES_PATH: &str = "/app/capabilities";

/// Whether the client closed its end. Checked on every event tick, since a
/// UI reopens its stream whenever a pane is shown or hidden and a quiet
/// stream would otherwise notice only at its next write.
fn peer_closed(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut byte = [0u8; 1];
    let closed = match stream.peek(&mut byte) {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
    };
    let _ = stream.set_nonblocking(false);
    closed
}

/// What a `/stream` sends besides events: subscribed panes' output, and
/// `event: activity` frames when asked (`activity=1`); and how.
struct StreamFeed {
    panes: Vec<PaneFeed>,
    activity: bool,
    /// `slim=1`: [`sambl_wire::StreamHint`] frames instead of whole events,
    /// `event: hello` first and `event: ping` heartbeats.
    slim: bool,
    heartbeat: std::time::Duration,
    /// The cursor came from `Last-Event-ID`.
    resumed: bool,
    /// The journal's file when known without the lock (remote streams).
    journal: Option<PathBuf>,
}

/// A slim stream's frame for `event`: its kind, scope, run and ids.
fn stream_hint(event: &sambl_wire::SequencedEvent) -> sambl_wire::StreamHint {
    let value = serde_json::to_value(&event.event).unwrap_or_default();
    let kind = value["kind"].as_str().unwrap_or_default().to_owned();
    let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
    // The first of `keys` on the event, else on an object it carries
    // (`message`, `brief`, `attempt`...).
    let find = |keys: &[&str]| -> Option<String> {
        let top = keys.iter().find_map(|k| text(&value[*k]));
        top.or_else(|| {
            value.as_object()?.values().find_map(|nested| {
                nested
                    .is_object()
                    .then(|| keys.iter().find_map(|k| text(&nested[*k])))
                    .flatten()
            })
        })
    };
    // A run's own events carry the run as `run` (its id is `id`).
    let run_id = find(&["run_id"]).or_else(|| text(&value["run"]["id"]));
    let id = [
        "brief_id",
        "message_id",
        "attempt_id",
        "check_id",
        "stage_id",
    ]
    .iter()
    .find_map(|k| text(&value[*k]))
    .or_else(|| find(&["id"]))
    .filter(|id| Some(id) != run_id.as_ref() || kind.starts_with("run-"));
    sambl_wire::StreamHint {
        seq: event.seq,
        scope: sambl_wire::StreamScope::of_kind(&kind),
        kind,
        run_id,
        id,
        agent_id: find(&["agent_id"]),
    }
}

/// Replay-then-live event stream, plus the output of subscribed panes.
/// Re-locks per event tick so `/cmd` interleaves; a failed write means the
/// client went away — return and drop the thread. Events are read on the
/// stream's own read-only journal connection, outside the lock, in batches
/// of [`REPLAY_BATCH`] until caught up (an in-memory journal has none: its
/// events are read under the lock).
///
/// Event frames carry `id: <seq>`, so a reopen with `Last-Event-ID` goes on
/// where the client was. A cursor past the journal's head (another or a
/// restored journal), or on a slim stream more than [`RESUME_MAX_GAP`]
/// events behind, gets `event: reset` and goes on from the head.
fn sse_loop(
    stream: &mut TcpStream,
    daemon: Arc<Mutex<Daemon>>,
    mut cursor: u64,
    feed: StreamFeed,
    origin: Option<&str>,
    device: Option<(String, Arc<remote::DeviceDirectory>)>,
) {
    let StreamFeed {
        mut panes,
        activity: send_activity,
        slim,
        heartbeat,
        resumed,
        journal: journal_file,
    } = feed;
    let opened = std::time::Instant::now();
    let asked = cursor;
    let device_id = device.as_ref().map(|(id, _)| id.clone());
    let mut sent_events = 0u64;
    let stream_end = |why: &str, sent_events: u64| {
        if let Some(device) = device_id.as_deref() {
            let secs = opened.elapsed().as_secs();
            tracing::info!(
                device,
                why,
                secs,
                events = sent_events,
                "remote stream closed"
            );
        }
    };
    let cors = origin.map_or_else(String::new, |o| {
        format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n")
    });
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n{}: {}\r\n{cors}\r\n",
        sambl_wire::PROTOCOL_HEADER,
        sambl_wire::PROTOCOL_VERSION,
    );
    // Small output frames (the echo of a keystroke) must not wait on Nagle.
    let _ = stream.set_nodelay(true);
    let mut rings: Vec<Option<Arc<Mutex<crate::Scrollback>>>> =
        panes.iter().map(|_| None).collect();
    let journal = journal_file
        .or_else(|| lock(&daemon, |d| d.journal_file()))
        .and_then(|path| sambl_journal::Journal::open_reader(&path).ok());
    let head_seq = match &journal {
        Some(journal) => journal.latest_seq().ok(),
        None => lock(&daemon, |d| d.journal.latest_seq().ok()),
    }
    .unwrap_or(0);
    let mut opening = format!("{head}retry: {STREAM_RETRY_MS}\n\n");
    let reset = if cursor > head_seq {
        Some("ahead")
    } else if slim && head_seq - cursor > RESUME_MAX_GAP {
        Some("gap")
    } else {
        None
    };
    if let Some(reason) = reset {
        let frame = sambl_wire::StreamReset {
            reason: reason.into(),
            cursor: head_seq,
            head: head_seq,
        };
        tracing::info!(
            asked = cursor,
            head = head_seq,
            reason,
            "stream reset to the journal head"
        );
        opening.push_str(&format!(
            "event: reset\ndata: {}\n\n",
            serde_json::to_string(&frame).unwrap_or_default()
        ));
        cursor = head_seq;
    }
    if slim {
        let hello = sambl_wire::StreamHello {
            cursor,
            head: head_seq,
            heartbeat_secs: heartbeat.as_secs() as u32,
            app_api_version: sambl_wire::APP_API_VERSION,
        };
        opening.push_str(&format!(
            "event: hello\ndata: {}\n\n",
            serde_json::to_string(&hello).unwrap_or_default()
        ));
    }
    if let Some(device) = device_id.as_deref() {
        tracing::info!(
            device,
            asked,
            cursor,
            head = head_seq,
            slim,
            resumed,
            "remote stream opened"
        );
    }
    if stream.write_all(opening.as_bytes()).is_err() {
        stream_end("write failed", 0);
        return;
    }
    let mut last_events: Option<std::time::Instant> = None;
    let mut last_write = std::time::Instant::now();
    // The activity map version last sent (`activity`): sent on open.
    let mut activity_sent: Option<u64> = None;
    loop {
        let mut frames: Vec<String> = Vec::new();
        let mut events_due = false;
        if last_events.is_none_or(|at| at.elapsed() >= EVENT_POLL) {
            if peer_closed(stream) {
                stream_end("client closed", sent_events);
                return;
            }
            // A revoked device's stream ends at once, lock or not.
            if device
                .as_ref()
                .is_some_and(|(id, devices)| !devices.is_active(id))
            {
                stream_end("device revoked", sent_events);
                return;
            }
            // Never wait for the lock: while a long command holds it, pane
            // output below still streams, and events still come off the
            // stream's own journal reader (an in-memory journal's follow
            // once the lock is free).
            let held = match daemon.try_lock() {
                Ok(d) => Some(d),
                Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            if held.is_none() && journal.is_some() {
                events_due = true;
                last_events = Some(std::time::Instant::now());
            }
            if let Some(mut d) = held {
                let watch = background::LockWatch::hold(&d.liveness, "an event stream".into());
                last_events = Some(std::time::Instant::now());
                // Streams share one exit poll per `STREAM_POLL`.
                if d.last_poll.is_none_or(|at| at.elapsed() >= STREAM_POLL) {
                    let _ = d.poll_exits();
                }
                // A session may start after the stream opened.
                for (feed, ring) in panes.iter().zip(rings.iter_mut()) {
                    if ring.is_none() {
                        *ring = d.scrollback(&feed.agent_id);
                    }
                }
                events_due = true;
                // What each agent is doing, when it changed.
                let (version, activity) = d.activity_frame();
                if send_activity && activity_sent != Some(version) {
                    activity_sent = Some(version);
                    frames.push(format!(
                        "event: activity
data: {activity}

"
                    ));
                }
                // Launches the exit poll made are awaited without the lock.
                let checks = d.take_ready_checks();
                drop(watch);
                drop(d);
                settle(&daemon, checks);
            }
        }
        // Only on an event tick, after the revoked-device check.
        while events_due {
            let events = match &journal {
                Some(journal) => journal
                    .read_after(cursor, REPLAY_BATCH)
                    .map_err(crate::DaemonError::from),
                None => lock(&daemon, |d| d.read_after(cursor, REPLAY_BATCH)),
            }
            .unwrap_or_default();
            events_due = events.len() as u64 == REPLAY_BATCH;
            for se in events {
                // `read_after` is exclusive: the cursor is the last seq sent, not the next one.
                cursor = cursor.max(se.seq);
                sent_events += 1;
                let data = if slim {
                    serde_json::to_string(&stream_hint(&se))
                } else {
                    serde_json::to_string(&se)
                };
                frames.push(format!(
                    "id: {}\ndata: {}\n\n",
                    se.seq,
                    data.unwrap_or_default()
                ));
            }
            // A long replay goes out batch by batch, not held in memory.
            if events_due {
                if stream.write_all(frames.concat().as_bytes()).is_err() {
                    stream_end("write failed", sent_events);
                    return;
                }
                frames.clear();
                last_write = std::time::Instant::now();
            }
        }
        let mut holding = false;
        for (feed, ring) in panes.iter_mut().zip(&rings) {
            let Some(ring) = ring else { continue };
            let delta = match ring.lock() {
                Ok(ring) => {
                    let wait = ring.still_arriving(OUTPUT_QUIET)
                        && feed
                            .held_since
                            .is_none_or(|since| since.elapsed() < OUTPUT_HOLD_MAX);
                    if wait {
                        holding = true;
                        feed.held_since.get_or_insert_with(std::time::Instant::now);
                        None
                    } else {
                        feed.held_since = None;
                        ring.stream_delta(feed.cursor)
                    }
                }
                Err(_) => None,
            };
            if let Some(delta) = delta {
                feed.cursor = delta.cursor;
                let mut frame = serde_json::to_value(&delta).unwrap_or_default();
                frame["key"] = serde_json::Value::String(feed.key.clone());
                frame["agent_id"] = serde_json::Value::String(feed.agent_id.clone());
                frames.push(format!("event: output\ndata: {frame}\n\n"));
            }
        }
        if frames.is_empty() && last_write.elapsed() >= heartbeat {
            frames.push(if slim {
                let ping = sambl_wire::StreamPing { head: cursor };
                format!(
                    "event: ping\ndata: {}\n\n",
                    serde_json::to_string(&ping).unwrap_or_default()
                )
            } else {
                ": keepalive\n\n".to_owned()
            });
        }
        if !frames.is_empty() {
            if stream.write_all(frames.concat().as_bytes()).is_err() || stream.flush().is_err() {
                stream_end("write failed", sent_events);
                return;
            }
            last_write = std::time::Instant::now();
        }
        std::thread::sleep(if panes.is_empty() {
            EVENT_POLL
        } else if holding {
            OUTPUT_QUIET
        } else {
            OUTPUT_POLL
        });
    }
}

/// Bodies below this are sent as they are: gzip saves little on them.
const GZIP_MIN: usize = 1024;

/// Whether an `Accept-Encoding` value takes gzip (`gzip` or `*`, not `q=0`).
fn accepts_gzip(value: &str) -> bool {
    value.split(',').any(|coding| {
        let mut parts = coding.split(';');
        let name = parts.next().unwrap_or("").trim();
        let refused = parts.any(|p| {
            p.trim()
                .strip_prefix("q=")
                .is_some_and(|q| q.trim().parse::<f32>().is_ok_and(|q| q <= 0.0))
        });
        (name.eq_ignore_ascii_case("gzip") || name == "*") && !refused
    })
}

/// Text that gzip shrinks: JSON, scripts, styles, html, svg.
fn compressible(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or("").trim();
    kind.starts_with("text/")
        || kind.ends_with("json")
        || kind == "image/svg+xml"
        || kind == "application/wasm"
}

/// `body` gzipped, when that makes it smaller. Large bodies (a snapshot)
/// get the fastest level: most of the gain at a fraction of the time.
fn gzip(body: &[u8]) -> Option<Vec<u8>> {
    use flate2::{write::GzEncoder, Compression};
    if body.len() < GZIP_MIN {
        return None;
    }
    let level = if body.len() > 1 << 20 {
        Compression::fast()
    } else {
        Compression::default()
    };
    let mut encoder = GzEncoder::new(Vec::with_capacity(body.len() / 4), level);
    encoder.write_all(body).ok()?;
    let packed = encoder.finish().ok()?;
    (packed.len() < body.len()).then_some(packed)
}

/// An `/app/` read's `ETag`: a hash of its body without the leading
/// `"cursor"`, which moves with every journal event even when the read is
/// unchanged. A static file's: a hash of the file.
fn app_etag(body: &[u8]) -> String {
    let rest = body.strip_prefix(br#"{"cursor":"#).map_or(body, |rest| {
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        &rest[digits..]
    });
    // FNV-1a, 64 bits: a change detector, not a secret.
    let hash = rest.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("\"{hash:016x}\"")
}

/// An `/app/` read as JSON with its `ETag`; `304 Not Modified` when the
/// client's `If-None-Match` names it.
fn respond_tagged(
    stream: &mut TcpStream,
    body: &[u8],
    if_none_match: Option<&str>,
    origin: Option<&str>,
    keep_alive: bool,
) -> bool {
    let tag = app_etag(body);
    let headers = format!("ETag: {tag}\r\nCache-Control: no-cache\r\n");
    let unchanged = if_none_match.is_some_and(|value| {
        value
            .split(',')
            .any(|t| t.trim().trim_start_matches("W/") == tag)
    });
    let (code, body) = if unchanged {
        (304, &b""[..])
    } else {
        (200, body)
    };
    respond_full(
        stream,
        code,
        "application/json",
        body,
        origin,
        keep_alive,
        &headers,
    )
}

/// The grant of a remote request's device token, read off the device
/// directory without the daemon lock (`None` off the remote listener). A
/// refusal is logged with why: the phone's failures left no trace before
/// (docs/mobile/phone-diagnosis.md, cause 15).
fn remote_grant(
    remote: Option<&RemoteEndpoint>,
    token: Option<&str>,
    method: &str,
    path: &str,
) -> Option<Grant> {
    let remote = remote?;
    let Some(token) = token.filter(|token| !token.is_empty()) else {
        tracing::info!(
            method,
            path,
            "remote request without a device token refused"
        );
        return None;
    };
    let grant = remote
        .devices
        .authenticate(token, crate::clock::wall_millis());
    if grant.is_none() {
        tracing::warn!(
            method,
            path,
            "remote request with an unknown or revoked device token refused"
        );
    }
    grant
}

/// `origin` is an already-vetted request origin; CORS headers echo it.
fn respond(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    body: &str,
    origin: Option<&str>,
    keep_alive: bool,
) -> bool {
    respond_full(
        stream,
        code,
        content_type,
        body.as_bytes(),
        origin,
        keep_alive,
        "",
    )
}

/// [`respond`] with a byte body and `extra` header lines (each ending in CRLF).
fn respond_full(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    body: &[u8],
    origin: Option<&str>,
    keep_alive: bool,
    extra: &str,
) -> bool {
    let gzipped = (GZIP_OK.get() && code == 200 && compressible(content_type))
        .then(|| gzip(body))
        .flatten();
    let (body, encoding) = match &gzipped {
        Some(packed) => (
            packed.as_slice(),
            "Content-Encoding: gzip\r\nVary: Accept-Encoding\r\n",
        ),
        None => (body, ""),
    };
    let head = response_head(
        code,
        content_type,
        body.len(),
        origin,
        keep_alive,
        encoding,
        extra,
    );
    let written = if body.len() <= STREAM_BUF {
        // One write: a separate head and body can stall on Nagle plus
        // delayed ACK once the connection is reused.
        let mut response = head.into_bytes();
        response.extend_from_slice(body);
        stream.write_all(&response)
    } else {
        // A big body is not copied behind its head: two writes, without
        // Nagle.
        let _ = stream.set_nodelay(true);
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(body))
    };
    keep_alive && written.and_then(|()| stream.flush()).is_ok()
}

/// What a streamed answer buffers before it writes ([`respond_json`]).
const STREAM_BUF: usize = 64 << 10;

/// A JSON answer of `value`, streamed: a first serialization pass only
/// counts its bytes (for `Content-Length`), the second goes through a
/// [`STREAM_BUF`] buffer straight into the socket. No copy of the JSON is
/// ever held whole: a full snapshot is over 100 MB, and its `to_string`
/// plus `format!` plus response copies once needed 337 MiB, in blocks of
/// up to 2 x its size (`docs/investigations/daemon-big-allocations.md`).
/// Head and body share the buffer, so a small answer is still one write.
fn respond_json(
    stream: &mut TcpStream,
    code: u16,
    value: &impl serde::Serialize,
    origin: Option<&str>,
    keep_alive: bool,
    extra: &str,
) -> bool {
    let mut counted = Counted(0);
    if let Err(error) = serde_json::to_writer(&mut counted, value) {
        tracing::warn!(%error, "answer not serialized");
        let body = serde_json::json!({ "error": format!("answer not serialized: {error}") });
        return respond_full(
            stream,
            500,
            "application/json",
            body.to_string().as_bytes(),
            origin,
            keep_alive,
            extra,
        );
    }
    if GZIP_OK.get() && code == 200 && counted.0 >= GZIP_MIN {
        // A remote client that takes gzip: the JSON is held whole to pack
        // it, which a phone's slim reads afford.
        let body = serde_json::to_vec(value).unwrap_or_default();
        return respond_full(
            stream,
            code,
            "application/json",
            &body,
            origin,
            keep_alive,
            extra,
        );
    }
    let head = response_head(
        code,
        "application/json",
        counted.0,
        origin,
        keep_alive,
        "",
        extra,
    );
    if head.len() + counted.0 > STREAM_BUF {
        // Several writes: the last, short one must not wait on Nagle.
        let _ = stream.set_nodelay(true);
    }
    let mut out = std::io::BufWriter::with_capacity(STREAM_BUF, &mut *stream);
    let written = out
        .write_all(head.as_bytes())
        .and_then(|()| serde_json::to_writer(&mut out, value).map_err(std::io::Error::from))
        .and_then(|()| out.flush());
    keep_alive && written.is_ok()
}

/// A writer that only counts what it is given.
struct Counted(usize);

impl Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The status line and headers of an answer with a `len`-byte body, its
/// `encoding` and `extra` header lines (each ending in CRLF), through the
/// blank line.
fn response_head(
    code: u16,
    content_type: &str,
    len: usize,
    origin: Option<&str>,
    keep_alive: bool,
    encoding: &str,
    extra: &str,
) -> String {
    let reason = match code {
        200 => "OK",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let cors_hdr = origin.map_or_else(String::new, |o| {
        format!(
            "Access-Control-Allow-Origin: {o}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, {p}, {f}, If-None-Match, Last-Event-ID\r\nAccess-Control-Expose-Headers: {p}, ETag\r\nVary: Origin\r\n",
            p = sambl_wire::PROTOCOL_HEADER,
            f = crate::attachments::NAME_HEADER,
        )
    });
    let connection = if keep_alive {
        format!(
            "Connection: keep-alive\r\nKeep-Alive: timeout={}\r\n",
            IDLE_TIMEOUT.as_secs()
        )
    } else {
        "Connection: close\r\n".to_owned()
    };
    format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\n{}: {}\r\n{cors_hdr}{encoding}{extra}{connection}\r\n",
        sambl_wire::PROTOCOL_HEADER,
        sambl_wire::PROTOCOL_VERSION,
    )
}

#[cfg(test)]
#[path = "live_copy_tests.rs"]
mod live_copy_tests;

#[cfg(test)]
#[path = "app_api_tests.rs"]
mod app_api_tests;

#[cfg(test)]
#[path = "alloc_probe_tests.rs"]
mod alloc_probe_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_callback_url_tracks_bound_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let expected = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        for _ in 0..100 {
            if shared.lock().unwrap().daemon_url == expected {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("daemon_url never tracked listener {expected}");
    }

    /// A busy daemon lock is no hang: `/health` answers from the
    /// heartbeats (`busy`) instead of waiting its turn past the
    /// supervisor's probe timeout; a stuck holder is named by the lock
    /// watch instead (`background` tests).
    #[test]
    fn health_answers_busy_without_waiting_for_the_lock() {
        use std::time::{Duration, Instant};
        let daemon = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let hold = |hold_for: Duration| {
            let (held, wait) = std::sync::mpsc::channel();
            let daemon = Arc::clone(&daemon);
            let holder = std::thread::spawn(move || {
                let _guard = daemon.lock().unwrap();
                held.send(()).unwrap();
                std::thread::sleep(hold_for);
            });
            wait.recv().unwrap();
            holder
        };

        let beating = Arc::new(background::Liveness::default());
        background::spawn(Arc::clone(&beating.pump), Duration::from_millis(50), || {});
        let holder = hold(Duration::from_secs(8));
        let asked = Instant::now();
        let health: serde_json::Value =
            serde_json::from_str(&health_answer(&daemon, Some(&beating))).unwrap();
        assert!(
            asked.elapsed() < Duration::from_secs(6),
            "{:?}",
            asked.elapsed()
        );
        assert_eq!(health["busy"], true, "{health}");
        assert_eq!(health["pid"], serde_json::json!(std::process::id()));
        holder.join().unwrap();

        // Nor does it wait in the lock's queue when the wake pump waits
        // there too (2026-11-01: no answer for three minutes behind 190
        // queued requests, and the supervisor killed a working daemon).
        let silent = background::Liveness::default();
        let holder = hold(Duration::from_secs(8));
        let asked = Instant::now();
        let health: serde_json::Value =
            serde_json::from_str(&health_answer(&daemon, Some(&silent))).unwrap();
        assert!(
            asked.elapsed() < Duration::from_secs(6),
            "{:?}",
            asked.elapsed()
        );
        assert_eq!(health["busy"], true, "{health}");
        assert_eq!(health["stalled"], serde_json::json!([]), "{health}");
        holder.join().unwrap();

        // A free lock is answered under it.
        let health: serde_json::Value =
            serde_json::from_str(&health_answer(&daemon, Some(&silent))).unwrap();
        assert!(health.get("busy").is_none(), "{health}");
    }

    /// `/health` lists the wake pump and the maintenance thread with their
    /// heartbeats; while they beat it names none stalled, and the probe
    /// sees a healthy sambld.
    #[test]
    fn health_reports_background_thread_heartbeats() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        let mut pump_beat = None;
        for _ in 0..100 {
            stream
                .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .unwrap();
            let (_, body) = read_response(&mut reader);
            let health: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(health["stalled"], serde_json::json!([]), "{health}");
            let threads = health["threads"].as_array().unwrap().clone();
            let names: Vec<&str> = threads.iter().filter_map(|t| t["name"].as_str()).collect();
            assert_eq!(names, ["wake-pump", "maintenance"]);
            assert!(threads
                .iter()
                .all(|t| t["started"] == true && t["panics"] == 0));
            let beat = threads[0]["beat_at"].as_u64().unwrap();
            // The pump beats every half second: a later beat shows it runs.
            match pump_beat {
                Some(first) if beat > first => {
                    assert_eq!(
                        sambl_natives::health::probe(addr, std::time::Duration::from_secs(5)),
                        sambl_natives::health::Probe::Sambld {
                            pid: std::process::id()
                        }
                    );
                    return;
                }
                None => pump_beat = Some(beat),
                _ => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("the wake pump never beat again");
    }

    fn serve_test_daemon() -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::in_memory().unwrap();
        std::thread::spawn(move || serve_on(listener, daemon));
        addr
    }

    /// Read one response framed by `Content-Length`; returns (head, body).
    fn read_response(reader: &mut impl BufRead) -> (String, String) {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "connection closed mid-response"
            );
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let len = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .expect("content-length");
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body).unwrap();
        (head, String::from_utf8(body).unwrap())
    }

    fn connect(addr: std::net::SocketAddr) -> (TcpStream, BufReader<TcpStream>) {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        (stream, reader)
    }

    #[test]
    fn sequential_requests_reuse_one_connection() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        let snapshot = format!(
            "GET /snapshot HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://localhost:5199\r\n\r\n"
        );
        stream.write_all(snapshot.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Connection: keep-alive"), "{head}");
        assert!(
            head.contains("Access-Control-Allow-Origin: http://localhost:5199"),
            "{head}"
        );
        assert!(body.contains("\"cursor\""), "{body}");

        // Same socket, second request: a POST with a body.
        let rpc = r#"{"jsonrpc":"2.0","id":7,"method":"cmd","params":{"kind":"snapshot"}}"#;
        let cmd = format!(
            "POST /cmd HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{rpc}",
            rpc.len()
        );
        stream.write_all(cmd.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Connection: keep-alive"), "{head}");
        let response: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(response["id"], 7, "{body}");
    }

    /// Post one `settings-set` command on its own connection.
    fn post_settings(addr: std::net::SocketAddr, cli: &str) {
        let (mut stream, mut reader) = connect(addr);
        let rpc = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"cmd","params":{{"kind":"settings-set","settings":{{"default_cli":"{cli}"}}}}}}"#
        );
        let cmd = format!(
            "POST /cmd HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{rpc}",
            rpc.len()
        );
        stream.write_all(cmd.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 200"), "{head} {body}");
        assert!(body.contains("\"seqs\""), "{body}");
    }

    /// Next `data:` frame's seq from an open SSE stream.
    fn next_seq(reader: &mut BufReader<TcpStream>) -> u64 {
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0, "stream closed");
            if let Some(json) = line.strip_prefix("data: ") {
                let frame: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
                return frame["seq"].as_u64().unwrap();
            }
        }
    }

    /// A window that asks for them gets what each agent is doing as an
    /// `event: activity` frame on open; other clients never see one.
    #[test]
    fn stream_sends_agent_activity_only_when_asked() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        let req = format!("GET /stream?cursor=0&activity=1 HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let frame = loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0, "stream closed");
            if line.trim() == "event: activity" {
                let mut data = String::new();
                reader.read_line(&mut data).unwrap();
                break data;
            }
        };
        let frame: serde_json::Value =
            serde_json::from_str(frame.trim().strip_prefix("data: ").unwrap()).unwrap();
        assert!(frame["panes"].is_object(), "{frame}");

        // Without `activity=1`: events only.
        let (mut plain, mut plain_reader) = connect(addr);
        let req = format!("GET /stream?cursor=0 HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        plain.write_all(req.as_bytes()).unwrap();
        post_settings(addr, "omp");
        next_seq(&mut plain_reader);
        plain
            .set_read_timeout(Some(std::time::Duration::from_millis(800)))
            .unwrap();
        let mut rest = String::new();
        let _ = plain_reader.read_line(&mut rest);
        while plain_reader.read_line(&mut rest).is_ok_and(|n| n > 0) {}
        assert!(!rest.contains("event: activity"), "{rest}");
    }

    #[test]
    fn stream_delivers_every_event_across_polls() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        let req = format!("GET /stream?cursor=0 HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        // Each event lands in a later poll than the one before it, which used to skip it.
        let mut seen = Vec::new();
        for cli in ["claude", "omp", "claude"] {
            post_settings(addr, cli);
            seen.push(next_seq(&mut reader));
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        assert_eq!(
            seen,
            [seen[0], seen[0] + 1, seen[0] + 2],
            "stream skipped events: {seen:?}"
        );
    }

    #[test]
    fn a_snapshot_reads_the_journal_outside_the_lock_with_a_cursor_that_matches() {
        let dir = sambl_natives::scratch::TempGuard::new("snapshot-reader");
        let path = dir.join("j.db");
        let latest = {
            let mut journal = sambl_journal::Journal::open(&path).unwrap();
            let events: Vec<sambl_wire::Event> = (0..5)
                .map(|n| sambl_wire::Event::AttentionUpserted {
                    item: sambl_wire::AttentionItem {
                        id: format!("item-{n}"),
                        label: format!("label {n}"),
                        ..Default::default()
                    },
                })
                .collect();
            journal.append_all(&events).unwrap();
            journal.latest_seq().unwrap()
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Daemon::open(&path).unwrap()));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        let get = move || {
            let (mut stream, mut reader) = connect(addr);
            let req =
                format!("GET /snapshot HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
            stream.write_all(req.as_bytes()).unwrap();
            let (head, body) = read_response(&mut reader);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };
        let snapshot = get();
        assert_eq!(snapshot["cursor"], latest, "{snapshot}");
        assert_eq!(snapshot["attention"].as_array().map(Vec::len), Some(5));
        // While a command holds the lock, the journal part still reads: the
        // request waits only for the short look at the daemon's own state.
        let held = shared.lock().unwrap();
        let (done, waiting) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(get());
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            waiting.try_recv().is_err(),
            "the daemon's own state is read under the lock"
        );
        drop(held);
        let snapshot = waiting
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(snapshot["cursor"], latest);
    }

    /// `GET /snapshot?full=1` and `/cmd` Snapshot stream the messages and
    /// checks row by row (`StreamedFull`): the JSON is the whole snapshot's.
    #[test]
    fn a_streamed_full_snapshot_is_the_whole_one() {
        let dir = sambl_natives::scratch::TempGuard::new("streamed-full");
        let path = dir.join("j.db");
        {
            let mut journal = sambl_journal::Journal::open(&path).unwrap();
            let mut events = Vec::new();
            for n in 0..30 {
                events.push(sambl_wire::Event::MessageCreated {
                    message: serde_json::from_value(serde_json::json!({
                        "id": format!("message-{n}"), "run_id": format!("run-{}", n % 3),
                        "from": "worker", "to": "orchestrator", "message_type": "message",
                        "subject": format!("subject {n}"), "body": "body", "stage_id": null,
                        "attempt_id": null, "created_at": "1",
                    }))
                    .unwrap(),
                });
            }
            for n in 0..12 {
                events.push(sambl_wire::Event::CheckStarted {
                    check: serde_json::from_value(serde_json::json!({
                        "id": format!("check-{n}"), "run_id": "run-1", "purpose": "attempt",
                        "commands": [{ "command": "cargo test", "dir": "C:/ws" }], "timeout_secs": 60,
                        "log_path": format!("C:/logs/check-{n}.log"), "started_at": "1",
                        "started_by": "agent-w",
                        "status": if n % 4 == 0 { "running" } else { "pass" },
                        "last_lines": "ok",
                    }))
                    .unwrap(),
                });
            }
            journal.append_all(&events).unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Daemon::open(&path).unwrap()));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        let exchange = |req: String| {
            let (mut stream, mut reader) = connect(addr);
            stream.write_all(req.as_bytes()).unwrap();
            let (head, body) = read_response(&mut reader);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };
        // The machine's memory may differ between two reads.
        let without_memory = |mut snapshot: serde_json::Value| {
            snapshot.as_object_mut().unwrap().remove("memory");
            snapshot
        };
        let streamed = without_memory(exchange(format!(
            "GET /snapshot?full=1 HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )));
        let body = r#"{"jsonrpc":"2.0","id":4,"method":"cmd","params":{"kind":"snapshot"}}"#;
        let mut envelope = exchange(format!(
            "POST /cmd HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        assert_eq!(envelope["id"], 4, "{envelope}");
        let over_cmd = without_memory(envelope["result"].take());
        let whole = without_memory(
            serde_json::to_value(shared.lock().unwrap().snapshot().unwrap()).unwrap(),
        );
        assert_eq!(streamed["messages"].as_array().map(Vec::len), Some(30));
        assert_eq!(streamed["checks"].as_array().map(Vec::len), Some(12));
        assert_eq!(streamed, whole);
        assert_eq!(over_cmd, whole);
    }

    /// `/cmd` without an agent header is the user's request: its chat
    /// message is contact with the plan. One that names an agent is not,
    /// even when it says it is from the user.
    #[test]
    fn only_a_cmd_without_an_agent_header_is_user_contact() {
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .journal
            .append(&sambl_wire::Event::RunCreated {
                run: serde_json::from_value(serde_json::json!({
                    "id": "run-1", "title": "plan", "status": "running",
                    "pipeline": {"stages": []}, "contact_recorded": true,
                }))
                .unwrap(),
            })
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(daemon));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        let send = |agent_header: &str| {
            let body = r#"{"jsonrpc":"2.0","id":1,"method":"cmd","params":{"kind":"message-send","run_id":"run-1","from":"user","to":"orchestrator","message_type":"message","subject":"","body":"hi"}}"#;
            let (head, body) = request(
                addr,
                &format!("POST /cmd HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n{agent_header}"),
                body,
            );
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(!body.contains("\"error\""), "{body}");
        };
        let contacts = || {
            let daemon = shared.lock().unwrap();
            (
                daemon.journal.count_events("run-user-contact").unwrap(),
                daemon
                    .journal
                    .run(&sambl_wire::RunId("run-1".into()))
                    .unwrap()
                    .unwrap()
                    .last_user_contact
                    .map(|contact| contact.kind),
            )
        };
        send(&format!("{}: agent-9\r\n", sambl_wire::AGENT_HEADER));
        assert_eq!(contacts(), (0, None));
        send("");
        assert_eq!(contacts(), (1, Some(sambl_wire::UserContactKind::Chat)));
    }

    #[test]
    fn a_stream_from_cursor_zero_replays_a_long_journal_at_once() {
        let dir = sambl_natives::scratch::TempGuard::new("stream-replay");
        let path = dir.join("j.db");
        let total = {
            let mut journal = sambl_journal::Journal::open(&path).unwrap();
            let events: Vec<sambl_wire::Event> = (0..2 * REPLAY_BATCH + 500)
                .map(|n| sambl_wire::Event::AttentionUpserted {
                    item: sambl_wire::AttentionItem {
                        id: format!("item-{}", n % 7),
                        label: format!("label {n}"),
                        ..Default::default()
                    },
                })
                .collect();
            journal.append_all(&events).unwrap();
            journal.latest_seq().unwrap()
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::open(&path).unwrap();
        std::thread::spawn(move || serve_on(listener, daemon));
        let (mut stream, mut reader) = connect(addr);
        let req = format!("GET /stream?cursor=0 HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        let started = std::time::Instant::now();
        stream.write_all(req.as_bytes()).unwrap();
        let mut last = 0;
        while last < total {
            let seq = next_seq(&mut reader);
            assert_eq!(seq, last + 1, "events in order, none skipped");
            last = seq;
        }
        // 100 events per 250 ms tick took 6 s for these; batches of
        // REPLAY_BATCH read outside the lock take well under that.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "replay took {:?}",
            started.elapsed()
        );
        drop(stream);
    }

    /// Post one RPC on its own connection; returns the response body.
    fn post_rpc(addr: std::net::SocketAddr, rpc: &str) -> serde_json::Value {
        let (mut stream, mut reader) = connect(addr);
        let cmd = format!(
            "POST /cmd HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{rpc}",
            rpc.len()
        );
        stream.write_all(cmd.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 200"), "{head} {body}");
        serde_json::from_str(&body).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_launch_that_dies_in_its_grace_is_refused_after_the_lock_is_released() {
        let addr = serve_test_daemon();
        let spawn = r#"{"jsonrpc":"2.0","id":3,"method":"cmd","params":{"kind":"agent-spawn","run_id":"run-1","pane_id":"pane-1","profile":{"name":"probe","binary":"cmd","args":["/c","echo gone& exit 7"],"profile":""}}}"#;
        let started = std::time::Instant::now();
        let response = post_rpc(addr, spawn);
        let error = response["error"]["message"].as_str().unwrap_or_default();
        assert!(error.contains("exited 7"), "{response}");
        assert!(response["result"].is_null(), "{response}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // What the inline wait leaves: no agent, and no pane it created.
        let snapshot = post_rpc(
            addr,
            r#"{"jsonrpc":"2.0","id":4,"method":"cmd","params":{"kind":"snapshot"}}"#,
        );
        assert_eq!(snapshot["result"]["agents"], serde_json::json!([]));
        assert_eq!(snapshot["result"]["panes"], serde_json::json!([]));
    }

    #[test]
    fn the_brief_frame_runs_inline_script_without_network() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        let req = format!("GET {BRIEF_FRAME_PATH} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(
            head.contains(
                "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline';"
            ),
            "{head}"
        );
        assert!(!head.contains("Access-Control-Allow-Origin"), "{head}");
        assert!(body.contains("sambl-brief-frame-ready"));
    }

    #[test]
    fn session_tail_of_an_unknown_agent_is_an_rpc_error() {
        let addr = serve_test_daemon();
        let tail = r#"{"jsonrpc":"2.0","id":9,"method":"cmd","params":{"kind":"session-tail","agent_id":"agent-404","max_bytes":1024}}"#;
        let response = post_rpc(addr, tail);
        assert_eq!(response["id"], 9);
        let error = response["error"]["message"].as_str().unwrap_or_default();
        assert!(error.contains("no scrollback for agent-404"), "{response}");
    }

    #[test]
    fn connection_close_and_rejections_end_the_connection() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        let req = format!("GET /snapshot HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let (head, _) = read_response(&mut reader);
        assert!(head.contains("Connection: close"), "{head}");
        let mut rest = Vec::new();
        assert_eq!(reader.read_to_end(&mut rest).unwrap_or(0), 0);

        // Origin checks still apply, and a rejected request closes.
        let (mut stream, mut reader) = connect(addr);
        let req = format!(
            "GET /snapshot HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        assert!(head.contains("Connection: close"), "{head}");
        assert!(body.contains("origin not allowed"), "{body}");
        let mut rest = Vec::new();
        assert_eq!(reader.read_to_end(&mut rest).unwrap_or(0), 0);
    }

    /// A process started while a connection is open must not hold it: the
    /// server's socket used to be a `try_clone`, inheritable on Windows, so
    /// a child spawned meanwhile (by any thread: git, a pane, another test)
    /// kept the connection open past the response and reset it when it
    /// exited (os error 10054 in memory_tests under the full suite).
    #[test]
    fn a_child_started_while_a_connection_is_open_neither_holds_nor_resets_it() {
        let addr = serve_test_daemon();
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        // Kept alive: the server now waits for the next request.
        let req = format!(
            "GET /snapshot HTTP/1.1
Host: {addr}

"
        );
        (&stream).write_all(req.as_bytes()).unwrap();
        let (head, _) = read_response(&mut reader);
        assert!(head.contains("Connection: keep-alive"), "{head}");

        // `Command` lets the child inherit every inheritable handle.
        #[cfg(windows)]
        let child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn();
        #[cfg(not(windows))]
        let child = std::process::Command::new("sleep").arg("30").spawn();
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let _child = Kill(child.unwrap());

        let req = format!(
            "GET /snapshot HTTP/1.1
Host: {addr}
Connection: close

"
        );
        (&stream).write_all(req.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.contains("Connection: close"), "{head}");
        assert!(body.contains("\"cursor\""), "{body}");
        // The server's close reaches the client while the child still runs.
        let mut rest = Vec::new();
        let end = reader.read_to_end(&mut rest);
        assert!(
            matches!(end, Ok(0)),
            "the connection must end cleanly, not wait for the child: {end:?}"
        );
    }

    #[test]
    fn a_connection_without_a_thread_gets_a_503_and_a_clean_close() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let req = format!(
            "GET /snapshot HTTP/1.1
Host: {addr}
Connection: close

"
        );
        client.write_all(req.as_bytes()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        let daemon = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let no_threads: Spawner = |_| Err(std::io::Error::other("no threads left"));
        serve_connection(
            accepted,
            daemon,
            Via::Local(Arc::new(None), None),
            no_threads,
        );
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let response = String::from_utf8_lossy(&response);
        assert!(
            response.starts_with("HTTP/1.1 503 Service Unavailable"),
            "{response}"
        );
        assert!(response.contains("Connection: close"), "{response}");
    }

    #[test]
    fn a_snapshot_resend_shares_its_answer_and_a_new_request_reads_afresh() {
        let addr = serve_test_daemon();
        let snapshot = r#"{"jsonrpc":"2.0","id":7,"method":"cmd","params":{"kind":"snapshot"},"request_id":"r-snap-1"}"#;
        let first = post_rpc(addr, snapshot);
        let answered = std::time::Instant::now();
        assert_eq!(first["id"], 7);
        assert!(first["result"]["runs"].is_array(), "{first}");
        // A change journals an event: the cursor moves.
        post_settings(addr, "claude");
        // The same request id is a resend: answered from the first build
        // while it is kept (`snapshot_flight::KEEP`), never built again.
        let again = post_rpc(addr, snapshot);
        assert_eq!(again["id"], 7);
        if answered.elapsed() < crate::snapshot_flight::KEEP {
            assert_eq!(
                again["result"]["cursor"], first["result"]["cursor"],
                "{first} then {again}"
            );
        }
        // A new request reads afresh.
        let fresh = post_rpc(
            addr,
            r#"{"jsonrpc":"2.0","id":8,"method":"cmd","params":{"kind":"snapshot"},"request_id":"r-snap-2"}"#,
        );
        assert_eq!(fresh["id"], 8);
        assert!(
            fresh["result"]["cursor"].as_u64() > first["result"]["cursor"].as_u64(),
            "{first} then {fresh}"
        );
        assert!(read_only(&sambl_wire::Command::Snapshot));
        assert!(!read_only(&sambl_wire::Command::PanesWakePrevious));
    }

    #[test]
    fn keystrokes_do_not_wait_for_an_exit_poll_but_other_commands_do() {
        let daemon = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let request = |params| sambl_wire::RpcRequest {
            jsonrpc: "2.0".into(),
            id: 1,
            method: "cmd".into(),
            params,
            trace_id: None,
            request_id: None,
        };
        let send = |raw| sambl_wire::Command::SessionSend {
            agent_id: sambl_wire::AgentId("agent-none".into()),
            text: "x".into(),
            trace_id: "t".into(),
            raw,
        };
        rpc(&daemon, request(send(true)), None, true);
        assert!(
            lock(&daemon, |d| d.last_poll.is_none()),
            "a keystroke polled"
        );
        rpc(&daemon, request(send(false)), None, true);
        assert!(
            lock(&daemon, |d| d.last_poll.is_some()),
            "a typed line did not poll"
        );
    }

    #[test]
    fn only_the_apps_own_origins_are_allowed() {
        for origin in APP_ORIGINS {
            assert!(origin_allowed(origin), "{origin}");
        }
        for origin in [
            "http://localhost:4200",
            "http://127.0.0.1:5173",
            "http://localhost",
            "http://localhost:5199.evil.example",
            "https://localhost:5199",
        ] {
            assert!(!origin_allowed(origin), "{origin}");
        }
    }

    #[test]
    fn the_ui_bundle_serves_no_path_windows_reads_as_another() {
        for part in [
            "index.html",
            "assets",
            "app-3f2a.js",
            "manifest.webmanifest",
            ".well-known",
            "console.js",
        ] {
            assert!(static_part_ok(part), "{part}");
        }
        for part in [
            "",
            ".",
            "..",
            "...",
            "index.html.",
            "index.html ",
            "a\\b",
            "c:",
            "x::$DATA",
            "nul",
            "NUL.txt",
            "con",
            "aux.js",
            "com1",
            "LPT9.css",
            "prn",
        ] {
            assert!(!static_part_ok(part), "{part}");
        }
    }

    #[test]
    fn bearer_takes_the_token_of_a_bearer_header_only() {
        assert_eq!(bearer("Bearer abc"), Some("abc"));
        assert_eq!(bearer("bearer  abc "), Some("abc"));
        assert_eq!(bearer("Basic abc"), None);
        assert_eq!(bearer("Bearer "), None);
        assert_eq!(bearer("abc"), None);
    }

    #[test]
    fn query_decodes_parameters_and_pane_feeds() {
        let params = query("/stream?cursor=12&pane=k1.40.agent%2Da.b&pane=bad&full=1");
        assert_eq!(params[0], ("cursor".into(), "12".into()));
        assert_eq!(
            PaneFeed::parse(&params[1].1),
            Some(PaneFeed {
                key: "k1".into(),
                agent_id: "agent-a.b".into(),
                cursor: 40,
                held_since: None,
            })
        );
        assert_eq!(PaneFeed::parse(&params[2].1), None);
        assert_eq!(params[3], ("full".into(), "1".into()));
        assert!(query("/snapshot").is_empty());
        assert_eq!(percent_decode("100%"), "100%");
    }

    fn ring(bytes: &[u8], start: u64) -> crate::Scrollback {
        crate::Scrollback {
            bytes: bytes.iter().copied().collect(),
            start,
            end: start + bytes.len() as u64,
            last_output: 0,
            appended_at: None,
        }
    }

    #[test]
    fn a_ring_is_still_arriving_only_right_after_an_append() {
        let mut r = ring(b"repaint", 0);
        assert!(!r.still_arriving(OUTPUT_QUIET), "never appended");
        r.appended_at = Some(std::time::Instant::now());
        assert!(r.still_arriving(std::time::Duration::from_secs(60)));
        r.appended_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(!r.still_arriving(OUTPUT_QUIET), "quiet for a second");
    }

    #[test]
    fn stream_delta_follows_the_cursor_and_flags_lost_bytes() {
        let r = ring(b"hello world", 100);
        assert_eq!(r.stream_delta(111), None, "nothing new");
        let delta = r.stream_delta(106).unwrap();
        assert_eq!(
            (
                delta.after,
                delta.tail.as_str(),
                delta.cursor,
                delta.truncated
            ),
            (106, "world", 111, false)
        );
        // Rotated past the cursor: the rest of the ring, flagged.
        let delta = r.stream_delta(40).unwrap();
        assert_eq!(
            (delta.tail.as_str(), delta.cursor, delta.truncated),
            ("hello world", 111, true)
        );
        // A cursor from another ring (a daemon restart): replay it all.
        let delta = r.stream_delta(5_000).unwrap();
        assert_eq!(
            (delta.tail.as_str(), delta.cursor, delta.truncated),
            ("hello world", 111, true)
        );
    }

    #[test]
    fn a_rotated_ring_replays_from_a_line_start_not_mid_escape() {
        // The ring rotated inside a colour sequence: its tail must not show as text.
        let r = ring(b"8;2;10;20;30mold\r\n\x1b[1mnew", 100);
        let delta = r.stream_delta(40).unwrap();
        assert_eq!(
            (delta.tail.as_str(), delta.cursor, delta.truncated),
            ("\x1b[1mnew", 125, true)
        );
        // A cursor inside the ring is no cut: everything after it goes.
        assert_eq!(
            r.stream_delta(100).unwrap().tail,
            "8;2;10;20;30mold\r\n\x1b[1mnew"
        );
    }

    #[test]
    fn stream_delta_never_splits_a_character() {
        let bytes = "a€".as_bytes(); // `€` is three bytes
        let r = ring(&bytes[..3], 0);
        let delta = r.stream_delta(0).unwrap();
        assert_eq!((delta.tail.as_str(), delta.cursor), ("a", 1));
        assert_eq!(r.stream_delta(1), None, "wait for the rest of `€`");
        let r = ring(bytes, 0);
        let delta = r.stream_delta(1).unwrap();
        assert_eq!((delta.tail.as_str(), delta.cursor), ("€", 4));
    }

    #[test]
    fn session_tail_never_splits_a_character() {
        let tail = |bytes: &[u8], max: usize, after: Option<u64>| {
            let source = crate::TailSource {
                ring: Arc::new(Mutex::new(ring(bytes, 0))),
                alive: true,
            };
            let v = source.read(max, after).unwrap();
            (
                v["tail"].as_str().unwrap().to_string(),
                v["cursor"].as_u64().unwrap(),
            )
        };
        let bytes = "a€b".as_bytes(); // `€` is three bytes
                                      // `€` still arriving: left for the next read.
        assert_eq!(tail(&bytes[..3], 100, None), ("a".into(), 1));
        assert_eq!(tail(&bytes[..3], 100, Some(1)), ("".into(), 1));
        assert_eq!(tail(bytes, 100, Some(1)), ("€b".into(), 5));
        // A byte budget that cuts into `€`: the cut character is skipped.
        assert_eq!(tail(bytes, 2, None), ("b".into(), 5));
        assert_eq!(tail(bytes, 3, None), ("b".into(), 5));
        assert_eq!(tail(bytes, 4, None), ("€b".into(), 5));
    }

    /// Next `event: output` frame from an open SSE stream.
    fn next_output(reader: &mut BufReader<TcpStream>) -> serde_json::Value {
        let mut output = false;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0, "stream closed");
            if line.trim() == "event: output" {
                output = true;
            } else if let Some(json) = line.strip_prefix("data: ").filter(|_| output) {
                return serde_json::from_str(json.trim()).unwrap();
            }
        }
    }

    #[test]
    fn stream_pushes_subscribed_pane_output() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let scrollback = Arc::new(Mutex::new(ring(b"$ ", 0)));
        shared
            .lock()
            .unwrap()
            .rings
            .insert("agent-s".into(), Arc::clone(&scrollback));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));

        let (mut stream, mut reader) = connect(addr);
        let req =
            format!("GET /stream?cursor=0&pane=p7.1.agent-s HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let frame = next_output(&mut reader);
        assert_eq!(frame["key"], "p7");
        assert_eq!(frame["agent_id"], "agent-s");
        assert_eq!(
            (&frame["after"], &frame["tail"], &frame["cursor"]),
            (&1.into(), &" ".into(), &2.into())
        );

        {
            let mut r = scrollback.lock().unwrap();
            r.bytes.extend(b"ls\r\n");
            r.end += 4;
        }
        let frame = next_output(&mut reader);
        assert_eq!(
            (&frame["after"], &frame["tail"], &frame["truncated"]),
            (&2.into(), &"ls\r\n".into(), &false.into())
        );
    }

    #[test]
    fn stream_pushes_pane_output_while_the_daemon_lock_is_held() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let scrollback = Arc::new(Mutex::new(ring(b"$ ", 0)));
        shared
            .lock()
            .unwrap()
            .rings
            .insert("agent-h".into(), Arc::clone(&scrollback));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));

        let (mut stream, mut reader) = connect(addr);
        let req =
            format!("GET /stream?cursor=0&pane=p1.0.agent-h HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        assert_eq!(next_output(&mut reader)["tail"], "$ ");

        // A long command holds the lock (a dispatch or landing used to):
        // the terminal keeps streaming.
        let held = shared.lock().unwrap();
        for (round, text) in ["one\r\n", "two\r\n"].iter().enumerate() {
            {
                let mut r = scrollback.lock().unwrap();
                r.bytes.extend(text.as_bytes());
                r.end += text.len() as u64;
            }
            let started = std::time::Instant::now();
            let frame = next_output(&mut reader);
            assert_eq!(frame["tail"], *text, "round {round}: {frame}");
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
        }
        drop(held);
    }

    #[test]
    fn a_resent_request_is_applied_once_and_answered_alike() {
        let addr = serve_test_daemon();
        let frame = |id: u64, key: &str| {
            format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"cmd","params":{{"kind":"settings-set","settings":{{"default_cli":"omp"}}}},"request_id":"{key}"}}"#
            )
        };
        let key = sambl_wire::fresh_request_id();
        let first = post_rpc(addr, &frame(1, &key));
        let again = post_rpc(addr, &frame(2, &key));
        assert!(first["result"]["seqs"][0].is_u64(), "{first}");
        assert_eq!(
            again["result"], first["result"],
            "the first answer, not applied again"
        );
        assert_eq!(again["id"], 2);
        let other = post_rpc(addr, &frame(3, &sambl_wire::fresh_request_id()));
        assert_ne!(
            other["result"], first["result"],
            "another request id is applied"
        );
    }

    #[test]
    fn hello_answers_without_the_daemon_lock() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(Daemon::in_memory().unwrap()));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        // Up first: the request below must not race the serve thread.
        post_rpc(
            addr,
            r#"{"jsonrpc":"2.0","id":1,"method":"cmd","params":{"kind":"snapshot"}}"#,
        );
        let held = shared.lock().unwrap();
        let (mut stream, mut reader) = connect(addr);
        let req = format!("GET /hello HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        drop(held);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let hello: sambl_wire::Hello = serde_json::from_str(&body).unwrap();
        assert!(
            hello.features.iter().any(|f| f == "request-replay"),
            "{body}"
        );
    }

    #[test]
    fn peer_closed_sees_a_client_hang_up() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        assert!(!peer_closed(&server), "an idle client is still there");
        drop(client);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !peer_closed(&server) {
            assert!(std::time::Instant::now() < deadline, "hang-up never seen");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn snapshot_is_recent_unless_full_is_asked() {
        let addr = serve_test_daemon();
        let (mut stream, mut reader) = connect(addr);
        for (target, omitted) in [("/snapshot", true), ("/snapshot?full=1", false)] {
            let req = format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
            stream.write_all(req.as_bytes()).unwrap();
            let (head, body) = read_response(&mut reader);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let snapshot: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(
                snapshot.get("omitted").is_some(),
                omitted,
                "{target}: {body}"
            );
        }
    }

    /// `GET /briefs/<id>/images/<n>` serves an image block's kept file,
    /// typed by extension, never sniffed, SVG without scripts; anything
    /// else is a 404.
    #[test]
    fn brief_images_are_served_typed_and_nothing_else_is() {
        use crate::brief_files::{file_uri, tests as kept};
        let dir = sambl_natives::scratch::TempGuard::new("brief-image-route");
        let (mut daemon, run) = kept::daemon_with_plan(&dir);
        std::fs::write(dir.join("shot.png"), "png bytes").unwrap();
        std::fs::write(dir.join("chart.svg"), "<svg/>").unwrap();
        std::fs::write(dir.join("page.html"), "<p>").unwrap();
        let id = kept::create(
            &mut daemon,
            &run,
            vec![
                kept::image(file_uri(&dir.join("shot.png"))),
                sambl_wire::BriefBlock::Markdown { text: "hi".into() },
                kept::image("https://example.com/a.png".into()),
                kept::image(file_uri(&dir.join("chart.svg"))),
                kept::image(file_uri(&dir.join("gone.png"))),
                kept::image(file_uri(&dir.join("page.html"))),
            ],
        );
        std::fs::remove_file(dir.join("shot.png")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || serve_on(listener, daemon));
        let get = |target: &str| {
            request(
                addr,
                &format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\n"),
                "",
            )
        };

        let (head, body) = get(&format!("/briefs/{id}/images/0"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Type: image/png\r\n"), "{head}");
        assert!(head.contains("X-Content-Type-Options: nosniff"), "{head}");
        assert!(!head.contains("Content-Security-Policy"), "{head}");
        assert_eq!(body, "png bytes");
        let (head, body) = get(&format!("/briefs/{id}/images/3?token=x"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Type: image/svg+xml"), "{head}");
        assert!(
            head.contains("Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'"),
            "{head}"
        );
        assert_eq!(body, "<svg/>");
        // Markdown, a web URL, a missing file, not an image, no such block
        // or brief.
        for target in [
            format!("/briefs/{id}/images/1"),
            format!("/briefs/{id}/images/2"),
            format!("/briefs/{id}/images/4"),
            format!("/briefs/{id}/images/5"),
            format!("/briefs/{id}/images/9"),
            "/briefs/brief-nope/images/0".to_owned(),
        ] {
            let (head, _) = get(&target);
            assert!(head.starts_with("HTTP/1.1 404"), "{target}: {head}");
        }
    }

    /// Over `/cmd` a brief's images are copied before the lock is taken and
    /// end up in the brief's own folder; a refused brief leaves no copies.
    #[test]
    fn brief_create_over_http_keeps_images_in_the_briefs_folder() {
        use crate::brief_files::{file_uri, tests as kept, DIR};
        let dir = sambl_natives::scratch::TempGuard::new("brief-image-cmd");
        let (daemon, run) = kept::daemon_with_plan(&dir);
        std::fs::write(dir.join("shot.gif"), "gif").unwrap();
        let shared = Arc::new(Mutex::new(daemon));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        let create = |run_id: &str| {
            let params = serde_json::json!({
                "kind": "brief-create", "run_id": run_id, "from": "agent-1", "to": "user",
                "title": "Look", "blocks": [{ "type": "image", "artifact": file_uri(&dir.join("shot.gif")) }],
            });
            let rpc =
                serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "cmd", "params": params });
            let (_, body) = request(
                addr,
                &format!("POST /cmd HTTP/1.1\r\nHost: {addr}\r\n"),
                &rpc.to_string(),
            );
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };
        let root = dir.join("data").join(DIR);
        let refused = create("run-nope");
        assert!(refused["error"].is_object(), "{refused}");
        let left: Vec<_> = std::fs::read_dir(&root)
            .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");

        let created = create(&run.0);
        let id = created["result"]["brief_id"]
            .as_str()
            .expect("brief id")
            .to_owned();
        let kept_file = std::path::absolute(root.join(&id).join("0.gif")).unwrap();
        let brief = shared.lock().unwrap().journal.brief(&id).unwrap().unwrap();
        assert!(
            matches!(&brief.blocks[0], sambl_wire::BriefBlock::Image { artifact, .. } if *artifact == file_uri(&kept_file)),
            "{:?}",
            brief.blocks
        );
        assert_eq!(std::fs::read(&kept_file).unwrap(), b"gif");
        let folders: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(folders, [id]);
    }

    /// Send one request on its own connection; returns (head, body).
    fn request(addr: std::net::SocketAddr, head_lines: &str, body: &str) -> (String, String) {
        let (mut stream, mut reader) = connect(addr);
        let req = format!(
            "{head_lines}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        read_response(&mut reader)
    }

    /// A panicking round of the remote listener thread is caught like the
    /// other background threads' (stage-77628): the thread goes on, binds
    /// and serves.
    #[test]
    fn the_remote_listener_survives_a_panicking_round() {
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .execute(sambl_wire::Command::RemoteSetSettings {
                settings: sambl_wire::RemoteSettings {
                    enabled: true,
                    listen: "127.0.0.1:0".into(),
                    public_url: "https://desk.example.ts.net".into(),
                },
            })
            .unwrap();
        let shared = Arc::new(Mutex::new(daemon));
        let mut first = true;
        let beat = spawn_remote_listener(Arc::clone(&shared), move |listener, daemon| {
            if std::mem::take(&mut first) {
                panic!("first remote round fails");
            }
            listener.round(daemon);
        });
        let mut remote_addr = None;
        for _ in 0..250 {
            remote_addr = shared.lock().unwrap().remote.listening.clone();
            if remote_addr.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let remote: std::net::SocketAddr = remote_addr.expect("remote listener").parse().unwrap();
        assert_eq!(beat.panics(), 1);
        let (head, _) = request(
            remote,
            "GET /snapshot HTTP/1.1\r\nHost: desk.example.ts.net\r\n",
            "",
        );
        assert!(head.starts_with("HTTP/1.1 401"), "{head}");
    }

    /// A daemon with an API token and an open pane `pane-1` (its agent
    /// exits at once; the pane stays open).
    fn serve_daemon_with_pane(token: &str, max_mb: Option<u64>) -> (std::net::SocketAddr, PathBuf) {
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_api_token(Some(token.into()));
        let (binary, args): (&str, &[&str]) = if cfg!(windows) {
            ("cmd", &["/c", "exit"])
        } else {
            ("/bin/sh", &["-c", "exit"])
        };
        daemon
            .execute(sambl_wire::Command::AgentSpawn {
                run_id: sambl_wire::RunId("run-1".into()),
                pane_id: sambl_wire::PaneId("pane-1".into()),
                profile: sambl_wire::AgentProfile {
                    name: "probe".into(),
                    binary: binary.into(),
                    args: args.iter().map(ToString::to_string).collect(),
                    profile: String::new(),
                    native_session: None,
                    skip_permissions: None,
                    permission_mode: None,
                    allowed_tools: Vec::new(),
                    claude_account: None,
                    claude_fork_from: None,
                },
            })
            .unwrap();
        if max_mb.is_some() {
            daemon
                .execute(sambl_wire::Command::SettingsSet {
                    settings: sambl_wire::GlobalSettings {
                        attachment_max_mb: max_mb,
                        ..Default::default()
                    },
                })
                .unwrap();
        }
        let attachments = daemon.scratch_root().join("pane-1").join("attachments");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || serve_on(listener, daemon));
        (addr, attachments)
    }

    fn upload(
        addr: std::net::SocketAddr,
        pane: &str,
        auth: &str,
        name: &str,
        body: &str,
    ) -> (String, serde_json::Value) {
        let (head, body) = request(
            addr,
            &format!(
                "POST /panes/{pane}/attachments HTTP/1.1\r\nHost: {addr}\r\n{auth}Origin: http://localhost:5199\r\nContent-Type: image/png\r\nX-Sambl-File-Name: {name}\r\n"
            ),
            body,
        );
        (head, serde_json::from_str(&body).unwrap())
    }

    #[test]
    fn attachments_upload_into_the_pane_scratch_folder() {
        let token = "attach-token";
        let (addr, dir) = serve_daemon_with_pane(token, None);
        let auth = format!("Authorization: Bearer {token}\r\n");

        // The API token is required, as for /cmd.
        let (head, _) = upload(addr, "pane-1", "", "shot.png", "png");
        assert!(head.starts_with("HTTP/1.1 401"), "{head}");
        let (head, _) = upload(
            addr,
            "pane-1",
            "Authorization: Bearer nope\r\n",
            "shot.png",
            "png",
        );
        assert!(head.starts_with("HTTP/1.1 401"), "{head}");

        let (head, saved) = upload(addr, "pane-1", &auth, "shot.png", "png-bytes");
        assert!(head.starts_with("HTTP/1.1 200"), "{head} {saved}");
        assert!(
            head.contains("Access-Control-Allow-Origin: http://localhost:5199"),
            "{head}"
        );
        let path = PathBuf::from(saved["path"].as_str().unwrap());
        assert!(path.is_absolute(), "{path:?}");
        assert_eq!(path.parent().unwrap(), std::path::absolute(&dir).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"png-bytes");
        assert_eq!(saved["bytes"], 9);

        // Same name again: de-duplicated, never replaced.
        let (_, again) = upload(addr, "pane-1", &auth, "shot.png", "second");
        assert_eq!(again["name"], "shot (1).png");
        assert_eq!(std::fs::read(&path).unwrap(), b"png-bytes");

        // Percent-encoded UTF-8 names, sanitized.
        let (_, named) = upload(addr, "pane-1", &auth, "r%C3%A4kning%3F%201.pdf", "pdf");
        assert_eq!(named["name"], "räkning_ 1.pdf");
        // No name: one from the content type.
        let (_, unnamed) = upload(addr, "pane-1", &auth, "", "x");
        assert_eq!(unnamed["name"], "attachment.png");

        // Path tricks are refused, and nothing lands outside the folder.
        for trick in ["..%2Fevil.png", "..%5Cevil.png", "C%3A%5Cevil.png"] {
            let (head, refused) = upload(addr, "pane-1", &auth, trick, "x");
            assert!(
                head.starts_with("HTTP/1.1 400"),
                "{trick}: {head} {refused}"
            );
        }
        assert!(!dir.parent().unwrap().join("evil.png").exists());

        // Unknown panes are refused.
        let (head, refused) = upload(addr, "pane-404", &auth, "a.png", "x");
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        assert!(
            refused["error"].as_str().unwrap().contains("pane-404"),
            "{refused}"
        );
    }

    #[test]
    fn attachments_over_the_cap_are_refused_before_the_body() {
        let token = "attach-token";
        let (addr, dir) = serve_daemon_with_pane(token, Some(1));
        let (mut stream, mut reader) = connect(addr);
        // Only the head: the daemon answers from Content-Length alone.
        let head = format!(
            "POST /panes/pane-1/attachments HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nX-Sambl-File-Name: big.pdf\r\nContent-Length: {}\r\n\r\n",
            2 << 20
        );
        stream.write_all(head.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 413"), "{head}");
        assert!(head.contains("Connection: close"), "{head}");
        assert!(
            body.contains("big.pdf is too big to attach: 2 MB, the limit is 1 MB"),
            "{body}"
        );
        assert!(!dir.join("big.pdf").exists());
        // Under the cap but above the /cmd body limit's tenth: fine.
        let payload = "x".repeat(900 * 1024);
        let (head, saved) = upload(
            addr,
            "pane-1",
            &format!("Authorization: Bearer {token}\r\n"),
            "ok.bin",
            &payload,
        );
        assert!(head.starts_with("HTTP/1.1 200"), "{head} {saved}");
        assert_eq!(saved["bytes"], 900 * 1024);
    }

    /// Chat files (`chat_files`): saved per run outside any pane, so a
    /// message to an agent that is asleep or not started still carries a
    /// path it can open; images are served back for the chat bubble.
    #[test]
    fn chat_files_upload_per_run_without_a_pane_and_serve_images_back() {
        let token = "chat-file-token";
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.set_api_token(Some(token.into()));
        let root = sambl_test_fakes::scratch_dir().join("chat-files-run");
        std::fs::create_dir_all(&root).unwrap();
        daemon
            .execute(sambl_wire::Command::RunCreate {
                by: None,
                name: "chat files".into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
        let run = daemon.journal.runs().unwrap()[0].id.0.clone();
        daemon
            .execute(sambl_wire::Command::SettingsSet {
                settings: sambl_wire::GlobalSettings {
                    attachment_max_mb: Some(1),
                    ..Default::default()
                },
            })
            .unwrap();
        // No pane at all in this daemon.
        assert!(daemon.journal.panes().unwrap().is_empty());
        let chat_root = daemon.chat_files_root();
        let _ = std::fs::remove_dir_all(&chat_root);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || serve_on(listener, daemon));
        let auth = format!("Authorization: Bearer {token}\r\n");
        let upload = |run: &str, auth: &str, name: &str, body: &str| {
            let (head, body) = request(
                addr,
                &format!(
                    "POST /app/attachments?run={run} HTTP/1.1\r\nHost: {addr}\r\n{auth}Content-Type: image/jpeg\r\nX-Sambl-File-Name: {name}\r\n"
                ),
                body,
            );
            let json = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
            (head, json)
        };

        // The API token is required on loopback.
        assert!(upload(&run, "", "a.jpg", "x").0.starts_with("HTTP/1.1 401"));

        let (head, saved) = upload(&run, &auth, "IMG_0001.jpg", "jpeg-bytes");
        assert!(head.starts_with("HTTP/1.1 200"), "{head} {saved}");
        let path = PathBuf::from(saved["path"].as_str().unwrap());
        assert!(path.is_absolute(), "{path:?}");
        assert_eq!(
            path.parent().unwrap(),
            chat_root.join(crate::scratch::owner_dir(&run))
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"jpeg-bytes");
        assert_eq!(saved["bytes"], 10);
        let url = saved["url"].as_str().unwrap().to_owned();
        assert_eq!(url, format!("/app/attachments/{run}/IMG_0001.jpg"));

        // Served back as an image, with the token.
        let get = |target: &str, auth: &str| {
            request(
                addr,
                &format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\n{auth}"),
                "",
            )
        };
        let (head, body) = get(&url, &auth);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Type: image/jpeg"), "{head}");
        assert_eq!(body, "jpeg-bytes");
        assert!(get(&url, "").0.starts_with("HTTP/1.1 401"));
        // Not images, missing files and path tricks: 404.
        let (_, doc) = upload(&run, &auth, "notes.txt", "text");
        let doc_url = doc["url"].as_str().unwrap().to_owned();
        assert!(get(&doc_url, &auth).0.starts_with("HTTP/1.1 404"));
        let missing = format!("/app/attachments/{run}/nope.png");
        assert!(get(&missing, &auth).0.starts_with("HTTP/1.1 404"));
        let trick = format!("/app/attachments/{run}/..%5C..%5Cx.png");
        assert!(get(&trick, &auth).0.starts_with("HTTP/1.1 404"));

        // Same name again: kept apart.
        let (_, again) = upload(&run, &auth, "IMG_0001.jpg", "second");
        assert_eq!(again["name"], "IMG_0001 (1).jpg");

        // Unknown runs, names with a folder and files over the cap are refused.
        let (head, refused) = upload("run-nope", &auth, "a.jpg", "x");
        assert!(head.starts_with("HTTP/1.1 404"), "{head} {refused}");
        let (head, _) = upload(&run, &auth, "..%2Fevil.jpg", "x");
        assert!(head.starts_with("HTTP/1.1 400"), "{head}");
        // Only the head: the daemon answers from Content-Length alone.
        let (mut stream, mut reader) = connect(addr);
        let head = format!(
            "POST /app/attachments?run={run} HTTP/1.1\r\nHost: {addr}\r\n{auth}X-Sambl-File-Name: big.jpg\r\nContent-Length: {}\r\n\r\n",
            2 << 20
        );
        stream.write_all(head.as_bytes()).unwrap();
        let (head, body) = read_response(&mut reader);
        assert!(head.starts_with("HTTP/1.1 413"), "{head}");
        assert!(body.contains("the limit is 1 MB"), "{body}");
        let _ = std::fs::remove_dir_all(&chat_root);
    }

    #[test]
    fn remote_listener_pairs_a_device_and_holds_it_to_its_scope() {
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .execute(sambl_wire::Command::RemoteSetSettings {
                settings: sambl_wire::RemoteSettings {
                    enabled: true,
                    listen: "127.0.0.1:0".into(),
                    public_url: "https://desk.example.ts.net".into(),
                },
            })
            .unwrap();
        // The loopback API token never opens the remote listener, and the
        // remote listener never asks for it.
        let api_token = "local-api-token";
        daemon.set_api_token(Some(api_token.into()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = listener.local_addr().unwrap();
        let shared = Arc::new(Mutex::new(daemon));
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || serve_on_shared(listener, serving));
        let mut remote_addr = None;
        for _ in 0..250 {
            remote_addr = shared.lock().unwrap().remote.listening.clone();
            if remote_addr.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let remote: std::net::SocketAddr = remote_addr.expect("remote listener").parse().unwrap();
        let host = "Host: desk.example.ts.net\r\n";
        let snapshot = |auth: &str| {
            request(
                remote,
                &format!("GET /snapshot HTTP/1.1\r\n{host}{auth}"),
                "",
            )
        };
        let cmd = |auth: &str, params: &str| {
            let rpc = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"cmd","params":{params}}}"#);
            let (head, body) = request(
                remote,
                &format!(
                    "POST /cmd HTTP/1.1\r\n{host}{auth}Origin: https://desk.example.ts.net\r\n"
                ),
                &rpc,
            );
            assert!(head.starts_with("HTTP/1.1 200"), "{head} {body}");
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };

        // No token remotely: refused, and the loopback API token is no
        // device token. Loopback wants the API token and nothing else.
        assert!(snapshot("").0.starts_with("HTTP/1.1 401"));
        let api_bearer = format!("Authorization: Bearer {api_token}\r\n");
        assert!(snapshot(&api_bearer).0.starts_with("HTTP/1.1 401"));
        let local_snapshot = |auth: &str| {
            request(
                local,
                &format!("GET /snapshot HTTP/1.1\r\nHost: {local}\r\n{auth}"),
                "",
            )
            .0
        };
        assert!(local_snapshot("").starts_with("HTTP/1.1 401"));
        let head = local_snapshot(&api_bearer);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        // The html brief frame is a static page with no data: open on both.
        let frame = format!("GET {BRIEF_FRAME_PATH} HTTP/1.1\r\n");
        let (head, _) = request(local, &format!("{frame}Host: {local}\r\n"), "");
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        // Only the configured host.
        let (head, _) = request(
            remote,
            "GET /snapshot HTTP/1.1\r\nHost: evil.example\r\n",
            "",
        );
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");

        let code = shared.lock().unwrap().remote_pair_start().unwrap().code;
        let pair = |code: &str| {
            request(
                remote,
                &format!("POST /pair HTTP/1.1\r\n{host}Origin: https://desk.example.ts.net\r\n"),
                &format!(r#"{{"code":"{code}","name":"Pixel"}}"#),
            )
        };
        let (head, body) = pair(&code);
        assert!(head.starts_with("HTTP/1.1 200"), "{head} {body}");
        assert!(head.contains("HttpOnly; SameSite=Strict; Secure"), "{head}");
        let paired: serde_json::Value = serde_json::from_str(&body).unwrap();
        let token = paired["token"].as_str().unwrap().to_owned();
        let device_id = paired["device_id"].as_str().unwrap().to_owned();
        // A code works once.
        assert!(pair(&code).0.starts_with("HTTP/1.1 403"));

        let bearer = format!("Authorization: Bearer {token}\r\n");
        assert!(snapshot(&bearer).0.starts_with("HTTP/1.1 200"));
        // ...and a device token is no loopback API token.
        assert!(local_snapshot(&bearer).starts_with("HTTP/1.1 401"));
        let cookie = format!("Cookie: theme=dark; sambl_device={token}\r\n");
        assert!(snapshot(&cookie).0.starts_with("HTTP/1.1 200"));
        // Brief images are data, not the UI bundle: paired devices only.
        let image = |auth: &str| {
            request(
                remote,
                &format!("GET /briefs/brief-x/images/0 HTTP/1.1\r\n{host}{auth}"),
                "",
            )
            .0
        };
        assert!(image("").starts_with("HTTP/1.1 401"));
        let head = image(&cookie);
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");

        // The phone role reads, but may not kill agents or change settings.
        assert!(cmd(&bearer, r#"{"kind":"snapshot"}"#)["error"].is_null());
        let killed = cmd(&bearer, r#"{"kind":"agent-kill","agent_id":"agent-1"}"#);
        let error = killed["error"]["message"].as_str().unwrap_or_default();
        assert!(error.contains("Allow terminal input"), "{killed}");
        let settings = cmd(&bearer, r#"{"kind":"remote-pair-start"}"#);
        assert!(
            settings["error"]["message"].as_str().is_some(),
            "{settings}"
        );
        // Attachments are typed into the pane: they need terminal input too.
        let attach = |auth: &str| {
            request(
                remote,
                &format!("POST /panes/pane-x/attachments HTTP/1.1\r\n{host}{auth}Origin: https://desk.example.ts.net\r\nX-Sambl-File-Name: a.png\r\n"),
                "png",
            )
        };
        assert!(attach("").0.starts_with("HTTP/1.1 401"));
        assert!(attach(&api_bearer).0.starts_with("HTTP/1.1 401"));
        let (head, body) = attach(&bearer);
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        assert!(body.contains("Allow terminal input"), "{body}");
        // A chat file only reaches an agent in a chat message: any paired
        // device may upload one (this daemon has no runs: 404, not 403).
        let chat_file = |auth: &str| {
            request(
                remote,
                &format!("POST /app/attachments?run=run-x HTTP/1.1\r\n{host}{auth}Origin: https://desk.example.ts.net\r\nX-Sambl-File-Name: a.png\r\n"),
                "png",
            )
        };
        assert!(chat_file("").0.starts_with("HTTP/1.1 401"));
        assert!(chat_file(&api_bearer).0.starts_with("HTTP/1.1 401"));
        let (head, body) = chat_file(&bearer);
        assert!(head.starts_with("HTTP/1.1 404"), "{head} {body}");
        assert!(body.contains("run-x"), "{body}");
        let chat_image = |auth: &str| {
            request(
                remote,
                &format!("GET /app/attachments/run-x/a.png HTTP/1.1\r\n{host}{auth}"),
                "",
            )
            .0
        };
        assert!(chat_image("").starts_with("HTTP/1.1 401"));
        assert!(chat_image(&bearer).starts_with("HTTP/1.1 404"));
        let whoami = request(
            remote,
            &format!("GET /remote/whoami HTTP/1.1\r\n{host}{bearer}"),
            "",
        )
        .1;
        assert!(whoami.contains(r#""attachment_max_mb":25"#), "{whoami}");
        // "Allow terminal input" lets the kill through to the daemon.
        shared
            .lock()
            .unwrap()
            .execute(sambl_wire::Command::RemoteDeviceSet {
                device_id: device_id.clone(),
                allow_terminal_input: true,
            })
            .unwrap();
        let killed = cmd(&bearer, r#"{"kind":"agent-kill","agent_id":"agent-1"}"#);
        let error = killed["error"]["message"].as_str().unwrap_or_default();
        assert!(!error.contains("not allowed"), "{killed}");
        // ...and an upload as far as the pane check.
        let (head, body) = attach(&bearer);
        assert!(head.starts_with("HTTP/1.1 404"), "{head} {body}");

        // Every write is journaled with the device, refused ones too.
        let audit: Vec<_> = shared
            .lock()
            .unwrap()
            .journal
            .events_with_kind_prefix("remote-write")
            .unwrap();
        let writes: Vec<(String, String, bool)> = audit
            .into_iter()
            .filter_map(|event| match event {
                sambl_wire::Event::RemoteWrite {
                    device_id,
                    command,
                    allowed,
                    ..
                } => Some((device_id, command, allowed)),
                _ => None,
            })
            .collect();
        assert_eq!(
            writes,
            [
                (device_id.clone(), "agent-kill".into(), false),
                (device_id.clone(), "remote-pair-start".into(), false),
                (device_id.clone(), "agent-kill".into(), true),
            ]
        );

        // Revoked: the token stops working.
        shared
            .lock()
            .unwrap()
            .execute(sambl_wire::Command::RemoteDeviceRevoke { device_id })
            .unwrap();
        assert!(snapshot(&bearer).0.starts_with("HTTP/1.1 401"));
    }
}
