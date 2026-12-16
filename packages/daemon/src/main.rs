//! `sambld`: `serve` speaks newline-delimited JSON-RPC on stdio.
//! Frames on stdout, diagnostics on stderr — never mixed.
//!
//! Started in the background by `sambl`, stderr (and stdout) is appended to
//! `<data_dir>/logs/sambld-<project key>.log`; see `sambl daemon log`.
//! `sambl` starts `supervise`, which runs `serve-http` as its child and
//! restarts it after a crash (see `sambl_daemon::supervise`).

use sambl_daemon::lifecycle;
use sambl_daemon::supervise;
use sambl_daemon::Daemon;
use sambl_natives::daemon_log;
use sambl_natives::journal_path;
use sambl_wire::{encode_frame, split_frames, RpcRequest};
use std::io::{BufRead, IsTerminal, Write};

/// The emergency reserve (`sambl_daemon::reserve`): a failed allocation
/// frees it and is retried instead of aborting at once.
#[global_allocator]
static ALLOC: sambl_daemon::reserve::ReserveAlloc = sambl_daemon::reserve::ReserveAlloc;

/// How often a background daemon checks its log's size.
const LOG_ROTATE_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

fn main() {
    lifecycle::install_panic_hook();
    // Started detached, it would pass "ignore Ctrl+C" on to every pane.
    sambl_natives::pty::let_panes_take_ctrl_c();
    let args: Vec<String> = std::env::args().collect();
    // Logs go to stderr only — stdout is frames. `RUST_LOG` overrides the
    // default (`sambld`/`sambl_daemon` at info, everything else at warn).
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new("sambld=info,sambl_daemon=info")
            }),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .try_init();
    // Set by `sambl` when stderr is the daemon log: keep it under its cap.
    // Taken out of the environment so agents and their tools don't inherit it.
    // Under a supervisor only the supervisor has it: one rotator per log.
    let log = std::env::var_os(daemon_log::LOG_ENV).map(std::path::PathBuf::from);
    if let Some(log) = &log {
        std::env::remove_var(daemon_log::LOG_ENV);
        daemon_log::spawn_rotation(log.clone(), daemon_log::LOG_CAP, LOG_ROTATE_EVERY);
    }
    // The serving daemon holds the reserve; the supervisor stays small.
    if matches!(
        args.get(1).map(String::as_str),
        Some("serve" | "serve-pipe" | "serve-http")
    ) {
        sambl_daemon::reserve::arm();
        // Which git every daemon git call starts (never Git's launcher).
        eprintln!("sambld: git {}", sambl_natives::git::program().display());
    }
    match args.get(1).map(String::as_str) {
        Some("serve") => cmd_serve(&args[2..]),
        Some("serve-pipe") => cmd_serve_pipe(&args[2..]),
        Some("serve-http") => cmd_serve_http(&args[2..]),
        Some("supervise") => cmd_supervise(&args[2..], log),
        other => {
            eprintln!(
                "usage: sambld serve|serve-pipe|serve-http|supervise [--project <path>] [--port <n>]"
            );
            std::process::exit(if other.is_none() { 0 } else { 1 });
        }
    }
}
fn project_arg(args: &[String]) -> String {
    let mut project = ".".to_string();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--project" {
            i += 1;
            if let Some(p) = args.get(i) {
                project = p.clone();
            }
        }
        i += 1;
    }
    project
}

