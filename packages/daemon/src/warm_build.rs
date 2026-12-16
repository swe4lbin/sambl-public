//! Warm Rust builds for check commands (docs/fast-checks.md, sections 3c
//! and 11; docs/daemon-ops.md, "Warm Rust build").
//!
//! A fresh checkout's first cargo command compiled the whole graph (about
//! 200 crates, 6-7 minutes at `-j 2`), though almost all of it is crates.io
//! dependencies built from the same `~/.cargo/registry` sources every time.
//! So a check command run on this PC gets sccache as `RUSTC_WRAPPER`, with
//! one cache folder for every checkout and a size cap: the dependencies come
//! out of the cache, and the workspace's own crates still compile
//! (incrementally) in the checkout's own `target`, so where cargo puts its
//! binaries does not change (kn-80948).
//!
//! - Each command gets a sccache server of its own (`SCCACHE_SERVER_PORT`,
//!   a port that was free): the server runs the compilers, so it starts in
//!   the command's job, its rustc processes count against the check's
//!   memory cap, and it dies with the command like everything else the
//!   command started. No server of one check ever compiles for another.
//! - sccache keeps the folder under `SCCACHE_CACHE_SIZE` itself (least
//!   recently used out first). The sweep deletes the folder when the warm
//!   build is off, when free space runs short, or when it grew past its cap
//!   by a quarter, but only while no check runs; a check that starts while
//!   it goes runs without the warm build (`Daemon::warm_build`).
//! - Commands on a check host never get it: it is local only.
//! - Off when sccache is not found, when the daemon has a `RUSTC_WRAPPER`
//!   of its own, with `warm_build_mb` 0, and under test unless the test
//!   gives a wrapper (`Daemon::set_warm_build_wrapper`).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use sambl_wire::GlobalSettings;

use crate::Daemon;

/// The cache folders' parent under the worktree root.
pub(crate) const WARM_BUILD_DIR: &str = "sambl-warm-build";

/// The warm build a check's local commands get.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WarmBuild {
    /// sccache.
    pub(crate) wrapper: PathBuf,
    /// Its cache folder (`SCCACHE_DIR`).
    pub(crate) dir: PathBuf,
    /// Most MiB the cache holds (`SCCACHE_CACHE_SIZE`).
    pub(crate) cap_mb: u64,
}

/// Whether a check gets the warm build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Warm {
    On(WarmBuild),
    /// Off, and why, for its log ("" = nothing worth a line: under test).
    Off(String),
}

impl Warm {
    /// The variables a command gets; `port` is its sccache server's (`None`:
    /// sccache's default port).
    pub(crate) fn vars(&self, port: Option<u16>) -> Vec<(&'static str, OsString)> {
        let Warm::On(warm) = self else {
            return Vec::new();
        };
        let mut vars = vec![
            ("RUSTC_WRAPPER", warm.wrapper.clone().into_os_string()),
            ("SCCACHE_DIR", warm.dir.clone().into_os_string()),
            ("SCCACHE_CACHE_SIZE", format!("{}M", warm.cap_mb).into()),
        ];
        if let Some(port) = port {
            vars.push(("SCCACHE_SERVER_PORT", port.to_string().into()));
        }
        vars
    }

    /// The check log's line on it ("" when off without a reason).
    pub(crate) fn describe(&self) -> String {
        match self {
            Warm::On(warm) => format!(
                "# warm Rust build: RUSTC_WRAPPER={} with its cache in {} (at most {} MiB), a sccache server per command (docs/daemon-ops.md, \"Warm Rust build\")\n",
                warm.wrapper.display(),
                warm.dir.display(),
                warm.cap_mb
            ),
            Warm::Off(why) if why.is_empty() => String::new(),
            Warm::Off(why) => format!("# warm Rust build: {why}\n"),
        }
    }
}

/// What decides a check's warm build, besides the settings.
pub(crate) struct Inputs {
    /// sccache, if found.
    pub(crate) wrapper: Option<PathBuf>,
    /// The daemon's own `RUSTC_WRAPPER` (kept: the user set it).
    pub(crate) inherited: Option<OsString>,
    /// The cache folder when `warm_build_dir` is unset.
    pub(crate) default_dir: PathBuf,
    /// The sweep is deleting the cache folder right now.
    pub(crate) trimming: bool,
}

/// The cache folder `settings` name, else `default_dir`.
pub(crate) fn dir_of(settings: &GlobalSettings, default_dir: &Path) -> PathBuf {
    settings
        .warm_build_dir
        .as_deref()
        .filter(|dir| !dir.trim().is_empty())
        .map_or_else(|| default_dir.to_path_buf(), PathBuf::from)
}

