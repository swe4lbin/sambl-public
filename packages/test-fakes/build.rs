//! Compiles `src/fake_agent.rs` once into `$OUT_DIR/fakebin` as `omp`,
//! `claude` and `codex` (plus the platform's exe suffix), and
//! `src/fake_ssh.rs` as `ssh` (with `cfg(sambl_check_host)`: the check
//! host's fakes are private-build parts, left out of the public export like
//! the check host itself; `SAMBL_PUBLIC_BUILD=1` builds without them), and
//! exports the folder as `SAMBL_FAKE_BIN_DIR`. Only test builds depend on
//! this crate.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/fake_agent.rs");
    println!("cargo:rerun-if-changed=src/fake_cloud.rs");
    println!("cargo:rerun-if-changed=src/fake_ssh.rs");
    println!("cargo:rerun-if-changed=src/fake_remote");
    // A folder both trees have: the script reruns when the fake ssh comes or goes.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed=SAMBL_PUBLIC_BUILD");
    println!("cargo::rustc-check-cfg=cfg(sambl_check_host)");
    let public = std::env::var_os("SAMBL_PUBLIC_BUILD").is_some_and(|v| v == "1");
    let check_host = !public && std::path::Path::new("src/fake_ssh.rs").exists();
    if check_host {
        println!("cargo::rustc-cfg=sambl_check_host");
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let bin = out.join("fakebin");
    std::fs::create_dir_all(&bin).expect("create fakebin");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let suffix = std::env::consts::EXE_SUFFIX;
    let built = out.join(format!("sambl-fake-agent{suffix}"));
    let status = Command::new(rustc)
        .args(["--edition", "2021", "--crate-type", "bin", "--crate-name"])
        .args([
            "sambl_fake_agent",
            "-C",
            "opt-level=1",
            "-C",
            "debuginfo=0",
            "-o",
        ])
        .arg(&built)
        .arg("src/fake_agent.rs")
        .status()
        .expect("run rustc for the fake agent");
    assert!(status.success(), "rustc failed to build the fake agent");
    for name in ["omp", "claude", "codex"] {
        let target = bin.join(format!("{name}{suffix}"));
        // Replace, don't overwrite in place: a fake left running by an
        // earlier test run may still hold the old file open.
        // If it is still locked, keep the old copy of the same program.
        let _ = std::fs::remove_file(&target);
        if let Err(error) = std::fs::copy(&built, &target) {
            assert!(target.is_file(), "copy fake agent to {target:?}: {error}");
            println!("cargo:warning=kept the running fake {name}: {error}");
        }
    }
    if check_host {
        let built_ssh = out.join(format!("sambl-fake-ssh{suffix}"));
        let status = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition", "2021", "--crate-type", "bin", "--crate-name"])
            .args([
                "sambl_fake_ssh",
                "-C",
                "opt-level=1",
                "-C",
                "debuginfo=0",
                "-o",
            ])
            .arg(&built_ssh)
            .arg("src/fake_ssh.rs")
            .status()
            .expect("run rustc for the fake ssh");
        assert!(status.success(), "rustc failed to build the fake ssh");
        let target = bin.join(format!("ssh{suffix}"));
        let _ = std::fs::remove_file(&target);
        if let Err(error) = std::fs::copy(&built_ssh, &target) {
            assert!(target.is_file(), "copy fake ssh to {target:?}: {error}");
            println!("cargo:warning=kept the running fake ssh: {error}");
        }
    }
    println!("cargo:rustc-env=SAMBL_FAKE_BIN_DIR={}", bin.display());
}