fn cmd_serve_pipe(args: &[String]) -> ! {
    use sambl_natives::pipe;
    use sambl_wire::{encode_frame, RpcRequest};
    let project = project_arg(args);
    let path = journal_path(&project);
    let lock_dir = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let _lock = match sambl_natives::lock::LockFile::acquire(&lock_dir) {
        Ok(g) => g,
        Err(_) => {
            eprintln!("sambld: another daemon owns this journal; exiting");
            std::process::exit(2);
        }
    };
    let mut daemon = match Daemon::open(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("sambld: cannot open journal: {e}");
            std::process::exit(1);
        }
    };
    let name = pipe::pipe_name(&project);
    lifecycle::log_start("serve-pipe", &name);
    eprintln!(
        "sambld: serving pipe {name} (journal at {})",
        path.display()
    );
    pipe::serve(&name, |frame| {
        let _ = daemon
            .poll_exits()
            .map_err(|e| eprintln!("sambld: poll: {e}"));
        let req: RpcRequest = serde_json::from_str(frame).ok()?;
        encode_frame(&daemon.handle_rpc(req)).ok()
    });
}
/// `--project` and `--port` of `serve-http` and `supervise`.
fn http_args(args: &[String]) -> (String, String) {
    let mut project = ".".to_string();
    let mut port = "4499".to_string();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--project" {
            i += 1;
            if let Some(p) = args.get(i) {
                project = p.clone();
            }
        } else if args[i] == "--port" {
            i += 1;
            if let Some(p) = args.get(i) {
                port = p.clone();
            }
        }
        i += 1;
    }
    (project, port)
}

fn cmd_supervise(args: &[String], log: Option<std::path::PathBuf>) -> ! {
    let (project, port) = http_args(args);
    std::process::exit(supervise::run(supervise::Options {
        project,
        port,
        log,
        policy: supervise::Policy::from_env(),
    }));
}

fn cmd_serve_http(args: &[String]) -> ! {
    use sambl_daemon::http;
    let (project, port) = http_args(args);
    // Set by a supervisor that restarts this daemon after a crash; agents
    // must not inherit it.
    let restart = std::env::var(supervise::RESTART_INFO_ENV).ok();
    std::env::remove_var(supervise::RESTART_INFO_ENV);
    let path = journal_path(&project);
    let lock_dir = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let _lock = match sambl_natives::lock::LockFile::acquire(&lock_dir) {
        Ok(g) => g,
        Err(_) => {
            eprintln!("sambld: another daemon owns this journal; exiting");
            std::process::exit(supervise::JOURNAL_OWNED_EXIT);
        }
    };
    // Before binding: whoever can connect can also read the token, and
    // sessions relaunched during `open` get it.
    let data_dir = sambl_natives::data_dir();
    let token = match sambl_natives::token::load_or_create(&data_dir) {
        Ok(token) => token,
        Err(e) => {
            eprintln!(
                "sambld: cannot create the API token in {}: {e}",
                data_dir.display()
            );
            std::process::exit(1);
        }
    };
    // Bind before opening: restart recovery relaunches sessions during
    // `open`, and they must call back to this listener, not the default.
    let addr = format!("127.0.0.1:{port}");
    let listener = std::net::TcpListener::bind(&addr).unwrap_or_else(|e| {
        eprintln!("sambld: http bind {addr}: {e}");
        std::process::exit(1);
    });
    let url = match listener.local_addr() {
        Ok(local) => format!("http://{local}"),
        Err(_) => format!("http://{addr}"),
    };
    let bound_port = listener
        .local_addr()
        .map(|local| local.port().to_string())
        .unwrap_or(port);
    lifecycle::log_start("serve-http", &bound_port);
    debug_panic(&listener);
    debug_hang();
    let mut daemon = match Daemon::open_http(&path, &url, Some(token)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("sambld: cannot open journal: {e}");
            std::process::exit(1);
        }
    };
    if let Some(raw) = restart {
        match serde_json::from_str::<supervise::RestartInfo>(&raw) {
            Ok(info) => {
                if let Err(e) = daemon.record_daemon_restart(&info) {
                    eprintln!("sambld: cannot record the restart: {e}");
                }
            }
            Err(e) => eprintln!("sambld: bad {}: {e}", supervise::RESTART_INFO_ENV),
        }
    }
    // Free commit at startup: the daemon dies of allocation failure when a
    // worker's tree starves the machine (docs/daemon-ops.md). The budget
    // job opens first: trees a crashed daemon left in it count from now on.
    if let Err(e) = daemon.open_memory_budget() {
        eprintln!("sambld: cannot open the memory budget: {e}");
    }
    match daemon.memory_summary() {
        Ok(summary) => eprintln!("sambld: memory {summary}"),
        Err(e) => eprintln!("sambld: cannot read the pane memory limit: {e}"),
    }
    eprintln!("sambld: serving {url} (journal at {})", path.display());
    http::serve_on(listener, daemon);
}