/// The warm build a check started now gets.
pub(crate) fn resolve(settings: &GlobalSettings, inputs: Inputs) -> Warm {
    let cap_mb = settings.warm_build_mb();
    if cap_mb == 0 {
        return Warm::Off("off (warm_build_mb 0)".into());
    }
    if let Some(own) = inputs.inherited.filter(|own| !own.is_empty()) {
        return Warm::Off(format!(
            "off: the daemon's own RUSTC_WRAPPER={} is kept",
            own.to_string_lossy()
        ));
    }
    let Some(wrapper) = inputs.wrapper else {
        return Warm::Off(
            "off: sccache is not on the daemon's PATH or in ~/.cargo/bin (docs/daemon-ops.md, \"Warm Rust build\")"
                .into(),
        );
    };
    let dir = dir_of(settings, &inputs.default_dir);
    if inputs.trimming {
        return Warm::Off(format!(
            "off for this check: its cache {} is being deleted",
            dir.display()
        ));
    }
    Warm::On(WarmBuild {
        wrapper,
        dir,
        cap_mb,
    })
}

/// sccache on `path` (PATH syntax), else in `<cargo_home>/bin`.
pub(crate) fn find_sccache(path: Option<&OsStr>, cargo_home: Option<&Path>) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "sccache.exe"
    } else {
        "sccache"
    };
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| !dir.as_os_str().is_empty())
        .chain(cargo_home.map(|home| home.join("bin")))
        .map(|dir| dir.join(exe))
        .find(|candidate| candidate.is_file())
}

/// `CARGO_HOME`, else `~/.cargo`.
fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
}

/// A local port nothing listens on now, for one command's sccache server;
/// `None` if none could be had (sccache then takes its default).
pub(crate) fn free_port() -> Option<u16> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .ok()
}

/// What the sweep needs to keep the cache folder in bounds.
#[derive(Debug, Clone)]
pub(crate) struct WarmSweep {
    pub(crate) dir: PathBuf,
    /// 0 = the warm build is off.
    pub(crate) cap_bytes: u64,
}

impl WarmSweep {
    /// Why the cache folder, holding `bytes`, goes now (`None`: it stays).
    /// `short_of_space`: free space ran short.
    pub(crate) fn trim_reason(&self, bytes: u64, short_of_space: bool) -> Option<&'static str> {
        if self.cap_bytes == 0 {
            Some("the warm build is off")
        } else if short_of_space {
            Some("free space ran short")
        } else if bytes > self.cap_bytes.saturating_add(self.cap_bytes / 4) {
            Some("it holds more than its cap and a quarter")
        } else {
            None
        }
    }
}

impl Daemon {
    /// Give checks `wrapper` as their sccache (`None`: no warm build),
    /// instead of looking for it (tests, harnesses).
    pub fn set_warm_build_wrapper(&mut self, wrapper: Option<PathBuf>) {
        self.warm_wrapper = Some(wrapper);
    }

    /// The default cache folder: `sambl-warm-build/<instance>` under the
    /// worktree root.
    fn default_warm_dir(&self) -> PathBuf {
        self.worktree_root
            .join(WARM_BUILD_DIR)
            .join(&self.instance_id)
    }

    /// The warm build of a check that starts now (`warm_build`).
    pub(crate) fn warm_build(&self, settings: &GlobalSettings) -> Warm {
        let (wrapper, inherited) = match &self.warm_wrapper {
            Some(given) => (given.clone(), None),
            // A test daemon's checks never look for the machine's sccache.
            None if crate::test_mode::active() => return Warm::Off(String::new()),
            None => (
                find_sccache(std::env::var_os("PATH").as_deref(), cargo_home().as_deref()),
                std::env::var_os("RUSTC_WRAPPER"),
            ),
        };
        let default_dir = self.default_warm_dir();
        let trimming = self.being_removed(&dir_of(settings, &default_dir));
        resolve(
            settings,
            Inputs {
                wrapper,
                inherited,
                default_dir,
                trimming,
            },
        )
    }

    /// The sweep's view of the cache folder.
    pub(crate) fn warm_sweep(&self, settings: &GlobalSettings) -> WarmSweep {
        WarmSweep {
            dir: dir_of(settings, &self.default_warm_dir()),
            cap_bytes: settings.warm_build_mb().saturating_mul(1 << 20),
        }
    }

