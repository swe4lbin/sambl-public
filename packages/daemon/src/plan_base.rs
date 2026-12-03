//! Switching the base of a repo whose plan branch already exists
//! (`RunSetBaseBranch` after the first dispatch). Status, land preview,
//! landing, Verify plan and new worker checkouts all read the recorded plan
//! branch (`Run.branches`), not the plan override (`Run.base_branches`), so
//! the switch rewrites that record. It is allowed only when the plan branch
//! holds no commit of the old base that the new base lacks: landing into
//! the new base would carry them along otherwise, and only a rebase (the
//! user's, never Sambl's) could take them out.

use crate::worktrees;
use sambl_wire::*;
use std::path::Path;

/// Commits of the old base named in a refusal; the rest are counted.
const NAMED_COMMITS: usize = 3;

/// `plan`'s record with `base` as its base branch, checked against the
/// repo at `top`; `Err` = why the switch cannot apply. The base must
/// already exist locally.
pub(crate) fn retarget(
    top: &Path,
    plan: &PlanRepoBranch,
    base: &str,
) -> Result<PlanRepoBranch, String> {
    let old = &plan.base_branch;
    if !worktrees::branch_exists(top, &plan.plan_branch) {
        return Err(format!(
            "its plan branch {} is missing; restore it first",
            plan.plan_branch
        ));
    }
    // What the plan branch took from the old base: up to their merge-base,
    // or the fork point when the old base is gone (a landed plan's branch
    // that was archived).
    let taken = if worktrees::branch_exists(top, old) {
        worktrees::merge_base(top, old, &plan.plan_branch)?
    } else {
        plan.forked_from.clone()
    };
    let missing = worktrees::log(top, &format!("{base}..{taken}"))?;
    if !missing.is_empty() {
        let named: Vec<String> = missing
            .iter()
            .take(NAMED_COMMITS)
            .map(|(sha, subject)| format!("{} {subject}", &sha[..sha.len().min(9)]))
            .collect();
        let more = match missing.len().saturating_sub(NAMED_COMMITS) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        let landed = if plan.landed.is_some() {
            format!(" (the plan already landed into {old})")
        } else {
            String::new()
        };
        return Err(format!(
            "plan branch {} holds {} commit(s) of {old} that {base} does not have{landed}: {}{more}. Landing into {base} would carry them along. Land {old} into {base} first, or rebase the plan branch onto {base} yourself, then set the base again",
            plan.plan_branch,
            missing.len(),
            named.join("; "),
        ));
    }
    Ok(PlanRepoBranch {
        base_branch: base.to_string(),
        forked_from: worktrees::merge_base(top, base, &plan.plan_branch)?,
        // That landing went into the old base.
        landed: None,
        unchanged: false,
        ..plan.clone()
    })
}
