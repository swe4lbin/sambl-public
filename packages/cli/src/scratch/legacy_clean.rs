//! `sambl scratch clean --temp --legacy`: the one-time, user-run cleanup
//! of unmarked `%TEMP%\sambl-*` folders from before scratch markers
//! (docs/daemon-ops.md, "Scratch"). The rules live in
//! [`sambl_natives::scratch::legacy`]; this lists and sizes what qualifies
//! (a dry run) or removes it through `remove_owned` with
//! `Proof::LegacyTemp`. It never contacts the daemon.

use super::{fail, gib, has_flag, take_flag, Common};
use sambl_natives::scratch::{self as ns, legacy, Proof, Removal};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Days a legacy folder must be unchanged by default.
const MIN_DAYS: f64 = 2.0;

/// Seconds a dry run spends measuring sizes by default.
const SIZE_SECONDS: u64 = 120;

/// `removals.log` next to the daemon's scratch roots: the worktree root
/// as the daemon picks it (packages/daemon/src/disk.rs), without asking
/// the daemon, so this works while it is down.
fn removal_log() -> PathBuf {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(|value| PathBuf::from(value.to_string_lossy().trim()))
            .filter(|path| path.has_root())
    };
    let root = absolute("SAMBL_WORKTREE_ROOT").or_else(|| {
        if cfg!(windows) {
            absolute("LOCALAPPDATA").map(|local| local.join("Sambl").join("worktrees"))
        } else {
            absolute("XDG_STATE_HOME")
                .or_else(|| absolute("HOME").map(|home| home.join(".local").join("state")))
                .map(|state| state.join("sambl").join("worktrees"))
        }
    });
    root.unwrap_or_else(std::env::temp_dir)
        .join("sambl-scratch")
        .join("removals.log")
}

/// The short reason a legacy folder stays, for the summary.
fn kept_label(refusal: &ns::Refusal) -> &'static str {
    match refusal {
        ns::Refusal::Legacy(why) => why.label(),
        ns::Refusal::Protected(_) => "protected place",
        ns::Refusal::Missing => "gone",
        _ => "refused",
    }
}

/// Per kind: folders, bytes measured, folders not (fully) measured.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct KindTotal {
    count: usize,
    bytes: u64,
    unmeasured: usize,
}

type Sizes = HashMap<PathBuf, (u64, bool)>;

/// Group the removable folders by kind and the kept ones by reason.
fn summary(
    candidates: &[legacy::Candidate],
    sizes: &Sizes,
) -> (
    BTreeMap<&'static str, KindTotal>,
    BTreeMap<&'static str, usize>,
) {
    let mut kinds = BTreeMap::<&'static str, KindTotal>::new();
    let mut kept = BTreeMap::<&'static str, usize>::new();
    for candidate in candidates {
        match &candidate.verdict {
            Ok(()) => {
                let total = kinds.entry(candidate.label.unwrap_or("?")).or_default();
                total.count += 1;
                match sizes.get(&candidate.path) {
                    Some(&(bytes, complete)) => {
                        total.bytes += bytes;
                        if !complete {
                            total.unmeasured += 1;
                        }
                    }
                    None => total.unmeasured += 1,
                }
            }
            Err(why) => *kept.entry(kept_label(why)).or_default() += 1,
        }
    }
    (kinds, kept)
}

fn parse_days(rest: &[String]) -> f64 {
    take_flag(rest, "--older-than", false)
        .map(|value| {
            value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|days| days.is_finite() && *days >= 0.0)
                .unwrap_or_else(|| fail("--older-than takes a number of days"))
        })
        .unwrap_or(MIN_DAYS)
}