fn cmd_serve(args: &[String]) -> ! {
    let code = serve_loop(args);
    // `_lock` drops inside `serve_loop` — the happy path must run
    // destructors. `process::exit` here is lock-free (nothing to drop).
    std::process::exit(code);
}

fn serve_loop(args: &[String]) -> i32 {
    let mut project = ".".to_string();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--project" {
            i += 1;
            if let Some(p) = args.get(i) {
                project = p.clone();
            }
        }
        i += 1;
    }
    let path = journal_path(&project);
    let lock_dir = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let _lock = match sambl_natives::lock::LockFile::acquire(&lock_dir) {
        Ok(g) => g,
        Err(_) => {
            eprintln!("sambld: another daemon owns this journal; exiting");
            std::process::exit(2);
        }
    };
    let mut daemon = match Daemon::open(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("sambld: cannot open journal: {e}");
            std::process::exit(1);
        }
    };
    lifecycle::log_start("serve", "stdio");
    eprintln!(
        "sambld: serving {} (journal at {})",
        project,
        path.display()
    );
    let stdin = std::io::stdin();
    let mut pending = String::new();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("sambld: stdin: {e}");
                break;
            }
        };
        pending.push_str(&line);
        pending.push('\n');
        let frames: Vec<String> = {
            let (f, r) = split_frames(&pending);
            let owned = f.iter().map(ToString::to_string).collect();
            pending = r.to_string();
            owned
        };
        for frame in frames {
            let req: RpcRequest = match serde_json::from_str(&frame) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("sambld: bad frame: {e}");
                    continue;
                }
            };
            let res = daemon.handle_rpc(req);
            if let Err(e) = daemon.poll_exits() {
                eprintln!("sambld: poll: {e}");
            }
            match encode_frame(&res) {
                Ok(out) => {
                    print!("{out}");
                    let _ = std::io::stdout().flush();
                }
                Err(e) => eprintln!("sambld: encode: {e}"),
            }
        }
    }
    lifecycle::log_shutdown("stdin closed");
    0
}

/// Test-only crash: debug builds panic right after the start line when
/// `SAMBLD_DEBUG_PANIC` is set, so tests can see a panic reach the log.
/// The listener stays bound until the process exits, as in a real crash
/// after the bind; `SAMBLD_DEBUG_PANIC_HOLD_MS` first keeps it bound and
/// unanswered that long, like a daemon that crashes opening its journal.
/// Release builds never compile it.
fn debug_panic(listener: &std::net::TcpListener) {
    #[cfg(debug_assertions)]
    if let Ok(message) = std::env::var("SAMBLD_DEBUG_PANIC") {
        if let Some(ms) = std::env::var("SAMBLD_DEBUG_PANIC_HOLD_MS")
            .ok()
            .and_then(|ms| ms.trim().parse().ok())
        {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        panic!("SAMBLD_DEBUG_PANIC: {message} (listening on {listener:?})");
    }
    let _ = listener;
}

/// Test-only hang: debug builds whose `SAMBLD_DEBUG_HANG` names a file that
/// exists remove it and then never serve, like a daemon stuck on its lock.
/// The file makes it one hang: the restarted daemon serves. Release builds
/// never compile it.
fn debug_hang() {
    #[cfg(debug_assertions)]
    if let Some(marker) = std::env::var_os("SAMBLD_DEBUG_HANG") {
        if std::fs::remove_file(&marker).is_ok() {
            eprintln!("sambld: SAMBLD_DEBUG_HANG: hanging");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
    }
}
