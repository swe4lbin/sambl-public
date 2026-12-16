//! Stamps the short Git commit into `SAMBL_COMMIT` for the daemon's start
//! line. Reruns only when HEAD or the checked-out branch moves
//! (`src/build_stamp.rs`), or when a private-build part comes or goes.
//!
//! Private-build parts, each compiled when its source is in the tree; the
//! public export leaves the files out (scripts/public-export/private-paths.txt)
//! and its build has neither (`SAMBL_PUBLIC_BUILD=1` builds that variant from
//! the private tree):
//! - `cfg(sambl_check_host)`: the remote check host (`src/check_host/`,
//!   ADR-007); without it every check runs on this PC (`check_host_off.rs`).
//! - `cfg(sambl_cloud)`: cloud workers and their pushes (`src/cloud*.rs`,
//!   `git_credentials.rs`, `credential_holds.rs`, ADR-009); without them every
//!   stage runs on this PC (`cloud_off.rs`).

use std::path::Path;
use std::process::Command;

#[path = "src/build_stamp.rs"]
mod build_stamp;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The private-build parts: the cfg and the file that marks it present.
const PARTS: [(&str, &str); 2] = [
    ("sambl_check_host", "src/check_host/mod.rs"),
    ("sambl_cloud", "src/cloud.rs"),
];

fn main() {
    // A folder both trees have: the script reruns when a part comes or goes.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed=SAMBL_PUBLIC_BUILD");
    let public = std::env::var_os("SAMBL_PUBLIC_BUILD").is_some_and(|v| v == "1");
    for (cfg, file) in PARTS {
        println!("cargo::rustc-check-cfg=cfg({cfg})");
        if !public && Path::new(file).exists() {
            println!("cargo::rustc-cfg={cfg}");
        }
    }
    let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=SAMBL_COMMIT={commit}");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/build_stamp.rs");
    let (Some(dir), Some(common)) = (
        git(&["rev-parse", "--path-format=absolute", "--git-dir"]),
        git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]),
    ) else {
        return;
    };
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    for path in build_stamp::watched_paths(Path::new(&dir), Path::new(&common), branch.as_deref()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