pub(crate) fn clean_legacy(common: &Common, rest: &[String]) -> ! {
    let days = parse_days(rest);
    let size_seconds = take_flag(rest, "--size-limit", false)
        .map(|value| {
            value
                .trim()
                .parse::<u64>()
                .unwrap_or_else(|_| fail("--size-limit takes seconds"))
        })
        .unwrap_or(SIZE_SECONDS);
    let apply = has_flag(rest, "--apply");
    let list = has_flag(rest, "--list");
    let min_age = Duration::from_secs_f64(days * 86_400.0);
    let temp = std::env::temp_dir();
    let scan = legacy::scan(&temp, min_age);
    let log = removal_log();
    let mut sizes = Sizes::new();
    let mut outcomes = HashMap::new();
    let mut freed = 0u64;
    let mut failed = 0usize;
    let removable = || scan.candidates.iter().filter(|c| c.verdict.is_ok());
    if apply {
        let roots = [temp.clone()];
        for candidate in removable() {
            let outcome = match ns::remove_owned(
                &candidate.path,
                &Removal {
                    allowed_roots: &roots,
                    protected: &scan.link_targets,
                    proof: Proof::LegacyTemp { min_age },
                    reason: "sambl scratch clean --temp --legacy",
                    log_file: Some(&log),
                },
            ) {
                Ok(done) => {
                    freed += done.bytes;
                    sizes.insert(candidate.path.clone(), (done.bytes, true));
                    "removed".to_string()
                }
                Err(error) => {
                    failed += 1;
                    format!("not removed ({error})")
                }
            };
            if !common.json && (list || outcome != "removed") {
                println!("{outcome}: {}", candidate.path.display());
            }
            outcomes.insert(candidate.path.clone(), outcome);
        }
    } else {
        let deadline = Instant::now() + Duration::from_secs(size_seconds);
        for candidate in removable() {
            if Instant::now() >= deadline {
                break;
            }
            sizes.insert(
                candidate.path.clone(),
                legacy::size_until(&candidate.path, deadline),
            );
        }
    }
    let (kinds, kept) = summary(&scan.candidates, &sizes);
    let count: usize = kinds.values().map(|total| total.count).sum();
    let bytes: u64 = kinds.values().map(|total| total.bytes).sum();
    let unmeasured: usize = kinds.values().map(|total| total.unmeasured).sum();
    let code = i32::from(failed > 0);
    if common.json {
        let entries: Vec<serde_json::Value> = scan
            .candidates
            .iter()
            .map(|candidate| {
                let size = sizes.get(&candidate.path);
                serde_json::json!({
                    "path": candidate.path.to_string_lossy(),
                    "kind": candidate.label,
                    "removable": candidate.verdict.is_ok(),
                    "reason": candidate.verdict.as_ref().err().map(ToString::to_string),
                    "bytes": size.map(|size| size.0),
                    "size_complete": size.map(|size| size.1),
                    "outcome": outcomes.get(&candidate.path),
                })
            })
            .collect();
        let per_kind: Vec<serde_json::Value> = kinds
            .iter()
            .map(|(label, total)| {
                serde_json::json!({
                    "kind": label, "count": total.count, "bytes": total.bytes,
                    "unmeasured": total.unmeasured,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "dry_run": !apply, "temp": temp.to_string_lossy(), "older_than_days": days,
                "removable": count, "bytes": bytes, "unmeasured": unmeasured,
                "freed_bytes": freed, "failed": failed, "kinds": per_kind, "kept": kept,
                "log_file": log.to_string_lossy(), "entries": entries,
            })
        );
        std::process::exit(code);
    }
    if list && !apply {
        for candidate in &scan.candidates {
            match &candidate.verdict {
                Ok(()) => {
                    let size = sizes.get(&candidate.path).map_or_else(
                        || "not measured".to_string(),
                        |&(bytes, complete)| {
                            format!("{}{}", gib(bytes), if complete { "" } else { "+" })
                        },
                    );
                    println!("would remove: {} ({size})", candidate.path.display());
                }
                Err(why) => println!("kept: {} ({why})", candidate.path.display()),
            }
        }
    }
    println!(
        "Unmarked sambl-* folders in {} unchanged for {days} day(s):",
        temp.display()
    );
    for (label, total) in &kinds {
        let partial = if total.unmeasured > 0 {
            format!(" ({} not fully measured)", total.unmeasured)
        } else {
            String::new()
        };
        println!(
            "  {label:<32} {:>6} folder(s) {:>11}{partial}",
            total.count,
            gib(total.bytes)
        );
    }
    println!("Total {count} folder(s), {}", gib(bytes));
    if unmeasured > 0 {
        println!(
            "Sizes are partial: {unmeasured} folder(s) not fully measured within {size_seconds} s (--size-limit raises it)"
        );
    }
    if !kept.is_empty() {
        let kept: Vec<String> = kept
            .iter()
            .map(|(label, n)| format!("{n} {label}"))
            .collect();
        println!("Kept: {} (--list shows each)", kept.join(", "));
    }
    if apply {
        println!(
            "Freed {}; {failed} not removed; logged to {}",
            gib(freed),
            log.display()
        );
    } else {
        println!(
            "Dry run; --apply removes them (each logged to {})",
            log.display()
        );
    }
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_summary_groups_by_kind_and_reason() {
        let candidate = |path: &str, label, verdict| legacy::Candidate {
            path: PathBuf::from(path),
            label,
            verdict,
        };
        let young = ns::Refusal::Legacy(legacy::LegacyRefusal::Young(Duration::ZERO));
        let candidates = vec![
            candidate("a", Some("sambl-wt-*"), Ok(())),
            candidate("b", Some("sambl-wt-*"), Ok(())),
            candidate("c", Some("sambl-<n>-target"), Ok(())),
            candidate("d", Some("sambl-wt-*"), Err(young.clone())),
            candidate("e", None, Err(young)),
            candidate(
                "f",
                None,
                Err(ns::Refusal::Legacy(legacy::LegacyRefusal::UnknownPrefix)),
            ),
        ];
        let sizes: Sizes = [
            (PathBuf::from("a"), (10, true)),
            (PathBuf::from("b"), (5, false)),
        ]
        .into_iter()
        .collect();
        let (kinds, kept) = summary(&candidates, &sizes);
        assert_eq!(
            kinds["sambl-wt-*"],
            KindTotal {
                count: 2,
                bytes: 15,
                unmeasured: 1
            }
        );
        assert_eq!(kinds["sambl-<n>-target"].unmeasured, 1);
        assert_eq!(kept["changed recently"], 2);
        assert_eq!(kept["unknown name"], 1);
    }
}
