//! `cfg(sambl_autostart)`: the `sambl daemon autostart` command
//! (`src/autostart.rs`, over `sambl_natives::autostart`) is compiled when its
//! source is in the tree. The private build has it; the public export leaves
//! it out (scripts/public-export/private-paths.txt, together with the natives
//! module) and builds without it. The cfg also applies to the integration
//! tests of this package.
//!
//! `cfg(sambl_check_host)`: the `sambl check-host` and `sambl workspace
//! check-host` commands (`src/check_host.rs`, the remote check host of
//! ADR-007), the same way: private build only.
//!
//! `SAMBL_PUBLIC_BUILD=1` builds the public variant from the private tree.

/// The private-build parts: the cfg and the file that marks it present.
const PARTS: [(&str, &str); 2] = [
    ("sambl_autostart", "src/autostart.rs"),
    ("sambl_check_host", "src/check_host.rs"),
];

fn main() {
    // A folder both trees have: the script reruns when a file comes or goes.
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rerun-if-env-changed=SAMBL_PUBLIC_BUILD");
    let public = std::env::var_os("SAMBL_PUBLIC_BUILD").is_some_and(|v| v == "1");
    for (cfg, file) in PARTS {
        println!("cargo::rustc-check-cfg=cfg({cfg})");
        if !public && std::path::Path::new(file).exists() {
            println!("cargo::rustc-cfg={cfg}");
        }
    }
}