    /// Whether `path` is, holds or lies in the warm build's cache folder.
    pub(crate) fn touches_warm_dir(&self, path: &Path) -> bool {
        let Ok(settings) = self.journal.global_settings() else {
            return true;
        };
        let dir = dir_of(&settings, &self.default_warm_dir());
        crate::disk::within(path, &dir) || crate::disk::within(&dir, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mb: Option<u64>, dir: Option<&str>) -> GlobalSettings {
        GlobalSettings {
            warm_build_mb: mb,
            warm_build_dir: dir.map(String::from),
            ..GlobalSettings::default()
        }
    }

    fn inputs(wrapper: Option<&str>, inherited: Option<&str>, trimming: bool) -> Inputs {
        Inputs {
            wrapper: wrapper.map(PathBuf::from),
            inherited: inherited.map(OsString::from),
            default_dir: PathBuf::from("root/sambl-warm-build/inst"),
            trimming,
        }
    }

    #[test]
    fn the_warm_build_is_on_with_sccache_found_and_off_for_each_reason() {
        let on = resolve(
            &settings(None, None),
            inputs(Some("bin/sccache"), None, false),
        );
        assert_eq!(
            on,
            Warm::On(WarmBuild {
                wrapper: PathBuf::from("bin/sccache"),
                dir: PathBuf::from("root/sambl-warm-build/inst"),
                cap_mb: sambl_wire::DEFAULT_WARM_BUILD_MB,
            })
        );
        // An empty inherited wrapper is no wrapper.
        assert_eq!(
            resolve(
                &settings(None, None),
                inputs(Some("bin/sccache"), Some(""), false)
            ),
            on
        );
        let given = resolve(
            &settings(Some(1024), Some("D:/warm")),
            inputs(Some("bin/sccache"), None, false),
        );
        let Warm::On(given) = given else {
            panic!("{given:?}")
        };
        assert_eq!((given.dir, given.cap_mb), (PathBuf::from("D:/warm"), 1024));

        let off = |warm: Warm| match warm {
            Warm::Off(why) => why,
            Warm::On(on) => panic!("on: {on:?}"),
        };
        let why = off(resolve(
            &settings(Some(0), None),
            inputs(Some("bin/sccache"), None, false),
        ));
        assert_eq!(why, "off (warm_build_mb 0)");
        let why = off(resolve(
            &settings(None, None),
            inputs(Some("bin/sccache"), Some("my-wrapper"), false),
        ));
        assert!(why.contains("RUSTC_WRAPPER=my-wrapper is kept"), "{why}");
        let why = off(resolve(&settings(None, None), inputs(None, None, false)));
        assert!(why.contains("sccache is not on the daemon's PATH"), "{why}");
        let why = off(resolve(
            &settings(None, None),
            inputs(Some("bin/sccache"), None, true),
        ));
        assert!(why.contains("is being deleted"), "{why}");
    }

    #[test]
    fn commands_get_the_wrapper_cache_cap_and_their_own_server_port() {
        let warm = Warm::On(WarmBuild {
            wrapper: PathBuf::from("bin/sccache"),
            dir: PathBuf::from("cache"),
            cap_mb: 2048,
        });
        let vars = warm.vars(Some(31234));
        let get = |name: &str| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string_lossy().into_owned())
        };
        assert_eq!(get("RUSTC_WRAPPER").as_deref(), Some("bin/sccache"));
        assert_eq!(get("SCCACHE_DIR").as_deref(), Some("cache"));
        assert_eq!(get("SCCACHE_CACHE_SIZE").as_deref(), Some("2048M"));
        assert_eq!(get("SCCACHE_SERVER_PORT").as_deref(), Some("31234"));
        // Never a target dir of its own: cargo keeps the checkout's.
        assert_eq!(get("CARGO_TARGET_DIR"), None);
        assert_eq!(warm.vars(None).len(), 3);
        assert!(warm
            .describe()
            .starts_with("# warm Rust build: RUSTC_WRAPPER=bin"));
        let off = Warm::Off("off (warm_build_mb 0)".into());
        assert!(off.vars(Some(1)).is_empty());
        assert_eq!(off.describe(), "# warm Rust build: off (warm_build_mb 0)\n");
        assert_eq!(Warm::Off(String::new()).describe(), "");
        assert!(free_port().is_some_and(|port| port > 0));
    }

    #[test]
    fn sccache_is_found_on_the_path_first_then_in_cargo_home() {
        let dir = sambl_natives::scratch::TempGuard::unique("warm-build-find");
        let exe = if cfg!(windows) {
            "sccache.exe"
        } else {
            "sccache"
        };
        let on_path = dir.join("tools");
        let home = dir.join("cargo-home");
        std::fs::create_dir_all(&on_path).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let path = std::env::join_paths([dir.join("empty"), on_path.clone()]).unwrap();
        assert_eq!(find_sccache(Some(&path), Some(&home)), None);
        std::fs::write(home.join("bin").join(exe), "").unwrap();
        assert_eq!(
            find_sccache(Some(&path), Some(&home)),
            Some(home.join("bin").join(exe))
        );
        std::fs::write(on_path.join(exe), "").unwrap();
        assert_eq!(
            find_sccache(Some(&path), Some(&home)),
            Some(on_path.join(exe))
        );
        assert_eq!(find_sccache(None, None), None);
    }

    #[test]
    fn the_cache_goes_when_off_short_of_space_or_well_past_its_cap() {
        let sweep = |mb: u64| WarmSweep {
            dir: PathBuf::from("cache"),
            cap_bytes: mb << 20,
        };
        assert_eq!(
            sweep(0).trim_reason(1, false),
            Some("the warm build is off")
        );
        assert_eq!(
            sweep(100).trim_reason(1, true),
            Some("free space ran short")
        );
        assert_eq!(sweep(100).trim_reason(125 << 20, false), None);
        assert_eq!(
            sweep(100).trim_reason((125 << 20) + 1, false),
            Some("it holds more than its cap and a quarter")
        );
    }
}
