//! `sambl scratch`: the scratch folders of the daemon's panes and the Sambl
//! test folders under `%TEMP%` (docs/daemon-ops.md, "Scratch"). `list`
//! shows them with their owners and sizes; `clean` removes what the
//! janitor would (owner ended, or test process gone and a day old), a dry
//! run unless `--apply`. Removal goes through the same marker-checked,
//! link-safe function as the daemon's janitor.

use super::{fail, has_flag, rpc_result, take_flag, Common};
use sambl_natives::scratch::{self as ns, Proof, Removal};
use sambl_wire::{ScratchEntry, ScratchListing};
use std::path::{Path, PathBuf};

mod legacy_clean;

pub(crate) const SCRATCH_USAGE: &[&str] = &[
    "  sambl scratch list [--temp] [--json] [common]  (every pane's scratch folder (SAMBL_SCRATCH_DIR) with its owner, size and whether the janitor removes it; --temp adds the Sambl test folders under %TEMP% and counts the unmarked ones, which are never removed automatically)",
    "  sambl scratch clean [--owner <pane id>] [--temp] [--apply] [--json] [common]  (what the janitor would remove: folders whose owner ended and, with --temp, marked test folders whose process is gone and that are a day old. A dry run unless --apply; --owner limits it to one owner)",
    "  sambl scratch clean --temp --legacy [--older-than <days, default 2>] [--size-limit <seconds, default 120>] [--list] [--apply] [--json]  (one-time cleanup of UNMARKED %TEMP%\\sambl-* folders from before markers: only known Sambl test/worker names, unchanged for --older-than days, no running process in the name, no link, no registered worktree of a live repo. Works without the daemon. A dry run with sizes per kind unless --apply; every removal is logged to removals.log)",
];

fn gib(bytes: u64) -> String {
    format!("{:.2} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// The entry's size: the daemon's last measurement, else measured here.
fn size_of(entry: &ScratchEntry) -> u64 {
    entry
        .bytes
        .unwrap_or_else(|| ns::tree_size_link_safe(Path::new(&entry.path)))
}

fn listing(common: &Common, temp: bool) -> ScratchListing {
    let result = rpc_result(
        common,
        serde_json::json!({"kind": "scratch-list", "temp": temp}),
    );
    serde_json::from_value(result)
        .unwrap_or_else(|error| fail(&format!("bad scratch-list reply: {error}")))
}

pub(crate) fn cmd_scratch(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("scratch needs list|clean"));
    let temp = has_flag(&rest, "--temp");
    match sub {
        "list" => {
            let mut listing = listing(&common, temp);
            for entry in &mut listing.entries {
                entry.bytes = Some(size_of(entry));
            }
            if common.json {
                println!("{}", serde_json::to_string(&listing).unwrap_or_default());
                std::process::exit(0);
            }
            print_listing(&listing);
            std::process::exit(0);
        }
        "clean" if has_flag(&rest, "--legacy") => {
            if !temp {
                fail("--legacy cleans the temp folder: use `sambl scratch clean --temp --legacy`");
            }
            legacy_clean::clean_legacy(&common, &rest)
        }
        "clean" => {
            let owner = take_flag(&rest, "--owner", false);
            let apply = has_flag(&rest, "--apply");
            let listing = listing(&common, temp);
            let chosen: Vec<&ScratchEntry> = listing
                .entries
                .iter()
                .filter(|entry| entry.removable)
                .filter(|entry| owner.as_deref().is_none_or(|owner| entry.owner == owner))
                .collect();
            if let Some(owner) = owner.as_deref() {
                if let Some(kept) = listing
                    .entries
                    .iter()
                    .find(|entry| entry.owner == owner && !entry.removable)
                {
                    eprintln!("{owner}: kept ({})", kept.reason);
                }
            }
            let mut total = 0u64;
            let mut results = Vec::new();
            for entry in &chosen {
                let bytes = size_of(entry);
                total += bytes;
                let outcome = if apply {
                    match remove(&listing, entry) {
                        Ok(()) => "removed".to_string(),
                        Err(error) => error,
                    }
                } else {
                    "would remove".to_string()
                };
                results.push(serde_json::json!({
                    "path": entry.path, "owner": entry.owner, "kind": entry.kind,
                    "bytes": bytes, "reason": entry.reason, "outcome": outcome,
                }));
                if !common.json {
                    println!(
                        "{outcome}: {} ({}, {}, {}): {}",
                        entry.path,
                        entry.owner,
                        entry.kind,
                        gib(bytes),
                        entry.reason
                    );
                }
            }
            if common.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "dry_run": !apply, "entries": results, "total_bytes": total,
                        "legacy_unmarked": listing.legacy.len(),
                    })
                );
            } else {
                println!(
                    "{} folder(s), {}{}",
                    chosen.len(),
                    gib(total),
                    if apply {
                        String::new()
                    } else {
                        " (dry run; --apply removes them)".into()
                    }
                );
                if !listing.legacy.is_empty() {
                    println!(
                        "{} unmarked {}\\sambl-* folder(s) are never removed by the janitor: `sambl scratch clean --temp --legacy` lists the old ones it may remove",
                        listing.legacy.len(),
                        std::env::temp_dir().display()
                    );
                }
            }
            std::process::exit(0);
        }
        _ => fail(&format!("unknown scratch subcommand '{sub}'")),
    }
}

/// Remove one entry the daemon judged removable, with the same checks as
/// its janitor (marker naming the owner, allowed roots, no links followed).
fn remove(listing: &ScratchListing, entry: &ScratchEntry) -> Result<(), String> {
    let roots: Vec<PathBuf> = listing.allowed_roots.iter().map(PathBuf::from).collect();
    let protected: Vec<PathBuf> = listing.protected.iter().map(PathBuf::from).collect();
    let log = PathBuf::from(&listing.log_file);
    let reason = format!("sambl scratch clean: {}", entry.reason);
    ns::remove_owned(
        Path::new(&entry.path),
        &Removal {
            allowed_roots: &roots,
            protected: &protected,
            proof: Proof::Marker {
                owner: Some(&entry.owner),
            },
            reason: &reason,
            log_file: (!listing.log_file.is_empty()).then_some(log.as_path()),
        },
    )
    .map(|_| ())
    .map_err(|error| format!("not removed ({error})"))
}

fn print_listing(listing: &ScratchListing) {
    println!("Scratch root: {}", listing.root);
    if listing.entries.is_empty() {
        println!("No scratch folders.");
    }
    let mut total = 0u64;
    let mut removable = 0u64;
    for entry in &listing.entries {
        let bytes = entry.bytes.unwrap_or(0);
        total += bytes;
        if entry.removable {
            removable += bytes;
        }
        println!(
            "{:>10}  {:<14} {:<28} {}{}  [{}]",
            gib(bytes),
            entry.kind,
            entry.owner,
            if entry.removable { "REMOVABLE " } else { "" },
            entry.path,
            entry.reason
        );
    }
    println!(
        "Total {} in {} folder(s); the janitor removes {}",
        gib(total),
        listing.entries.len(),
        gib(removable)
    );
    if !listing.legacy.is_empty() {
        let legacy: u64 = listing
            .legacy
            .iter()
            .map(|path| ns::tree_size_link_safe(Path::new(path)))
            .sum();
        println!(
            "{} unmarked sambl-* folder(s) in the temp folder, {}: never removed automatically (`sambl scratch clean --temp --legacy` removes the old ones on request)",
            listing.legacy.len(),
            gib(legacy)
        );
    }
}
