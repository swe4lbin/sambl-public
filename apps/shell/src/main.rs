//! sambl desktop shell (Tauri wrap over `packages/ui`).
//!
//! Frameless window (`decorations: false`): drag regions come from the
//! `<TitleBar data-tauri-drag-region>` slot in the renderer. Deep links
//! (`sambl://brief/<id>`, `sambl://run/<id>…`) parse in the UI route module
//! (`packages/ui/src/deep-links.ts`): `tauri-plugin-deep-link` hands the UI
//! the link that started the app and emits each later one (a second launch
//! with a link forwards it through single-instance). Only release builds,
//! the installed app, register the `sambl` scheme with the OS; a dev build
//! never takes it over.
//! Folder picker for create-workspace is `tauri-plugin-dialog`; Ctrl+V in a
//! pane terminal reads the clipboard through `tauri-plugin-clipboard-manager`.
//!
//! Launching the shell is launching sambl: unless `sambld` answers on
//! `127.0.0.1:4499` it starts the sibling `sambld supervise` in the
//! background, the same way `sambl daemon start` does (the supervisor
//! restarts a crashed or hung daemon; both log to `sambl daemon log`), and
//! opens the window without waiting: the UI reconnects once it is up.
//! The daemon outlives the window so workers keep running after close.
//! A second launch focuses the open window instead of opening another.
//!
//! The daemon's HTTP API wants its per-install token
//! (`sambl_natives::token`). The shell reads it from the data dir (creating
//! it first, so the window has it before the daemon is up) and hands it to
//! the page as `window.__SAMBL_DAEMON_TOKEN__` before any of its scripts run.
//!
//! Desktop notifications (agents that finished their turn and new briefs,
//! see `packages/ui/src/notify.ts`) go through `notify_agent`. The desktop
//! build of `tauri-plugin-notification` has no click callback, so on
//! Windows the command shows the toast itself with `tauri-winrt-notification`
//! (the crate the plugin uses there): a click focuses the window and emits
//! `sambl://notification-click` with the UI's target, which opens that
//! agent's terminal or the brief in context. The toast is filed under PowerShell's app id because
//! the shell is not installed with a registered AppUserModelID of its own
//! (a toast under an unregistered id is dropped silently). Elsewhere the
//! plugin shows it, without a click action.
//!
//! Always the GUI subsystem, debug builds too: a launcher must not open a
//! console window. Daemon diagnostics go to its log file.
#![windows_subsystem = "windows"]

use sambl_natives::daemon_log;
use sambl_natives::health::{self, Probe};
use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

/// Event the UI listens for when a notification is clicked; payload: its target.
#[cfg_attr(not(windows), allow(dead_code))]
const NOTIFICATION_CLICK_EVENT: &str = "sambl://notification-click";

/// Must match `DEFAULT_DAEMON` in `packages/ui/src/daemon.ts`.
const DAEMON_PORT: u16 = 4499;

/// `--project .` keys the same journal and log as `sambl daemon start` run
/// without `--project` (`project_key` hashes the argument, not the path).
const PROJECT: &str = ".";

fn main() {
    let token = sambl_natives::token::load_or_create(&sambl_natives::data_dir()).ok();
    tauri::Builder::default()
        // First: a second launch exits here and focuses the first window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main(app)
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(daemon_token(token))
        .invoke_handler(tauri::generate_handler![notify_agent, clipboard_files])
        .setup(|app| {
            #[cfg(any(windows, target_os = "linux"))]
            if !cfg!(debug_assertions) {
                // Best effort: without it links just do not reach the app.
                let _ = app.deep_link().register_all();
            }
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |_| focus_main(&handle));
            let app = app.handle().clone();
            std::thread::spawn(move || ensure_daemon(&app));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("sambl shell failed to start");
}

/// Bring the main window to the front.
fn focus_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Paths of the files copied in Explorer (the clipboard's CF_HDROP list),
/// empty when it holds none. tauri-plugin-clipboard-manager 2.3 reads only
/// text and images, so Ctrl+V in a pane asks here first (packages/ui
/// clipboard.ts).
#[tauri::command]
fn clipboard_files() -> Vec<String> {
    #[cfg(windows)]
    {
        clipboard_win::get_clipboard(clipboard_win::formats::FileList).unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Show one agent or brief notification; a click focuses the window and
/// tells the UI which terminal or brief to open (`target` is the UI's own
/// JSON, passed back as is).
#[tauri::command]
fn notify_agent(
    app: tauri::AppHandle,
    title: String,
    body: String,
    target: String,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use tauri::Emitter;
        use tauri_winrt_notification::Toast;
        let clicked = app.clone();
        Toast::new(Toast::POWERSHELL_APP_ID)
            .title(&title)
            .text1(&body)
            .on_activated(move |_| {
                focus_main(&clicked);
                let _ = clicked.emit(NOTIFICATION_CLICK_EVENT, target.clone());
                Ok(())
            })
            .show()
            .map_err(|error| error.to_string())
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_notification::NotificationExt;
        let _ = target;
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .show()
            .map_err(|error| error.to_string())
    }
}

/// Puts the daemon's API token where `packages/ui/src/daemon.ts`
/// (`daemonToken`) looks first. Main frame only: no embedded frame gets it.
fn daemon_token<R: Runtime>(token: Option<String>) -> TauriPlugin<R> {
    // The token is hex (`sambl_natives::token`), so quoting it is enough.
    let script = token
        .filter(|t| t.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(|t| format!("window.__SAMBL_DAEMON_TOKEN__ = \"{t}\";"))
        .unwrap_or_default();
    tauri::plugin::Builder::new("sambl-daemon-token")
        .js_init_script(script)
        .build()
}

/// Start `sambld supervise` unless sambld already serves the port. Racing
/// launches are safe: the second supervisor finds the first one's lock and
/// exits.
fn ensure_daemon(app: &AppHandle) {
    let addr = SocketAddr::from(([127, 0, 0, 1], DAEMON_PORT));
    match health::probe(addr, Duration::from_secs(3)) {
        // A stalled one is still sambld: its supervisor restarts it.
        Probe::Sambld { .. } | Probe::Stalled { .. } => return,
        // Busy or hung: its supervisor (if any) restarts a hung one.
        Probe::NoAnswer => return,
        probe @ Probe::Other(_) if probe.is_older_sambld() => return,
        Probe::Other(answer) => {
            // Not sambld: a daemon could not bind the port anyway.
            app.dialog()
                .message(format!(
                    "Another program listens on 127.0.0.1:{DAEMON_PORT}, so Sambl cannot start its \
                     daemon there. Stop that program, then start Sambl again.\n\nIt answered: {answer}"
                ))
                .title("Sambl")
                .kind(MessageDialogKind::Error)
                .show(|_| {});
            return;
        }
        Probe::Down => {}
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let daemon = exe.with_file_name(format!("sambld{}", std::env::consts::EXE_SUFFIX));
    if !daemon.is_file() {
        return; // UI shows offline; nothing to launch.
    }
    let mut cmd = Command::new(&daemon);
    cmd.args([
        "supervise",
        "--project",
        PROJECT,
        "--port",
        &DAEMON_PORT.to_string(),
    ]);
    // A shortcut's working directory is arbitrary; runs carry their own root.
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        cmd.current_dir(home);
    }
    let log = daemon_log::log_path(PROJECT);
    if let Ok(mut child) = daemon_log::spawn_detached(&mut cmd, &log) {
        // Reap it whenever it ends; the shell never waits for it.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}
