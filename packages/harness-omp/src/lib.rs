//! Sole omp adapter. Profile-driven: adding an agent = a data file.
//! Grounded in omp 18.1.17: `omp [MESSAGES] --model= --profile= --system-prompt=`.
//! `AgentProfile` itself lives in `wire` (protocol data); this crate adds
//! the spawn behavior. No agent-specific code paths.

pub use sambl_wire::AgentProfile;

// TODO(permission briefs): omp 18.1.17 has no hook that runs before a tool
// permission prompt and can answer it, so omp prompts are not turned into
// briefs (Claude Code's PermissionRequest hook is, see
// `sambl_harness_claude::permission`). Its turn ends still become waiting
// briefs through the screen fallback. Wire it here once omp has one.

/// argv for spawning: profile isolation first, then extra args.
pub fn argv(profile: &AgentProfile) -> Vec<String> {
    let mut v = vec!["--profile".into(), profile.profile.clone()];
    v.extend(profile.args.clone());
    v
}

/// argv for resuming one durable OMP session through its official flag.
/// Prior free-form args are deliberately excluded: restart recovery must
/// never replay messages or arbitrary invocation arguments.
pub fn resume_argv(profile: &AgentProfile, session: &str) -> Vec<String> {
    let mut v = Vec::new();
    if !profile.profile.is_empty() {
        v.extend(["--profile".into(), profile.profile.clone()]);
    }
    v.extend(["--resume".into(), session.into()]);
    v
}

pub fn stub_profile() -> AgentProfile {
    AgentProfile {
        name: "stub".into(),
        binary: "omp".into(),
        args: vec!["--model".into(), "default".into()],
        profile: "sambl-default".into(),
        native_session: None,
        skip_permissions: None,
        permission_mode: None,
        allowed_tools: Vec::new(),
        claude_account: None,
        claude_fork_from: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_leads_with_profile_isolation() {
        let argv = argv(&stub_profile());
        assert_eq!(
            &argv[..2],
            &["--profile".to_string(), "sambl-default".to_string()]
        );
    }

    #[test]
    fn resume_argv_excludes_prior_free_form_args() {
        let mut profile = stub_profile();
        profile.args = vec!["do something again".into()];
        assert_eq!(
            resume_argv(&profile, "session-1"),
            vec!["--profile", "sambl-default", "--resume", "session-1"]
        );
    }
}
