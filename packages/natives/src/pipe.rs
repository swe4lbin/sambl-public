//! Local IPC carrier: named pipe on Windows, socket namespace/file
//! elsewhere. One framing (wire codec), one dispatch (daemon) — the
//! carrier is the only platform-specific piece, via `interprocess`.

use interprocess::local_socket::{
    traits::ListenerExt as _, ConnectOptions, GenericNamespaced, ListenerOptions, ToNsName,
};
use std::io::{BufRead, BufReader, Write};

/// Socket/pipe name for a project. Same derivation everywhere so any
/// client can find its daemon without discovery.
pub fn pipe_name(project: &str) -> String {
    format!("sambl-{}", super::project_key(project))
}

/// Accept loop. One frame in, one frame out per line; a client that
/// disconnects ends its turn and the next connection continues.
/// Runs forever — spawn on a dedicated thread.
pub fn serve(name: &str, mut handle: impl FnMut(&str) -> Option<String>) -> ! {
    loop {
        if let Err(e) = serve_once(name, &mut handle) {
            eprintln!("pipe {name}: {e}");
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}

fn serve_once(name: &str, handle: &mut impl FnMut(&str) -> Option<String>) -> std::io::Result<()> {
    let owned = name.to_string();
    let ns = ToNsName::to_ns_name::<GenericNamespaced>(owned.as_str())?;
    let listener = ListenerOptions::new().name(ns.borrow()).create_sync()?;
    for conn in listener.incoming() {
        let conn = match conn {
            Ok(c) => c,
            Err(e) => {
                eprintln!("pipe accept {name}: {e}");
                continue;
            }
        };
        let mut reader = BufReader::new(conn);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if line.trim().is_empty() {
                continue;
            }
            if let Some(out) = handle(line.trim_end()) {
                // A client gone before its answer ends its own turn only:
                // failing here would drop the listener, and with it the
                // next client already connected.
                let conn = reader.get_mut();
                if let Err(e) = writeln!(conn, "{out}").and_then(|()| conn.flush()) {
                    eprintln!("pipe {name}: answer not delivered: {e}");
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Single round trip for clients and tests.
pub fn transact(name: &str, frame: &str) -> std::io::Result<String> {
    let owned = name.to_string();
    let ns = ToNsName::to_ns_name::<GenericNamespaced>(owned.as_str())?;
    let mut client = ConnectOptions::new().name(ns.borrow()).connect_sync()?;
    writeln!(client, "{frame}")?;
    client.flush()?;
    let mut line = String::new();
    BufReader::new(client).read_line(&mut line)?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client that leaves before its answer (os error 232 on the
    /// server's write) ends only its own connection: the next client,
    /// already connected and waiting, still gets its answer.
    #[test]
    fn a_client_gone_before_its_answer_does_not_drop_the_next_one() {
        let name = format!("sambl-test-gone-{}", std::process::id());
        let serve_name = name.clone();
        std::thread::spawn(move || {
            serve(&serve_name, |frame| {
                if frame == "slow" {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                Some(format!("answer {frame}"))
            })
        });
        let ns = ToNsName::to_ns_name::<GenericNamespaced>(name.as_str()).unwrap();
        let started = std::time::Instant::now();
        let mut gone = loop {
            match ConnectOptions::new().name(ns.borrow()).connect_sync() {
                Ok(client) => break client,
                Err(error) => {
                    assert!(
                        started.elapsed() < std::time::Duration::from_secs(10),
                        "pipe never came up: {error}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        };
        writeln!(gone, "slow").unwrap();
        gone.flush().unwrap();
        drop(gone);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(transact(&name, "next").unwrap().trim_end(), "answer next");
    }
}
