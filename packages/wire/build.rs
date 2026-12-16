//! `cfg(sambl_check_host)`: the remote check host's key parts
//! (`src/check_host.rs`: `CheckHost`'s pinned host key, `CheckHostProbe`,
//! `CheckHostKey`) are compiled when their source is in the tree. The private
//! build has them; the public export leaves the file out
//! (scripts/public-export/private-paths.txt) and builds without them, so its
//! generated schema and TS have no check host keys. `SAMBL_PUBLIC_BUILD=1`
//! builds the public variant from the private tree.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(sambl_check_host)");
    // A folder both trees have: the script reruns when the file comes or goes.
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rerun-if-env-changed=SAMBL_PUBLIC_BUILD");
    let public = std::env::var_os("SAMBL_PUBLIC_BUILD").is_some_and(|v| v == "1");
    if !public && std::path::Path::new("src/check_host.rs").exists() {
        println!("cargo::rustc-cfg=sambl_check_host");
    }
}
