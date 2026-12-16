//! `cfg(sambl_autostart)`: the opt-in start at sign-in (`src/autostart.rs`)
//! is compiled when its source is in the tree. The private build has it; the
//! public export leaves the file out (scripts/public-export/private-paths.txt)
//! and builds without it. Nothing else changes between the two builds.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(sambl_autostart)");
    // A folder both trees have: the script reruns when the file comes or goes.
    println!("cargo::rerun-if-changed=src");
    // `SAMBL_PUBLIC_BUILD=1` builds the public variant from the private tree.
    println!("cargo::rerun-if-env-changed=SAMBL_PUBLIC_BUILD");
    let public = std::env::var_os("SAMBL_PUBLIC_BUILD").is_some_and(|v| v == "1");
    if !public && std::path::Path::new("src/autostart.rs").exists() {
        println!("cargo::rustc-cfg=sambl_autostart");
    }
}
