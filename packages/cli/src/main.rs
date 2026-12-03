//! `sambl` CLI. Same API as the UI. `--json` is the stable machine surface.
//!
//! `snapshot` reads the local journal directly — the same assembly the
//! daemon serves over `GET /snapshot?full=1`. No daemon required for reads.
//! With `SAMBL_DAEMON_URL` set it asks that daemon instead, like every verb.
//! `snapshot --json` is always the full dump (archived runs and every
//! message); the daemon's default `GET /snapshot` is the lighter recent view
//! the UI redraws from, which `snapshot --recent` prints instead.

mod brief;

use sambl_journal::Journal;
use sambl_natives::journal_path;

mod check;
mod check_host;
mod decision;
mod fork;
mod messages;
mod notes;
mod prod;
mod release;
mod restart;
mod roles;
mod scratch;
mod settings;
mod sliders;
mod testing;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(why) = roles::role_cli_refusal(&args) {
        fail(&why);
    }
    match args.get(1).map(String::as_str) {
        Some("snapshot") => cmd_snapshot(&args[2..]),
        Some("cmd") => cmd_send(&args[2..]),
        Some("up") => cmd_up(&args[2..]),
        Some("worktree") => cmd_worktree(&args[2..]),
        Some("session") => cmd_session(&args[2..]),
        Some("pane" | "panes") => cmd_pane(&args[2..]),
        Some("plan") => cmd_plan(&args[2..]),
        Some("workspace") => cmd_workspace(&args[2..]),
        Some("branches") => cmd_branches(&args[2..]),
        Some("message") => messages::cmd_message(&args[2..]),
        Some("worker") => cmd_worker(&args[2..]),
        Some("brief") => brief::cmd_brief(&args[2..]),
        Some("agent") => cmd_agent(&args[2..]),
        Some("daemon") => cmd_daemon(&args[2..]),
        Some("settings") => settings::cmd_settings(&args[2..]),
        Some("remote") => cmd_remote(&args[2..]),
        Some("check") => check::cmd_check(&args[2..]),
        Some("check-host") => check_host::cmd_check_host(&args[2..]),
        Some("scratch") => scratch::cmd_scratch(&args[2..]),
        Some("role" | "roles") => roles::cmd_role(&args[2..]),
        Some("release") => release::cmd_release(&args[2..]),
        Some("prod") => prod::cmd_prod(&args[2..]),
        Some("decision" | "decisions") => decision::cmd_decision(&args[2..]),
        _ => {
            println!("sambl cli (protocol v{})", sambl_wire::PROTOCOL_VERSION);
            println!("usage:");
            println!("  sambl snapshot [--project <path>] [--json] [--recent]  (the full dump; --recent prints the daemon's default GET /snapshot view instead: archived plans' details and older messages left out)");
            println!("  sambl up [--project <path>] [--root <dir>] [--name <title>] [--json]  (--name titles the plan and names a new workspace; an existing workspace keeps its name)");
            println!(
                "  sambl cmd [--project <path>] [--id <n>] [--trace <id>] [--json] '<params-json>'"
            );
            println!("  sambl worktree create --repo <r> --path <p> --branch <b> [--project <p>] [--trace <id>] [--json]");
            println!("  sambl worktree list --repo <r> [common]");
            println!(
                "  sambl worktree merge --repo <r> --path <p> --branch <b> --into <i> [common]"
            );
            println!("  sambl session new [--root <dir>] [--title <t>] [--agent omp|claude|terminal] [--mode worktree|main] [common]  (a plan-less session; --root defaults to the current directory, no --agent starts a terminal; worktree mode forks sambl/session-<id> from the base branch, main mode works in the root checkout itself)");
            println!("  sambl session list [--root <dir>] [common]  (every session: mode, branch, live panes, dirty and commits ahead while open)");
            println!("  sambl session land --session <id> [common]  (worktree mode: land the session branch into its base locally, then close its panes, remove its worktree and archive it)");
            println!("  sambl session discard --session <id> [common]  (close its panes, remove its worktree and branch, archive it; a main-mode checkout is left as it is)");
            println!("  sambl session promote [--session <id>] [--title <t>] [common]  (turn the session into a plan with the same ID: its agent pane becomes the orchestrator, a worktree session's uncommitted work is committed and its branch becomes the plan branch, landing into its base; --session defaults to $SAMBL_SESSION_ID, --title to the session's)");
            println!("  sambl session send --agent <id> --text <t> [--raw] [common]");
            println!("  sambl pane sleep --pane <id> [common]  (stop the pane's agent and keep its pane, role, run and conversation; its last screen stays visible)");
            println!("  sambl pane wake --pane <id> [--fresh] [common]  (resume a sleeping pane's conversation in the same pane, then type in the messages queued for it; --fresh starts a new conversation when there is none to resume)");
            println!("  sambl pane wake --previous [common]  (also `sambl panes wake --previous`: wake, once, the panes that were awake when the daemon last stopped and still sleep since, whatever --after-restart says; panes of archived and paused plans stay asleep; running workers first, then orchestrators, then sessions, a few at a time)");
            println!("  sambl session tail --agent <id> [--bytes <n>] [common]");
            println!("  sambl plan list [--root <dir>] [--flat] [common]  (a tree: subplans under their parent, which shows the group's progress; --flat lists one line per plan; --json includes each stage's kind, spec, parallel_group, repos, test_level, test_level_reason, test_level_set_by and runs_on)");
            println!("  sambl plan create --title <t> [--root <dir>] [--parent <run>] [--wait-for <run>[,<run>]] [--wait-until done|landed] [--base <branch> | --base <repo>=<branch> ...] [--create-local] [--preset normal|hotfix|careful|release] [common]  (--preset writes the testing values of the preset into the plan's settings, all editable afterwards with `sambl plan testing`: normal = follow Settings and the workspace, hotfix = hotfix level only with full suites after landing, careful = at least affected with full + e2e before landing, release = full level for every stage (min and max full) with full + e2e before landing and real-agent checks every stage; --root defaults to the parent's root, else the $SAMBL_RUN_ID plan's root, else the current directory; --base sets the workspace's base when the workspace is new, else the plan's own; --wait-for: sibling plans whose stages must finish (or land) before this plan's stages start)");
            println!("  sambl plan status --run <id> [--stage <id>] [--json] [common]  (read-only: the plan's title, pause, base branches and open attention items, then each stage in pipeline order with its status, acceptance, parallel group, active attempt and worker, progress, and what a stage that is not running waits for with the command that resolves it; use it instead of parsing `sambl snapshot`)");
            println!("  {}  (copy the plan in its current state into a new paused plan that goes on separately; prints the new run ID; see sambl plan fork --help)", fork::FORK_USAGE);
            println!("  sambl plan add --run <id> --kind <k> --title <t> [--spec <s>] [--after <stage>] [--parallel-group <name>] [--repos <rel>,<rel>] [--test-level <level> --test-reason '<one line>'] [--runs-on local|cloud] [--proposed] [common]  (prints the new stage ID and whether it is accepted or proposed, e.g. `stage-12 proposed`; --json prints the response, its result {{seqs, stage_id, accepted}}; --repos: the workspace repos the stage works in, multi-repo workspaces only; --runs-on cloud: the stage's worker is to run as a Claude Code cloud session (default local); it starts once cloud workers are on for the workspace and its pushes are approved, at most cloud_workers.max_parallel at once across plans and never counted against the plan's max workers; while held it waits with the reason, and `plan run-locally` runs it here instead; see docs/cloud-workers.md)");
            println!("{}", testing::TEST_LEVEL_HELP);
            println!("  sambl plan edit --run <id> --stage <id> [--kind <k>] [--title <t>] [--spec <s>] [--parallel-group <name>] [--repos <rel>,<rel>] [--test-level <level>|default] [--test-reason '<one line>'] [--runs-on local|cloud] [--allow-empty-spec] [common]  (omitted flags keep their value; --parallel-group \"\" and --repos \"\" clear them; --test-level default returns the stage to the plan's default level; an empty --spec is refused without --allow-empty-spec)");
            println!("  sambl plan move --run <id> --stage <id> (--after <stage> | --before <stage> | --to <n>) [common]  (reorders a queued or blocked stage; running and finished stages stay put; refused when a stage would come before one that has started (it would start alongside it) or a parallel group's stages would not be adjacent; the same holds for plan add --after and plan edit --parallel-group)");
            println!("  sambl plan edit --run <id> [--title <t>] [--parent <run>] [--wait-for <run>[,<run>]] [--wait-until done|landed] [common]  (without --stage: the plan itself; --parent \"\" makes it top-level, --wait-for \"\" clears its waits)");
            println!("  sambl plan update --run <id> --stage <id> --status <s> [--progress <f> --done <n> --total <n>] [common]  (failed or skipped stops the stage's worker; done is refused while a worker owns the stage, which finishes through worker done)");
            println!("  sambl plan remove|accept --run <id> --stage <id> [common]");
            println!("  sambl plan run-locally --run <id> --stage <id> [common]  (a cloud step runs here from now on: runs_on becomes local, its cloud attempt that has not started is cancelled and its cloud items cleared, a failed step is queued again; refused while its cloud session runs)");
            println!("  sambl plan cloud-start --run <id> --attempt <id> [common]  (start a cloud attempt's session again after a usage limit held its start; Sambl never does on its own, since each start may spend usage)");
            println!("  sambl plan archive|restore --run <id> [common]");
            println!("  sambl plan pause --run <id> [--stop-workers] [common]  (running steps finish and nothing new starts; --stop-workers also stops running workers, requeues their steps and keeps their branches)");
            println!("  sambl plan resume --run <id> [common]  (clears the pause; queued steps can start again)");
            println!("  sambl plan start --run <id> [--request '<what to plan>'] [common]  (launches the plan's orchestrator unless one runs, waking a sleeping one, tells it who started the plan and the request, and starts its runnable stages; a plan with no stages yet gets them planned by its orchestrator. Refused for sessions and archived or paused plans)");
            println!("  sambl plan base --run <id> --branch <b> [--repo <rel>] [--create-local] [common]  (the plan's base branch, also for a repo whose plan branch exists, refused when that branch holds commits of its old base that <b> lacks; answers with the base per repo; --create-local creates it from origin/<b>, never fetching)");
            println!("  sambl plan settings --run <id> {} [--json] [common]  (every plan setting with its effective value and where it comes from: plan, global or default; each flag sets the plan's own value, inherit clears an override so the global value applies. granularity: how finely the orchestrator splits work; worker_assignment: fresh worker per stage or reuse one; start_policy: accepted stages start at once (auto) or wait for a start (manual); worktree_policy: workers in the plan checkout (main), each in its own (isolated) or isolated only while another worker runs (auto-when-busy); keep_completed_workers: keep finished workers' panes; agent_cli: omp or claude for the plan's agents; idle sleep minutes for archived panes and the orchestrator, 0 = never; after_restart: which agent panes wake on their own after a daemon restart: workers (running workers only), previous (every pane awake before it: running workers, then orchestrators, then sessions) or none (not even running workers; resuming the plan wakes them), inherit follows the global setting; memory_limit_mb: per pane in MiB, sizes like 8GiB allowed; worker_stall_minutes: idle minutes before a worker counts as stalled, 0 = off; claude_skip_permissions: Claude Code without permission prompts (new sessions only); claude_permission_mode: default starts the plan's Claude Code panes (orchestrator and workers) with --permission-mode default, so Claude Code asks before commands its allowlist does not cover even where the user's own default is auto, inherit follows the global value; skip permissions wins; applies to panes launched or resumed after, nothing is typed into running ones; the Autonomy slider's Ask first and Ask on changes stops set it; auto-accept stages/knowledge as for sambl settings; --max-workers: most workers of the plan at once, none = no plan limit; the daemon starts at most 4 per plan either way; lowering it stops no running worker; testing levels: sambl plan testing. --json: settings, effective, sources)", settings::usage(settings::PLAN_FIELDS));
            println!("  sambl plan testing --run <id> {} [--json] [common]  (the plan's testing levels: each flag sets the plan's own value, inherit clears it; prints every effective value and where it comes from: built-in, settings, workspace or plan)", testing::TESTING_FLAGS_USAGE);
            println!("  sambl plan notes --run <id> [--set <text> | --file <path> | --clear] [--json] [common]  (the plan notes: standing instructions every worker of the plan gets in its brief after the stage spec, e.g. files not to edit; --set/--file replace the whole text, --clear removes it, no flag prints them read-only; a subplan also shows its parent's notes; live workers and the orchestrator get a message when they change; workers cannot change them)");
            println!("  {}  (slider suggestions, shown as a banner in the plan header: --slider/--to/--reason is for the orchestrator of the plan or of its parent (workers and the user are refused) and replaces its open suggestion for that slider; --apply writes the stop's values into the plan settings (the same change as moving the slider) and --dismiss closes it, both for the user; no flag prints the open ones)", sliders::SUGGEST_USAGE);
            println!("  sambl settings {} [testing flags] [--json] [common]  (every daemon-wide setting with its value and where it comes from: global (stored) or default; Option values go back to the default with auto or off. default_cli: agent CLI of new plans and sessions; idle sleep minutes for archived panes and orchestrators, 0 = never; after_restart: which agent panes wake on their own after a daemon restart: workers (default: running workers only), previous (every pane awake before it) or none (not even running workers; resuming a plan or `sambl pane wake` wakes them); archived plans' panes never wake on their own, paused plans' only their running workers; `sambl pane wake --previous` wakes the panes awake before the last restart once; auto_accept_claude_trust: answer Claude Code's folder trust prompt in workspace and worktree folders (workspaces may override it); memory caps in MiB (or sizes like 8GiB) per orchestrator/session pane, per worker pane (also its checks and setup commands) and for all of them together, 0 = none, auto = the machine's default; build caches (Cargo target, .angular, ...) of idle checkouts are deleted above --cache-trim-mb, 0 = never, once idle --cache-trim-idle-hours; worker_stall_minutes: 0 = off; claude_skip_permissions: Claude Code sessions without permission prompts (new sessions only); claude_permission_mode: default starts Claude Code sessions with --permission-mode default unless a plan sets its own or they skip permissions, inherit (the default) passes no flag so Claude Code uses the user's own default mode, applies to sessions launched or resumed after; claude permission minutes: how long a Claude Code permission prompt waits for its brief before falling back to the terminal (0 = no permission briefs, applies to sessions launched or resumed after); auto-accept stages: stages added with --proposed are accepted at once, still starting per the start policy; auto-accept knowledge: proposals that pass every check become active at once; brief_escalation_minutes: how long a brief stays with the orchestrator before it goes to the user, 0 = at once; notify: desktop notifications when an agent finishes its turn with a question, or with a plain reply, and for new blocking or soon briefs; --quiet-hours 22:00-07:00 silences them (local time), --quiet-hours-blocking lets blocking briefs through on the phone, --fyi-digest sums up fyi briefs; attachment_max_mb: largest pasted or dropped file, 0 = refuse; cloud workers (off by default): --cloud-workers on lets stages chosen with plan add|edit --runs-on cloud run as Claude Code cloud sessions (workspaces may override it), --cloud-max-parallel caps cloud sessions at once across plans, --cloud-poll-seconds sets how often their status is read; testing flags as for plan testing, inherit restores the built-in default. --json: the settings with effective and sources added)", settings::usage(settings::GLOBAL_FIELDS));
            println!("  sambl remote [status] | tailscale | setup-tailscale [--replace] | check | enable [--listen <ip:port>] [--url <https://host>] | disable | pair | input --device <id> --allow on|off | revoke --device <id> [--json]  (phone access over a private network, off by default; see docs/remote-access.md: enable binds a second listener, default 127.0.0.1:4500, for `tailscale serve` to put HTTPS in front of; --url is the address the phone opens; tailscale shows whether Tailscale is ready and what is missing; setup-tailscale runs `tailscale serve` for the listener, sets the public url to this machine's ts.net name and turns access on (--replace replaces another port-443 serve config); check fetches <public url>/remote/whoami; pair prints a one-time link and code, valid 5 minutes, only for a public url a phone can reach; input lets a device type into terminals and manage agents and workspaces)");
            println!("  sambl workspace base [--root <dir> | --workspace <id>] --branch <b> [--repo <rel>] [--create-local] [common]  (the base for every plan of the workspace without its own)");
            println!("  sambl workspace rename [--root <dir> | --workspace <id>] --name <n> [common]  (the display name only: the folder, plan roots and worktrees keep their paths; --name \"\" restores the folder name; defaults to the $SAMBL_RUN_ID plan's workspace, else the current directory)");
            println!("  sambl workspace show [--root <dir> | --workspace <id>] [--json] [common]  (id, display name, folder, plans, base branches and setup commands; a repo without a setup command shows 'setup   NONE')");
            println!("  sambl workspace settings [--root <dir> | --workspace <id>] {} [--json] [common]  (every workspace setting with its effective value and where it comes from: workspace, global or default; --min-free-bytes: free space to keep on the worktree volume, sizes like 5GiB, default 5 GiB; --worktree-root: folder for this workspace's plan and worker checkouts (new ones only), default the daemon's root; --auto-accept-claude-trust: override of the global setting, inherit follows it; --cloud-workers: override of the global cloud worker setting (stages chosen with --runs-on cloud), inherit follows it; base branches, name, setup commands, testing, sliders and the check host have their own verbs, named in the output. --json: settings, effective, sources)", settings::usage(settings::WORKSPACE_FIELDS));
            println!("  sambl workspace cloud [--root <dir> | --workspace <id>] [--deny-paths <p>,<p> | --deny-paths none] [--ask-again] [--json] [common]  (the workspace's cloud workers: on or off, push approval, deny paths. --deny-paths: the workspace's own secret paths the cloud preflight refuses on top of the built-in list, relative to the repo root like a .gitignore line (config/prod.yml, *.secret, private/); none clears them. --ask-again: after Not now on the push approval brief, the next cloud step asks again; never done on its own)");
            println!("  sambl workspace testing [--root <dir> | --workspace <id>] [testing flags] [--json] [common]  (the workspace's testing levels for its plans; testing flags as for plan testing, inherit follows the global settings)");
            println!("  sambl workspace sliders [--root <dir> | --workspace <id>] {} [--json] [common]  (where a new plan's sliders start in this workspace; only starting positions, nothing is written into plans; each flag sets one slider, none unsets it so it starts where the settings a new plan inherits put it; no flags prints them)", sliders::SLIDER_FLAGS_USAGE);
            println!("  sambl workspace setup [--root <dir> | --workspace <id>] [--repo <rel>] --command <cmd> [--timeout <secs>] [common]  (run <cmd> in every new worker checkout of the repo before its worker starts, e.g. \"npm ci --prefer-offline\"; default timeout 900 s; --command \"\" removes it)");
            println!("  sambl check-host [set|key|test|pin|power|clear] [--json] [common]  (the machine's check host: one Linux box that runs the check commands of every workspace over SSH, see docs/adr/007-remote-check-host.md; every workspace uses it unless it turns it off (sambl workspace check-host off); no verb shows the setting, the login key, the power, the remote disk (what Sambl keeps on the box and what is free; upkeep trims the box hourly while it is up) and the workspaces with an override, \"no check host\" when unset)");
            println!("  sambl check-host set --destination <user@host> --base-dir <abs dir on the host> [--port <n>] [--slots <n>] [--memory-limit <MiB|size|0|auto>] [--boot-wait <secs|Ns|Nm>] [--identity-file <path>] [--fallback local|wait] [--local-up-to <level>] [--off|--on] [common]  (flags given replace their value, the rest are kept; a new host starts on; --slots: commands at once on the box, shared by every workspace; --memory-limit caps each remote command, 0 = none, auto = (the host's RAM - 1 GiB) / slots; --boot-wait: how long a check waits for an unreachable host before running here, default 5m; --fallback: what a check does while the host cannot be used: local (default) runs its commands here, wait keeps it queued until the host answers (probed every 2 min, its time limit stopped, cancel works), except checks at or below --local-up-to (default hotfix) and --where local ones; Verify plan and after-landing checks wait; --identity-file \"\" goes back to Sambl's own key; --off keeps the settings and runs every check of every workspace here; changing the destination, port or base folder drops the pinned host key)");
            println!("  sambl check-host power [on|off|status] | [--scaleway <zone>/<server id> | --none] [--auto|--ask] [--idle <min|Nm|Nh|0|default>] [--token-file <file> | --token-stdin] [common]  (who powers the host on and off; no flag shows its state: off, starting, up, stopping or error. --scaleway: a Scaleway Instance, powered on when a stage of a plan in a workspace that uses it starts or a remote check needs it (--auto, the default; --ask: each power-on waits for your approval in a brief) and powered off (keeping its volumes) after --idle minutes with no remote check and no running plan in such a workspace, default 30, 0 = never; it never creates, deletes or resizes servers or volumes; --token-file/--token-stdin: the API key (a file holding it alone or a SCW_SECRET_KEY= line), saved readable by you only in <data dir>/check-hosts/scaleway-token, never as an argument; on/off: power it on or off now)");
            println!("  sambl check-host key [--generate] | test | pin --fingerprint SHA256:... | clear [common]  (key: the login key's file, public half and the authorized_keys line (with restrict) for the host, --generate makes Sambl's own key; test: connects now and prints what is missing, and an unpinned host key's fingerprint; pin: pins the host key the host offers when its fingerprint is that one, compare it with the provider's console first; clear: removes the check host, every check runs on this PC)");
            println!("  sambl workspace check-host [show|on|off|set|clear] [--root <dir> | --workspace <id>] [--json] [common]  (also sambl check-host <verb> --root <dir> | --workspace <id>: the workspace's override of the machine's check host; no verb shows on, off or override; off: every check of the workspace runs on this PC (for Windows-only workspaces), on: it uses the host again; set [--on|--off] [--local '<cmd>']... [--clear-local] [--setup '<cmd>' [--repo <rel>]]: --local, once or more, replaces the commands that always run on this PC (exact text or a pattern with *), --clear-local empties them, --setup sets the repo's setup command on the host ('' removes it), when the workspace's own is Windows-only; clear: drops the override; key, test, pin and power act on the machine's host)");
            println!("  sambl role list [--root <dir> | --workspace <id>] [--json] [common]  (the workspace's standing roles (docs/adr/008-standing-roles.md), the Coordinator (role:coordinator) first, with their state versions; every workspace has a Coordinator, created with its first plan or the first time a role command needs it. The workspace defaults to $SAMBL_WORKSPACE_ID, then the plan of $SAMBL_RUN_ID, then the current folder)");
            println!("  sambl role show [--role <id>] [--state | --log] [--json] [common]  (a role: charter, subscriptions, batching, model, budgets, keep awake and its refresh rules, its state version and state file; --state prints the current state file (a template before the first save), --log its definition changes and state saves. --role takes role:<slug> or the slug and defaults to $SAMBL_ROLE_ID)");
            println!("  sambl role create --role <id> --name <n> --charter-file <f> | --charter <text> [--subscribe <event>,...] [--batch-minutes <n>] [--model <m>] [--budget-wakes <n>] [--budget-tokens <n>] [--stale-after-days <n>] [--idle-minutes <n>] [common]  (the user's only; events: plan-landed, plan-created, plan-archived, check-failed[:after-landing|<host>], check-host-down, paths-landed, brief-escalated, daily:<HH:MM>; defaults: 5 min batches, asleep after 2 idle minutes, 20 wakes and 500000 tokens a day, facts stale after 7 days)");
            println!("  sambl role edit [--role <id>] [--name <n>] [--charter-file <f> | --charter <text>] [--subscribe <event>,... | --subscribe ''] [--batch-minutes <n>] [--model <m>|default] [--budget-wakes <n>] [--budget-tokens <n>] [--stale-after-days <n>] [--idle-minutes <n>] [--keep-awake on|off] [--refresh-at <HH:MM>] [--refresh-tokens <n>] [--refresh-turns <n>] [--memory-dir auto|off|<absolute path>] [common]  (the user's only; flags given replace their value. --memory-dir is the Claude Code auto-memory folder the role shares: auto (the Coordinator's default) is Claude Code's folder for the workspace root, the one its Claude Code orchestrators use; a Claude Code role pane starts with it as autoMemoryDirectory, an omp pane's brief names it and its index; off for other roles by default. --keep-awake on keeps one live pane: started once the daemon serves, restarted after an exit, never idle-slept, refreshed into a fresh conversation daily at --refresh-at (local, default 04:00), once its conversation reached --refresh-tokens tokens (default 100000, at least 30000, as its Claude Code transcript reports at each turn's end) and, as a backstop, after --refresh-turns turns whose size is unknown (default 40; omp reports none); on for the Coordinator by default, off for other roles)");
            println!("  sambl role save [--role <id>] [--file <f>] [--json] [common]  (saves the role's state file as its next version: --file, else the file the daemon wrote for the role's wake (role show prints its path). Refused unless it has an optional first ## Rules and promises ('- rule|priority|promise · ...' with an indented 'since: YYYY-MM-DD', optional 'source: <id>' and 'due: YYYY-MM-DD'; never stale; changing or dropping one needs a new Decision in the same save), ## Facts (each with an indented 'verified: YYYY-MM-DD', optional 'verify: <command>' and 'stale: <n>d'), ## Decisions ('- YYYY-MM-DD [HH:MM] · ...', append-only: earlier ones stay as they are) and ## Open items, keeps Facts and Open items under 32 KiB together and holds no secret; an unchanged file saves nothing)");
            println!("  sambl role state [--role <id>] [--history | --decisions] [--json] [common]  (the current state file; --history: every version, newest first, with what it added and removed; --decisions: every decision, oldest first, the archived ones (moved out of the file at a wake past 60) before those in the file)");
            println!("  sambl role revert [--role <id>] --version <n> [--json] [common]  (the user's only: version n's state becomes the next version; the one way to drop Decisions)");
            println!("  sambl role claim --plan <run> [--role <id>] [--json] [common]  (plan ownership, ADR-008: a top-level plan's owner is the Coordinator unless a role claims it, a subplan's its parent plan; only the owner changes its waits and pause, and the plan's orchestrator is told. From a role's pane it asks the user to approve in a brief; the user's own claim takes effect at once, --role coordinator gives the plan back)");
            println!("  sambl release status [--repo <rel>] [--fetch] [--root <dir> | --workspace <id>] [--json] [common]  (the release train, ADR-008: per repo of the workspace, the commits of its base that origin/<base> lacks as last fetched, the landed plans among them, what a push runs (workflows by trigger class, deploys, other CI configs, Prisma migrations) and their after-landing checks; read without network, --fetch fetches origin <base> first (the user's only); the workspace defaults like role list)");
            println!("  sambl release propose [--repo <rel>] [--root <dir> | --workspace <id>] [--json] [common]  (the Coordinator or the user: one brief for the user per repo with landed work to push, \"Release <repo>: push <base> <old>..<new>\" with Push / Not yet; only the user's Push answer pushes, after the daemon checked both tips are still what the brief showed; never forced, nothing but the base)");
            println!("  sambl release propose --repo <rel> --sha <sha> [--repo <rel> --sha <sha> ...] [--root <dir> | --workspace <id>] [--json] [common]  (release by SHA, the user, the Coordinator or a release plan's orchestrator; workers are refused: one brief for the user that, on its Push only, per repo in the production config's order fetches origin <release-branch>, refuses unless the SHA is a fast-forward, runs the pre-push commands, pushes <sha>:refs/heads/<release-branch> (never forced), runs the deploy and post-push commands, and stops at the first failure; --sha alone in a single-repo workspace)");
            println!("  sambl workspace prod set --repo <rel> --release-branch <branch> [--order <n>] | --repo <rel> --remove [--root <dir> | --workspace <id>] [common]  (the user's only, refused from any agent pane: the branch a release by SHA pushes the repo to, repos pushed by --order, lowest first)");
            println!("  sambl workspace prod check add --name <n> --command '<cmd>' --when read|pre-push|deploy|post-push [--repo <rel>] [--timeout 5m] [--confirm-write] [common]  (the user's only: a named production command; read checks run by name (sambl prod check run), the others in a release by SHA, in --repo's step or, without --repo, once before the first repo (pre-push) or after the last (deploy, post-push). A command that looks like a write (DELETE, DROP, TRUNCATE, UPDATE, INSERT, rm, --force, +refs, rotate) needs --confirm-write; credentials are never stored: commands use the gh login and the user's environment)");
            println!("  sambl workspace prod check remove --name <n> [common]  (the user's only)");
            println!("  sambl workspace prod show [--json] [common]  (the production config and each command's last run)");
            println!("  sambl prod check run <name> [--root <dir> | --workspace <id>] [--json] [common]  (a named read check as a daemon job in the workspace root or its repo, within its time limit; the output goes to a log under the data folder and is shown with secrets masked; the user, the workspace's roles and its plans' orchestrators only, never workers or ad-hoc commands; exits 1 when it failed)");
            println!("  sambl prod log [--workspace <id>] [--json] [common]  (production runs and pushes, oldest first: who, which brief, how it ended, the log)");
            println!("  sambl decision record --kind rule|priority|promise|decision --text '...' [--quote '<their words>'] [--source <brief-…|message-…>] [--run <id> | --workspace <id>] [--json] [common]  (a rule, priority, promise or decision the user told you: journaled and sent to the workspace's Coordinator as a user_decision message, whatever it subscribes to; from any agent pane, workers too, or the user. The plan defaults to $SAMBL_RUN_ID (else the source's), the workspace to it. Refused when text or quote looks like a secret. A source the user answered as a brief adds to that brief's record (an addendum); otherwise the same source and kind, or the same kind and text, within 30 days prints 'already recorded as dec-N' and sends nothing. The user's brief answers are recorded by Sambl itself)");
            println!("  sambl decision list [--workspace <id> | --root <dir> | --all] [--since 7d|12h] [--json] [common]  (recorded decisions, oldest first: id, date, kind, text, who, source and whether it was sent; the workspace defaults like role list)");
            println!("  sambl workspace knowledge show [--root <dir> | --workspace <id>] [--section <s>] [--plan <run> | --plan ''] [--run <id>] [--pending] [--all] [--json] [common]  (the workspace's accepted knowledge; --pending: proposals waiting for acceptance; --all: retired entries too, and entries scoped to other plans. PLAN <run-id> marks an entry scoped to that plan: only it and its subplans see it (an agent's plan, $SAMBL_RUN_ID or --run, sees other plans' only with --all; the user and roles see all); --plan <run> lists only that plan's, --plan '' only workspace-wide ones. PENDING LANDING marks an entry proposed on a plan branch that has not landed: only that plan and its subplans get it; NEEDS REVIEW marks one a landing review left unreviewed)");
            println!("  sambl workspace knowledge show <kn-id|kp-id>... [--json] [common]  (those entries and proposals in full, retired entries and resolved proposals too, from any pane; the index at the end of a knowledge block lists the ids)");
            println!("  sambl workspace knowledge preview --run <id> [--stage <id>] [--audience worker|orchestrator] [--json] [common]  (read-only: exactly the knowledge text that brief would get now, then entries in full, entries index-only and the chars used of each budget, then every entry in fill order with its tier: pinned, referenced (its id in the stage or plan notes), linked (a path, anchor or repo of the stage), similar (words of the stage) or order (section order of the stage kind))");
            println!("  sambl workspace knowledge propose --section <setup|run|test|test-commands|risky-paths|screenshots|environment|git|planning|other> --title <t> --body <b> --reason <r> [--path <rel>]... [--cli <sambl verb>]... [--setting <key>]... [--command <script or command>]... [--repos <rel>,<rel>] [--plan <run> [--on-land retire|review]] [--replace <kn-id> | --retire <kn-id>] [common]  (--body - reads stdin; active once the orchestrator or the user accepts it; never include secret values. --plan <run>: knowledge only that plan needs until it lands (agents: their own plan or a plan above it); only it and its subplans see it, and when it lands it is retired (--on-land retire) or listed in its landing review to promote or retire (review, the default); at most 15 active per plan, not counted in the workspace's 60. With --replace, what you don't give is kept (section, title, body, paths, repos, anchors, scope); --plan '' widens a plan-scoped entry to the workspace (accepted by the user or that plan's orchestrator). Setup, run and test proposals must declare a --path or an anchor (--cli 'sambl plan edit', --setting memory_limit_mb, --command 'pnpm shots'): a landing that changes one asks for re-verification. Made on a plan branch, the entry stays with that plan until it lands. From a role's pane (ADR-008) the proposal is the role's (role:<slug>) and workspace-wide; --run <plan> makes it from that plan's checkout, --plan <run> scopes it)");
            println!("  sambl workspace knowledge propose --section risky-paths --glob <repo-relative glob> --min-level <change-only|affected|full> --body <why it is risky> --reason <r> [--title <t>] [--repos <rel>] [common]  (a risky path: when an attempt's diff touches a file under the glob and it ran below the level, the daemon holds its merge and raises it; the title defaults to the glob; `*` and `?` within a segment, `**` across segments, a directory covers everything below it)");
            println!("  sambl workspace knowledge propose --section test-commands [--hotfix <cmd>]... [--change-only <cmd>]... [--affected <cmd>]... [--full <cmd>]... [--e2e <script>]... [--real-agent <check>]... [--body <notes>] --reason <r> [--title <t>] [--repos <rel>] [--replace <kn-id>] [common]  (what to run per testing level; worker briefs generate their testing section from it. Each level lists its own additions: affected also runs change-only's. Placeholders: {{changed_files}}, {{changed_packages}}, {{test_filter}}. With --replace, lists you don't give are kept; --full '' clears one)");
            println!("  sambl workspace knowledge miss --run <id> --stage <id> --check <failing check> --file <rel>... [--level <level it ran at>] [--glob <g>] [--min-level <level>] [--repo <rel>] [common]  (final verification: propose a risky path from a failure traced to a stage run at a low level; defaults: the level of the stage's newest attempt, the files' common directory, the next level up)");
            println!("  sambl workspace knowledge accept <kp-id> [--section <s>] [--title <t>] [--body <b>] [--glob <g>] [--min-level <level>] [--hotfix|--change-only|--affected|--full|--e2e|--real-agent <cmd>]... [--note <n>] [common]  (the user, the orchestrator of the proposing plan or its parent, or a role of the workspace (not on its own proposals); --title/--body/--glob/--min-level and the test-command lists fix the proposal while accepting)");
            println!("  sambl workspace knowledge reject <kp-id> [--note <n>] [common]");
            println!("  sambl workspace knowledge lint [--root <dir> | --workspace <id>] [--json] [common]  (read-only: what to merge, shorten, fix or retire: groups of likely duplicates (word overlap of 22% or more, plurals folded), likely dated entries (plan ids, plan letters with lands/landed, branch names, dates over 7 days old), bodies over 1,000 chars, run/setup/test entries without paths or anchors, entries flagged stale, entries no worker brief of an open plan shows in full, and, in a multi-repo workspace, entries without repos whose title names a repo (add --repos))");
            println!("  sambl workspace knowledge add --section <s> --title <t> --body <b> [--path <rel>]... [--cli <verb>]... [--setting <key>]... [--command <cmd>]... [--repos ...] [--glob <g> --min-level <level>] [--hotfix|--change-only|--affected|--full|--e2e|--real-agent <cmd>]... [--plan <run> [--on-land retire|review]] [--pin] [common]  (the user only; agents propose; --plan scopes the entry to that plan and its subplans; risky-paths entries take --glob and --min-level, the title defaults to the glob; test-commands entries take the command lists, the title defaults to \"Test commands\" and the body (notes) may be empty; --pin: the entry goes in full into every brief, first)");
            println!("  sambl workspace knowledge edit <kn-id> [--section <s>] [--title <t>] [--body <b>] [--path <rel>]... [--cli <verb>]... [--setting <key>]... [--command <cmd>]... [--glob <g>] [--min-level <level>] [--hotfix|--change-only|--affected|--full|--e2e|--real-agent <cmd>]... [--plan <run> | --plan ''] [--on-land retire|review] [--pin | --unpin] [common]  (the user only; a list given replaces that list; --plan <run> scopes the entry to that plan, --plan '' widens it to the workspace; --pin or --unpin alone changes only the pin, not the content or its version)");
            println!("  sambl workspace knowledge retire <kn-id> [common]  (the user only)");
            println!("  sambl workspace knowledge verify <kn-id> [--evidence <what you ran and saw>] | flag <kn-id> --reason <r> [common]  (confirm an entry still works, or flag it stale; entries a landing review lists for re-verification need --evidence)");
            println!("  sambl workspace knowledge release <kn-id>... --reason <r> [--retire] [common]  (an entry scoped to a plan, or pending its landing, becomes workspace-wide once that plan is closed: every stage done, archived or landed; an open plan's is refused. Allowed to the user, a role of the workspace (the Coordinator) and the orchestrator of that plan or a plan above it, never to workers. --retire retires it instead (an entry that replaced another brings the old version back), as when the Coordinator decides on a plan that closed unlanded; an entry retired because nobody decided in 7 days is still released by this. Journaled with who, when and why)");
            println!("  sambl workspace knowledge review [--run <id>] [--reopen | --done [--obsolete <workaround>]...] [--json] [common]  (from a role's pane without --run: the workspace's open review; closing records who closed it (role:<slug> from a role). The knowledge review Sambl opens when a plan lands: which entries to re-verify (their declared links match the changes) and which to read, the worker reports and the outcomes so far. --reopen sends the task to the plan's orchestrator again; --done closes it with the outcomes recorded (verify = unchanged, verify --evidence = re-verified, propose --replace = updated, propose --retire = retired) and the workarounds the plan made obsolete; entries left unreviewed are marked needs review)");
            println!("  sambl branches [--root <dir> | --workspace <id> | --run <id>] [common]  (the branches a plan could be based on, per repo; --root defaults to the current directory; never fetches)");
            println!("  sambl plan preview --run <id> [--repos <rel>,<rel>] [common]  (what landing would do, per repo: commits, files, the base checkout, what a push of the base runs, unapplied migrations)");
            println!("  sambl plan land --run <id> --base-sha <sha> --plan-sha <sha> [--repo <rel>] [common]  (the SHAs the preview showed; merges the base into the plan branch, then fast-forwards the base to it; local only, never pushes; cloud workers push only sambl/cloud/* branches)");
            println!("  sambl plan land --run <id> --expect <rel>=<base-sha>..<plan-sha> ... [--repos <rel>,<rel>] [common]  (multi-repo: every repo is validated first and nothing moves if one fails; --repos lands a subset)");
            println!("  sambl plan resolve --run <id> [--repo <rel>] [common]  (after a landing conflict: adds a stage that merges the base into the plan branch and resolves the conflicting files; returns the unfinished one if it exists)");
            println!("  sambl plan risky --run <id> --attempt <id> --allow | --accept-risk [common]  (the user's answer to a merge held for risky paths: --allow sets the step to the level they need, raising a live worker or rerunning the step; --accept-risk merges them at the step's level)");
            println!(
                "  sambl message send [--run <id>] [--from <id>] --to <id> --body <text> [--urgent] [--forward <message id>] [common]  (--run/--from default to $SAMBL_RUN_ID/$SAMBL_AGENT_ID; --to is orchestrator, user, an agent ID or a stage ID of the run: a stage ID reaches the stage's current worker, also after it restarts; or coordinator / role:<slug>, a standing role of the run's workspace, which wakes at most once per its batch window unless --urgent; an agent ID that exists nowhere or a stage ID of no plan goes to the Coordinator (\"routed to Coordinator\"); --forward names the message this one passes on (more than 3 hops are held by the loop guard); says \"queued: recipient not running\" when no one got it yet)"
            );
            println!("  sambl message show <message-id> [common]  (one message in full: from, to, stage, attempt, time, state, subject and the whole body; a session gets a long one cut after 1500 characters)");
            println!("  sambl message list [--run <id>] [--to <id>] [--from <id>] [--stage <id>] [--since <message-id>] [--limit N] [common]  (a plan's messages, oldest first, one line each: ID, time, from -> to, type, a short preview; --stage matches messages about or to the stage, --limit keeps the newest N)");
            println!("  sambl worker heartbeat|progress|done|ask [common]  (worker ask --question <q> [--wait]: a question brief to the orchestrator, see brief ask)");
            println!("  sambl brief ask --title <t> [--body <markdown>] [--urgency blocking|soon|fyi] [--choice <a> --choice <b> --recommend <b>] [--text] [--file brief.json] [--attach <path>]... [--mermaid <file>] [--to user|orchestrator] [--kind approval|merge|deploy|migration|credentials|login|permission] [--timeout 30m --default <answer>] [--needs-desk] [--wait [--wait-max 9m]] [common]  (raise a brief from $SAMBL_AGENT_ID; a worker's goes to its orchestrator first and to the user if it escalates it or does not answer within the escalation time (default 3m), anyone else's to the user; --attach images are copied by the daemon, so a screenshot in your scratch folder stays viewable; --to user, --kind and --needs-desk send it straight to the user; a blocking one shows your running stage as Blocked until it resolves; --wait prints the answer, or after --wait-max (default 9m) \"still waiting; answer will be delivered to your session\" and exits 0: the answer is then typed into your session)");
            println!("  sambl brief permission [--timeout 10m]  (Claude Code's PermissionRequest hook in Sambl-launched sessions: reads the hook JSON on stdin, raises a blocking permission brief (Allow once / Always allow this rule / Deny + note) and prints the hook decision; no answer in time leaves the prompt to the terminal)");
            println!("  sambl brief answer <id> [--choice <c>] [--text <t>] [--check <item>]... [--action <a>] [common]  (the first answer wins; an agent answers as $SAMBL_AGENT_ID)");
            println!("  sambl brief withdraw <id> [--reason <r>] | escalate <id> [--note <n>] (the orchestrator hands a brief to the user, with a note the user sees next to the question) | list [--run <id>] [--all] [--mine] [--json] [common]  (--mine: only the briefs you asked, from $SAMBL_AGENT_ID or your pane)");
            println!("  sambl agent waiting [--event stop|idle]  (run by the Stop and idle Notification hooks of Sambl-launched Claude Code sessions: reads the hook JSON on stdin and reports the last assistant message to $SAMBL_DAEMON_URL; always exits 0)");
            for line in check::CHECK_USAGE {
                println!("{line}");
            }
            for line in scratch::SCRATCH_USAGE {
                println!("{line}");
            }
            println!("  sambl daemon start|status|stop [--project <path>] [--json]  (the background HTTP daemon at $SAMBL_DAEMON_URL, default 127.0.0.1:4499; start appends its output to <data dir>/logs/sambld-<project key>.log, status prints that path and how the last run ended)");
            println!("  sambl daemon log [--lines <n>] [--project <path>]  (the last n lines of the daemon log, default 50)");
            println!("  sambl daemon restart --yes [--dry-run] [--script <path>]  (rebuild and restart Sambl with scripts/restart-sambl.cmd, also from inside a pane: started outside the pane's job and process tree, without SAMBL_* variables, elevated when the daemon is; prints the new log its output goes to. Restarts every pane: an agent asks the user first. --dry-run prints what it would run)");
            println!("  sambl daemon ui-url  (the UI dev server URL with the daemon's API token, for a browser tab; docs/daemon-ops.md \"Security model\")");
            println!("  sambl worker repo add <rel-path> [--no-wait] [common]  (multi-repo: the daemon creates the repo's plan branch and a checkout in your mirror; waits while a base branch is chosen and while the repo's setup command runs)");
        }
    }
}

fn cmd_snapshot(args: &[String]) -> ! {
    let mut project = ".".to_string();
    let mut json = false;
    let mut recent = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--project" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    project = p.clone();
                }
            }
            "--json" => json = true,
            // The daemon's default `GET /snapshot` view, e.g. to measure it.
            "--recent" => recent = true,
            _ => {}
        }
        i += 1;
    }
    // Like every other verb, an explicit daemon URL wins over the local
    // journal, so isolated daemons never read another daemon's state.
    let daemon_url = std::env::var("SAMBL_DAEMON_URL")
        .ok()
        .filter(|url| !url.trim().is_empty());
    let path = journal_path(&project);
    let loaded = match &daemon_url {
        Some(url) => fetch_snapshot(url),
        None => load_snapshot(&path),
    }
    .map(|snap| {
        if recent {
            snap.recent(sambl_wire::RECENT_MESSAGES_PER_RUN)
        } else {
            snap
        }
    });
    match loaded {
        Ok(snap) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&snap).unwrap_or_else(|e| fail(&e.to_string()))
                );
            } else {
                println!("cursor {}", snap.cursor);
                for r in &snap.runs {
                    println!("{}  {:?}  {}", r.id.0, r.status, r.title);
                }
                for a in &snap.attention {
                    println!("! {}  {}", a.id, a.label);
                }
                for pane in &snap.panes {
                    println!("{}", pane_line(pane, &snap.agents));
                }
                if snap.runs.is_empty() {
                    match &daemon_url {
                        Some(url) => println!("(no runs — daemon at {url})"),
                        None => println!("(no runs — journal at {})", path.display()),
                    }
                }
            }
            std::process::exit(0);
        }
        Err(e) => fail(&e),
    }
}

/// One pane of `sambl snapshot`: its state (live, sleeping, stopped), run
/// and title. A sleeping pane says since when and why, or that it cannot
/// resume.
fn pane_line(pane: &sambl_wire::Pane, agents: &[sambl_wire::Agent]) -> String {
    let live = agents
        .iter()
        .filter(|agent| agent.pane_id == pane.id)
        .map(|agent| agent.id.0.as_str())
        .collect::<Vec<_>>();
    let state = match (&pane.sleeping, live.first()) {
        (Some(sleep), _) => {
            let reason = serde_json::to_value(sleep.reason)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            match &sleep.cannot_resume {
                Some(why) => format!("sleeping ({reason} at {}; cannot resume: {why})", sleep.at),
                None => format!("sleeping ({reason} at {})", sleep.at),
            }
        }
        (None, Some(agent)) => format!("live ({agent})"),
        (None, None) => "stopped".into(),
    };
    format!(
        "pane {}  {}  {}  {}",
        pane.id.0, pane.run_id.0, state, pane.title
    )
}

/// `sambl pane sleep|wake`: stop a pane's agent while keeping its
/// conversation, or resume it. `wake --previous`: the panes awake before
/// the last restart.
fn cmd_pane(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("pane needs sleep|wake"));
    if sub == "wake" && has_flag(&rest, "--previous") {
        if take_flag(&rest, "--pane", false).is_some() || has_flag(&rest, "--fresh") {
            fail("pane wake --previous takes no --pane or --fresh");
        }
        send_frame(&common, serde_json::json!({"kind": "panes-wake-previous"}));
    }
    let pane_id = take_flag(&rest, "--pane", true);
    let params = match sub {
        "sleep" => serde_json::json!({"kind": "pane-sleep", "pane_id": pane_id}),
        "wake" => serde_json::json!({
            "kind": "pane-wake",
            "pane_id": pane_id,
            "fresh": has_flag(&rest, "--fresh"),
        }),
        other => fail(&format!("unknown pane subcommand '{other}'")),
    };
    send_frame(&common, params);
}

fn load_snapshot(path: &std::path::Path) -> Result<sambl_wire::Snapshot, String> {
    let j = Journal::open_without_migration(path).map_err(|e| e.to_string())?;
    j.snapshot().map_err(|e| e.to_string())
}

fn fetch_snapshot(url: &str) -> Result<sambl_wire::Snapshot, String> {
    // The CLI contract is the full dump, never the UI's recent view.
    let body = http_body_at(url, "GET", "/snapshot?full=1", None);
    serde_json::from_str(&body).map_err(|e| format!("bad snapshot from {url}: {e}: {body}"))
}

fn fail(msg: &str) -> ! {
    eprintln!("sambl: {msg}");
    std::process::exit(1);
}

fn print_response(line: &str, json: bool) {
    if json {
        println!("{line}");
        return;
    }
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(v) => {
            if let Some(e) = v.get("error") {
                fail(&format!("daemon: {e}"));
            }
            let out = serde_json::to_string_pretty(v.get("result").unwrap_or(&v))
                .unwrap_or_else(|_| line.to_string());
            println!("{out}");
        }
        Err(e) => fail(&e.to_string()),
    }
}
/// One command to a live session: ensure the HTTP sidecar is up, mint a
/// run bound to `--root`, spawn one omp agent. Leaves the daemon running.
fn cmd_up(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let root = take_flag(&rest, "--root", false).unwrap_or_else(|| {
        std::fs::canonicalize(&common.project)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| common.project.clone())
    });
    let name = take_flag(&rest, "--name", false).unwrap_or_default();
    // Like every verb, an explicit daemon URL wins; otherwise the local
    // HTTP daemon, started when it is not up yet.
    let base = std::env::var("SAMBL_DAEMON_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| {
            ensure_http_daemon(&common.project);
            "http://127.0.0.1:4499".into()
        });
    // --name titles the plan and, when the workspace is new, names it too;
    // the daemon never renames an existing workspace.
    let mut create = serde_json::json!({
        "kind": "run-create",
        "name": name,
        "root": root,
    });
    if !name.trim().is_empty() {
        create["workspace_name"] = name.clone().into();
    }
    let created = rpc_http_at(&base, &common, create);
    if let Some(e) = created.get("error") {
        if !e.is_null() {
            fail(&format!("run-create: {e}"));
        }
    }
    let snap: serde_json::Value =
        serde_json::from_str(&http_body_at(&base, "GET", "/snapshot", None))
            .unwrap_or_else(|e| fail(&e.to_string()));
    let run_id = snap["runs"]
        .as_array()
        .and_then(|rs| rs.last())
        .and_then(|r| r["id"].as_str())
        .unwrap_or_else(|| fail("run-create produced no run"))
        .to_string();
    let pane_id = format!(
        "pane-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let spawned = rpc_http_at(
        &base,
        &common,
        serde_json::json!({
            "kind": "agent-spawn",
            "run_id": run_id,
            "pane_id": pane_id,
            "profile": {
                "name": "omp",
                "binary": std::env::var("SAMBL_OMP_BIN").unwrap_or_else(|_| "omp".into()),
                "args": ["--model", "default"],
                "profile": "",
            },
        }),
    );
    if let Some(e) = spawned.get("error") {
        if !e.is_null() {
            fail(&format!("agent-spawn: {e}"));
        }
    }
    if common.json {
        println!(
            "{}",
            serde_json::json!({
                "run_id": run_id,
                "pane_id": pane_id,
                "spawn": spawned.get("result"),
            })
        );
    } else {
        println!("live  run {run_id}  pane {pane_id}");
        println!("daemon {base}");
    }
    std::process::exit(0);
}

fn sambld_bin() -> String {
    std::env::var("SAMBLD_BIN").unwrap_or_else(|_| {
        std::env::current_exe()
            .ok()
            .and_then(|p| {
                p.parent()
                    .map(|d| d.join("sambld").to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "sambld".into())
    })
}

/// One request to the daemon at `base`; the response body. Fails with a
/// clear message when the daemon refuses this CLI: no or a wrong API token
/// (401), another protocol version (409), or a command a daemon from before
/// the version handshake does not know (400 without the protocol header).
fn http_body_at(base: &str, method: &str, path: &str, body: Option<&str>) -> String {
    http_body_within(base, method, path, body, READ_TIMEOUT)
}

/// [`http_body_at`] for a request the daemon may take longer than
/// [`READ_TIMEOUT`] to answer (it runs other programs first).
fn http_body_within(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    read_timeout: std::time::Duration,
) -> String {
    let addr = base
        .strip_prefix("http://")
        .unwrap_or(base)
        .trim_end_matches('/');
    let response = if method == "POST" && path == "/cmd" {
        cmd_exchange_with(
            addr,
            body.unwrap_or(""),
            read_timeout,
            cmd_patience(),
            &sambl_natives::awake::AwakeClock::system(),
        )
        .unwrap_or_else(|why| fail(&why))
    } else {
        try_exchange(addr, method, path, body.unwrap_or(""), read_timeout)
            .unwrap_or_else(|e| fail(&e.to_string()))
    };
    if let Some(why) = refusal(&response, addr) {
        fail(&why);
    }
    response.body
}

/// A daemon's HTTP answer, as far as the CLI looks at it.
struct HttpResponse {
    status: u16,
    /// `X-Sambl-Protocol`: `None` from a daemon before the handshake.
    protocol: Option<u32>,
    /// `X-Sambl-Notice`: a line for the agent running this CLI (its
    /// knowledge digest), printed to stderr as it arrives.
    notice: Option<String>,
    body: String,
}

/// Headers every request carries: the API token, when this CLI has one
/// (`sambl_natives::token::client_token`), and its protocol version.
fn auth_headers() -> String {
    let mut headers = format!(
        "{}: {}\r\n",
        sambl_wire::PROTOCOL_HEADER,
        sambl_wire::PROTOCOL_VERSION
    );
    if let Some(token) = sambl_natives::token::client_token() {
        headers.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    headers
}

/// Hook commands take what the daemon holds for their agent themselves (or
/// print nothing the agent would see): they send no agent header.
static NO_NOTICES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This CLI runs for a hook: see [`NO_NOTICES`].
pub(crate) fn no_notices() {
    NO_NOTICES.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The agent header of a `/cmd` from an agent's own CLI (`SAMBL_AGENT_ID`),
/// so the daemon can hand over its pending notice once.
fn agent_header() -> String {
    if NO_NOTICES.load(std::sync::atomic::Ordering::Relaxed) {
        return String::new();
    }
    match std::env::var("SAMBL_AGENT_ID") {
        Ok(agent)
            if !agent.trim().is_empty() && agent.trim().chars().all(|ch| ch.is_ascii_graphic()) =>
        {
            format!("{}: {}\r\n", sambl_wire::AGENT_HEADER, agent.trim())
        }
        _ => String::new(),
    }
}

/// Why the daemon at `addr` refused this CLI, if it did. A daemon from
/// before the handshake (no protocol header) is served as before: it ignores
/// the token and the version, so a new CLI keeps working against it until
/// it is restarted; only a command it does not know fails, with a hint.
fn refusal(response: &HttpResponse, addr: &str) -> Option<String> {
    let error = serde_json::from_str::<serde_json::Value>(&response.body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| response.body.clone());
    match (response.status, response.protocol) {
        (401, _) => Some(format!("daemon http://{addr} refused this CLI: {error}")),
        (409, _) => Some(format!("daemon http://{addr}: {error}")),
        (_, Some(theirs)) => sambl_wire::protocol_mismatch(theirs, sambl_wire::PROTOCOL_VERSION)
            .map(|why| format!("daemon http://{addr}: {why}")),
        (400, None) => Some(format!(
            "daemon http://{addr} rejected the request ({error}). It predates the protocol \
             handshake, so it is older than this CLI and may not know this command: {}",
            sambl_wire::RESTART_DAEMON_HINT
        )),
        _ => None,
    }
}

/// How long the CLI waits for one answer before it gives up, or (for a
/// `/cmd` with a request id, against a daemon that replays) asks again.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// How long a `/cmd` is asked again, in all, after its answer did not come
/// in time: `SAMBL_CMD_PATIENCE_SECS`, else five minutes. The daemon applies
/// it once whatever happens; this only bounds how long the CLI waits to
/// learn the outcome.
fn cmd_patience() -> std::time::Duration {
    let secs = std::env::var("SAMBL_CMD_PATIENCE_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(300);
    std::time::Duration::from_secs(secs)
}

/// POST one `/cmd` frame. When the answer does not come in time (or the
/// connection drops after the request went out) and the frame carries a
/// request id, a daemon with the `request-replay` feature is asked again
/// with the same frame: it applies the command once and answers the resend
/// with the first answer, waiting for it while it runs. A daemon without
/// the feature is not asked again (it would apply the command twice), so
/// the CLI fails as before. Each answer is waited for `read_timeout`, the
/// resends for `patience` of `awake` time in all; the error says why it
/// gave up.
fn cmd_exchange_with(
    addr: &str,
    body: &str,
    read_timeout: std::time::Duration,
    patience: std::time::Duration,
    awake: &sambl_natives::awake::AwakeClock,
) -> Result<HttpResponse, String> {
    let resendable = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .is_some_and(|frame| {
            frame["request_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        });
    let started = std::time::Instant::now();
    // Awake time: a command whose answer was lost to a PC suspend is asked
    // again after the wake (the daemon slept too), not given up on.
    let patient = awake.deadline(patience);
    let mut replays: Option<bool> = None;
    let mut told: Option<std::time::Instant> = None;
    loop {
        let outcome = try_exchange(addr, "POST", "/cmd", body, read_timeout);
        let still_running = outcome.as_ref().is_ok_and(|response| {
            serde_json::from_str::<serde_json::Value>(&response.body)
                .ok()
                .and_then(|v| v["error"]["code"].as_i64())
                == Some(i64::from(sambl_wire::STILL_RUNNING_CODE))
        });
        let error = match outcome {
            Ok(response) if !still_running => return Ok(response),
            Ok(_) => "still running".to_string(),
            Err(e) => e.to_string(),
        };
        let resend =
            resendable && !patient.passed() && *replays.get_or_insert_with(|| daemon_replays(addr));
        if !resend {
            return Err(if still_running {
                format!("daemon http {addr}: the command is still running after {} s; it is applied once, check its outcome", started.elapsed().as_secs())
            } else if told.is_some() || !resendable {
                format!("{error}; {}", no_answer_reason(addr))
            } else {
                error
            });
        }
        // Never wait silently: say why there is no answer (busy, hung,
        // restarting), and again every half minute.
        if told.is_none_or(|at| at.elapsed() >= NO_ANSWER_UPDATE) {
            if told.is_none() {
                eprintln!(
                    "sambl: daemon http {addr}: no answer yet ({error}); {}; waiting for it (the command is applied once)",
                    no_answer_reason(addr)
                );
            } else {
                eprintln!(
                    "sambl: daemon http {addr}: still no answer after {} s; {}",
                    started.elapsed().as_secs(),
                    no_answer_reason(addr)
                );
            }
            told = Some(std::time::Instant::now());
        }
        if still_running {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
}

/// How often a CLI waiting for an answer says so again.
const NO_ANSWER_UPDATE: std::time::Duration = std::time::Duration::from_secs(30);

/// Why the daemon at `addr` does not answer, from its `/health` (answered
/// without waiting for the daemon lock).
fn no_answer_reason(addr: &str) -> String {
    use std::io::{Read, Write};
    let Ok(socks) = daemon_sockets(addr) else {
        return "the daemon address does not resolve".into();
    };
    let fetched = connect_any(&socks, std::time::Duration::from_secs(1))
        .map_err(|error| error.to_string())
        .and_then(|mut stream| {
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(4)))
                .ok();
            let request =
                format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
            stream
                .write_all(request.as_bytes())
                .map_err(|error| error.to_string())?;
            let mut text = String::new();
            match stream.read_to_string(&mut text) {
                Ok(_) => Ok(text),
                Err(_) if text.contains("\r\n\r\n") => Ok(text),
                Err(error) => Err(format!("no answer ({error})")),
            }
        });
    describe_health(fetched)
}

/// [`no_answer_reason`] from the raw `/health` exchange: `Err` when it could
/// not connect (`refused` and the like) or got no answer.
fn describe_health(fetched: Result<String, String>) -> String {
    let text = match fetched {
        Ok(text) => text,
        Err(error) if error.starts_with("no answer") => {
            return "the daemon does not answer its health check either: it is hung or paging hard, and its supervisor restarts it after about 3 minutes of this".into()
        }
        Err(_) => {
            return "the daemon is not running: it is restarting (its supervisor starts it again within seconds)".into()
        }
    };
    let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    let Ok(health) = serde_json::from_str::<serde_json::Value>(body.trim()) else {
        return "the daemon is starting or busy (no health answer yet)".into();
    };
    let held = health["lock"]["held_ms"].as_u64();
    let holder = health["lock"]["holder"].as_str();
    let stalled: Vec<&str> = health["stalled"]
        .as_array()
        .map(|names| names.iter().filter_map(|name| name.as_str()).collect())
        .unwrap_or_default();
    let mut state = match (health["busy"].as_bool() == Some(true), held, holder) {
        (true, Some(ms), Some(holder)) => format!(
            "the daemon is busy: {holder} has held its lock for {} s and requests wait their turn",
            ms / 1000
        ),
        (true, ..) => "the daemon is busy: requests wait their turn for its lock".into(),
        _ => "the daemon answers its health check; the command waits its turn".into(),
    };
    if !stalled.is_empty() {
        state.push_str(&format!(
            " (stalled: {}; its supervisor restarts it if this lasts)",
            stalled.join(", ")
        ));
    }
    state
}

/// Whether the daemon at `addr` applies a resent request once
/// (`request-replay`, answered by `GET /hello` without the daemon lock).
fn daemon_replays(addr: &str) -> bool {
    try_exchange(addr, "GET", "/hello", "", READ_TIMEOUT)
        .ok()
        .filter(|response| response.status == 200)
        .and_then(|response| serde_json::from_str::<sambl_wire::Hello>(&response.body).ok())
        .is_some_and(|hello| hello.features.iter().any(|f| f == "request-replay"))
}

/// Send one request and read the whole response; an error once the
/// request may have been sent (a read timeout, a reset).
fn try_exchange(
    addr: &str,
    method: &str,
    path: &str,
    body: &str,
    read_timeout: std::time::Duration,
) -> std::io::Result<HttpResponse> {
    use std::io::{Read, Write};
    let mut s = connect_daemon(addr);
    s.set_read_timeout(Some(read_timeout)).ok();
    let agent = if method == "POST" && path == "/cmd" {
        agent_header()
    } else {
        String::new()
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{}{agent}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        auth_headers(),
        body.len()
    );
    s.write_all(req.as_bytes())?;
    // Stop at Content-Length instead of EOF: on Windows a concurrently
    // spawned child can inherit the daemon's accepted socket, so the close
    // may arrive late or as a reset after the full response.
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if http_response_complete(&buf) {
            break;
        }
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let text = String::from_utf8_lossy(&buf);
    match text.split_once("\r\n\r\n") {
        Some((head, rest)) => {
            let response = parse_response(head, rest);
            if let Some(notice) = &response.notice {
                eprintln!("sambl: {notice}");
            }
            Ok(response)
        }
        None => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "truncated http",
        )),
    }
}

/// Status and protocol header of a response head, plus its body.
fn parse_response(head: &str, body: &str) -> HttpResponse {
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let protocol = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| {
            name.trim()
                .eq_ignore_ascii_case(sambl_wire::PROTOCOL_HEADER)
        })
        .and_then(|(_, value)| value.trim().parse().ok());
    let notice = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case(sambl_wire::NOTICE_HEADER))
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty());
    HttpResponse {
        status,
        protocol,
        notice,
        body: body.trim().to_string(),
    }
}

/// Connect to the daemon at `addr`, retrying while it is down for
/// [`connect_retry_budget`]. Only the connect is retried: nothing has been
/// sent yet, so a retry can never apply a command twice.
fn connect_daemon(addr: &str) -> std::net::TcpStream {
    connect_daemon_within(
        addr,
        connect_retry_budget(),
        &sambl_natives::awake::AwakeClock::system(),
    )
    .unwrap_or_else(|why| fail(&why))
}

/// [`connect_daemon`] retrying for `budget` of `awake` time: a PC that
/// slept while the daemon restarted does not lose a worker's report the
/// moment it wakes (the daemon's supervisor slept too).
fn connect_daemon_within(
    addr: &str,
    budget: std::time::Duration,
    awake: &sambl_natives::awake::AwakeClock,
) -> Result<std::net::TcpStream, String> {
    use std::time::Duration;
    let socks = daemon_sockets(addr)?;
    let deadline = awake.deadline(budget);
    let mut delay = Duration::from_millis(250);
    let mut told = false;
    loop {
        match connect_any(&socks, Duration::from_millis(400)) {
            Ok(s) => return Ok(s),
            Err(e) if delay <= deadline.remaining() => {
                if !told {
                    eprintln!(
                        "sambl: daemon http {addr}: {e}; retrying for up to {} s (its supervisor restarts a crashed daemon)",
                        budget.as_secs()
                    );
                    told = true;
                }
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_secs(5));
            }
            Err(e) => return Err(format!("daemon http {addr}: {e}")),
        }
    }
}

/// The addresses of the daemon at `host:port`: an IP address as given, a
/// host name (`localhost:4499`) resolved, IPv4 first (the daemon listens
/// on 127.0.0.1).
fn daemon_sockets(addr: &str) -> Result<Vec<std::net::SocketAddr>, String> {
    use std::net::ToSocketAddrs;
    if let Ok(sock) = addr.parse::<std::net::SocketAddr>() {
        return Ok(vec![sock]);
    }
    let mut socks: Vec<std::net::SocketAddr> = addr
        .to_socket_addrs()
        .map_err(|e| format!("bad daemon addr {addr} (expected host:port): {e}"))?
        .collect();
    socks.sort_by_key(|sock| !sock.is_ipv4());
    if socks.is_empty() {
        return Err(format!("bad daemon addr {addr}: it resolves to no address"));
    }
    Ok(socks)
}

/// Connect to the first of `socks` that answers.
fn connect_any(
    socks: &[std::net::SocketAddr],
    timeout: std::time::Duration,
) -> std::io::Result<std::net::TcpStream> {
    let mut last = None;
    for sock in socks {
        match std::net::TcpStream::connect_timeout(sock, timeout) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no daemon address")))
}

/// How long a refused connection is retried: `SAMBL_DAEMON_RETRY_SECS`,
/// else 90 s inside a Sambl pane (`SAMBL_AGENT_ID` set: a worker must not
/// lose its report while the daemon restarts, which takes at most about a
/// minute), else not at all.
fn connect_retry_budget() -> std::time::Duration {
    let secs = std::env::var("SAMBL_DAEMON_RETRY_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            if std::env::var("SAMBL_AGENT_ID").is_ok_and(|id| !id.trim().is_empty()) {
                90
            } else {
                0
            }
        });
    std::time::Duration::from_secs(secs)
}

/// True once `buf` holds the headers and a body of the declared length.
fn http_response_complete(buf: &[u8]) -> bool {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..end]);
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .is_some_and(|len| buf.len() >= end + 4 + len)
}

fn rpc_http_at(base: &str, common: &Common, params: serde_json::Value) -> serde_json::Value {
    rpc_http_within(base, common, params, READ_TIMEOUT)
}

fn rpc_http_within(
    base: &str,
    common: &Common,
    params: serde_json::Value,
    read_timeout: std::time::Duration,
) -> serde_json::Value {
    let frame = serde_json::json!({
        "jsonrpc": "2.0",
        "id": common.id,
        "method": "cmd",
        "params": params,
        "trace_id": common.trace,
        "request_id": sambl_wire::fresh_request_id(),
    });
    let body = serde_json::to_string(&frame).unwrap_or_else(|e| fail(&e.to_string()));
    let raw = http_body_within(base, "POST", "/cmd", Some(&body), read_timeout);
    serde_json::from_str(&raw).unwrap_or_else(|e| fail(&format!("bad rpc json: {e}: {raw}")))
}

/// The HTTP daemon's `host:port`: `SAMBL_DAEMON_URL` when set, else the
/// default `127.0.0.1:4499`.
fn daemon_addr() -> String {
    std::env::var("SAMBL_DAEMON_URL")
        .ok()
        .map(|url| {
            let url = url.trim();
            url.strip_prefix("http://")
                .unwrap_or(url)
                .trim_end_matches('/')
                .to_string()
        })
        .filter(|addr| !addr.is_empty())
        .unwrap_or_else(|| "127.0.0.1:4499".into())
}

/// `sambld supervise` exit code when a supervisor for the project and port
/// already runs (`sambl_daemon::supervise::ALREADY_SUPERVISED_EXIT`).
const ALREADY_SUPERVISED_EXIT: i32 = 3;

/// Longest wait for a supervisor that is between restarts: its largest
/// backoff plus a start.
const SUPERVISED_RESTART_WAIT: std::time::Duration = std::time::Duration::from_secs(70);

/// Longest wait for the daemon a fresh supervisor starts. Before it serves
/// it opens and replays the journal and resumes every pane: 2-3 s on a
/// quiet machine with a big journal, more while builds run. A supervisor
/// that gives up (5 crashes) exits and ends the wait sooner.
const SUPERVISED_START_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Start `sambld supervise` for `project` in the background unless a
/// daemon already answers at [`daemon_addr`]. The supervisor runs
/// `serve-http` and restarts it after a crash. Their stdout and stderr are
/// appended to the daemon log (`sambl daemon log`).
fn ensure_http_daemon(project: &str) {
    let addr = daemon_addr();
    if daemon_state(&addr).up() {
        return;
    }
    let port = match addr.rsplit_once(':') {
        Some(("127.0.0.1" | "localhost", port)) if port.parse::<u16>().is_ok() => port,
        _ => fail(&format!(
            "no daemon at {addr}, and only a local 127.0.0.1:<port> daemon can be started"
        )),
    };
    let bin = sambld_bin();
    let log = sambl_natives::daemon_log::log_path(project);
    // Crashes the supervisor reports past this offset are of this start.
    let log_offset = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
    let mut cmd = std::process::Command::new(&bin);
    cmd.arg("supervise")
        .arg("--project")
        .arg(project)
        .arg("--port")
        .arg(port);
    let mut child = sambl_natives::daemon_log::spawn_detached(&mut cmd, &log).unwrap_or_else(|e| {
        fail(&format!(
            "spawn {bin} supervise (log {}): {e}",
            log.display()
        ))
    });
    let started = wait_for_start(
        &addr,
        &sambl_natives::awake::AwakeClock::system(),
        (SUPERVISED_START_WAIT, SUPERVISED_RESTART_WAIT),
        || daemon_state(&addr),
        || sambl_natives::daemon_log::crash_since(&log, log_offset).is_some(),
        || match child.try_wait() {
            Ok(Some(status)) => Some(status.code()),
            _ => None,
        },
    );
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    // Alive and silent once the wait is over, it is busy, and up.
    match started {
        StartWait::Answered => return,
        StartWait::NoAnswer { busy: true } if daemon_state(&addr).up() => return,
        _ => {}
    }
    let why = if started == StartWait::Crashed {
        ": it exited while starting, and its supervisor restarts it unless it gave up (`sambl daemon status`)"
    } else {
        ""
    };
    let tail = sambl_natives::daemon_log::tail(&log, 20).unwrap_or_default();
    // A panic's backtrace can push its message out of the tail.
    let end = sambl_natives::daemon_log::last_lifecycle(&log)
        .and_then(|(_, end)| end)
        .filter(|end| !tail.contains(end.as_str()))
        .map(|end| format!("last daemon end: {end}\n"))
        .unwrap_or_default();
    fail(&format!(
        "daemon http did not come up on {addr}{why}; log {}:\n{end}{tail}",
        log.display()
    ));
}

/// How a daemon start that [`wait_for_start`] watched ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartWait {
    /// The daemon answered.
    Answered,
    /// The supervisor logged a crash of this start.
    Crashed,
    /// The wait ended without an answer; `busy` when the last look found
    /// the daemon alive and silent ([`DaemonState::Busy`]).
    NoAnswer { busy: bool },
}

/// Wait until the daemon answers (`state`), for `waits.0` of `awake` time,
/// or `waits.1` once the supervisor `exited` saying another one has the
/// daemon (it is about to restart it); any other exit, or a crash the
/// supervisor logged (`crashed`), ends the wait. Only an answer counts
/// while the start goes on: a daemon takes connections from its bind on,
/// also while it opens the journal and when it crashes doing that. Awake
/// time: a PC that slept while the daemon started does not give up on it
/// the moment it wakes.
fn wait_for_start(
    addr: &str,
    awake: &sambl_natives::awake::AwakeClock,
    waits: (std::time::Duration, std::time::Duration),
    mut state: impl FnMut() -> DaemonState,
    mut crashed: impl FnMut() -> bool,
    mut exited: impl FnMut() -> Option<Option<i32>>,
) -> StartWait {
    let started = std::time::Instant::now();
    let since = awake.now_ms();
    let mut wait_for = waits.0;
    let mut busy = false;
    let mut said_waiting = false;
    while awake.now_ms().saturating_sub(since) < wait_for.as_millis() as u64 {
        std::thread::sleep(std::time::Duration::from_millis(120));
        match state() {
            DaemonState::Answers => return StartWait::Answered,
            now => busy = matches!(now, DaemonState::Busy { .. }),
        }
        if crashed() {
            return StartWait::Crashed;
        }
        if !said_waiting && started.elapsed() >= std::time::Duration::from_secs(3) {
            said_waiting = true;
            eprintln!(
                "sambl: waiting for the daemon on {addr} to finish starting (up to {} s)...",
                wait_for.as_secs()
            );
        }
        match exited() {
            // Another supervisor has this daemon and is about to restart it.
            Some(Some(ALREADY_SUPERVISED_EXIT)) => wait_for = waits.1,
            Some(_) => break,
            None => {}
        }
    }
    StartWait::NoAnswer { busy }
}

/// How long [`daemon_state`] waits for `/health`. The daemon answers it
/// under its lock, which a busy daemon (resuming panes, a check) can hold
/// for a few seconds, 20 s and more right after a start.
const DAEMON_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// What [`daemon_state`] found at the daemon address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DaemonState {
    /// A sambld answered `/health`.
    Answers,
    /// It took the connection but gave no answer within
    /// [`DAEMON_PROBE_TIMEOUT`], and the daemon process that holds the
    /// daemon lock (`pid`) runs: busy, for example on its lock. Up: `stop`
    /// must not call it not running, nor `start` start another. `pid` is
    /// `None` for a daemon on another host, which cannot be checked.
    Busy { pid: Option<u32> },
    /// Nothing serves: nothing listens, something else answers, or the
    /// port takes connections but no daemon process runs (one that died
    /// after its bind while a child still held the socket).
    Down,
}

impl DaemonState {
    fn up(self) -> bool {
        self != DaemonState::Down
    }
}

/// Whether a sambld answers at `addr`. Asks `/health`, which is small and
/// needs no token: `/snapshot` grows with the journal (5 MB and 0.4-4 s to
/// a first byte by 2026-10), so a short probe of it never saw the daemon
/// and `sambl daemon start` reported a running daemon as not coming up. A
/// daemon that would refuse this CLI's token or version still answers
/// here: the next request says why, instead of starting a second daemon.
/// A connection without an answer is a busy daemon only while the process
/// in the daemon lock file runs ([`DaemonState::Busy`]).
fn daemon_state(addr: &str) -> DaemonState {
    use sambl_natives::health::Probe;
    let Ok(sock) = addr.parse::<std::net::SocketAddr>().or_else(|_| {
        use std::net::ToSocketAddrs;
        addr.to_socket_addrs()
            .ok()
            .and_then(|mut all| all.next())
            .ok_or(())
    }) else {
        return DaemonState::Down;
    };
    match sambl_natives::health::probe(sock, DAEMON_PROBE_TIMEOUT) {
        Probe::Sambld { .. } | Probe::Stalled { .. } => DaemonState::Answers,
        Probe::NoAnswer if !sock.ip().is_loopback() => DaemonState::Busy { pid: None },
        Probe::NoAnswer => match daemon_lock_owner() {
            Some(pid) => DaemonState::Busy { pid: Some(pid) },
            None => DaemonState::Down,
        },
        probe if probe.is_older_sambld() => DaemonState::Answers,
        _ => DaemonState::Down,
    }
}

/// The running daemon that holds this data dir's journal lock
/// (`sambld serve-http` takes it before it binds), if one does.
fn daemon_lock_owner() -> Option<u32> {
    let journals = sambl_natives::journal_path(".").parent()?.to_path_buf();
    sambl_natives::lock::live_owner(&journals.join(sambl_natives::lock::DAEMON_LOCK))
}

/// The daemon's half of the handshake: `GET /hello`, answered without the
/// daemon lock, else `/health` for a daemon from before `/hello`; `None`
/// for a daemon from before both. `Err` when it does not answer in time: a
/// daemon resuming its panes right after a start holds its lock 10 s and
/// more, and `sambl daemon start` must not report that daemon as failed.
fn daemon_hello(addr: &str) -> Result<Option<sambl_wire::Hello>, String> {
    for path in ["/hello", "/health"] {
        let response =
            try_exchange(addr, "GET", path, "", READ_TIMEOUT).map_err(|e| e.to_string())?;
        if let Ok(hello) = serde_json::from_str(&response.body) {
            return Ok(Some(hello));
        }
    }
    Ok(None)
}

/// `sambl daemon start|status|log|stop`: the background HTTP daemon of
/// `--project` at [`daemon_addr`], and its log under the data dir.
fn cmd_daemon(args: &[String]) -> ! {
    let verb = args.first().map(String::as_str).unwrap_or("");
    let (common, rest) = parse_common(args.get(1..).unwrap_or(&[]));
    let addr = daemon_addr();
    let log = sambl_natives::daemon_log::log_path(&common.project);
    match verb {
        "start" => {
            ensure_http_daemon(&common.project);
            print_daemon_status(&addr, &log, common.json);
        }
        "status" => print_daemon_status(&addr, &log, common.json),
        "restart" => {
            if let Err(error) = restart::run(&rest) {
                fail(&error);
            }
        }
        "autostart" => daemon_autostart(&rest, &common),
        // For a browser tab on the UI's dev server: the desktop window gets
        // the token from the shell, a tab only from its URL.
        "ui-url" => match sambl_natives::token::client_token() {
            Some(token) => {
                let daemon = if addr == "127.0.0.1:4499" {
                    String::new()
                } else {
                    format!("daemon=http://{addr}&")
                };
                println!("http://localhost:5199/?{daemon}token={token}");
            }
            None => fail(&format!(
                "no API token yet: ${} is unset and {} does not exist (the daemon creates it when it starts)",
                sambl_natives::token::TOKEN_ENV,
                sambl_natives::token::token_path(&sambl_natives::data_dir()).display()
            )),
        },
        "log" => {
            let lines = take_flag(&rest, "--lines", false)
                .map(|n| {
                    n.parse::<usize>()
                        .unwrap_or_else(|_| fail(&format!("--lines wants a number, got '{n}'")))
                })
                .unwrap_or(50);
            match sambl_natives::daemon_log::tail(&log, lines) {
                Ok(text) => print!("{text}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => fail(&format!(
                    "no daemon log at {} (a daemon started by sambl writes one)",
                    log.display()
                )),
                Err(e) => fail(&format!("read {}: {e}", log.display())),
            }
        }
        "stop" => {
            // Panes run on this daemon, and so does the agent asking.
            if std::env::var("SAMBL_AGENT_ID").is_ok_and(|id| !id.trim().is_empty()) {
                fail(
                    "refusing to stop the daemon from inside a Sambl pane ($SAMBL_AGENT_ID is set)",
                );
            }
            if !daemon_state(&addr).up() {
                println!("daemon http://{addr} is not running");
                std::process::exit(0);
            }
            let reply = http_body_at(&addr, "POST", "/shutdown", None);
            if !reply.contains("\"ok\"") {
                fail(&format!("daemon http://{addr} refused to stop: {reply}"));
            }
            for _ in 0..50 {
                if !daemon_state(&addr).up() {
                    println!("daemon http://{addr} stopped");
                    std::process::exit(0);
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            fail(&format!(
                "daemon http://{addr} still answers after shutdown"
            ));
        }
        _ => fail(
            "usage: sambl daemon start|status|log [--lines <n>]|stop|restart --yes [--dry-run] [--script <path>]|ui-url|autostart [on|off|status] [--project <path>] [--json]",
        ),
    }
    std::process::exit(0);
}

/// `sambl daemon autostart on|off|status`: an opt-in entry that runs `sambl
/// daemon start` at sign-in, so the supervisor is back after a reboot. Only
/// this command writes it (`sambl_natives::autostart`).
fn daemon_autostart(rest: &[String], common: &Common) {
    use sambl_natives::autostart;
    let key = autostart::run_key();
    let name = autostart::value_name(&common.project);
    let verb = rest.first().map(String::as_str).unwrap_or("status");
    let report = |state: &str, command: Option<&str>, notes: &[String]| {
        if common.json {
            println!(
                "{}",
                serde_json::json!({"autostart": state, "command": command, "notes": notes})
            );
            return;
        }
        match command {
            Some(command) => println!("autostart {state}: at sign-in Windows runs {command}"),
            None => println!("autostart {state}"),
        }
        for note in notes {
            println!("note: {note}");
        }
    };
    match verb {
        "on" => {
            let exe = std::env::current_exe()
                .unwrap_or_else(|e| fail(&format!("cannot find sambl itself: {e}")));
            let command = autostart::command_line(&exe, &common.project);
            autostart::set(&key, &name, &command)
                .unwrap_or_else(|e| fail(&format!("autostart on: {e}")));
            let mut notes = Vec::new();
            if cfg!(debug_assertions) {
                notes.push(
                    "this sambl is a debug build, so sign-in starts the debug sambld next to it \
                     (10-30x slower); run `target\\release\\sambl.exe daemon autostart on` instead \
                     (docs/daemon-ops.md, \"Release build\")"
                        .to_string(),
                );
            }
            for (var, what) in [
                ("SAMBL_DAEMON_URL", "the default 127.0.0.1:4499"),
                ("SAMBL_DATA_DIR", "the default data dir"),
            ] {
                if std::env::var_os(var).is_some() {
                    notes.push(format!(
                        "${var} is set here but not at sign-in: autostart uses {what}"
                    ));
                }
            }
            report("on", Some(&command), &notes);
        }
        "off" => {
            let removed = autostart::remove(&key, &name)
                .unwrap_or_else(|e| fail(&format!("autostart off: {e}")));
            let notes = if removed {
                Vec::new()
            } else {
                vec!["it was not on".to_string()]
            };
            report("off", None, &notes);
        }
        "status" => {
            match autostart::get(&key, &name)
                .unwrap_or_else(|e| fail(&format!("autostart status: {e}")))
            {
                Some(command) => report("on", Some(&command), &[]),
                None => report("off", None, &[]),
            }
        }
        other => fail(&format!(
            "usage: sambl daemon autostart on|off|status [--project <path>] (got '{other}')"
        )),
    }
}

/// Whether the daemon answers, where its log is, and how its last run in
/// that log ended. A start line with no end while the daemon is down is an
/// abrupt end: killed, or aborted (out of memory aborts without a panic).
fn print_daemon_status(addr: &str, log: &std::path::Path, json: bool) {
    let state = daemon_state(addr);
    let up = state.up();
    // Ask only a daemon that answers: a silent one would not answer
    // `/hello` either, and status would wait for it.
    let (hello, busy_why) = match (state == DaemonState::Answers).then(|| daemon_hello(addr)) {
        Some(Ok(hello)) => (Some(hello), None),
        Some(Err(why)) => (None, Some(why)),
        None => (None, None),
    };
    let protocol = hello
        .as_ref()
        .map(|h| h.as_ref().map(|h| h.protocol_version));
    let protocol_problem = hello
        .flatten()
        .and_then(|h| sambl_wire::Hello::check_daemon(&h).err());
    let bytes = std::fs::metadata(log).ok().map(|m| m.len());
    let last = sambl_natives::daemon_log::last_lifecycle(log);
    let (last_start, last_end) = match &last {
        Some((start, end)) => (Some(start.as_str()), end.as_deref()),
        None => (None, None),
    };
    let abrupt = !up && last_start.is_some() && last_end.is_none();
    let supervisor = sambl_natives::daemon_log::last_supervisor_line(log);
    if json {
        println!(
            "{}",
            serde_json::json!({
                "url": format!("http://{addr}"),
                "up": up,
                "busy": matches!(state, DaemonState::Busy { .. }) || busy_why.is_some(),
                "busy_why": busy_why,
                "log": log.display().to_string(),
                "log_bytes": bytes,
                "last_start": last_start,
                "last_end": last_end,
                "ended_abruptly": abrupt,
                "last_supervisor": supervisor,
                "protocol_version": protocol.flatten(),
                "protocol_problem": protocol_problem,
            })
        );
        return;
    }
    match state {
        DaemonState::Answers => println!("daemon http://{addr} up"),
        DaemonState::Busy { pid } => println!(
            "daemon http://{addr} up, busy: no answer to /health within {} s{}",
            DAEMON_PROBE_TIMEOUT.as_secs(),
            pid.map(|pid| format!(" (daemon pid {pid} runs)"))
                .unwrap_or_default()
        ),
        DaemonState::Down => println!("daemon http://{addr} down"),
    }
    match protocol {
        Some(Some(theirs)) => println!(
            "protocol    {theirs} (this CLI {})",
            sambl_wire::PROTOCOL_VERSION
        ),
        Some(None) => println!(
            "protocol    none: the daemon predates the version handshake; {}",
            sambl_wire::RESTART_DAEMON_HINT
        ),
        None => {}
    }
    if let Some(why) = &busy_why {
        println!("protocol    not known yet: no answer in time ({why}); the daemon is busy, e.g. resuming panes after a start");
    }
    if let Some(problem) = &protocol_problem {
        println!("            {problem}");
    }
    match bytes {
        Some(n) => println!("log {} ({n} bytes)", log.display()),
        None => println!("log {} (none yet)", log.display()),
    }
    if let Some(start) = last_start {
        println!("last start  {start}");
        match last_end {
            Some(end) => println!("last end    {end}"),
            None if up => println!("last end    (still running)"),
            None => println!(
                "last end    none: ended abruptly (killed, or an abort such as out of memory; see docs/daemon-ops.md)"
            ),
        }
    }
    if let Some(line) = supervisor {
        println!("supervisor  {line}");
    }
}

/// Send one command through a spawned `sambld serve` child and print the
/// single response. Resolves the daemon binary via `SAMBLD_BIN`, else a
/// sibling of this exe, else `sambld` on PATH.
fn cmd_send(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let params = rest
        .into_iter()
        .next()
        .unwrap_or_else(|| fail("cmd needs '<params-json>'"));
    let params: serde_json::Value =
        serde_json::from_str(&params).unwrap_or_else(|e| fail(&format!("bad params json: {e}")));
    send_frame(&common, params);
}

/// Flags every mutating verb accepts. Unknown args pass through as `rest`
/// for the verb parser.
struct Common {
    project: String,
    json: bool,
    id: u64,
    trace: String,
}

fn parse_common(args: &[String]) -> (Common, Vec<String>) {
    let mut project = ".".to_string();
    let mut json = false;
    let mut id = 1u64;
    let mut trace: Option<String> = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--project" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    project = p.clone();
                }
            }
            "--id" => {
                i += 1;
                if let Some(n) = args.get(i) {
                    id = n.parse().unwrap_or(1);
                }
            }
            "--trace" => {
                i += 1;
                if let Some(t) = args.get(i) {
                    trace = Some(t.clone());
                }
            }
            "--json" => json = true,
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let trace = trace.unwrap_or_else(sambl_wire::fresh_trace);
    (
        Common {
            project,
            json,
            id,
            trace,
        },
        rest,
    )
}

/// Take `--flag value` from `rest`. `required` fails the CLI when absent.
fn take_flag(rest: &[String], flag: &str, required: bool) -> Option<String> {
    let mut out = None;
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == flag {
            out = rest.get(i + 1).cloned();
            break;
        }
        i += 1;
    }
    if required && out.is_none() {
        fail(&format!("needs '{flag} <value>'"));
    }
    out
}

fn take_flag_or_env(rest: &[String], flag: &str, env: &str, required: bool) -> Option<String> {
    take_flag(rest, flag, false)
        // Panes export every SAMBL_* variable; empty means "not set".
        .or_else(|| {
            std::env::var(env)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(|| {
            if required {
                fail(&format!("needs '{flag} <value>' or ${env}"));
            }
            None
        })
}

/// `--repos a,b` as a list; `None` when the flag is absent. An empty value
/// is an empty list (it clears a stage's repos).
/// `--runs-on local|cloud` of `plan add|edit`: where the stage's worker
/// runs (docs/adr/009-cloud-workers.md).
fn take_runs_on(rest: &[String]) -> Option<&'static str> {
    let value = take_flag(rest, "--runs-on", false)?;
    match value.trim().to_ascii_lowercase().as_str() {
        "local" => Some("local"),
        "cloud" => Some("cloud"),
        _ => fail(&format!("bad --runs-on '{value}'; use local or cloud")),
    }
}

fn take_repos(rest: &[String]) -> Option<Vec<String>> {
    take_flag(rest, "--repos", false).map(|value| {
        value
            .split(',')
            .map(str::trim)
            .filter(|repo| !repo.is_empty())
            .map(str::to_string)
            .collect()
    })
}

/// The confirmed SHAs of `plan land`: every `--expect <repo>=<base>..<plan>`
/// (multi-repo), else `--base-sha`/`--plan-sha` with an optional `--repo`.
fn land_expectations(rest: &[String]) -> Vec<serde_json::Value> {
    let mut expect = Vec::new();
    for (i, arg) in rest.iter().enumerate() {
        if arg != "--expect" {
            continue;
        }
        let value = rest
            .get(i + 1)
            .unwrap_or_else(|| fail("needs '--expect <repo>=<base-sha>..<plan-sha>'"));
        let parsed = value.split_once('=').and_then(|(repo, shas)| {
            let (base, plan) = shas.split_once("..")?;
            Some(serde_json::json!({"repo": repo, "base_sha": base, "plan_sha": plan}))
        });
        expect.push(parsed.unwrap_or_else(|| {
            fail(&format!(
                "bad --expect '{value}'; use <repo>=<base-sha>..<plan-sha>"
            ))
        }));
    }
    if expect.is_empty() {
        expect.push(serde_json::json!({
            "repo": take_flag(rest, "--repo", false).unwrap_or_default(),
            "base_sha": take_flag(rest, "--base-sha", true),
            "plan_sha": take_flag(rest, "--plan-sha", true),
        }));
    }
    expect
}

/// Presence of a bare `--flag` (no value). `take_flag` always eats the
/// next arg, so booleans need their own check.
fn has_flag(rest: &[String], flag: &str) -> bool {
    rest.iter().any(|a| a == flag)
}
/// The JSON a hook got on stdin (at most 1 MiB; none from a terminal).
fn hook_input() -> serde_json::Value {
    use std::io::{IsTerminal, Read};
    let mut input = String::new();
    if !std::io::stdin().is_terminal() {
        let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    }
    serde_json::from_str(&input).unwrap_or_default()
}

/// `sambl agent waiting`: a Claude Code hook's turn end, reported to the
/// daemon as `agent-waiting`; `sambl agent digest`: Claude Code's
/// UserPromptSubmit hook, which takes the agent's pending knowledge digest
/// (`agent-digest`) and prints it as the prompt's additional context (see
/// `sambl_harness_claude::session_hooks_settings` for the hook contract). A
/// hook must never stall or fail its session, so this reads at most 1 MiB
/// of stdin, talks only to `$SAMBL_DAEMON_URL` (never a pipe or a one-shot
/// daemon), gives up quickly and always exits 0.
fn cmd_agent(args: &[String]) -> ! {
    no_notices();
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    match args.first().map(String::as_str) {
        Some("digest") => {
            let hook = hook_input();
            let event = hook["hook_event_name"]
                .as_str()
                .filter(|event| !event.is_empty())
                .unwrap_or("UserPromptSubmit")
                .to_string();
            if let (Some(base), Some(run_id), Some(agent_id)) = (
                env("SAMBL_DAEMON_URL"),
                env("SAMBL_RUN_ID"),
                env("SAMBL_AGENT_ID"),
            ) {
                let frame = build_frame(
                    1,
                    &env("SAMBL_TRACE_ID").unwrap_or_else(sambl_wire::fresh_trace),
                    &serde_json::json!({
                        "kind": "agent-digest",
                        "run_id": run_id,
                        "agent_id": agent_id,
                    }),
                );
                match post_quietly(&base, frame.trim_end()) {
                    Ok(body) => {
                        let response: serde_json::Value =
                            serde_json::from_str(&body).unwrap_or_default();
                        if let Some(digest) = response["result"]["digest"]
                            .as_str()
                            .filter(|digest| !digest.is_empty())
                        {
                            println!(
                                "{}",
                                sambl_harness_claude::context_hook_output(&event, digest)
                            );
                        }
                    }
                    Err(error) => eprintln!("sambl: knowledge digest not fetched: {error}"),
                }
            }
            std::process::exit(0);
        }
        Some("waiting") => {
            let event = take_flag(&args[1..], "--event", false).unwrap_or_else(|| "stop".into());
            let hook = hook_input();
            let message = hook_last_message(&hook);
            let context_tokens = hook["transcript_path"]
                .as_str()
                .and_then(|path| transcript_context_tokens(std::path::Path::new(path)));
            if let (Some(base), Some(run_id), Some(agent_id)) = (
                env("SAMBL_DAEMON_URL"),
                env("SAMBL_RUN_ID"),
                env("SAMBL_AGENT_ID"),
            ) {
                let frame = build_frame(
                    1,
                    &env("SAMBL_TRACE_ID").unwrap_or_else(sambl_wire::fresh_trace),
                    &serde_json::json!({
                        "kind": "agent-waiting",
                        "run_id": run_id,
                        "agent_id": agent_id,
                        "attempt_id": env("SAMBL_ATTEMPT_ID"),
                        "event": event,
                        "message": message,
                        "context_tokens": context_tokens,
                    }),
                );
                if let Err(error) = post_quietly(&base, frame.trim_end()) {
                    eprintln!("sambl: agent waiting not reported: {error}");
                }
            }
            std::process::exit(0);
        }
        _ => fail("agent needs waiting or digest"),
    }
}

/// The last assistant message of a hook's turn: the Stop hook's
/// `last_assistant_message`, else the newest assistant text in the
/// transcript's last 512 KiB (subagent turns left out).
fn hook_last_message(hook: &serde_json::Value) -> String {
    if let Some(text) = hook["last_assistant_message"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    {
        return text.to_string();
    }
    let Some(path) = hook["transcript_path"].as_str() else {
        return String::new();
    };
    transcript_last_message(std::path::Path::new(path)).unwrap_or_default()
}

fn transcript_last_message(path: &std::path::Path) -> Option<String> {
    main_entries(&transcript_tail(path)?).find_map(|entry| {
        let texts: Vec<&str> = entry["message"]["content"]
            .as_array()?
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .filter(|text| !text.trim().is_empty())
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    })
}

/// The conversation's size in tokens at the end of a hook's turn: the
/// usage of the transcript's newest main-chain assistant entry (input,
/// cache creation, cache read and output tokens), what the next request
/// sends again. `None` when the last 512 KiB hold none.
fn transcript_context_tokens(path: &std::path::Path) -> Option<u64> {
    main_entries(&transcript_tail(path)?).find_map(|entry| usage_tokens(&entry["message"]["usage"]))
}

/// The tokens a transcript entry's `usage` counts; `None` without any
/// (synthetic entries carry zeros).
fn usage_tokens(usage: &serde_json::Value) -> Option<u64> {
    let total: u64 = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .filter_map(|key| usage[*key].as_u64())
    .sum();
    (total > 0).then_some(total)
}

/// A transcript's last 512 KiB.
fn transcript_tail(path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 512 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The main-chain assistant entries (subagent turns left out) of
/// transcript lines, newest first.
fn main_entries(text: &str) -> impl Iterator<Item = serde_json::Value> + '_ {
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|entry| entry["type"] == "assistant" && entry["isSidechain"] != true)
}

/// POST one frame to the daemon's `/cmd`, with short timeouts and no
/// retries; errors are returned, never fatal.
fn post_quietly(base: &str, frame: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::time::Duration;
    let addr = base
        .strip_prefix("http://")
        .unwrap_or(base)
        .trim_end_matches('/');
    let socks = daemon_sockets(addr)?;
    let mut stream =
        connect_any(&socks, Duration::from_secs(2)).map_err(|error| error.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| error.to_string())?;
    let request = format!(
        "POST /cmd HTTP/1.1\r\nHost: {addr}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{frame}",
        auth_headers(),
        frame.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while !http_response_complete(&buf) {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(error) => return Err(error.to_string()),
        }
    }
    let text = String::from_utf8_lossy(&buf);
    match text.split_once("\r\n\r\n") {
        Some((_, body)) if body.contains("\"error\"") && !body.contains("\"error\":null") => {
            Err(body.trim().to_string())
        }
        Some((_, body)) => Ok(body.to_string()),
        None => Err("truncated http".into()),
    }
}

fn cmd_worker(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("worker needs heartbeat|progress|done|ask|repo"));
    let run_id = take_flag_or_env(&rest, "--run", "SAMBL_RUN_ID", true);
    let attempt_id = take_flag_or_env(&rest, "--attempt", "SAMBL_ATTEMPT_ID", true);
    let agent_id = take_flag_or_env(&rest, "--agent", "SAMBL_AGENT_ID", true);
    match sub {
        "heartbeat" => send_frame(
            &common,
            serde_json::json!({
                "kind": "worker-heartbeat",
                "run_id": run_id,
                "attempt_id": attempt_id,
                "agent_id": agent_id,
                "heartbeat_at": format!("{:?}", std::time::SystemTime::now()),
            }),
        ),
        "progress" => {
            let status = take_flag(&rest, "--status", false).unwrap_or_else(|| "running".into());
            if !["queued", "running", "blocked", "done", "failed", "skipped"]
                .contains(&status.as_str())
            {
                fail(&format!("unknown status '{status}'"));
            }
            send_frame(
                &common,
                serde_json::json!({
                    "kind": "worker-progress",
                    "run_id": run_id,
                    "attempt_id": attempt_id,
                    "agent_id": agent_id,
                    "status": status,
                    "progress": take_flag(&rest, "--progress", false).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0),
                    "done_items": take_flag(&rest, "--done", false).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0),
                    "total_items": take_flag(&rest, "--total", false).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0),
                }),
            )
        }
        "done" => {
            let outcome = take_flag(&rest, "--outcome", true);
            if !["succeeded", "failed", "cancelled"]
                .contains(&outcome.as_deref().unwrap_or_default())
            {
                fail("outcome must be succeeded, failed, or cancelled");
            }
            send_frame(
                &common,
                serde_json::json!({
                    "kind": "worker-done",
                    "run_id": run_id,
                    "attempt_id": attempt_id,
                    "agent_id": agent_id,
                    "outcome": outcome,
                    "summary": take_flag(&rest, "--summary", false).unwrap_or_default(),
                }),
            )
        }
        // A question brief to the orchestrator (`sambl brief ask`).
        "ask" => {
            let mut rest = rest.clone();
            let question = take_flag(&rest, "--question", true).unwrap_or_default();
            for (flag, value) in [
                ("--title", Some(question)),
                ("--to", Some("orchestrator".to_string())),
                ("--run", run_id),
                ("--attempt", attempt_id),
                ("--from", agent_id),
            ] {
                if let (false, Some(value)) = (has_flag(&rest, flag), value) {
                    rest.extend([flag.to_string(), value]);
                }
            }
            brief::ask(&common, &rest, Some("question"))
        }
        "repo" => cmd_worker_repo_add(&common, &rest, run_id, attempt_id, agent_id),
        _ => fail(&format!("unknown worker subcommand '{sub}'")),
    }
}

/// `sambl worker repo add <rel-path>`: ask the daemon for another workspace
/// repo. While the repo waits for the user to choose a base branch, or its
/// setup command runs, keep asking (and heartbeating) until that is done,
/// unless `--no-wait`.
fn cmd_worker_repo_add(
    common: &Common,
    rest: &[String],
    run_id: Option<String>,
    attempt_id: Option<String>,
    agent_id: Option<String>,
) -> ! {
    let repo = match rest {
        [_, add, repo, ..] if add == "add" && !repo.starts_with("--") => repo.clone(),
        _ => fail("usage: sambl worker repo add <rel-path> [--no-wait]"),
    };
    let wait = !has_flag(rest, "--no-wait");
    let add = serde_json::json!({
        "kind": "worker-repo-add",
        "run_id": run_id,
        "attempt_id": attempt_id,
        "agent_id": agent_id,
        "repo": repo,
    });
    let mut told = false;
    loop {
        let line = transact(common, add.clone());
        let waiting = serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .and_then(|response| {
                response
                    .get("error")?
                    .get("message")?
                    .as_str()
                    .map(str::to_string)
            })
            .filter(|message| {
                message.contains("Waiting for a base branch")
                    || message.contains("Waiting for the setup command")
            });
        let Some(message) = waiting.filter(|_| wait) else {
            print_response(&line, common.json);
            std::process::exit(0);
        };
        let setup = message.contains("Waiting for the setup command");
        if !told {
            eprintln!("sambl: {message}");
            eprintln!(
                "sambl: waiting until {} (Ctrl+C to stop)",
                if setup {
                    "the setup command is done"
                } else {
                    "a base branch is chosen"
                }
            );
            told = true;
        }
        let _ = transact(
            common,
            serde_json::json!({
                "kind": "worker-heartbeat",
                "run_id": add["run_id"],
                "attempt_id": add["attempt_id"],
                "agent_id": add["agent_id"],
                "heartbeat_at": format!("{:?}", std::time::SystemTime::now()),
            }),
        );
        std::thread::sleep(std::time::Duration::from_secs(if setup { 3 } else { 10 }));
    }
}

/// Pure frame builder so `--trace` forwarding is unit-testable.
/// Each frame carries a fresh request id: a resend of it is applied once.
fn build_frame(id: u64, trace: &str, params: &serde_json::Value) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "cmd",
            "params": params,
            "trace_id": trace,
            "request_id": sambl_wire::fresh_request_id(),
        })
    )
}

fn send_frame(common: &Common, params: serde_json::Value) -> ! {
    let line = transact(common, params);
    print_response(&line, common.json);
    std::process::exit(0);
}

/// One command's `result`, failing the CLI on an RPC error.
fn rpc_result(common: &Common, params: serde_json::Value) -> serde_json::Value {
    let line = transact(common, params);
    let mut response: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| fail(&format!("bad rpc json: {e}: {line}")));
    if let Some(e) = response.get("error").filter(|e| !e.is_null()) {
        fail(&format!("daemon: {e}"));
    }
    response["result"].take()
}

/// The daemon's snapshot without messages, artifacts, finished checks and
/// (unless `briefs`) briefs (`snapshot-lean`): all a verb that reads plans,
/// settings or knowledge needs, and a fraction of the full snapshot (over
/// 100 MB of JSON on a long-used journal). A daemon from before
/// `snapshot-lean` does not know it: it is then asked for the full one.
fn lean_snapshot(common: &Common, briefs: bool) -> serde_json::Value {
    let params = if briefs {
        serde_json::json!({"kind": "snapshot-lean", "briefs": true})
    } else {
        serde_json::json!({"kind": "snapshot-lean"})
    };
    let line = transact(common, params);
    let mut response: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| fail(&format!("bad rpc json: {e}: {line}")));
    match response.get("error").filter(|e| !e.is_null()) {
        None => response["result"].take(),
        Some(e) if e.to_string().contains("snapshot-lean") => lean_snapshot(common, false),
        Some(e) => fail(&format!("daemon: {e}")),
    }
}

/// Send one frame and return the raw response line.
fn transact(common: &Common, params: serde_json::Value) -> String {
    let frame = build_frame(common.id, &common.trace, &params);
    if let Ok(base) = std::env::var("SAMBL_DAEMON_URL") {
        return http_body_at(&base, "POST", "/cmd", Some(frame.trim_end()));
    }
    // Single-daemon semantics: a live daemon owns the journal. Talk to it
    // over its pipe when present; only spawn a one-shot child otherwise.
    let pipe = sambl_natives::pipe::pipe_name(&common.project);
    if let Ok(line) = sambl_natives::pipe::transact(&pipe, frame.trim_end()) {
        return line;
    }
    let bin = std::env::var("SAMBLD_BIN").unwrap_or_else(|_| {
        std::env::current_exe()
            .ok()
            .and_then(|p| {
                p.parent()
                    .map(|d| d.join("sambld").to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "sambld".into())
    });
    let mut child = std::process::Command::new(&bin)
        .arg("serve")
        .arg("--project")
        .arg(&common.project)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap_or_else(|e| fail(&format!("spawn {bin}: {e}")));
    use std::io::{BufRead, Write};
    let mut stdin = child.stdin.take().unwrap_or_else(|| fail("daemon stdin"));
    stdin
        .write_all(frame.as_bytes())
        .unwrap_or_else(|e| fail(&e.to_string()));
    drop(stdin);
    let stdout = child.stdout.take().unwrap_or_else(|| fail("daemon stdout"));
    let mut lines = std::io::BufReader::new(stdout).lines();
    let line = lines
        .next()
        .unwrap_or_else(|| fail("no response"))
        .unwrap_or_else(|e| fail(&e.to_string()));
    let _ = child.wait();
    line
}
/// `sambl worktree create|list|merge` — first-class verbs over the same
/// `Command`s the UI sends. `--json` output shape is the raw RPC response.
fn cmd_worktree(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("worktree needs create|list|merge"));
    let params = match sub {
        "create" => serde_json::json!({
            "kind": "worktree-create",
            "repo": take_flag(&rest, "--repo", true),
            "path": take_flag(&rest, "--path", true),
            "branch": take_flag(&rest, "--branch", true),
        }),
        "list" => serde_json::json!({
            "kind": "worktree-list",
            "repo": take_flag(&rest, "--repo", true),
        }),
        "merge" => serde_json::json!({
            "kind": "worktree-merge",
            "repo": take_flag(&rest, "--repo", true),
            "path": take_flag(&rest, "--path", true),
            "branch": take_flag(&rest, "--branch", true),
            "into": take_flag(&rest, "--into", true),
        }),
        other => fail(&format!("unknown worktree subcommand '{other}'")),
    };
    send_frame(&common, params);
}

/// `sambl session new|list|land|discard|promote` — plan-less sessions — and
/// `send|tail`: write to an agent's PTY stdin, or peek at its scrollback
/// (the reattach path: a fresh client sees a live agent).
fn cmd_session(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("session needs new|list|land|discard|promote|send|tail"));
    let params = match sub {
        "new" => cmd_session_new(&common, &rest),
        "list" => cmd_session_list(&common, &rest),
        "land" | "discard" => {
            let run_id = take_flag(&rest, "--session", true);
            let result = rpc_result(
                &common,
                serde_json::json!({"kind": format!("session-{sub}"), "run_id": run_id}),
            );
            let run_id = run_id.unwrap_or_default();
            if common.json {
                println!(
                    "{}",
                    serde_json::json!({"session_id": run_id, "seqs": result["seqs"]})
                );
            } else {
                let done = if sub == "land" { "landed" } else { "discarded" };
                println!("{run_id} {done}");
            }
            std::process::exit(0);
        }
        "promote" => cmd_session_promote(&common, &rest),
        "send" => serde_json::json!({
            "kind": "session-send",
            "agent_id": take_flag(&rest, "--agent", true),
            "text": take_flag(&rest, "--text", true).unwrap_or_default(),
            "raw": has_flag(&rest, "--raw"),
            "trace_id": common.trace,
        }),
        "tail" => serde_json::json!({
            "kind": "session-tail",
            "agent_id": take_flag(&rest, "--agent", true),
            "max_bytes": take_flag(&rest, "--bytes", false)
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(8192),
        }),
        other => fail(&format!("unknown session subcommand '{other}'")),
    };
    send_frame(&common, params);
}

/// `sambl session new`: start a session through `session-create` and print
/// its ID. The root defaults to the current directory; no `--agent` (or
/// `--agent terminal`) starts a plain terminal pane.
fn cmd_session_new(common: &Common, rest: &[String]) -> ! {
    let root = absolute_root(&take_flag(rest, "--root", false).unwrap_or_else(|| ".".into()));
    let agent_cli = match take_flag(rest, "--agent", false).as_deref() {
        None | Some("terminal") => None,
        Some(cli @ ("omp" | "claude")) => Some(cli.to_string()),
        Some(other) => fail(&format!(
            "unknown --agent '{other}'; use omp, claude or terminal"
        )),
    };
    let mode = take_flag(rest, "--mode", false).unwrap_or_else(|| "worktree".into());
    if !["worktree", "main"].contains(&mode.as_str()) {
        fail(&format!("unknown --mode '{mode}'; use worktree or main"));
    }
    let before = lean_snapshot(common, false);
    let created = rpc_result(
        common,
        serde_json::json!({
            "kind": "session-create",
            "root": root,
            "title": take_flag(rest, "--title", false).unwrap_or_default(),
            "agent_cli": agent_cli,
            "mode": mode,
        }),
    );
    let after = lean_snapshot(common, false);
    let run = returned_run(&created, &after)
        .or_else(|| created_run(&before, &after, &root))
        .unwrap_or_else(|| fail("session-create produced no session"));
    if common.json {
        let mut row = session_row(&after, &run);
        row["seqs"] = created["seqs"].clone();
        println!("{row}");
    } else {
        println!("{}", run["id"].as_str().unwrap_or_default());
    }
    std::process::exit(0);
}

/// `sambl session promote`: turn a session into a plan in place through
/// `session-promote`. From inside the session, `--session` defaults to
/// `$SAMBL_SESSION_ID`. Prints the plan (same ID as the session), its
/// title, plan branch and orchestrator pane.
fn cmd_session_promote(common: &Common, rest: &[String]) -> ! {
    let run_id = take_flag_or_env(rest, "--session", "SAMBL_SESSION_ID", true).unwrap_or_default();
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "session-promote",
            "run_id": run_id,
            "title": take_flag(rest, "--title", false).unwrap_or_default(),
        }),
    );
    let snapshot = lean_snapshot(common, false);
    let empty = Vec::new();
    let run = snapshot["runs"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .find(|run| run["id"] == run_id.as_str())
        .cloned()
        .unwrap_or_default();
    let orchestrator = snapshot["panes"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .find(|pane| {
            pane["run_id"] == run_id.as_str()
                && pane["title"]
                    .as_str()
                    .is_some_and(|title| title.starts_with("orchestrator"))
        })
        .map(|pane| pane["id"].clone())
        .unwrap_or_default();
    let plan = &run["branches"][0];
    if common.json {
        println!(
            "{}",
            serde_json::json!({
                "run_id": run_id,
                "kind": run["kind"],
                "title": run["title"],
                "plan_branch": plan["plan_branch"],
                "base_branch": plan["base_branch"],
                "orchestrator_pane": orchestrator,
                "seqs": result["seqs"],
            })
        );
    } else {
        let title = run["title"].as_str().unwrap_or_default();
        let branch = match (plan["plan_branch"].as_str(), plan["base_branch"].as_str()) {
            (Some(branch), Some(base)) => format!(" on {branch} <- {base}"),
            _ => String::new(),
        };
        println!("{run_id} promoted to plan {title:?}{branch}");
    }
    std::process::exit(0);
}

fn cmd_session_list(common: &Common, rest: &[String]) -> ! {
    let root = take_flag(rest, "--root", false).map(|root| absolute_root(&root));
    let snapshot = lean_snapshot(common, false);
    let rows: Vec<serde_json::Value> = snapshot["runs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|run| run["kind"] == "session")
        .filter(|run| {
            root.as_deref()
                .is_none_or(|root| same_root(run["root"].as_str().unwrap_or_default(), root))
        })
        .map(|run| session_row(&snapshot, run))
        .collect();
    if common.json {
        println!("{}", serde_json::Value::Array(rows));
    } else {
        print!("{}", format_session_rows(&rows, root.as_deref()));
    }
    std::process::exit(0);
}

/// One session: identity, mode, branch, panes (live = an agent runs in
/// it) and, while open, the checkout's dirty state and commits ahead of
/// the base branch, read with `git` in the session's folder.
fn session_row(snapshot: &serde_json::Value, run: &serde_json::Value) -> serde_json::Value {
    let empty = Vec::new();
    let session = &run["session"];
    let plan = &run["branches"][0];
    let agents = snapshot["agents"].as_array().unwrap_or(&empty);
    let panes: Vec<serde_json::Value> = snapshot["panes"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|pane| pane["run_id"] == run["id"])
        .map(|pane| {
            let agent = agents
                .iter()
                .find(|agent| agent["pane_id"] == pane["id"])
                .map(|agent| agent["id"].clone());
            serde_json::json!({
                "pane_id": pane["id"],
                "title": pane["title"],
                "agent_id": agent,
                "live": agent.is_some(),
            })
        })
        .collect();
    let state = session["state"].as_str().unwrap_or("open");
    let open = state == "open" && run["archived"] != true;
    let cwd = session["cwd"].as_str().unwrap_or_default();
    // The session's agent runs git in this checkout too: never take its index.lock.
    let dirty = open
        .then(|| git_in(cwd, &["--no-optional-locks", "status", "--porcelain"]))
        .flatten()
        .map(|status| !status.is_empty());
    let ahead = match (plan["base_branch"].as_str(), plan["plan_branch"].as_str()) {
        (Some(base), Some(branch)) if open => git_in(
            cwd,
            &[
                "rev-list",
                "--count",
                &format!("refs/heads/{base}..refs/heads/{branch}"),
            ],
        )
        .and_then(|count| count.parse::<u64>().ok()),
        _ => None,
    };
    serde_json::json!({
        "id": run["id"],
        "title": run["title"],
        "root": run["root"],
        "mode": session["mode"],
        "state": state,
        "archived": run["archived"].as_bool().unwrap_or(false),
        "agent_cli": session["agent_cli"],
        "cwd": session["cwd"],
        "branch": plan["plan_branch"],
        "base_branch": plan["base_branch"],
        "worktree": plan["worktree"],
        "live_panes": panes.iter().filter(|pane| pane["live"] == true).count(),
        "panes": panes,
        "dirty": dirty,
        "ahead": ahead,
    })
}

/// Trimmed stdout of `git -C <dir> <args>`; `None` when it fails.
fn git_in(dir: &str, args: &[&str]) -> Option<String> {
    if dir.is_empty() || !std::path::Path::new(dir).is_dir() {
        return None;
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn format_session_rows(rows: &[serde_json::Value], root: Option<&str>) -> String {
    if rows.is_empty() {
        return match root {
            Some(root) => format!("(no sessions under {root})\n"),
            None => "(no sessions)\n".into(),
        };
    }
    let mut out = String::new();
    for row in rows {
        let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
        let mut parts = vec![text("mode")];
        if let Some(branch) = row["branch"].as_str() {
            parts.push(format!("{branch} <- {}", text("base_branch")));
        }
        parts.push(format!("{} live pane(s)", row["live_panes"]));
        match row["dirty"].as_bool() {
            Some(true) => parts.push("dirty".into()),
            Some(false) => parts.push("clean".into()),
            None => {}
        }
        if let Some(ahead) = row["ahead"].as_u64() {
            parts.push(format!("{ahead} ahead"));
        }
        out.push_str(&format!(
            "{}  {}  {:?}  {}  cwd {}\n",
            text("id"),
            text("state"),
            text("title"),
            parts.join(", "),
            text("cwd"),
        ));
    }
    out
}

/// `sambl plan add|edit|move|remove|accept|pause|resume|base|preview|land|resolve` — live-run guards are enforced server-side.
fn cmd_plan(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("plan needs list|status|create|fork|add|edit|update|move|remove|accept|archive|restore|start|pause|resume|base|settings|testing|notes|suggest|preview|land|resolve|risky"));
    // `list` and `create` span plans, so they take no `--run`; `fork`
    // reads its own (and answers `--help` without one).
    match sub {
        "list" => cmd_plan_list(&common, &rest),
        "create" => cmd_plan_create(&common, &rest),
        "fork" => fork::cmd_plan_fork(&common, &rest),
        _ => {}
    }
    let run_id = take_flag(&rest, "--run", true);
    if sub == "settings" {
        settings::cmd_plan_settings(&common, &rest, &run_id.unwrap_or_default());
    }
    if sub == "status" {
        cmd_plan_status(&common, &rest, &run_id.unwrap_or_default());
    }
    if sub == "testing" {
        testing::cmd_plan_testing(&common, &rest, &run_id.unwrap_or_default());
    }
    if sub == "notes" {
        notes::cmd_plan_notes(&common, &rest, &run_id.unwrap_or_default());
    }
    if sub == "suggest" {
        sliders::cmd_plan_suggest(&common, &rest, &run_id.unwrap_or_default());
    }
    let params = match sub {
        "add" => serde_json::json!({
            "kind": "plan-add-stage",
            "run_id": run_id,
            "stage_kind": take_flag(&rest, "--kind", true),
            "title": take_flag(&rest, "--title", true),
            "spec": take_flag(&rest, "--spec", false).unwrap_or_default(),
            "after": take_flag(&rest, "--after", false),
            "as_proposed": has_flag(&rest, "--proposed"),
            "parallel_group": take_flag(&rest, "--parallel-group", false),
            "repos": take_repos(&rest).unwrap_or_default(),
            "test_level": testing::stage_test_level(&rest, false).0,
            "test_level_reason": take_flag(&rest, "--test-reason", false),
            "runs_on": take_runs_on(&rest),
            "by": testing::issuing_agent(),
        }),
        "edit" if !has_flag(&rest, "--stage") => run_edit_params(&rest, run_id),
        "edit" => serde_json::json!({
            "kind": "plan-edit-stage",
            "run_id": run_id,
            "stage_id": take_flag(&rest, "--stage", true),
            "stage_kind": take_flag(&rest, "--kind", false),
            "title": take_flag(&rest, "--title", false),
            "spec": edit_spec(&rest),
            "parallel_group": take_flag(&rest, "--parallel-group", false),
            "repos": take_repos(&rest),
            "test_level": testing::stage_test_level(&rest, true).0,
            "clear_test_level": testing::stage_test_level(&rest, true).1,
            "test_level_reason": take_flag(&rest, "--test-reason", false),
            "runs_on": take_runs_on(&rest),
            "by": testing::issuing_agent(),
        }),
        "remove" => serde_json::json!({
            "kind": "plan-remove-stage",
            "run_id": run_id,
            "stage_id": take_flag(&rest, "--stage", true),
        }),
        "start" => serde_json::json!({
            "kind": "run-start",
            "run_id": run_id,
            "request": take_flag(&rest, "--request", false),
            "by": testing::issuing_agent(),
        }),
        "pause" | "resume" => serde_json::json!({
            "kind": "run-set-paused",
            "run_id": run_id,
            "paused": sub == "pause",
            "stop_workers": has_flag(&rest, "--stop-workers"),
        }),
        "base" => cmd_plan_base(
            &common,
            run_id.clone().unwrap_or_default(),
            serde_json::json!({
                "kind": "run-set-base-branch",
                "run_id": run_id,
                "repo": take_flag(&rest, "--repo", false).unwrap_or_default(),
                "base_branch": take_flag(&rest, "--branch", true),
                "create_local": has_flag(&rest, "--create-local"),
            }),
        ),
        "preview" => cmd_plan_preview(&common, run_id.unwrap_or_default(), take_repos(&rest)),
        "land" => cmd_plan_land(
            &common,
            serde_json::json!({
                "kind": "run-land",
                "run_id": run_id,
                "repos": take_repos(&rest),
                "expect": land_expectations(&rest),
            }),
        ),
        "resolve" => serde_json::json!({
            "kind": "run-add-resolution-stage",
            "run_id": run_id,
            "repo": take_flag(&rest, "--repo", false),
        }),
        "risky" => {
            let (allow, accept) = (has_flag(&rest, "--allow"), has_flag(&rest, "--accept-risk"));
            if allow == accept {
                fail("plan risky needs --allow or --accept-risk");
            }
            serde_json::json!({
                "kind": "attempt-risky-resolve",
                "attempt_id": take_flag(&rest, "--attempt", true),
                "accept_risk": accept,
                "by": testing::issuing_agent(),
            })
        }
        "archive" | "restore" => serde_json::json!({
            "kind": "run-set-archived",
            "run_id": run_id,
            "archived": sub == "archive",
        }),
        "move" => move_params(&rest, run_id),
        "accept" => serde_json::json!({
            "kind": "plan-accept-proposed",
            "run_id": run_id,
            "stage_id": take_flag(&rest, "--stage", true),
        }),
        "run-locally" => serde_json::json!({
            "kind": "stage-run-locally",
            "run_id": run_id,
            "stage_id": take_flag(&rest, "--stage", true),
        }),
        "cloud-start" => serde_json::json!({
            "kind": "cloud-start-retry",
            "attempt_id": take_flag(&rest, "--attempt", true),
        }),
        "update" => {
            let status = take_flag(&rest, "--status", true).unwrap_or_default();
            if !["queued", "running", "blocked", "done", "failed", "skipped"]
                .contains(&status.as_str())
            {
                fail(&format!("unknown status '{status}'"));
            }
            serde_json::json!({
                "kind": "plan-update-stage",
                "run_id": run_id,
                "stage_id": take_flag(&rest, "--stage", true),
                "status": status,
                "progress": take_flag(&rest, "--progress", false)
                    .and_then(|n| n.parse::<f32>().ok()).unwrap_or(0.0),
                "done_items": take_flag(&rest, "--done", false)
                    .and_then(|n| n.parse::<u32>().ok()).unwrap_or(0),
                "total_items": take_flag(&rest, "--total", false)
                    .and_then(|n| n.parse::<u32>().ok()).unwrap_or(0),
            })
        }
        other => fail(&format!("unknown plan subcommand '{other}'")),
    };
    // `--json` keeps the raw response, whose result names the stage.
    if sub == "add" && !common.json {
        println!("{}", added_stage_line(&rpc_result(&common, params)));
        std::process::exit(0);
    }
    send_frame(&common, params);
}

/// `plan add` in text mode: the new stage's ID on its own line.
fn added_stage_line(result: &serde_json::Value) -> String {
    let state = if result["accepted"].as_bool().unwrap_or(false) {
        "accepted"
    } else {
        "proposed"
    };
    format!(
        "{} {state}",
        result["stage_id"].as_str().unwrap_or_default()
    )
}

/// `sambl plan base`: set the base, then answer with the plan's base per
/// repo as `plan status` reads it, so a switch that did not take is seen.
fn cmd_plan_base(common: &Common, run_id: String, params: serde_json::Value) -> ! {
    let result = rpc_result(common, params);
    let snapshot = lean_snapshot(common, false);
    let status = plan_status(&snapshot, &run_id, None).unwrap_or_else(|e| fail(&e));
    if common.json {
        println!(
            "{}",
            serde_json::json!({
                "run_id": run_id,
                "seqs": result["seqs"],
                "base_branches": status["base_branches"],
            })
        );
    } else {
        let mut out = format!("{run_id} base set\n");
        for line in format_plan_status(&status)
            .lines()
            .filter(|line| line.starts_with("  base: "))
        {
            out.push_str(line);
            out.push('\n');
        }
        print!("{out}");
    }
    std::process::exit(0);
}

/// `sambl plan status`: one plan's stages in pipeline order and what each
/// waits for. Read-only: one snapshot read, nothing is journaled.
fn cmd_plan_status(common: &Common, rest: &[String], run_id: &str) -> ! {
    let stage = take_flag(rest, "--stage", false);
    let snapshot = lean_snapshot(common, false);
    let status = plan_status(&snapshot, run_id, stage.as_deref()).unwrap_or_else(|e| fail(&e));
    if common.json {
        println!("{status}");
    } else {
        print!("{}", format_plan_status(&status));
    }
    std::process::exit(0);
}

/// The `plan status` of `run_id` (only `stage` when given) from a daemon
/// snapshot: the plan header, then each stage with its active attempt and
/// the daemon's `stage_waits` reason.
fn plan_status(
    snapshot: &serde_json::Value,
    run_id: &str,
    stage: Option<&str>,
) -> Result<serde_json::Value, String> {
    let empty = Vec::new();
    let run = snapshot["runs"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .find(|run| run["id"] == run_id)
        .ok_or_else(|| format!("unknown plan {run_id}"))?;
    let all_stages = snapshot["stages"].as_array().unwrap_or(&empty);
    let attempts = snapshot["attempts"].as_array().unwrap_or(&empty);
    let waits = snapshot["stage_waits"].as_array().unwrap_or(&empty);
    let ids = run["pipeline"]["stages"].as_array().unwrap_or(&empty);
    if let Some(stage) = stage {
        if !ids.iter().any(|id| id == stage) {
            return Err(format!("stage {stage} is not in plan {run_id}"));
        }
    }
    let stages: Vec<serde_json::Value> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| stage.is_none_or(|stage| *id == stage))
        .filter_map(|(index, id)| {
            let row = all_stages.iter().find(|row| row["id"] == *id)?;
            let attempt = attempts
                .iter()
                .rev()
                .find(|attempt| {
                    attempt["run_id"] == run_id
                        && attempt["stage_id"] == *id
                        && matches!(attempt["status"].as_str(), Some("created" | "running"))
                })
                .map(|attempt| {
                    serde_json::json!({
                        "id": attempt["id"],
                        "status": attempt["status"],
                        "agent_id": attempt["agent_id"],
                        "heartbeat_at": attempt["heartbeat_at"],
                    })
                });
            let wait_reason = waits
                .iter()
                .find(|wait| wait["run_id"] == run_id && wait["stage_id"] == *id)
                .map(|wait| wait["wait_reason"].clone())
                .unwrap_or(serde_json::Value::Null);
            Some(serde_json::json!({
                "position": index + 1,
                "id": id,
                "title": row["title"],
                "status": row["status"],
                "accepted": row["accepted"].as_bool().unwrap_or(false),
                "parallel_group": row["parallel_group"],
                "progress": row["progress"],
                "done_items": row["done_items"],
                "total_items": row["total_items"],
                "attempt": attempt,
                "wait_reason": wait_reason,
            }))
        })
        .collect();
    let mut bases: Vec<serde_json::Value> = run["branches"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .map(|branch| {
            serde_json::json!({
                "repo": branch["repo"],
                "base_branch": branch["base_branch"],
                "plan_branch": branch["plan_branch"],
            })
        })
        .collect();
    for base in run["base_branches"].as_array().unwrap_or(&empty) {
        if !bases.iter().any(|known| known["repo"] == base["repo"]) {
            bases.push(serde_json::json!({
                "repo": base["repo"],
                "base_branch": base["base_branch"],
                "plan_branch": null,
            }));
        }
    }
    let attention: Vec<serde_json::Value> = snapshot["attention"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|item| item["run_id"] == run_id)
        .map(|item| {
            serde_json::json!({
                "id": item["id"],
                "kind": item["kind"],
                "stage_id": item["stage_id"],
                "label": item["label"],
            })
        })
        .collect();
    Ok(serde_json::json!({
        "run_id": run_id,
        "title": run["title"],
        "paused": run["paused"].as_bool().unwrap_or(false),
        "archived": run["archived"].as_bool().unwrap_or(false),
        "base_branches": bases,
        "attention": attention,
        "stages": stages,
    }))
}

/// `plan status` as text: the plan header (title, pause, bases, open
/// attention items), then one line per stage with its attempt, progress
/// and, for a stage that is not starting, a `waiting:` line.
fn format_plan_status(status: &serde_json::Value) -> String {
    let empty = Vec::new();
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    let mut out = format!(
        "Plan \"{}\" ({})",
        text(&status["title"]),
        text(&status["run_id"])
    );
    if status["paused"].as_bool().unwrap_or(false) {
        out.push_str(" · paused");
    }
    if status["archived"].as_bool().unwrap_or(false) {
        out.push_str(" · archived");
    }
    out.push('\n');
    let bases = status["base_branches"].as_array().unwrap_or(&empty);
    if bases.is_empty() {
        out.push_str("  base: not chosen yet\n");
    }
    for base in bases {
        let repo = match base["repo"].as_str().unwrap_or_default() {
            "" => String::new(),
            repo => format!("{repo}: "),
        };
        let plan = base["plan_branch"]
            .as_str()
            .map(|plan| format!(" → {plan}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  base: {repo}{}{plan}\n",
            text(&base["base_branch"])
        ));
    }
    for item in status["attention"].as_array().unwrap_or(&empty) {
        let kind = item["kind"].as_str().unwrap_or("attention");
        out.push_str(&format!("  needs you [{kind}]: {}\n", text(&item["label"])));
    }
    let stages = status["stages"].as_array().unwrap_or(&empty);
    if stages.is_empty() {
        out.push_str("  (no stages)\n");
    }
    for stage in stages {
        let state = if stage["accepted"].as_bool().unwrap_or(false) {
            "accepted"
        } else {
            "proposed"
        };
        let mut line = format!(
            "  {}. {} \"{}\" · {} · {state}",
            stage["position"],
            text(&stage["id"]),
            text(&stage["title"]),
            text(&stage["status"]),
        );
        if let Some(group) = stage["parallel_group"].as_str() {
            line.push_str(&format!(" · group {group}"));
        }
        out.push_str(&line);
        out.push('\n');
        let mut detail = Vec::new();
        if let Some(attempt) = stage["attempt"].as_object() {
            let worker = attempt
                .get("agent_id")
                .and_then(|agent| agent.as_str())
                .map_or_else(
                    || "no worker yet".to_string(),
                    |agent| format!("worker {agent}"),
                );
            let id = attempt
                .get("id")
                .and_then(|id| id.as_str())
                .unwrap_or_default();
            detail.push(format!("attempt {id} ({worker})"));
        }
        let progress = stage["progress"].as_f64().unwrap_or(0.0);
        let total = stage["total_items"].as_u64().unwrap_or(0);
        if progress > 0.0 || total > 0 {
            let mut shown = format!("progress {:.0}%", progress * 100.0);
            if total > 0 {
                let done = stage["done_items"].as_u64().unwrap_or(0);
                shown.push_str(&format!(" ({done}/{total})"));
            }
            detail.push(shown);
        }
        if !detail.is_empty() {
            out.push_str(&format!("     {}\n", detail.join(" · ")));
        }
        if let Some(reason) = stage["wait_reason"].as_str() {
            out.push_str(&format!("     waiting: {reason}\n"));
        }
    }
    out
}

/// `sambl plan preview`: what landing would do, and the exact `plan land`
/// command that confirms it. Read-only.
fn cmd_plan_preview(common: &Common, run_id: String, repos: Option<Vec<String>>) -> ! {
    let result = rpc_result(
        common,
        serde_json::json!({"kind": "run-land-preview", "run_id": run_id, "repos": repos}),
    );
    if common.json {
        println!("{result}");
        std::process::exit(0);
    }
    let preview: sambl_wire::LandingPreview = serde_json::from_value(result)
        .unwrap_or_else(|e| fail(&format!("bad landing preview: {e}")));
    print!("{}", format_preview(&preview));
    std::process::exit(0);
}

/// The latest passing final verification against a repo's plan tip: a
/// warning when commits came after it. Landing is not refused for it.
fn verification_line(repo: &sambl_wire::RepoLandingPreview) -> Option<String> {
    let verification = repo.verification.as_ref()?;
    let short: String = verification.verified_sha.chars().take(10).collect();
    Some(match verification.commits_since {
        0 => format!("verified: {} passed at the plan tip", verification.check_id),
        since => format!(
            "warning: the final verification is stale: verified at {short}, {since} commit{} since ({}); landing lands them unverified unless Verify plan runs again first",
            if since == 1 { "" } else { "s" },
            verification.check_id
        ),
    })
}

/// `sambl plan land`: say first when the plan tip moved past its latest
/// passing final verification (the preview's warning), then land.
fn cmd_plan_land(common: &Common, params: serde_json::Value) -> ! {
    let preview = serde_json::json!({
        "kind": "run-land-preview",
        "run_id": params["run_id"],
        "repos": params["repos"],
    });
    let line = transact(common, preview);
    let preview = serde_json::from_str::<serde_json::Value>(&line)
        .ok()
        .and_then(|mut response| {
            serde_json::from_value::<sambl_wire::LandingPreview>(response["result"].take()).ok()
        });
    for repo in preview.iter().flat_map(|preview| &preview.repos) {
        if let Some(line) = verification_line(repo).filter(|line| line.starts_with("warning")) {
            if repo.repo.is_empty() {
                eprintln!("{line}");
            } else {
                eprintln!("{}: {line}", repo.repo);
            }
        }
    }
    send_frame(common, params)
}

fn format_preview(preview: &sambl_wire::LandingPreview) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let multi = preview.repos.iter().any(|repo| !repo.repo.is_empty());
    for repo in &preview.repos {
        let name = if repo.repo.is_empty() {
            "."
        } else {
            &repo.repo
        };
        let short = |sha: &str| sha.chars().take(10).collect::<String>();
        let _ = writeln!(
            out,
            "{name}: {} {} <- {} {}",
            repo.base_branch,
            short(&repo.base_sha),
            repo.plan_branch,
            short(&repo.plan_sha)
        );
        let _ = writeln!(
            out,
            "  gains {} commit(s), {} file(s)",
            repo.commits.len(),
            repo.files.len()
        );
        for commit in repo.commits.iter().take(20) {
            let _ = writeln!(out, "    {} {}", short(&commit.sha), commit.subject);
        }
        match (&repo.base_checked_out_at, repo.base_checkout_clean) {
            (Some(path), Some(false)) => {
                let _ = writeln!(out, "  checked out in {path} (not clean)");
            }
            (Some(path), _) => {
                let _ = writeln!(out, "  checked out in {path} (clean)");
            }
            (None, _) => {
                let _ = writeln!(out, "  not checked out anywhere");
            }
        }
        for trigger in &repo.push_triggers {
            let class = match trigger.class {
                sambl_wire::TriggerClass::Deploy => "deploy",
                sambl_wire::TriggerClass::Ci => "ci",
                sambl_wire::TriggerClass::Unknown => "unknown",
            };
            let _ = writeln!(
                out,
                "  push runs {} [{class}]: {}",
                trigger.file, trigger.evidence
            );
        }
        for other in &repo.other_ci {
            let _ = writeln!(out, "  {other}");
        }
        for migration in &repo.pending_migrations {
            let by = migration
                .applied_by
                .as_deref()
                .unwrap_or("not applied by any push");
            let _ = writeln!(
                out,
                "  {} migration {}: {by}",
                migration.tool, migration.path
            );
        }
        for warning in &repo.warnings {
            let _ = writeln!(out, "  warning: {warning}");
        }
        if let Some(line) = verification_line(repo) {
            let _ = writeln!(out, "  {line}");
        }
        for blocking in &repo.blocking {
            let _ = writeln!(out, "  blocked: {blocking}");
        }
        if repo.blocking.is_empty() && !multi && preview.failed.is_empty() {
            let _ = writeln!(
                out,
                "  land with: sambl plan land --run {} --base-sha {} --plan-sha {}",
                preview.run_id.0, repo.base_sha, repo.plan_sha
            );
        }
    }
    // A multi-repo plan lands every repo with commits together, or none.
    let ready: Vec<_> = preview
        .repos
        .iter()
        .filter(|repo| {
            !repo
                .blocking
                .iter()
                .any(|reason| reason.contains("nothing to land"))
        })
        .collect();
    // A repo that could not be previewed: landing would refuse it.
    for failure in &preview.failed {
        let name = if failure.repo.is_empty() {
            "."
        } else {
            &failure.repo
        };
        let _ = writeln!(out, "{name}: not previewed: {}", failure.error);
    }
    if multi
        && preview.failed.is_empty()
        && !ready.is_empty()
        && ready.iter().all(|repo| repo.blocking.is_empty())
    {
        let mut command = format!("sambl plan land --run {}", preview.run_id.0);
        for repo in &ready {
            let _ = write!(
                command,
                " --expect {}={}..{}",
                repo.repo, repo.base_sha, repo.plan_sha
            );
        }
        let _ = writeln!(out, "land with: {command}");
    }
    if preview.partially_landed {
        let _ = writeln!(
            out,
            "partially landed: landing again lands only the repos above that still have commits"
        );
    }
    let _ = writeln!(out, "{}", preview.confirmation);
    out
}

/// `sambl workspace base|setup|check-host|rename|show|settings|testing|sliders|knowledge`.
fn cmd_workspace(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let sub = rest.first().map(String::as_str).unwrap_or_else(|| {
        fail("workspace needs base, setup, check-host, cloud, rename, show, settings, testing, sliders, knowledge or prod")
    });
    match sub {
        "base" => cmd_workspace_base(&common, &rest),
        "setup" => cmd_workspace_setup(&common, &rest),
        "check-host" => check_host::cmd_workspace_check_host(&common, &rest),
        "rename" => cmd_workspace_rename(&common, &rest),
        "show" => cmd_workspace_show(&common, &rest),
        "settings" => settings::cmd_workspace_settings(&common, &rest),
        "testing" => testing::cmd_workspace_testing(&common, &rest),
        "sliders" => sliders::cmd_workspace_sliders(&common, &rest),
        "knowledge" => cmd_workspace_knowledge(&common, &rest),
        "cloud" => settings::cmd_workspace_cloud(&common, &rest),
        "prod" => prod::cmd_workspace_prod(&common, &rest),
        _ => fail(&format!("unknown workspace subcommand '{sub}'")),
    }
}

/// `sambl workspace knowledge show|preview|lint|propose|accept|reject|add|edit|retire|verify|flag|release|review`.
/// From a role's pane (`$SAMBL_RUN_ID` is the role's `role-<slug>-<hash>`,
/// no plan) the daemon attributes the command to the role and reads like
/// the user.
/// The workspace defaults like `workspace rename`. Agents (`$SAMBL_AGENT_ID`)
/// propose; the daemon decides who may accept and refuses direct writes
/// from agents.
fn cmd_workspace_knowledge(common: &Common, rest: &[String]) -> ! {
    let sub = rest
        .get(1)
        .map(String::as_str)
        .unwrap_or_else(|| {
            fail("workspace knowledge needs show, preview, lint, propose, miss, accept, reject, add, edit, retire, verify, flag, release or review")
        });
    // `accept kp-7`, `edit kn-3`: the id follows the subcommand.
    let id = || {
        rest.get(2)
            .filter(|arg| !arg.starts_with("--"))
            .cloned()
            .unwrap_or_else(|| fail(&format!("workspace knowledge {sub} needs an id")))
    };
    let agent = std::env::var("SAMBL_AGENT_ID")
        .ok()
        .filter(|agent| !agent.trim().is_empty());
    let section = |required: bool| -> Option<String> {
        take_flag(rest, "--section", required).map(|section| {
            let parsed = sambl_wire::KnowledgeSection::parse(&section).unwrap_or_else(|| {
                fail(&format!(
                    "unknown section '{section}'; use one of setup, run, test, test-commands, risky-paths, screenshots, environment, git, planning, other"
                ))
            });
            parsed.as_str().to_string()
        })
    };
    let snapshot = lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    let entry = |id: &str| -> serde_json::Value {
        snapshot["knowledge"]
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| entry["id"] == id))
            .cloned()
            .unwrap_or_else(|| fail(&format!("unknown knowledge entry {id}")))
    };
    // Declared links besides --path; `current` keeps an entry's own when
    // no anchor flag is given.
    let anchor_flags = ["--cli", "--setting", "--command"];
    let anchors_given = anchor_flags.iter().any(|flag| has_flag(rest, flag));
    let anchors = |current: Option<&serde_json::Value>| -> serde_json::Value {
        if anchors_given {
            serde_json::json!({
                "cli": take_all(rest, "--cli"),
                "settings": take_all(rest, "--setting"),
                "commands": take_all(rest, "--command"),
            })
        } else {
            current
                .map(|entry| entry["anchors"].clone())
                .filter(|anchors| !anchors.is_null())
                .unwrap_or_else(|| serde_json::json!({}))
        }
    };
    let done = |result: serde_json::Value, text: String| -> ! {
        if common.json {
            println!("{result}");
        } else {
            println!("{text}");
        }
        std::process::exit(0);
    };
    match sub {
        "show" if rest.get(2).is_some_and(|arg| !arg.starts_with("--")) => {
            // `show kn-3 kp-7`: those entries and proposals in full, retired
            // and resolved ones too, whoever asks.
            let ids: Vec<&String> = rest[2..]
                .iter()
                .take_while(|arg| !arg.starts_with("--"))
                .collect();
            let found = rpc_result(
                common,
                serde_json::json!({"kind": "knowledge-show", "ids": ids}),
            );
            let missing: Vec<&str> = found["missing"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str())
                .collect();
            if !missing.is_empty() {
                fail(&format!(
                    "unknown knowledge {} {}",
                    if missing.len() == 1 {
                        "entry"
                    } else {
                        "entries"
                    },
                    missing.join(", ")
                ));
            }
            let list = |key: &str| found[key].as_array().cloned().unwrap_or_default();
            let (items, proposals) = (list("entries"), list("proposals"));
            if common.json {
                // One array: the entries, then the proposals.
                println!("{}", serde_json::Value::Array([items, proposals].concat()));
                std::process::exit(0);
            }
            let workspace = items
                .first()
                .or(proposals.first())
                .and_then(|item| item["workspace_id"].as_str())
                .unwrap_or_default()
                .to_string();
            let root = workspace_root(&snapshot, &workspace);
            let name = workspace_label(&snapshot, &workspace, &root);
            if !items.is_empty() {
                print!("{}", format_knowledge(&name, &root, &items, &snapshot));
            }
            if !proposals.is_empty() {
                print!(
                    "{}",
                    format_knowledge_proposals(&name, &proposals, &snapshot)
                );
            }
            std::process::exit(0);
        }
        "lint" => {
            let result = rpc_result(
                common,
                serde_json::json!({"kind": "knowledge-lint", "workspace_id": workspace_id}),
            );
            let report: sambl_wire::KnowledgeLintReport = serde_json::from_value(result.clone())
                .unwrap_or_else(|e| fail(&format!("unexpected knowledge lint: {e}")));
            let root = workspace_root(&snapshot, &workspace_id);
            let name = workspace_label(&snapshot, &workspace_id, &root);
            done(result, format_knowledge_lint(&name, &report))
        }
        "preview" => {
            let audience = take_flag(rest, "--audience", false).unwrap_or_else(|| "worker".into());
            if !matches!(audience.as_str(), "worker" | "orchestrator") {
                fail(&format!(
                    "unknown audience '{audience}'; use worker or orchestrator"
                ));
            }
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "knowledge-preview",
                    "run_id": take_flag(rest, "--run", false)
                        .or_else(|| {
                            std::env::var("SAMBL_RUN_ID").ok().filter(|run| {
                                !run.is_empty() && !run.starts_with(sambl_wire::ROLE_RUN_PREFIX)
                            })
                        })
                        .unwrap_or_else(|| fail("workspace knowledge preview needs --run <plan> (a role's pane is in no plan)")),
                    "stage_id": take_flag(rest, "--stage", false),
                    "audience": audience,
                }),
            );
            let preview: sambl_wire::KnowledgeBlockPreview = serde_json::from_value(result.clone())
                .unwrap_or_else(|e| fail(&format!("unexpected knowledge preview: {e}")));
            done(result, format_knowledge_preview(&preview))
        }
        "show" => {
            let pending = has_flag(rest, "--pending");
            let all = has_flag(rest, "--all");
            let filter = section(false);
            // An agent (or --run) sees the entries scoped to its plan and
            // the plans above it; other plans' only with --all. The user
            // sees every plan's.
            // A role's pane (its run ID is no plan) sees like the user.
            let viewer = take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", false)
                .filter(|run| !run.starts_with(sambl_wire::ROLE_RUN_PREFIX));
            let plan_filter = take_flag(rest, "--plan", false);
            let key = if pending {
                "knowledge_proposals"
            } else {
                "knowledge"
            };
            let items: Vec<serde_json::Value> = snapshot[key]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|item| item["workspace_id"] == workspace_id.as_str())
                .filter(|item| {
                    filter
                        .as_ref()
                        .is_none_or(|s| item["section"] == s.as_str())
                })
                .filter(|item| pending || all || item["status"] != "retired")
                .filter(|item| {
                    let scope = item["scope"]["run_id"].as_str();
                    let visible = all
                        || match (scope, viewer.as_deref()) {
                            (Some(scope), Some(viewer)) => run_in_family(&snapshot, viewer, scope),
                            _ => true,
                        };
                    let wanted = match plan_filter.as_deref() {
                        Some("") => scope.is_none(),
                        Some(plan) => scope == Some(plan),
                        None => true,
                    };
                    visible && wanted
                })
                .collect();
            if common.json {
                println!("{}", serde_json::Value::Array(items));
                std::process::exit(0);
            }
            let root = workspace_root(&snapshot, &workspace_id);
            let name = workspace_label(&snapshot, &workspace_id, &root);
            if pending {
                print!("{}", format_knowledge_proposals(&name, &items, &snapshot));
            } else {
                print!("{}", format_knowledge(&name, &root, &items, &snapshot));
            }
            std::process::exit(0);
        }
        "propose" => {
            let replace = take_flag(rest, "--replace", false);
            let retire = take_flag(rest, "--retire", false);
            if replace.is_some() && retire.is_some() {
                fail("give --replace or --retire, not both");
            }
            let run_id = take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", false)
                .or_else(|| newest_workspace_run(&snapshot, &workspace_id))
                .unwrap_or_else(|| fail(&format!("no plan in workspace {workspace_id}")));
            let replaced = replace.as_deref().map(entry);
            let paths = if has_flag(rest, "--path") || replaced.is_none() {
                serde_json::json!(take_all(rest, "--path"))
            } else {
                replaced
                    .as_ref()
                    .map(|entry| entry["paths"].clone())
                    .filter(|paths| !paths.is_null())
                    .unwrap_or_else(|| serde_json::json!([]))
            };
            let (section, title, body, risky, test_commands) = match &retire {
                Some(target) => {
                    let current = entry(target);
                    (
                        current["section"].as_str().unwrap_or("other").to_string(),
                        current["title"].as_str().unwrap_or_default().to_string(),
                        String::new(),
                        None,
                        None,
                    )
                }
                None => {
                    // With --replace, what you don't give is kept.
                    let current = replace.as_deref().map(entry);
                    let kept = |field: &str| {
                        current
                            .as_ref()
                            .and_then(|entry| entry[field].as_str())
                            .map(str::to_string)
                    };
                    let section = section(current.is_none())
                        .or_else(|| kept("section"))
                        .unwrap_or_default();
                    let risky_section = section == RISKY_SECTION;
                    let commands_section = section == TEST_COMMANDS_SECTION;
                    let new = current.is_none();
                    (
                        section,
                        take_flag(rest, "--title", new && !risky_section && !commands_section)
                            .or_else(|| kept("title"))
                            .unwrap_or_default(),
                        read_body(rest, new && !commands_section)
                            .or_else(|| kept("body"))
                            .unwrap_or_default(),
                        risky_section
                            .then(|| {
                                risky_flags(rest, current.as_ref().map(|entry| &entry["risky"]))
                            })
                            .flatten(),
                        (commands_section || test_command_flag_given(rest))
                            .then(|| {
                                test_command_flags(
                                    rest,
                                    current.as_ref().map(|entry| &entry["test_commands"]),
                                )
                            })
                            .flatten(),
                    )
                }
            };
            let repos = take_repos(rest)
                .map(|repos| serde_json::json!(repos))
                .unwrap_or_else(|| {
                    replaced
                        .as_ref()
                        .map(|entry| entry["repos"].clone())
                        .filter(|repos| !repos.is_null())
                        .unwrap_or_else(|| serde_json::json!([]))
                });
            if retire.is_some() && (has_flag(rest, "--plan") || has_flag(rest, "--on-land")) {
                fail("--retire keeps the entry's scope; --plan and --on-land go with a new entry or --replace");
            }
            let scope = scope_flags(rest, replaced.as_ref().map(|entry| &entry["scope"]));
            let mut command = serde_json::json!({
                "kind": "knowledge-propose",
                "run_id": run_id,
                "agent_id": agent,
                "attempt_id": take_flag_or_env(rest, "--attempt", "SAMBL_ATTEMPT_ID", false),
                "target": replace.clone().or(retire.clone()),
                "retire": retire.is_some(),
                "section": section,
                "title": title,
                "body": body,
                "paths": paths,
                "repos": repos,
                "risky": risky,
                "test_commands": test_commands,
                "reason": take_flag(rest, "--reason", true),
                "anchors": anchors(replaced.as_ref()),
            });
            // Absent keeps the replaced entry's scope; null widens it.
            if let Some(scope) = scope {
                command["scope"] = scope;
            }
            let result = rpc_result(common, command);
            let text = propose_message(&result, retire.is_some());
            done(result, text)
        }
        "miss" => {
            let level = |flag: &str| {
                take_flag(rest, flag, false).map(|level| {
                    sambl_wire::TestLevel::parse(&level)
                        .unwrap_or_else(|| fail(&format!("unknown level '{level}' for {flag}; use hotfix, change-only, affected or full")))
                        .as_str()
                        .to_string()
                })
            };
            let files: Vec<String> = take_all(rest, "--file")
                .iter()
                .flat_map(|files| files.split(','))
                .map(str::trim)
                .filter(|file| !file.is_empty())
                .map(str::to_string)
                .collect();
            if files.is_empty() {
                fail("workspace knowledge miss needs --file <rel> (repeatable)");
            }
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "knowledge-propose-risky-miss",
                    "run_id": take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", true),
                    "stage_id": take_flag(rest, "--stage", true),
                    "level": level("--level"),
                    "check": take_flag(rest, "--check", true),
                    "files": files,
                    "repo": take_flag(rest, "--repo", false),
                    "glob": take_flag(rest, "--glob", false),
                    "min_level": level("--min-level"),
                    "agent_id": agent,
                }),
            );
            let text = propose_message(&result, false);
            done(result, text)
        }
        "accept" | "reject" => {
            let proposal = id();
            let accept = sub == "accept";
            let proposed = snapshot["knowledge_proposals"]
                .as_array()
                .and_then(|proposals| proposals.iter().find(|p| p["id"] == proposal.as_str()))
                .cloned();
            let proposal_risky = proposed.as_ref().map(|proposal| proposal["risky"].clone());
            let risky = (has_flag(rest, "--glob") || has_flag(rest, "--min-level"))
                .then(|| risky_flags(rest, proposal_risky.as_ref()))
                .flatten();
            let test_commands = test_command_flag_given(rest)
                .then(|| {
                    test_command_flags(
                        rest,
                        proposed.as_ref().map(|proposal| &proposal["test_commands"]),
                    )
                })
                .flatten();
            let edit = serde_json::json!({
                "section": section(false),
                "title": take_flag(rest, "--title", false),
                "body": read_body(rest, false),
                "risky": risky,
                "test_commands": test_commands,
            });
            let has_edit = edit
                .as_object()
                .unwrap()
                .values()
                .any(|value| !value.is_null());
            if has_edit && !accept {
                fail("reject takes only --note");
            }
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "knowledge-resolve",
                    "proposal_id": proposal,
                    "accept": accept,
                    "by": agent,
                    "edit": has_edit.then_some(edit),
                    "note": take_flag(rest, "--note", false),
                }),
            );
            let mut text = format!(
                "{proposal} {}",
                if accept { "accepted" } else { "rejected" }
            );
            if accept {
                if let Some(note) = proposed
                    .as_ref()
                    .and_then(|proposal| accepted_duplicates_note(proposal, &snapshot))
                {
                    text.push('\n');
                    text.push_str(&note);
                }
            }
            done(result, text)
        }
        "add" | "edit" | "retire" => {
            let pin = match (has_flag(rest, "--pin"), has_flag(rest, "--unpin")) {
                (true, true) => fail("give --pin or --unpin, not both"),
                (true, false) if sub != "retire" => Some(true),
                (false, true) if sub == "edit" => Some(false),
                (false, false) => None,
                _ => fail("--pin goes with add or edit, --unpin with edit"),
            };
            let current = (sub != "add").then(|| entry(&id()));
            let pin_entry = |entry_id: &str, pinned: bool| {
                rpc_result(
                    common,
                    serde_json::json!({
                        "kind": "knowledge-pin",
                        "entry_id": entry_id,
                        "pinned": pinned,
                        "by": agent,
                    }),
                )
            };
            // `edit <id> --pin` alone changes no content: no new version.
            if let (Some(pinned), Some(entry)) = (pin, current.as_ref()) {
                if !rest[2..]
                    .iter()
                    .filter(|arg| arg.starts_with("--"))
                    .any(|arg| {
                        !["--pin", "--unpin", "--root", "--workspace"].contains(&arg.as_str())
                    })
                {
                    let entry_id = entry["id"].as_str().unwrap_or_default();
                    let result = pin_entry(entry_id, pinned);
                    done(
                        result,
                        format!("{entry_id} {}", if pinned { "pinned" } else { "unpinned" }),
                    )
                }
            }
            let from_current = |field: &str| -> String {
                current
                    .as_ref()
                    .and_then(|entry| entry[field].as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let list = |field: &str| -> Vec<String> {
                current
                    .as_ref()
                    .and_then(|entry| entry[field].as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let paths = take_all(rest, "--path");
            let entry_workspace = current
                .as_ref()
                .and_then(|entry| entry["workspace_id"].as_str())
                .map(str::to_string)
                .unwrap_or(workspace_id.clone());
            let new_section = section(sub == "add").unwrap_or_else(|| from_current("section"));
            let risky_section = new_section == RISKY_SECTION;
            let risky = (risky_section && sub != "retire")
                .then(|| risky_flags(rest, current.as_ref().map(|entry| &entry["risky"])))
                .flatten()
                .or_else(|| {
                    (sub == "retire")
                        .then(|| current.as_ref().map(|entry| entry["risky"].clone()))
                        .flatten()
                })
                .filter(|risky| !risky.is_null());
            let commands_section = new_section == TEST_COMMANDS_SECTION;
            let test_commands = ((commands_section && sub != "retire")
                || test_command_flag_given(rest))
            .then(|| {
                test_command_flags(rest, current.as_ref().map(|entry| &entry["test_commands"]))
            })
            .flatten()
            .filter(|commands| !commands.is_null());
            if sub == "retire" && (has_flag(rest, "--plan") || has_flag(rest, "--on-land")) {
                fail("retire takes no --plan or --on-land");
            }
            let scope = scope_flags(rest, current.as_ref().map(|entry| &entry["scope"]));
            let mut command = serde_json::json!({
                    "kind": "knowledge-write",
                    "workspace_id": entry_workspace,
                    "entry_id": current.as_ref().map(|entry| entry["id"].clone()),
                    "section": new_section,
                    "title": take_flag(rest, "--title", sub == "add" && !risky_section && !commands_section).unwrap_or_else(|| from_current("title")),
                    "body": read_body(rest, sub == "add" && !commands_section).unwrap_or_else(|| from_current("body")),
                    "paths": if has_flag(rest, "--path") { paths } else { list("paths") },
                    "repos": take_repos(rest).unwrap_or_else(|| list("repos")),
                    "risky": risky,
                    "test_commands": test_commands,
                    "retire": sub == "retire",
                    "by": agent,
                    "anchors": anchors(current.as_ref()),
            });
            // Absent keeps the entry's scope; null widens it to the workspace.
            if let Some(scope) = scope {
                command["scope"] = scope;
            }
            let result = rpc_result(common, command);
            let written = match &current {
                Some(entry) => entry["id"].as_str().unwrap_or_default().to_string(),
                None if result["knowledge_id"].is_string() => result["knowledge_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                None => {
                    let after = lean_snapshot(common, false);
                    after["knowledge"]
                        .as_array()
                        .and_then(|entries| entries.last())
                        .and_then(|entry| entry["id"].as_str())
                        .unwrap_or("the entry")
                        .to_string()
                }
            };
            let pinned = match pin {
                Some(pinned) => {
                    pin_entry(&written, pinned);
                    if pinned {
                        ", pinned"
                    } else {
                        ", unpinned"
                    }
                }
                None => "",
            };
            let text = match &current {
                Some(_) if sub == "retire" => format!("{written} retired"),
                Some(_) => format!("{written} updated{pinned}"),
                None => format!("added {written}{pinned}"),
            };
            done(result, text)
        }
        "verify" | "flag" => {
            let entry_id = id();
            let reason =
                (sub == "flag").then(|| take_flag(rest, "--reason", true).unwrap_or_default());
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "knowledge-mark",
                    "entry_id": entry_id,
                    "verify": sub == "verify",
                    "stale_reason": reason,
                    "by": agent,
                    "evidence": take_flag(rest, "--evidence", false),
                }),
            );
            done(
                result,
                if sub == "verify" {
                    format!("{entry_id} verified")
                } else {
                    format!("{entry_id} flagged stale")
                },
            )
        }
        "release" => {
            // `release kn-1 kn-2 --reason ...`: the ids follow the verb.
            let ids: Vec<String> = rest[2..]
                .iter()
                .take_while(|arg| !arg.starts_with("--"))
                .cloned()
                .collect();
            if ids.is_empty() {
                fail("workspace knowledge release needs the entry ids (kn-...)");
            }
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "knowledge-release",
                    "entry_ids": ids,
                    "reason": take_flag(rest, "--reason", true),
                    "retire": has_flag(rest, "--retire"),
                    "by": agent,
                }),
            );
            let lines: Vec<&str> = result["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|line| line.as_str())
                .collect();
            let text = lines.join("\n");
            done(result, text)
        }
        "review" => {
            let run_id = take_flag_or_env(rest, "--run", "SAMBL_RUN_ID", true);
            let reopen = has_flag(rest, "--reopen");
            let close = has_flag(rest, "--done");
            let obsolete = take_all(rest, "--obsolete");
            if !obsolete.is_empty() && !close {
                fail("--obsolete goes with --done");
            }
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "knowledge-review",
                    "run_id": run_id,
                    "reopen": reopen,
                    "done": close,
                    "obsolete": obsolete,
                    "by": agent,
                }),
            );
            let task = result["task"].as_str().unwrap_or_default().to_string();
            let id = result["review"]["id"].as_str().unwrap_or("the review");
            let text = if reopen {
                format!("{id} re-opened; the task went to the plan's orchestrator.\n{task}")
            } else if close {
                format!("{id} closed: {}.\n{task}", review_counts(&result["review"]))
            } else {
                task
            };
            done(result, text)
        }
        _ => fail(&format!("unknown workspace knowledge subcommand '{sub}'")),
    }
}

/// What `knowledge preview` prints: the block as the brief gets it, then a
/// stats line.
fn format_knowledge_preview(preview: &sambl_wire::KnowledgeBlockPreview) -> String {
    let block = if preview.block.trim().is_empty() {
        "(no knowledge block: nothing applies)".to_string()
    } else {
        preview.block.trim_end().to_string()
    };
    let mut out = format!(
        "{block}\n\n-- {} in full, {} index-only; bodies {} of {} chars, index {} of {} chars",
        preview.full,
        preview.index_only,
        preview.body_chars,
        preview.body_cap,
        preview.index_chars,
        preview.index_cap
    );
    if !preview.entries.is_empty() {
        out.push_str("\n-- fill order (tier: pinned, referenced, linked, similar or order; why, for entries in full):");
        for entry in &preview.entries {
            // Why an entry went in full: the tier's reason (the link, or
            // the score and its top matching words).
            let why = if entry.full && !entry.reason.is_empty() {
                format!(" ({})", entry.reason)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "\n{} {} {}{}: {}{why}",
                entry.id.0,
                if entry.full { "full " } else { "index" },
                entry.tier.as_str(),
                if entry.stale { ", stale" } else { "" },
                entry.section.as_str()
            ));
        }
    }
    out
}

/// `2 unchanged, 1 re-verified, 3 unreviewed`: a closed review's outcomes.
fn review_counts(review: &serde_json::Value) -> String {
    let items = review["items"].as_array().cloned().unwrap_or_default();
    let counts: Vec<String> = [
        "unchanged",
        "re-verified",
        "updated",
        "retired",
        "unreviewed",
    ]
    .iter()
    .filter_map(|outcome| {
        let n = items
            .iter()
            .filter(|item| item["outcome"] == *outcome)
            .count();
        (n > 0).then(|| format!("{n} {outcome}"))
    })
    .collect();
    if counts.is_empty() {
        "no entries".into()
    } else {
        counts.join(", ")
    }
}

/// `KnowledgeSection::RiskyPaths` on the wire.
const RISKY_SECTION: &str = "risky-paths";

/// `--glob` and `--min-level` as a risky path, what is not given taken from
/// `current` (the entry's or proposal's `risky`). `None` when neither is
/// given and there is nothing current.
fn risky_flags(rest: &[String], current: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let current = current.filter(|risky| !risky.is_null());
    let glob = take_flag(rest, "--glob", false)
        .or_else(|| current.and_then(|risky| risky["glob"].as_str().map(str::to_string)));
    let level = take_flag(rest, "--min-level", false)
        .map(|level| {
            sambl_wire::TestLevel::parse(&level)
                .unwrap_or_else(|| {
                    fail(&format!(
                        "unknown level '{level}'; use change-only, affected or full"
                    ))
                })
                .as_str()
                .to_string()
        })
        .or_else(|| current.and_then(|risky| risky["min_level"].as_str().map(str::to_string)));
    match (glob, level) {
        (None, None) => None,
        (Some(glob), Some(level)) => Some(serde_json::json!({"glob": glob, "min_level": level})),
        (None, _) => fail("a risky path needs --glob <repo-relative glob>"),
        (_, None) => fail("a risky path needs --min-level <change-only|affected|full>"),
    }
}

/// `KnowledgeSection::TestCommands` on the wire.
const TEST_COMMANDS_SECTION: &str = "test-commands";

/// The repeatable flags of a test-commands entry and their `TestCommands`
/// field.
const TEST_COMMAND_FLAGS: [(&str, &str); 6] = [
    ("--hotfix", "hotfix"),
    ("--change-only", "change_only"),
    ("--affected", "affected"),
    ("--full", "full"),
    ("--e2e", "e2e"),
    ("--real-agent", "real_agent"),
];

/// The test-command flags as `TestCommands`: a list given replaces that list
/// of `current` (the entry's or proposal's), the others are kept; blank
/// values drop out, so `--full ''` clears a list. `None` when no flag is
/// given and there is nothing current.
fn test_command_flags(
    rest: &[String],
    current: Option<&serde_json::Value>,
) -> Option<serde_json::Value> {
    let current = current.filter(|commands| !commands.is_null());
    let mut out = serde_json::Map::new();
    let mut given = false;
    for (flag, field) in TEST_COMMAND_FLAGS {
        let list: Vec<serde_json::Value> = if has_flag(rest, flag) {
            given = true;
            take_all(rest, flag)
                .into_iter()
                .filter(|command| !command.trim().is_empty())
                .map(serde_json::Value::from)
                .collect()
        } else {
            current
                .and_then(|commands| commands[field].as_array().cloned())
                .unwrap_or_default()
        };
        if !list.is_empty() {
            out.insert(field.into(), serde_json::Value::Array(list));
        }
    }
    (given || current.is_some()).then_some(serde_json::Value::Object(out))
}

/// Whether any test-command flag is given.
fn test_command_flag_given(rest: &[String]) -> bool {
    TEST_COMMAND_FLAGS
        .iter()
        .any(|(flag, _)| has_flag(rest, flag))
}

/// A test-commands entry's lists, one indented line each.
fn format_test_commands(commands: &serde_json::Value) -> String {
    let mut out = String::new();
    for (flag, field) in TEST_COMMAND_FLAGS {
        let Some(list) = commands[field].as_array().filter(|list| !list.is_empty()) else {
            continue;
        };
        let list: Vec<String> = list
            .iter()
            .filter_map(|command| command.as_str())
            .map(|command| format!("`{command}`"))
            .collect();
        out.push_str(&format!(
            "  {}: {}\n",
            flag.trim_start_matches("--"),
            list.join(", ")
        ));
    }
    out
}

/// Every value of a repeatable flag (`--path a --path b`).
fn take_all(rest: &[String], flag: &str) -> Vec<String> {
    rest.windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
        .collect()
}

/// `--body <text>`, or `--body -` to read it from stdin: multi-line bodies
/// are awkward as literal arguments.
fn read_body(rest: &[String], required: bool) -> Option<String> {
    let body = take_flag(rest, "--body", required)?;
    if body != "-" {
        return Some(body);
    }
    use std::io::Read;
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .unwrap_or_else(|e| fail(&format!("reading the body from stdin: {e}")));
    Some(text)
}

/// The `scope` of a knowledge propose, add or edit from `--plan <run>`
/// (`''` = the whole workspace) and `--on-land retire|review`: `None` when
/// neither is given (the entry's scope is kept), `null` to widen. `current`
/// = the entry's scope, whose plan `--on-land` alone keeps.
fn scope_flags(rest: &[String], current: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let plan = take_flag(rest, "--plan", false).map(|plan| plan.trim().to_string());
    if has_flag(rest, "--plan") && plan.is_none() {
        fail("needs '--plan <run>' ('' for the whole workspace)");
    }
    let on_land = take_flag(rest, "--on-land", false).map(|text| {
        sambl_wire::KnowledgeOnLand::parse(&text)
            .unwrap_or_else(|| fail(&format!("unknown --on-land '{text}'; use retire or review")))
    });
    let current_run = current.and_then(|scope| scope["run_id"].as_str());
    let current_on_land = current
        .and_then(|scope| scope["on_land"].as_str())
        .and_then(sambl_wire::KnowledgeOnLand::parse);
    let run = match plan.as_deref() {
        None => match (on_land, current_run) {
            (None, _) => return None,
            (Some(_), Some(run)) => run.to_string(),
            (Some(_), None) => fail("--on-land goes with --plan <run>"),
        },
        Some("") if on_land.is_some() => fail("--on-land goes with a plan, not --plan ''"),
        Some("") => return Some(serde_json::Value::Null),
        Some(run) => run.to_string(),
    };
    let on_land = on_land
        .or(current_on_land.filter(|_| current_run == Some(run.as_str())))
        .unwrap_or_default();
    Some(serde_json::json!({ "run_id": run, "on_land": on_land.as_str() }))
}

/// Whether plan `run` is `ancestor` or one of its subplans (any depth).
fn run_in_family(snapshot: &serde_json::Value, run: &str, ancestor: &str) -> bool {
    let mut current = Some(run.to_string());
    for _ in 0..32 {
        let Some(id) = current else {
            return false;
        };
        if id == ancestor {
            return true;
        }
        current = snapshot["runs"]
            .as_array()
            .and_then(|runs| runs.iter().find(|candidate| candidate["id"] == id.as_str()))
            .and_then(|found| found["parent"].as_str())
            .map(str::to_string);
    }
    false
}

/// Root folder of a workspace (its first plan's).
fn workspace_root(snapshot: &serde_json::Value, workspace_id: &str) -> String {
    snapshot["runs"]
        .as_array()
        .and_then(|runs| {
            runs.iter()
                .find(|run| run_workspace_id(run) == workspace_id)
        })
        .and_then(|run| run["root"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The newest plan of a workspace that is not archived, else the newest.
fn newest_workspace_run(snapshot: &serde_json::Value, workspace_id: &str) -> Option<String> {
    let runs: Vec<&serde_json::Value> = snapshot["runs"]
        .as_array()?
        .iter()
        .filter(|run| run_workspace_id(run) == workspace_id)
        .collect();
    runs.iter()
        .rev()
        .find(|run| run["archived"] != true)
        .or(runs.last())
        .and_then(|run| run["id"].as_str())
        .map(str::to_string)
}

/// `YYYY-MM-DD` (UTC) of an epoch-milliseconds string.
fn date_of_millis(millis: &str) -> String {
    let days = (millis.parse::<u64>().unwrap_or(0) / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn knowledge_author(author: &serde_json::Value) -> String {
    let role = author["role"].as_str().unwrap_or("user");
    if role == "auto" {
        return "auto-accept".into();
    }
    if let Some(id) = author["role_id"].as_str().filter(|_| role == "role") {
        return id.to_string();
    }
    match author["agent_id"].as_str() {
        Some(agent) => format!("{role} {agent}"),
        None => role.to_string(),
    }
}

fn indented(text: &str) -> String {
    text.trim_end()
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect()
}

/// What `knowledge propose` prints: the proposal it made (named by the
/// daemon, never guessed from the pending list) and whether auto-accept
/// already resolved it.
fn propose_message(result: &serde_json::Value, retire: bool) -> String {
    let proposal = result["proposal_id"].as_str().unwrap_or("the proposal");
    let mut text = propose_outcome(result, proposal, retire);
    // Possible duplicates and a long body (the daemon's wording).
    for hint in result["hints"].as_array().into_iter().flatten() {
        if let Some(hint) = hint.as_str() {
            text.push('\n');
            text.push_str(hint);
        }
    }
    text
}

fn propose_outcome(result: &serde_json::Value, proposal: &str, retire: bool) -> String {
    match result["knowledge_id"].as_str() {
        Some(entry) if retire => format!(
            "proposed {proposal}; auto-accepted (auto_accept_knowledge is on), {entry} is retired now"
        ),
        Some(entry) => format!(
            "proposed {proposal}; auto-accepted as {entry} (auto_accept_knowledge is on), active now"
        ),
        None => format!(
            "proposed {proposal}; it becomes active once the orchestrator or the user accepts it"
        ),
    }
}

/// `kn-3 "Title"`, the title looked up in `snapshot` (bare id when gone).
fn entry_ref(snapshot: &serde_json::Value, id: &str) -> String {
    snapshot["knowledge"]
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry["id"] == id))
        .and_then(|entry| entry["title"].as_str())
        .map(|title| format!("{id} \"{title}\""))
        .unwrap_or_else(|| id.to_string())
}

/// What `accept` adds for a proposal with possible duplicates: which
/// entries it may repeat, and what to do about them.
fn accepted_duplicates_note(
    proposal: &serde_json::Value,
    snapshot: &serde_json::Value,
) -> Option<String> {
    let ids: Vec<String> = proposal["possible_duplicates"]
        .as_array()?
        .iter()
        .filter_map(|id| id.as_str())
        .map(|id| entry_ref(snapshot, id))
        .collect();
    if ids.is_empty() {
        return None;
    }
    let what = if proposal["target"].is_string() {
        "It is also similar to"
    } else {
        "It may duplicate"
    };
    Some(format!(
        "{what} {}: merge them (`sambl workspace knowledge edit <kn-id>`) or retire what it replaces (`sambl workspace knowledge retire <kn-id>`).",
        ids.join(", ")
    ))
}

/// What `knowledge lint` prints: the pool's size against the soft limits,
/// then each non-empty list.
fn format_knowledge_lint(name: &str, report: &sambl_wire::KnowledgeLintReport) -> String {
    let n = |count: usize| {
        let digits = count.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
        }
        out
    };
    let mut out = format!(
        "Knowledge lint for {name}: {} active entries, {} chars (soft limits {} entries, {} chars; a worker brief holds {} chars of entries, the rest only as index lines).\n",
        report.active,
        n(report.chars),
        report.soft_entries,
        n(report.soft_chars),
        n(report.worker_cap)
    );
    let item = |item: &sambl_wire::KnowledgeLintItem| {
        let detail = if item.detail.is_empty() {
            String::new()
        } else {
            format!(": {}", item.detail)
        };
        format!(
            "- [{}] {}: \"{}\"{detail}\n",
            item.id.0,
            item.section.as_str(),
            item.title
        )
    };
    let section = |out: &mut String, heading: &str, items: &[sambl_wire::KnowledgeLintItem]| {
        if !items.is_empty() {
            out.push_str(&format!("{heading} ({}):\n", items.len()));
            for entry in items {
                out.push_str(&item(entry));
            }
        }
    };
    // The same advice for every line: said once, in the heading (`--json`
    // keeps each item's detail).
    let advice_section =
        |out: &mut String, heading: &str, items: &[sambl_wire::KnowledgeLintItem]| {
            if !items.is_empty() {
                out.push_str(&format!("{heading} ({}):\n", items.len()));
                for entry in items {
                    out.push_str(&format!(
                        "- [{}] {}: \"{}\"\n",
                        entry.id.0,
                        entry.section.as_str(),
                        entry.title
                    ));
                }
            }
        };
    if !report.duplicates.is_empty() {
        out.push_str(&format!(
            "Likely duplicates ({} groups; merge each into one entry with `propose --replace`, retire the rest):\n",
            report.duplicates.len()
        ));
        for group in &report.duplicates {
            let entries: Vec<String> = group
                .entries
                .iter()
                .map(|entry| format!("[{}] \"{}\"", entry.id.0, entry.title))
                .collect();
            out.push_str(&format!(
                "- {}% word overlap: {}\n",
                group.similarity_pct,
                entries.join(", ")
            ));
        }
    }
    section(&mut out, "Likely dated (plan ids, plan letters with lands/landed, branch names, dates over 7 days old)", &report.dated);
    section(
        &mut out,
        "Long (over 1,000 chars; shorter entries are shown in full more often)",
        &report.long,
    );
    section(&mut out, "Run, setup and test entries without a path or anchor (--path, --cli, --setting, --command)", &report.unlinked);
    section(
        &mut out,
        "Flagged stale, still active (verify or retire)",
        &report.stale,
    );
    section(
        &mut out,
        "Title names a repo but no --repos (linked only for stages that name that repo; add --repos)",
        &report.missing_repos,
    );
    let briefs = format!(
        "Never shown in full by a worker brief of an open plan ({} open {}, {} {} built; shorten each, pin it, merge it or name its id in the stage or plan notes that need it)",
        report.open_plans,
        if report.open_plans == 1 {
            "plan"
        } else {
            "plans"
        },
        report.briefs,
        if report.briefs == 1 {
            "brief"
        } else {
            "briefs"
        }
    );
    advice_section(&mut out, &briefs, &report.never_full);
    let clean = report.duplicates.is_empty()
        && report.missing_repos.is_empty()
        && report.dated.is_empty()
        && report.long.is_empty()
        && report.unlinked.is_empty()
        && report.stale.is_empty()
        && report.never_full.is_empty();
    if clean {
        out.push_str("Nothing to fix.\n");
    }
    out
}

/// Entries grouped by section in injection order, uncapped. Marks entries
/// pending landing (proposed on a plan branch that has not landed) and
/// those a landing review left unreviewed.
fn format_knowledge(
    name: &str,
    root: &str,
    entries: &[serde_json::Value],
    snapshot: &serde_json::Value,
) -> String {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    if entries.is_empty() {
        return format!(
            "No workspace knowledge for {name}. Propose some: sambl workspace knowledge propose --section <s> --title '...' --body '...' --reason '...'\n"
        );
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let mut out = format!(
        "Workspace knowledge for {name} ({} {}):\n",
        entries.len(),
        if entries.len() == 1 {
            "entry"
        } else {
            "entries"
        }
    );
    for section in sambl_wire::KnowledgeSection::ORDER {
        let in_section: Vec<&serde_json::Value> = entries
            .iter()
            .filter(|entry| entry["section"] == section.as_str())
            .collect();
        if in_section.is_empty() {
            continue;
        }
        out.push_str(&format!("## {}\n", section.as_str()));
        for entry in in_section {
            let mut labels = Vec::new();
            if entry["pinned"] == true {
                labels.push("PINNED".to_string());
            }
            if entry["status"] == "retired" {
                labels.push(match entry["retired_reason"].as_str() {
                    Some(reason) => format!("RETIRED ({reason})"),
                    None => "RETIRED".to_string(),
                });
            }
            let origin = &entry["origin"];
            // Its paths are on its plan's branch: not checked under root.
            let pending_landing = origin.is_object() && origin["landed_at"].is_null();
            if pending_landing {
                let run = origin["run_id"].as_str().unwrap_or_default();
                let title = snapshot["runs"]
                    .as_array()
                    .and_then(|runs| runs.iter().find(|candidate| candidate["id"] == run))
                    .and_then(|found| found["title"].as_str())
                    .map(|title| format!("\"{title}\" ({run})"))
                    .unwrap_or_else(|| run.to_string());
                labels.push(format!(
                    "PENDING LANDING (proposed on the branch of plan {title}; only that plan and its subplans get it until it lands)"
                ));
            }
            if let Some(run) = entry["scope"]["run_id"].as_str() {
                let title = snapshot["runs"]
                    .as_array()
                    .and_then(|runs| runs.iter().find(|candidate| candidate["id"] == run))
                    .and_then(|found| found["title"].as_str())
                    .map(|title| format!("\"{title}\"; "))
                    .unwrap_or_default();
                let ends = if entry["scope"]["on_land"] == "retire" {
                    "retired"
                } else {
                    "reviewed"
                };
                labels.push(format!(
                    "PLAN {run} ({title}only that plan and its subplans see it; {ends} when it lands)"
                ));
            }
            if let Some(plan) = entry["needs_review"]["plan_title"].as_str() {
                labels.push(format!("NEEDS REVIEW (since plan \"{plan}\" landed)"));
            }
            if let Some(reason) = entry["stale"]["reason"].as_str() {
                labels.push(match entry["stale"].get("by").filter(|by| by.is_object()) {
                    Some(by) => format!("STALE (flagged by {}: {reason})", knowledge_author(by)),
                    None => format!("STALE (flagged: {reason})"),
                });
            }
            if entry["release_asked"].is_object() {
                labels.push(format!(
                    "RELEASE DECISION ({}; the Coordinator releases it workspace-wide or retires it: sambl workspace knowledge release {} [--retire] --reason '...')",
                    text(&entry["release_asked"]["reason"]),
                    text(&entry["id"])
                ));
            }
            let missing: Vec<String> = entry["paths"]
                .as_array()
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(|path| path.as_str())
                        .filter(|path| {
                            !root.is_empty()
                                && !pending_landing
                                && !std::path::Path::new(root).join(path).exists()
                        })
                        .map(|path| format!("STALE (path {path} missing)"))
                        .collect()
                })
                .unwrap_or_default();
            labels.extend(missing);
            let prefix = if labels.is_empty() {
                String::new()
            } else {
                format!("{} ", labels.join(" "))
            };
            let risky = match (
                entry["risky"]["glob"].as_str(),
                entry["risky"]["min_level"].as_str(),
            ) {
                (Some(glob), Some(level)) if text(&entry["title"]) == glob => {
                    format!(" (min level {level})")
                }
                (Some(glob), Some(level)) => format!(" [{glob}, min level {level}]"),
                _ => String::new(),
            };
            out.push_str(&format!(
                "- [{}] {prefix}{}{risky}\n",
                text(&entry["id"]),
                text(&entry["title"])
            ));
            out.push_str(&format_test_commands(&entry["test_commands"]));
            out.push_str(&indented(&text(&entry["body"])));
            let links = format_links(entry);
            if !links.is_empty() {
                out.push_str(&format!("    links: {links}\n"));
            }
            if let Some(evidence) = entry["verified_evidence"].as_str() {
                out.push_str(&format!("    last verified by: {evidence}\n"));
            }
            if let Some(released) = entry
                .get("released")
                .filter(|released| released.is_object())
            {
                out.push_str(&format!(
                    "    released workspace-wide {} by {} (plan {} closed): {}\n",
                    date_of_millis(&text(&released["at"])),
                    knowledge_author(&released["by"]),
                    text(&released["run_id"]),
                    text(&released["reason"])
                ));
            }
            let verified = text(&entry["verified_at"]);
            let days = now.saturating_sub(verified.parse().unwrap_or(0)) / 86_400_000;
            let verified = if days >= sambl_wire::KNOWLEDGE_STALE_DAYS {
                format!("unverified for {days} days")
            } else {
                format!("verified {}", date_of_millis(&verified))
            };
            let verified = match entry.get("verified_by").filter(|by| by.is_object()) {
                Some(by) => format!("{verified} by {}", knowledge_author(by)),
                None => verified,
            };
            let accepted = match entry.get("accepted_by").filter(|by| !by.is_null()) {
                Some(by) => format!(", accepted by {}", knowledge_author(by)),
                None => String::new(),
            };
            out.push_str(&format!(
                "    ({verified}; v{} by {}{accepted})\n",
                entry["version"],
                knowledge_author(&entry["author"])
            ));
        }
    }
    out
}

/// An entry's declared links: `path a; cli `sambl plan edit`; ...`.
fn format_links(entry: &serde_json::Value) -> String {
    let list = |value: &serde_json::Value| -> Vec<String> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut links: Vec<String> = list(&entry["paths"])
        .into_iter()
        .map(|path| format!("path {path}"))
        .collect();
    for (key, kind) in [
        ("cli", "cli"),
        ("settings", "setting"),
        ("commands", "command"),
    ] {
        links.extend(
            list(&entry["anchors"][key])
                .into_iter()
                .map(|value| format!("{kind} `{value}`")),
        );
    }
    links.join("; ")
}

/// Pending proposals with their author, source and reason.
fn format_knowledge_proposals(
    name: &str,
    proposals: &[serde_json::Value],
    snapshot: &serde_json::Value,
) -> String {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    if proposals.is_empty() {
        return format!("No pending knowledge proposals for {name}.\n");
    }
    let pending = proposals
        .iter()
        .filter(|proposal| proposal["status"] == "pending" || proposal["status"].is_null())
        .count();
    let mut out = if pending == proposals.len() {
        format!(
            "Pending knowledge proposals for {name} ({}):\n",
            proposals.len()
        )
    } else {
        format!("Knowledge proposals for {name} ({}):\n", proposals.len())
    };
    for proposal in proposals {
        let mut what = match (proposal["target"].as_str(), proposal["retire"] == true) {
            (Some(target), true) => format!("retire {target}"),
            (Some(target), false) => format!("update {target}"),
            (None, _) => "new entry".to_string(),
        };
        let target_scoped = proposal["target"].as_str().is_some_and(|target| {
            snapshot["knowledge"]
                .as_array()
                .and_then(|entries| entries.iter().find(|entry| entry["id"] == target))
                .is_some_and(|entry| entry["scope"].is_object())
        });
        if let Some(run) = proposal["scope"]["run_id"].as_str() {
            what.push_str(&format!(" for plan {run} only"));
        } else if target_scoped && proposal["retire"] != true {
            what.push_str(", widened to the workspace");
        }
        let source = &proposal["source"];
        let plan = source["run_id"].as_str().map(|run_id| {
            let title = snapshot["runs"]
                .as_array()
                .and_then(|runs| runs.iter().find(|run| run["id"] == run_id))
                .and_then(|run| run["title"].as_str())
                .unwrap_or_default()
                .to_string();
            let mut from = format!("plan \"{title}\" ({run_id})");
            if let Some(stage) = source["stage_id"].as_str() {
                from.push_str(&format!(", stage {stage}"));
            }
            if let Some(attempt) = source["attempt_id"].as_str() {
                from.push_str(&format!(", {attempt}"));
            }
            from
        });
        let risky = match (
            proposal["risky"]["glob"].as_str(),
            proposal["risky"]["min_level"].as_str(),
        ) {
            (Some(glob), Some(level)) => format!(" [{glob}, min level {level}]"),
            _ => String::new(),
        };
        out.push_str(&format!(
            "- [{}] {what} ({}): \"{}\"{risky} by {}{}\n",
            text(&proposal["id"]),
            text(&proposal["section"]),
            text(&proposal["title"]),
            knowledge_author(&proposal["author"]),
            plan.map(|plan| format!(" from {plan}")).unwrap_or_default()
        ));
        if proposal["retire"] != true {
            out.push_str(&format_test_commands(&proposal["test_commands"]));
            out.push_str(&indented(&text(&proposal["body"])));
        }
        out.push_str(&format!("    reason: {}\n", text(&proposal["reason"])));
        if let Some(status) = proposal["status"]
            .as_str()
            .filter(|status| *status != "pending")
        {
            let by = proposal
                .get("resolved_by")
                .filter(|by| by.is_object())
                .map(|by| format!(" by {}", knowledge_author(by)))
                .unwrap_or_default();
            let at = proposal["resolved_at"]
                .as_str()
                .map(|at| format!(" {}", date_of_millis(at)))
                .unwrap_or_default();
            let note = proposal["resolution_note"]
                .as_str()
                .map(|note| format!(": {note}"))
                .unwrap_or_default();
            out.push_str(&format!("    {status}{at}{by}{note}\n"));
        }
        let duplicates: Vec<String> = proposal["possible_duplicates"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str())
            .map(|id| entry_ref(snapshot, id))
            .collect();
        if !duplicates.is_empty() {
            out.push_str(&format!(
                "    possible duplicate of: {}\n",
                duplicates.join(", ")
            ));
        }
    }
    if pending > 0 {
        out.push_str(
            "Accept: sambl workspace knowledge accept <kp-id> [--title ...] [--body ...]; reject: sambl workspace knowledge reject <kp-id> [--note ...]\n",
        );
    }
    out
}

/// `sambl workspace base`: the base branch every plan of a workspace uses
/// unless it overrides it.
fn cmd_workspace_base(common: &Common, rest: &[String]) -> ! {
    let workspace_id = match take_flag(rest, "--workspace", false) {
        Some(id) => id,
        None => {
            let root = take_flag(rest, "--root", false).unwrap_or_else(|| ".".to_string());
            workspace_id_for_root(&absolute_root(&root))
        }
    };
    let params = serde_json::json!({
        "kind": "workspace-set-base-branch",
        "workspace_id": workspace_id,
        "repo": take_flag(rest, "--repo", false).unwrap_or_default(),
        "base_branch": take_flag(rest, "--branch", true),
        "create_local": has_flag(rest, "--create-local"),
    });
    send_frame(common, params);
}

/// `sambl workspace setup`: the command that prepares every new worker
/// checkout of a repo (installs dependencies) before its worker starts.
fn cmd_workspace_setup(common: &Common, rest: &[String]) -> ! {
    let command = take_flag(rest, "--command", true).unwrap_or_default();
    let timeout_secs = take_flag(rest, "--timeout", false).map(|secs| {
        secs.parse::<u32>()
            .unwrap_or_else(|_| fail("--timeout needs a number of seconds"))
    });
    let snapshot = lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    let repo = take_flag(rest, "--repo", false).unwrap_or_default();
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "workspace-set-setup-command",
            "workspace_id": workspace_id,
            "repo": repo,
            "command": command,
            "timeout_secs": timeout_secs,
        }),
    );
    let label = if repo.is_empty() {
        String::new()
    } else {
        format!(" {repo}")
    };
    if common.json {
        println!("{result}");
    } else if command.trim().is_empty() {
        println!("{workspace_id}{label}: setup command removed");
    } else {
        println!(
            "{workspace_id}{label}: new worker checkouts run `{}` before the worker starts",
            command.trim()
        );
    }
    std::process::exit(0);
}

/// The workspace `rename`/`show` act on: `--workspace`, else `--root`, else
/// the `$SAMBL_RUN_ID` plan's workspace, else the current directory's.
fn workspace_target(rest: &[String], snapshot: &serde_json::Value) -> String {
    if let Some(id) = take_flag(rest, "--workspace", false) {
        return id;
    }
    if let Some(root) = take_flag(rest, "--root", false) {
        return workspace_id_for_root(&absolute_root(&root));
    }
    let own_run = std::env::var("SAMBL_RUN_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .and_then(|id| {
            snapshot["runs"]
                .as_array()?
                .iter()
                .find(|run| run["id"] == id.as_str())
                .cloned()
        });
    match own_run {
        Some(run) => run_workspace_id(&run),
        // A role's pane (ADR-008) is in no plan: its workspace is set.
        None => std::env::var("SAMBL_WORKSPACE_ID")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| workspace_id_for_root(&absolute_root("."))),
    }
}

/// The daemon's workspace id of a snapshot run.
fn run_workspace_id(run: &serde_json::Value) -> String {
    let id = sambl_wire::RunId(run["id"].as_str().unwrap_or_default().to_string());
    sambl_wire::workspace_key(run["root"].as_str().unwrap_or_default(), &id)
}

/// A workspace's label: its display name, else the root folder's name (the
/// id for a plan without a root).
fn workspace_label(snapshot: &serde_json::Value, workspace_id: &str, root: &str) -> String {
    workspace_display_name(snapshot, workspace_id).unwrap_or_else(|| {
        let root = root.replace('\\', "/");
        root.trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|base| !base.is_empty())
            .unwrap_or(workspace_id)
            .to_string()
    })
}

/// The display name set with `workspace rename`, if any.
fn workspace_display_name(snapshot: &serde_json::Value, workspace_id: &str) -> Option<String> {
    snapshot["workspace_settings"]
        .as_array()?
        .iter()
        .find(|settings| settings["workspace_id"] == workspace_id)?["display_name"]
        .as_str()
        .map(str::to_string)
}

/// `sambl workspace rename --name <n>`: the display name only; the folder,
/// plan roots and worktrees keep their paths. `--name ""` restores the
/// folder name.
fn cmd_workspace_rename(common: &Common, rest: &[String]) -> ! {
    let name = take_flag(rest, "--name", true).unwrap_or_default();
    let snapshot = lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "workspace-rename",
            "workspace_id": workspace_id,
            "name": name,
        }),
    );
    if common.json {
        println!("{result}");
    } else if name.trim().is_empty() {
        println!("{workspace_id}: display name cleared; the folder name is shown");
    } else {
        println!("{workspace_id}: renamed to \"{}\"", name.trim());
    }
    std::process::exit(0);
}

/// `sambl workspace show`: id, display name, folder, plans and base branches.
fn cmd_workspace_show(common: &Common, rest: &[String]) -> ! {
    let snapshot = lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    let info = workspace_info(&snapshot, &workspace_id)
        .unwrap_or_else(|| fail(&format!("unknown workspace {workspace_id}")));
    if common.json {
        println!("{info}");
    } else {
        print!("{}", format_workspace_info(&info));
    }
    std::process::exit(0);
}

/// `workspace show --json`; `None` when no plan belongs to the workspace.
fn workspace_info(snapshot: &serde_json::Value, workspace_id: &str) -> Option<serde_json::Value> {
    let empty = Vec::new();
    let runs: Vec<&serde_json::Value> = snapshot["runs"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|run| run_workspace_id(run) == workspace_id)
        .collect();
    let root = runs.first()?["root"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let settings = snapshot["workspace_settings"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .find(|settings| settings["workspace_id"] == workspace_id);
    let list = |key: &str| {
        settings
            .map(|settings| settings[key].clone())
            .filter(|value| value.is_array())
            .unwrap_or_else(|| serde_json::json!([]))
    };
    let bases = list("base_branches");
    // Repos the plans have branches in (the root alone for a single-repo
    // workspace) with no setup command configured.
    let configured: Vec<String> = list("setup_commands")
        .as_array()
        .map(|setups| {
            setups
                .iter()
                .filter(|setup| {
                    !setup["command"]
                        .as_str()
                        .unwrap_or_default()
                        .trim()
                        .is_empty()
                })
                .map(|setup| setup["repo"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    let mut repos: Vec<String> = runs
        .iter()
        .flat_map(|run| run["branches"].as_array().cloned().unwrap_or_default())
        .map(|plan| plan["repo"].as_str().unwrap_or_default().to_string())
        .collect();
    // No plan branch yet: the repos are unknown, so only a workspace with
    // no setup command at all is flagged.
    if repos.is_empty() && configured.is_empty() {
        repos.push(String::new());
    }
    repos.sort();
    repos.dedup();
    let repos_without_setup: Vec<String> = repos
        .into_iter()
        .filter(|repo| !configured.contains(repo))
        .collect();
    Some(serde_json::json!({
        "id": workspace_id,
        "name": workspace_label(snapshot, workspace_id, &root),
        "display_name": workspace_display_name(snapshot, workspace_id),
        "root": root,
        "plans": runs.iter().map(|run| serde_json::json!({
            "id": run["id"],
            "title": run["title"],
            "archived": run["archived"].as_bool().unwrap_or(false),
        })).collect::<Vec<_>>(),
        "base_branches": bases,
        "setup_commands": list("setup_commands"),
        "repos_without_setup": repos_without_setup,
        "knowledge": knowledge_counts(snapshot, workspace_id),
    }))
}

/// Active entries and pending proposals of a workspace.
fn knowledge_counts(snapshot: &serde_json::Value, workspace_id: &str) -> serde_json::Value {
    let count = |key: &str, keep: &dyn Fn(&serde_json::Value) -> bool| {
        snapshot[key]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item["workspace_id"] == workspace_id && keep(item))
                    .count()
            })
            .unwrap_or(0)
    };
    serde_json::json!({
        "active": count("knowledge", &|entry| entry["status"] != "retired"),
        "pending": count("knowledge_proposals", &|_| true),
    })
}

fn format_workspace_info(info: &serde_json::Value) -> String {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    let mut out = format!("Workspace \"{}\"", text(&info["name"]));
    if info["display_name"].is_null() {
        out.push_str(" (folder name)");
    }
    out.push_str(&format!(
        "\n  id      {}\n  folder  {}\n",
        text(&info["id"]),
        text(&info["root"])
    ));
    let bases: Vec<String> = info["base_branches"]
        .as_array()
        .map(|bases| {
            bases
                .iter()
                .map(|base| match text(&base["repo"]) {
                    repo if repo.is_empty() => text(&base["base_branch"]),
                    repo => format!("{repo}={}", text(&base["base_branch"])),
                })
                .collect()
        })
        .unwrap_or_default();
    if !bases.is_empty() {
        out.push_str(&format!("  base    {}\n", bases.join(", ")));
    }
    for setup in info["setup_commands"].as_array().into_iter().flatten() {
        let repo = match text(&setup["repo"]) {
            repo if repo.is_empty() => String::new(),
            repo => format!("{repo}: "),
        };
        out.push_str(&format!("  setup   {repo}{}\n", text(&setup["command"])));
    }
    let missing: Vec<String> = info["repos_without_setup"]
        .as_array()
        .map(|repos| repos.iter().map(text).collect())
        .unwrap_or_default();
    if !missing.is_empty() {
        let repos = if missing.iter().all(String::is_empty) {
            String::new()
        } else {
            format!(
                " for {}",
                missing
                    .iter()
                    .map(|repo| if repo.is_empty() { "." } else { repo.as_str() })
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        out.push_str(&format!(
            "  setup   NONE{repos}: new worker checkouts start without installed dependencies (no npm ci or the like). Set one: sambl workspace setup --repo <rel> --command '<cmd>'; `sambl branches --workspace {}` suggests one per lockfile\n",
            text(&info["id"])
        ));
    }
    let (active, pending) = (&info["knowledge"]["active"], &info["knowledge"]["pending"]);
    if active != 0 || pending != 0 {
        out.push_str(&format!(
            "  knowledge  {active} active, {pending} pending (sambl workspace knowledge show)\n"
        ));
    }
    let plans = info["plans"].as_array().cloned().unwrap_or_default();
    out.push_str(&format!("  plans   {}\n", plans.len()));
    for plan in plans {
        out.push_str(&format!(
            "    {}  \"{}\"{}\n",
            text(&plan["id"]),
            text(&plan["title"]),
            if plan["archived"] == true {
                "  archived"
            } else {
                ""
            }
        ));
    }
    out
}

/// `sambl branches`: the branches a plan could be based on, per repo of a
/// folder (default: the current one), workspace or plan. Read-only.
fn cmd_branches(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let workspace_id = take_flag(&rest, "--workspace", false);
    let run_id = take_flag(&rest, "--run", false);
    let root = take_flag(&rest, "--root", false)
        .or_else(|| (workspace_id.is_none() && run_id.is_none()).then(|| ".".to_string()))
        .map(|root| absolute_root(&root));
    let result = rpc_result(
        &common,
        serde_json::json!({
            "kind": "repo-branches",
            "root": root,
            "workspace_id": workspace_id,
            "run_id": run_id,
        }),
    );
    if common.json {
        println!("{result}");
        std::process::exit(0);
    }
    let listing: sambl_wire::BranchListing = serde_json::from_value(result)
        .unwrap_or_else(|e| fail(&format!("bad branch listing: {e}")));
    print!("{}", format_branches(&listing));
    std::process::exit(0);
}

fn format_branches(listing: &sambl_wire::BranchListing) -> String {
    if listing.repos.is_empty() {
        return format!("(no Git repository in {})\n", listing.root);
    }
    let mut out = String::new();
    for repo in &listing.repos {
        let name = if repo.repo.is_empty() {
            "(root)"
        } else {
            repo.repo.as_str()
        };
        let mut head = vec![match (&repo.checked_out, repo.detached) {
            (Some(branch), _) => format!("on {branch}"),
            (None, true) => "detached HEAD".to_string(),
            (None, false) => "no branch".to_string(),
        }];
        if let Some(branch) = &repo.origin_head {
            head.push(format!("origin/HEAD {branch}"));
        }
        if let Some(branch) = &repo.workspace_base {
            head.push(format!("workspace base {branch}"));
        }
        if let Some(branch) = &repo.plan_base {
            head.push(format!("plan base {branch}"));
        }
        out.push_str(&format!("{name}  {}  {}\n", repo.path, head.join(", ")));
        if let Some(error) = &repo.error {
            out.push_str(&format!("  error: {error}\n"));
            continue;
        }
        let width = repo
            .branches
            .iter()
            .map(|branch| branch.name.len())
            .max()
            .unwrap_or(0);
        for branch in &repo.branches {
            let mut flags = Vec::new();
            if branch.recommended {
                flags.push("recommended");
            }
            if branch.checked_out {
                flags.push("checked out");
            }
            if branch.origin_head {
                flags.push("origin/HEAD");
            }
            if branch.remote_only {
                flags.push("remote only: choose with --create-local");
            }
            if branch.sambl_owned {
                flags.push("sambl");
            }
            let mark = if branch.recommended { '*' } else { ' ' };
            let sha = branch.sha.get(..8).unwrap_or(&branch.sha);
            let date = branch
                .committed_at
                .get(..10)
                .unwrap_or(&branch.committed_at);
            out.push_str(&format!(
                "  {mark} {:width$}  {sha}  {date}  {}\n",
                branch.name,
                flags.join(", ")
            ));
            if let Some(warning) = &branch.warning {
                out.push_str(&format!("      ! {warning}\n"));
            }
        }
    }
    out
}

/// The daemon's workspace id for a root folder.
fn workspace_id_for_root(root: &str) -> String {
    let root = root.strip_prefix(r"\\?\").unwrap_or(root);
    sambl_wire::workspace_key(root, &sambl_wire::RunId(String::new()))
}

/// `--flag on|off` (and `inherit` when `inherit` is allowed, as `Null`);
/// `None` when the flag is absent.
fn take_switch(rest: &[String], flag: &str, inherit: bool) -> Option<serde_json::Value> {
    let value = take_flag(rest, flag, false)?;
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" => Some(true.into()),
        "off" | "false" => Some(false.into()),
        "inherit" if inherit => Some(serde_json::Value::Null),
        _ if inherit => fail(&format!("bad {flag} '{value}'; use on, off or inherit")),
        _ => fail(&format!("bad {flag} '{value}'; use on or off")),
    }
}

/// A plan's effective value of a boolean global setting: its override, else
/// the global value, else off.
fn effective_setting(snapshot: &serde_json::Value, run: &serde_json::Value, key: &str) -> bool {
    run["settings"][key]
        .as_bool()
        .or_else(|| snapshot["settings"][key].as_bool())
        .unwrap_or(false)
}

fn on_off(value: bool) -> &'static str {
    if value {
        "on"
    } else {
        "off"
    }
}

fn cmd_plan_list(common: &Common, rest: &[String]) -> ! {
    let root = take_flag(rest, "--root", false).map(|root| absolute_root(&root));
    let snapshot = lean_snapshot(common, false);
    let rows = plan_rows(&snapshot, root.as_deref());
    if common.json {
        println!("{}", serde_json::Value::Array(rows));
    } else if has_flag(rest, "--flat") {
        print!("{}", format_plan_rows(&rows, root.as_deref()));
    } else {
        print!("{}", format_plan_tree(&rows, root.as_deref()));
    }
    std::process::exit(0);
}

/// `--wait-for a,b` with `--wait-until` as `PlanWaitSpec`s; `None` when
/// `--wait-for` is absent. An empty value is an empty list (it clears).
fn plan_waits(rest: &[String]) -> Option<Vec<serde_json::Value>> {
    let until = take_flag(rest, "--wait-until", false);
    if let Some(until) = &until {
        if !["done", "landed"].contains(&until.as_str()) {
            fail(&format!(
                "unknown --wait-until '{until}'; use done or landed"
            ));
        }
    }
    let Some(targets) = take_flag(rest, "--wait-for", false) else {
        if until.is_some() {
            fail("--wait-until needs --wait-for <run>[,<run>]");
        }
        return None;
    };
    let until = until.unwrap_or_else(|| "done".into());
    Some(
        targets
            .split(',')
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .map(|target| serde_json::json!({"run_id": target, "until": until}))
            .collect(),
    )
}

/// `plan edit --spec`: an empty (or blank) spec is refused unless
/// `--allow-empty-spec` is given, so a script that read no spec cannot wipe
/// one. Absent `--spec` keeps the stage's spec.
fn edit_spec(rest: &[String]) -> Option<String> {
    let spec = take_flag(rest, "--spec", false);
    if spec.is_none() && has_flag(rest, "--spec") {
        fail("needs '--spec <value>'");
    }
    if spec.as_deref().is_some_and(|spec| spec.trim().is_empty())
        && !has_flag(rest, "--allow-empty-spec")
    {
        fail("refusing an empty --spec: it would wipe the stage's spec; pass --allow-empty-spec to clear it, or leave out --spec to keep it");
    }
    spec
}

/// `plan move`: exactly one of `--after <stage>`, `--before <stage>` or
/// `--to <index>`.
fn move_params(rest: &[String], run_id: Option<String>) -> serde_json::Value {
    let after = take_flag(rest, "--after", false);
    let before = take_flag(rest, "--before", false);
    let to = take_flag(rest, "--to", false).map(|n| {
        n.parse::<usize>()
            .unwrap_or_else(|_| fail(&format!("bad --to '{n}'; use a pipeline index")))
    });
    if [after.is_some(), before.is_some(), to.is_some()]
        .iter()
        .filter(|given| **given)
        .count()
        != 1
    {
        fail("plan move needs exactly one of --after <stage>, --before <stage> or --to <n>");
    }
    serde_json::json!({
        "kind": "plan-move-stage",
        "run_id": run_id,
        "stage_id": take_flag(rest, "--stage", true),
        "to": to,
        "after": after,
        "before": before,
    })
}

/// `plan edit` without `--stage`: `run-edit` of the plan's title, parent and
/// waits. Absent flags leave the value unchanged.
fn run_edit_params(rest: &[String], run_id: Option<String>) -> serde_json::Value {
    let title = take_flag(rest, "--title", false);
    let parent = take_flag(rest, "--parent", false);
    let waits = plan_waits(rest);
    if title.is_none() && parent.is_none() && waits.is_none() {
        fail("plan edit needs --stage <id> (edit a stage), or --title, --parent or --wait-for (edit the plan)");
    }
    serde_json::json!({
        "kind": "run-edit",
        "run_id": run_id,
        "title": title,
        "parent": parent,
        "waits": waits,
    })
}

/// Mint a run through `run-create` and print its ID. The root defaults to
/// the calling session's plan root (`$SAMBL_RUN_ID`), else the current dir.
/// `--base` sets the workspace's base branches when the plan starts a new
/// workspace, else the plan's own (`run-set-base-branch`); the daemon checks
/// them before creating anything either way.
fn cmd_plan_create(common: &Common, rest: &[String]) -> ! {
    let title = take_flag(rest, "--title", true).unwrap_or_default();
    let preset = take_flag(rest, "--preset", false).map(|text| {
        sambl_wire::PlanPreset::parse(&text).unwrap_or_else(|| {
            fail(&format!(
                "unknown --preset '{text}'; use {}",
                sambl_wire::PlanPreset::ALL
                    .map(sambl_wire::PlanPreset::as_str)
                    .join(", ")
            ))
        })
    });
    let testing = preset
        .map(sambl_wire::PlanPreset::testing)
        .unwrap_or_default();
    let parent = take_flag(rest, "--parent", false).filter(|parent| !parent.trim().is_empty());
    let waits = plan_waits(rest).unwrap_or_default();
    let before = lean_snapshot(common, false);
    let root = match take_flag(rest, "--root", false) {
        Some(root) => absolute_root(&root),
        None => {
            let own_run = std::env::var("SAMBL_RUN_ID").ok();
            let cwd = std::env::current_dir().unwrap_or_else(|e| fail(&e.to_string()));
            // A role's pane runs in its own folder: its workspace's root.
            let role_root = std::env::var("SAMBL_WORKSPACE_ROOT")
                .ok()
                .filter(|root| !root.trim().is_empty() && parent.is_none());
            match role_root {
                Some(root) => root,
                // A subplan lives in its parent's workspace.
                None => default_plan_root(&before, parent.as_deref().or(own_run.as_deref()), &cwd),
            }
        }
    };
    let create_local = has_flag(rest, "--create-local");
    let bases = plan_bases(rest);
    let new_workspace = !workspace_exists(&before, &root);
    let created = rpc_result(
        common,
        serde_json::json!({
            "kind": "run-create",
            "name": title,
            "root": root,
            "base_branches": bases.iter().map(|(repo, branch)| serde_json::json!({
                "repo": repo,
                "base_branch": branch,
                "create_local": create_local,
            })).collect::<Vec<_>>(),
            "parent": parent,
            "waits": waits,
            "testing": testing,
        }),
    );
    let after = lean_snapshot(common, false);
    let run = returned_run(&created, &after)
        .or_else(|| created_run(&before, &after, &root))
        .unwrap_or_else(|| fail("run-create produced no run"));
    if !new_workspace {
        for (repo, branch) in &bases {
            rpc_result(
                common,
                serde_json::json!({
                    "kind": "run-set-base-branch",
                    "run_id": run["id"],
                    "repo": repo,
                    "base_branch": branch,
                    "create_local": create_local,
                }),
            );
        }
    }
    if common.json {
        let scope = match (bases.is_empty(), new_workspace) {
            (true, _) => serde_json::Value::Null,
            (false, true) => "workspace".into(),
            (false, false) => "plan".into(),
        };
        println!(
            "{}",
            serde_json::json!({
                "run_id": run["id"],
                "title": run["title"],
                "root": run["root"],
                "parent": run["parent"],
                "waits": run["waits"],
                "seqs": created["seqs"],
                "base_branches": bases.iter().map(|(repo, branch)| serde_json::json!({
                    "repo": repo,
                    "base_branch": branch,
                })).collect::<Vec<_>>(),
                "base_scope": scope,
                "preset": preset.map(sambl_wire::PlanPreset::as_str),
                "testing": run["settings"]["testing"],
            })
        );
    } else {
        println!("{}", run["id"].as_str().unwrap_or_default());
    }
    std::process::exit(0);
}

/// Every `--base <branch>` (the root's own repo) or `--base <repo>=<branch>`,
/// as (repo, branch).
fn plan_bases(rest: &[String]) -> Vec<(String, String)> {
    let mut bases = Vec::new();
    for (i, arg) in rest.iter().enumerate() {
        if arg != "--base" {
            continue;
        }
        let value = rest
            .get(i + 1)
            .filter(|value| !value.starts_with("--"))
            .unwrap_or_else(|| fail("needs '--base <branch>' or '--base <repo>=<branch>'"));
        let (repo, branch) = value.split_once('=').unwrap_or(("", value));
        if branch.trim().is_empty() {
            fail(&format!(
                "bad --base '{value}'; use <branch> or <repo>=<branch>"
            ));
        }
        bases.push((repo.trim().to_string(), branch.trim().to_string()));
    }
    bases
}

/// Whether a plan of `snapshot` already belongs to `root`'s workspace.
fn workspace_exists(snapshot: &serde_json::Value, root: &str) -> bool {
    let workspace_id = workspace_id_for_root(root);
    snapshot["runs"].as_array().is_some_and(|runs| {
        runs.iter().any(|run| {
            let id = sambl_wire::RunId(run["id"].as_str().unwrap_or_default().to_string());
            sambl_wire::workspace_key(run["root"].as_str().unwrap_or_default(), &id) == workspace_id
        })
    })
}

/// `--root` as the daemon should store it: absolute, without the verbatim
/// `\\?\` prefix `canonicalize` adds on Windows.
fn absolute_root(root: &str) -> String {
    std::path::absolute(root)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| root.to_string())
}

/// The daemon stores whatever root form the creating client sent, so compare
/// modulo separators, trailing slashes and, on Windows, case.
fn same_root(a: &str, b: &str) -> bool {
    fn norm(root: &str) -> String {
        let root = root
            .strip_prefix(r"\\?\")
            .unwrap_or(root)
            .replace('\\', "/");
        let root = root.trim_end_matches('/');
        if cfg!(windows) {
            root.to_lowercase()
        } else {
            root.to_string()
        }
    }
    norm(a) == norm(b)
}

fn default_plan_root(
    snapshot: &serde_json::Value,
    own_run: Option<&str>,
    cwd: &std::path::Path,
) -> String {
    own_run
        .filter(|id| !id.trim().is_empty())
        .and_then(|id| {
            snapshot["runs"]
                .as_array()?
                .iter()
                .find(|run| run["id"] == id)
        })
        .and_then(|run| run["root"].as_str())
        .filter(|root| !root.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| cwd.to_string_lossy().into_owned())
}

/// The run a create command named in its result (`run_id`), from `after`.
fn returned_run(
    created: &serde_json::Value,
    after: &serde_json::Value,
) -> Option<serde_json::Value> {
    let id = created["run_id"].as_str()?;
    after["runs"]
        .as_array()?
        .iter()
        .find(|run| run["id"] == id)
        .cloned()
}

/// The run `run-create` just added: absent from `before`, bound to `root`.
/// Only for daemons that do not return `run_id` yet.
fn created_run(
    before: &serde_json::Value,
    after: &serde_json::Value,
    root: &str,
) -> Option<serde_json::Value> {
    let known: Vec<&serde_json::Value> = before["runs"]
        .as_array()
        .map(|runs| runs.iter().map(|run| &run["id"]).collect())
        .unwrap_or_default();
    after["runs"]
        .as_array()?
        .iter()
        .rev()
        .find(|run| {
            !known.contains(&&run["id"])
                && same_root(run["root"].as_str().unwrap_or_default(), root)
        })
        .cloned()
}

/// A plan's own steps and derived status, mirroring the UI's `planStatus`
/// (plus `waiting`: an unreleased plan-level wait).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PlanSteps {
    done: u64,
    total: u64,
    running: u64,
    failed: u64,
    blocked: u64,
    proposed: u64,
    paused: bool,
    waiting: bool,
}

impl PlanSteps {
    fn of(run: &serde_json::Value, stages: &[&serde_json::Value]) -> Self {
        let mut steps = PlanSteps {
            paused: run["paused"].as_bool().unwrap_or(false),
            waiting: run["waits"]
                .as_array()
                .is_some_and(|waits| waits.iter().any(|wait| wait["released_at"].is_null())),
            ..Default::default()
        };
        for stage in stages {
            if stage["accepted"] == false {
                steps.proposed += 1;
                continue;
            }
            steps.total += 1;
            match stage["status"].as_str().unwrap_or_default() {
                "done" | "skipped" => steps.done += 1,
                "running" => steps.running += 1,
                "failed" => steps.failed += 1,
                "blocked" => steps.blocked += 1,
                _ => {}
            }
        }
        steps
    }

    fn finished(&self) -> bool {
        self.total > 0 && self.done == self.total && self.running == 0
    }

    fn status(&self) -> &'static str {
        if self.failed > 0 {
            "failed"
        } else if self.blocked > 0 {
            "blocked"
        } else if self.proposed > 0 {
            "needs-approval"
        } else if self.paused && !self.finished() {
            "paused"
        } else if self.running > 0 {
            "running"
        } else if self.waiting && !self.finished() {
            "waiting"
        } else if self.finished() {
            "done"
        } else {
            "ready"
        }
    }
}

/// A parent's progress: its own steps plus those of every subplan that is
/// not archived, step-weighted. Status precedence: failed, blocked, needs
/// approval, paused (every unfinished member), running, waiting, done
/// (every member with steps finished), ready.
fn group_aggregate(members: &[PlanSteps], children: usize) -> serde_json::Value {
    let sum = |field: fn(&PlanSteps) -> u64| members.iter().map(field).sum::<u64>();
    let (done, total) = (sum(|m| m.done), sum(|m| m.total));
    let any = |field: fn(&PlanSteps) -> bool| members.iter().any(field);
    let unfinished: Vec<&PlanSteps> = members.iter().filter(|m| !m.finished()).collect();
    let status = if any(|m| m.failed > 0) {
        "failed"
    } else if any(|m| m.blocked > 0) {
        "blocked"
    } else if any(|m| m.proposed > 0) {
        "needs-approval"
    } else if !unfinished.is_empty() && unfinished.iter().all(|m| m.paused) {
        "paused"
    } else if any(|m| m.running > 0) {
        "running"
    } else if unfinished.iter().any(|m| m.waiting) {
        "waiting"
    } else if total > 0 && members.iter().all(|m| m.total == 0 || m.finished()) {
        "done"
    } else {
        "ready"
    };
    let percent = (done * 100 + total / 2).checked_div(total).unwrap_or(0);
    serde_json::json!({
        "status": status,
        "done": done,
        "total": total,
        "percent": percent,
        "children": children,
        "running": members.iter().filter(|m| m.status() == "running").count(),
        "waiting": members.iter().filter(|m| m.status() == "waiting").count(),
        "finished": members.iter().filter(|m| m.finished()).count(),
    })
}

/// One row per run: identity, root, status, its stages' statuses, and its
/// family: `parent`, `children`, `waits`, and for a parent the `aggregate`
/// of its group. `root` keeps only runs bound to that workspace.
fn plan_rows(snapshot: &serde_json::Value, root: Option<&str>) -> Vec<serde_json::Value> {
    let empty = Vec::new();
    let stages = snapshot["stages"].as_array().unwrap_or(&empty);
    let all_runs = snapshot["runs"].as_array().unwrap_or(&empty);
    let stages_of = |run: &serde_json::Value| -> Vec<&serde_json::Value> {
        run["pipeline"]["stages"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .filter_map(|id| stages.iter().find(|stage| stage["id"] == *id))
            .collect()
    };
    all_runs
        .iter()
        .filter(|run| {
            root.is_none_or(|root| same_root(run["root"].as_str().unwrap_or_default(), root))
        })
        .map(|run| {
            let run_stages = stages_of(run);
            let own = PlanSteps::of(run, &run_stages);
            let workspace_id = run_workspace_id(run);
            let children: Vec<&serde_json::Value> = all_runs
                .iter()
                .filter(|child| !child["parent"].is_null() && child["parent"] == run["id"])
                .collect();
            let parent = all_runs
                .iter()
                .find(|parent| !run["parent"].is_null() && parent["id"] == run["parent"]);
            let counted: Vec<&&serde_json::Value> = children
                .iter()
                .filter(|child| child["archived"] != true)
                .collect();
            let aggregate = (!children.is_empty()).then(|| {
                let mut members = vec![own];
                members.extend(
                    counted
                        .iter()
                        .map(|child| PlanSteps::of(child, &stages_of(child))),
                );
                group_aggregate(&members, counted.len())
            });
            let mut statuses = serde_json::Map::new();
            for stage in &run_stages {
                let status = stage["status"].as_str().unwrap_or("unknown").to_string();
                let count = statuses.get(&status).and_then(|n| n.as_u64()).unwrap_or(0);
                statuses.insert(status, (count + 1).into());
            }
            serde_json::json!({
                "id": run["id"],
                "title": run["title"],
                "root": run["root"],
                "workspace_name": workspace_label(snapshot, &workspace_id, run["root"].as_str().unwrap_or_default()),
                "workspace_display_name": workspace_display_name(snapshot, &workspace_id),
                "status": run["status"],
                "plan_status": own.status(),
                "steps": {"done": own.done, "total": own.total},
                "parent": run["parent"],
                "forked_from": run["forked_from"]["run_id"],
                "children": children.iter().map(|child| &child["id"]).collect::<Vec<_>>(),
                "waits": run["waits"].as_array().unwrap_or(&empty).iter().map(|wait| serde_json::json!({
                    "run_id": wait["run_id"],
                    "until": wait["until"].as_str().unwrap_or("done"),
                    "released": !wait["released_at"].is_null(),
                })).collect::<Vec<_>>(),
                "waiting": own.waiting,
                "group_archived": parent.is_some_and(|parent| parent["archived"] == true),
                "aggregate": aggregate,
                "archived": run["archived"].as_bool().unwrap_or(false),
                "paused": run["paused"].as_bool().unwrap_or(false),
                "auto_accept_stages": effective_setting(snapshot, run, "auto_accept_stages"),
                "auto_accept_knowledge": effective_setting(snapshot, run, "auto_accept_knowledge"),
                "stage_count": run_stages.len(),
                "stage_statuses": statuses,
                "proposed": run_stages.iter().filter(|stage| stage["accepted"] == false).count(),
                // Full stage content, so a script can read a stage here and
                // write it back with `plan edit` without losing anything.
                "stages": run_stages.iter().map(|stage| serde_json::json!({
                    "id": stage["id"],
                    "kind": stage["kind"],
                    "title": stage["title"],
                    "spec": stage["spec"].as_str().unwrap_or_default(),
                    "parallel_group": stage["parallel_group"],
                    "repos": stage["repos"].as_array().unwrap_or(&empty),
                    "status": stage["status"],
                    "accepted": stage["accepted"],
                    "auto_accepted": stage["auto_accepted"].as_bool().unwrap_or(false),
                    // Null = the plan's default level.
                    "test_level": stage["test_level"],
                    "test_level_reason": stage["test_level_reason"].as_str().unwrap_or_default(),
                    "test_level_set_by": stage["test_level_set_by"],
                    // Null = local.
                    "runs_on": stage["runs_on"],
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn format_plan_rows(rows: &[serde_json::Value], root: Option<&str>) -> String {
    if rows.is_empty() {
        return match root {
            Some(root) => format!("(no plans under {root})\n"),
            None => "(no plans)\n".into(),
        };
    }
    rows.iter()
        .map(|row| plan_row_line(row, "", true))
        .collect()
}

/// `plan list` as a tree: top-level plans in snapshot order, each followed
/// by its subplans, indented and without the shared root. A parent line
/// ends with its group's progress. Subplans whose parent isn't listed are
/// shown at the top level.
fn format_plan_tree(rows: &[serde_json::Value], root: Option<&str>) -> String {
    if rows.is_empty() {
        return format_plan_rows(rows, root);
    }
    let listed = |id: &serde_json::Value| rows.iter().any(|row| row["id"] == *id);
    let mut out = String::new();
    for row in rows
        .iter()
        .filter(|row| row["parent"].is_null() || !listed(&row["parent"]))
    {
        out.push_str(&plan_row_line(row, "", true));
        for child in rows.iter().filter(|child| child["parent"] == row["id"]) {
            out.push_str(&plan_row_line(child, "  ", false));
        }
    }
    out
}

/// One `plan list` line. The status column is the derived `plan_status`
/// (as in `--json`), so a finished plan reads `done` and a plan with an
/// unreleased wait reads `waiting`.
fn plan_row_line(row: &serde_json::Value, indent: &str, show_root: bool) -> String {
    let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
    let mut stages = format!("{} stages", row["stage_count"]);
    if let Some(statuses) = row["stage_statuses"].as_object().filter(|s| !s.is_empty()) {
        let parts: Vec<String> = statuses
            .iter()
            .map(|(status, n)| format!("{n} {status}"))
            .collect();
        stages.push_str(&format!(" ({})", parts.join(", ")));
    }
    if row["proposed"].as_u64().unwrap_or(0) > 0 {
        stages.push_str(&format!(", {} proposed", row["proposed"]));
    }
    let auto: Vec<&str> = [
        ("auto_accept_stages", "stages"),
        ("auto_accept_knowledge", "knowledge"),
    ]
    .into_iter()
    .filter(|(key, _)| row[*key] == true)
    .map(|(_, what)| what)
    .collect();
    if !auto.is_empty() {
        stages.push_str(&format!("  auto-accepts {}", auto.join(" and ")));
    }
    let archived = if row["archived"] == true {
        "  archived"
    } else if row["group_archived"] == true {
        "  archived with its parent"
    } else {
        ""
    };
    let status = text("plan_status");
    // Only a finished paused plan still needs the flag beside its status.
    let paused = if row["paused"] == true && status != "paused" {
        "  paused"
    } else {
        ""
    };
    let root = if !show_root {
        String::new()
    } else if let Some(name) = row["workspace_display_name"].as_str() {
        format!("  root {} (workspace \"{name}\")", text("root"))
    } else {
        format!("  root {}", text("root"))
    };
    let waits: Vec<String> = row["waits"]
        .as_array()
        .map(|waits| {
            waits
                .iter()
                .map(|wait| {
                    format!(
                        "{} ({}{})",
                        wait["run_id"].as_str().unwrap_or_default(),
                        wait["until"].as_str().unwrap_or("done"),
                        if wait["released"] == true {
                            ", released"
                        } else {
                            ""
                        }
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let waits = if waits.is_empty() {
        String::new()
    } else {
        format!("  waits for {}", waits.join(", "))
    };
    let forked = row["forked_from"]
        .as_str()
        .map(|source| format!("  forked from {source}"))
        .unwrap_or_default();
    let mut group = String::new();
    let aggregate = &row["aggregate"];
    if aggregate.is_object() {
        let count = aggregate["children"].as_u64().unwrap_or(0);
        let mut parts = vec![aggregate["status"].as_str().unwrap_or_default().to_string()];
        for key in ["running", "waiting"] {
            let n = aggregate[key].as_u64().unwrap_or(0);
            if n > 0 {
                parts.push(format!("{n} {key}"));
            }
        }
        group = format!(
            "  {count} subplan{} · {}/{} steps, {}% ({})",
            if count == 1 { "" } else { "s" },
            aggregate["done"],
            aggregate["total"],
            aggregate["percent"],
            parts.join(", ")
        );
    }
    format!(
        "{indent}{}  {status}{paused}{archived}  {:?}{root}{forked}{waits}  {stages}{group}\n",
        text("id"),
        text("title"),
    )
}

/// `sambl remote`: the opt-in remote listener and paired phones
/// (docs/remote-access.md). Pairing codes live in the HTTP daemon's memory,
/// so these verbs always talk to it ($SAMBL_DAEMON_URL, else 127.0.0.1:4499).
fn cmd_remote(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let base = format!("http://{}", daemon_addr());
    // Tailscale setup runs the Tailscale CLI (up to about 50 s) first.
    let call_within = |params: serde_json::Value, secs: u64| -> serde_json::Value {
        let mut response =
            rpc_http_within(&base, &common, params, std::time::Duration::from_secs(secs));
        if let Some(e) = response.get("error").filter(|e| !e.is_null()) {
            fail(&format!(
                "daemon: {}",
                e["message"].as_str().unwrap_or("error")
            ));
        }
        response["result"].take()
    };
    let call = |params: serde_json::Value| call_within(params, 8);
    let status = || call(serde_json::json!({"kind": "remote-status"}));
    match rest.first().map(String::as_str) {
        Some("enable") | Some("disable") => {
            let mut settings = status()["settings"].clone();
            settings["enabled"] = (rest[0] == "enable").into();
            if let Some(listen) = take_flag(&rest, "--listen", false) {
                settings["listen"] = listen.into();
            }
            if let Some(url) = take_flag(&rest, "--url", false) {
                settings["public_url"] = url.into();
            }
            call(serde_json::json!({"kind": "remote-set-settings", "settings": settings}));
            // The listener thread picks the change up within a second.
            std::thread::sleep(std::time::Duration::from_millis(1500));
            print_remote_status(&status(), common.json);
        }
        Some("tailscale") => {
            let report = call_within(serde_json::json!({"kind": "remote-tailscale"}), 30);
            print_tailscale_report(&report, common.json);
        }
        Some("setup-tailscale") => {
            let report = call_within(
                serde_json::json!({
                    "kind": "remote-setup-tailscale",
                    "replace": has_flag(&rest, "--replace"),
                }),
                90,
            );
            print_tailscale_report(&report, common.json);
            if !report["set_up"].as_bool().unwrap_or(false) {
                std::process::exit(1);
            }
        }
        Some("check") => {
            let result = call_within(serde_json::json!({"kind": "remote-check"}), 20);
            if common.json {
                println!("{result}");
            } else {
                println!("{}", result["message"].as_str().unwrap_or(""));
            }
            if !result["ok"].as_bool().unwrap_or(false) {
                std::process::exit(1);
            }
        }
        Some("pair") => {
            // Never print a link the phone can't open.
            if let Some(problem) = status()["pair_problem"].as_str() {
                eprintln!("{problem}");
                eprintln!("Run `sambl remote setup-tailscale` (or Settings > Remote access > Set up with Tailscale), then pair again.");
                std::process::exit(1);
            }
            let pairing = call(serde_json::json!({"kind": "remote-pair-start"}));
            if common.json {
                println!("{pairing}");
            } else {
                let expires = pairing["expires_at"]
                    .as_str()
                    .and_then(|ms| ms.parse::<u64>().ok())
                    .unwrap_or(0);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                println!(
                    "open on the phone: {}",
                    pairing["url"].as_str().unwrap_or("")
                );
                println!(
                    "pairing code:      {}",
                    pairing["code"].as_str().unwrap_or("")
                );
                println!(
                    "valid for {} min, once (Settings > Remote access shows it as a QR code)",
                    expires.saturating_sub(now) / 60_000
                );
            }
        }
        Some("revoke") => {
            let device = take_flag(&rest, "--device", true).unwrap_or_default();
            call(serde_json::json!({"kind": "remote-device-revoke", "device_id": device}));
            print_remote_status(&status(), common.json);
        }
        Some("input") => {
            let device = take_flag(&rest, "--device", true).unwrap_or_default();
            let allow = take_switch(&rest, "--allow", false)
                .unwrap_or_else(|| fail("needs '--allow on|off'"));
            call(serde_json::json!({
                "kind": "remote-device-set",
                "device_id": device,
                "allow_terminal_input": allow,
            }));
            print_remote_status(&status(), common.json);
        }
        Some("status") | None => print_remote_status(&status(), common.json),
        Some(other) => fail(&format!("unknown remote verb '{other}'")),
    }
    std::process::exit(0);
}

fn print_remote_status(status: &serde_json::Value, json: bool) {
    if json {
        println!("{status}");
        return;
    }
    print!("{}", format_remote_status(status));
}

fn print_tailscale_report(report: &serde_json::Value, json: bool) {
    if json {
        println!("{report}");
        return;
    }
    print!("{}", format_tailscale_report(report));
}

/// `sambl remote tailscale` and `setup-tailscale`: Tailscale's state, the
/// reach line, what is missing with its fix, and failed commands' output.
fn format_tailscale_report(report: &serde_json::Value) -> String {
    let ts = &report["tailscale"];
    let text = |v: &serde_json::Value| v.as_str().unwrap_or("").to_owned();
    let yes_no = |v: &serde_json::Value| {
        if v.as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        }
    };
    let mut out = String::new();
    match ts["cli"].as_str() {
        Some(cli) => {
            out.push_str(&format!("tailscale: {cli}\n"));
            out.push_str(&format!(
                "state: {}  logged in: {}  running: {}\n",
                ts["backend_state"].as_str().unwrap_or("unknown"),
                yes_no(&ts["logged_in"]),
                yes_no(&ts["running"]),
            ));
            out.push_str(&format!(
                "name: {}  tailnet: {}\nmagicdns: {}  https certificates: {}\nserve: {}\n",
                ts["dns_name"].as_str().unwrap_or("(none)"),
                ts["tailnet"].as_str().unwrap_or("(none)"),
                yes_no(&ts["magic_dns"]),
                yes_no(&ts["https_certs"]),
                ts["serve"].as_str().unwrap_or("nothing on port 443"),
            ));
        }
        None => out.push_str("tailscale: not found\n"),
    }
    for issue in ts["issues"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "missing: {}\n  fix: {}\n",
            text(&issue["problem"]),
            text(&issue["fix"])
        ));
        if let Some(command) = issue["command"].as_str() {
            out.push_str(&format!("  run: {command}\n"));
        }
        if let Some(link) = issue["link"].as_str() {
            out.push_str(&format!("  open: {link}\n"));
        }
    }
    if let Some(conflict) = report["conflict"].as_str() {
        out.push_str(&format!(
            "left alone: {conflict}\n  run `sambl remote setup-tailscale --replace` to replace it\n"
        ));
    }
    if let Some(error) = report["error"].as_str() {
        let failed = report["ran"].as_array().into_iter().flatten();
        for run in failed.filter(|r| r["code"].as_i64() != Some(0)) {
            out.push_str(&format!(
                "$ {}\n{}",
                text(&run["command"]),
                text(&run["output"])
            ));
        }
        out.push_str(&format!("not set up: {error}\n"));
    } else if report["set_up"].as_bool().unwrap_or(false) {
        out.push_str(&format!(
            "set up: public url {}, remote access on\n",
            report["url"].as_str().unwrap_or("")
        ));
    }
    out.push_str(&format!("{}\n", text(&report["summary"])));
    out
}

fn format_remote_status(status: &serde_json::Value) -> String {
    let settings = &status["settings"];
    let mut out = format!(
        "remote access: {}\nlisten: {}\npublic url: {}\n",
        on_off(settings["enabled"].as_bool().unwrap_or(false)),
        settings["listen"].as_str().unwrap_or(""),
        settings["public_url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .unwrap_or("(none)"),
    );
    if let Some(addr) = status["listening"].as_str() {
        out.push_str(&format!("listening on {addr}\n"));
    }
    if let Some(error) = status["error"].as_str() {
        out.push_str(&format!("problem: {error}\n"));
    }
    if let Some(problem) = status["pair_problem"].as_str() {
        out.push_str(&format!("pairing: {problem}\n"));
    }
    let devices = status["devices"].as_array().cloned().unwrap_or_default();
    if devices.is_empty() {
        out.push_str("no paired devices\n");
    }
    for device in devices {
        let seen = device["last_seen"]
            .as_str()
            .map(date_of_millis)
            .unwrap_or_else(|| "never".into());
        out.push_str(&format!(
            "{}  {}  paired {}  last seen {}  terminal input {}\n",
            device["id"].as_str().unwrap_or(""),
            device["name"].as_str().unwrap_or(""),
            date_of_millis(device["paired_at"].as_str().unwrap_or("0")),
            seen,
            on_off(device["allow_terminal_input"].as_bool().unwrap_or(false)),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::{Event, Pipeline, Run, RunId, RunStatus};

    /// The Stop hook's own field wins; else the transcript's newest main
    /// assistant text (Claude Code 2.1.283 transcript lines).
    #[test]
    fn hook_message_comes_from_the_hook_or_the_transcript() {
        let hook = serde_json::json!({"last_assistant_message": "Should I go on?"});
        assert_eq!(hook_last_message(&hook), "Should I go on?");
        let dir = sambl_natives::scratch::TempGuard::unique("cli-hook");
        let path = dir.join("t.jsonl");
        let lines = [
            serde_json::json!({"type": "user", "message": {"role": "user", "content": "hi"}}),
            serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}, {"type": "text", "text": "Next?"}]}}),
            serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash"}]}}),
            serde_json::json!({"type": "assistant", "isSidechain": true, "message": {"content": [{"type": "text", "text": "subagent"}]}}),
        ];
        let text: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        std::fs::write(&path, text.join("\n") + "\n").unwrap();
        let hook = serde_json::json!({"hook_event_name": "Notification", "transcript_path": path});
        assert_eq!(hook_last_message(&hook), "Done.\nNext?");
        assert_eq!(hook_last_message(&serde_json::Value::Null), "");
    }

    /// The conversation's size is the newest main-chain usage (input, both
    /// cache counts and output); subagent and synthetic (zero) entries and
    /// a cut first line are skipped.
    #[test]
    fn hook_context_size_is_the_newest_main_chain_usage() {
        let dir = sambl_natives::scratch::TempGuard::unique("cli-hook-size");
        let path = dir.join("t.jsonl");
        let usage = |input: u64, created: u64, read: u64, output: u64| {
            serde_json::json!({"input_tokens": input, "cache_creation_input_tokens": created,
                "cache_read_input_tokens": read, "output_tokens": output})
        };
        let lines = [
            "{\"type\": \"assistant\", \"message\": {\"usa".to_string(),
            serde_json::json!({"type": "assistant", "message": {"usage": usage(5, 100, 900, 20)}})
                .to_string(),
            serde_json::json!({"type": "user", "message": {"role": "user", "content": "go"}})
                .to_string(),
            serde_json::json!({"type": "assistant", "message": {"model": "claude-opus-5-5",
                "content": [{"type": "text", "text": "Done."}], "usage": usage(3, 2_000, 61_000, 400)}})
            .to_string(),
            serde_json::json!({"type": "assistant", "isSidechain": true,
                "message": {"usage": usage(1, 0, 150_000, 9)}})
            .to_string(),
            serde_json::json!({"type": "assistant", "message": {"model": "<synthetic>",
                "content": [{"type": "text", "text": "No response requested."}], "usage": usage(0, 0, 0, 0)}})
            .to_string(),
        ];
        std::fs::write(
            &path,
            lines.join(
                "
",
            ) + "
",
        )
        .unwrap();
        assert_eq!(transcript_context_tokens(&path), Some(63_403));
        std::fs::write(
            &path,
            lines[..1].join(
                "
",
            ),
        )
        .unwrap();
        assert_eq!(transcript_context_tokens(&path), None);
        assert_eq!(transcript_context_tokens(&dir.join("missing.jsonl")), None);
    }

    #[test]
    fn host_names_resolve_ipv4_first() {
        let socks = daemon_sockets("localhost:4499").expect("localhost resolves");
        assert!(socks[0].is_ipv4(), "{socks:?}");
        assert!(
            socks.contains(&"127.0.0.1:4499".parse().unwrap()),
            "{socks:?}"
        );
        assert_eq!(
            daemon_sockets("127.0.0.1:4721").unwrap(),
            vec!["127.0.0.1:4721".parse::<std::net::SocketAddr>().unwrap()]
        );
        assert!(daemon_sockets("no-port").is_err());
    }

    #[test]
    fn frames_carry_a_fresh_request_id() {
        let params = serde_json::json!({"kind": "snapshot"});
        let a: serde_json::Value = serde_json::from_str(&build_frame(1, "t", &params)).unwrap();
        let b: serde_json::Value = serde_json::from_str(&build_frame(1, "t", &params)).unwrap();
        assert!(a["request_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("r-")));
        assert_ne!(a["request_id"], b["request_id"]);
    }

    /// One request read off `stream`: its head line and body.
    fn read_request(stream: &mut std::net::TcpStream) -> (String, String) {
        use std::io::{BufRead, Read};
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut len = 0;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.strip_prefix("Content-Length:") {
                len = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body).unwrap();
        (line, String::from_utf8(body).unwrap())
    }

    fn answer(stream: &mut std::net::TcpStream, body: &str) {
        use std::io::Write;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
    }

    #[test]
    fn an_unanswered_command_is_resent_with_its_request_id_to_a_replaying_daemon() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (line, body) = read_request(&mut stream);
                if line.starts_with("GET /hello") {
                    let hello = sambl_wire::Hello::ours("sambld test");
                    answer(&mut stream, &serde_json::to_string(&hello).unwrap());
                    continue;
                }
                // The waiting CLI says why there is no answer (`no_answer_reason`).
                if line.starts_with("GET /health") {
                    answer(
                        &mut stream,
                        r#"{"service":"sambld","busy":true,"stalled":[],"lock":{"held_ms":2000,"holder":"Snapshot"}}"#,
                    );
                    continue;
                }
                let frame: serde_json::Value = serde_json::from_str(&body).unwrap();
                seen.push(frame["request_id"].as_str().unwrap().to_string());
                match seen.len() {
                    // The first try runs too long: no answer.
                    1 => held.push(stream),
                    // A resend while it still runs.
                    2 => answer(
                        &mut stream,
                        r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"still running"}}"#,
                    ),
                    _ => {
                        answer(
                            &mut stream,
                            r#"{"jsonrpc":"2.0","id":1,"result":{"seqs":[7]}}"#,
                        );
                        return seen;
                    }
                }
            }
            seen
        });
        let frame = build_frame(1, "t", &serde_json::json!({"kind": "snapshot"}));
        let response = cmd_exchange_with(
            &addr,
            frame.trim_end(),
            std::time::Duration::from_millis(300),
            std::time::Duration::from_secs(30),
            &sambl_natives::awake::AwakeClock::system(),
        )
        .unwrap();
        assert!(response.body.contains(r#""seqs":[7]"#), "{}", response.body);
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(
            seen.iter().all(|id| *id == seen[0]),
            "one request id: {seen:?}"
        );
    }

    /// A daemon that answers `/hello` and `/health` and keeps the first
    /// `/cmd` unanswered (its answer lost to a PC suspend), answering the
    /// resends; the `/cmd` frames it got.
    fn losing_first_answer() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let cmds = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&cmds);
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (line, _) = read_request(&mut stream);
                if line.starts_with("GET /hello") {
                    let hello = sambl_wire::Hello::ours("sambld test");
                    answer(&mut stream, &serde_json::to_string(&hello).unwrap());
                } else if line.starts_with("GET /health") {
                    answer(&mut stream, r#"{"service":"sambld","stalled":[]}"#);
                } else if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    held.push(stream);
                } else {
                    answer(
                        &mut stream,
                        r#"{"jsonrpc":"2.0","id":1,"result":{"seqs":[9]}}"#,
                    );
                }
            }
        });
        (addr, cmds)
    }

    /// The patience for resends counts awake time: an answer lost while
    /// the PC slept (wall time far past the patience) is asked for again
    /// after the wake; awake time past it still gives up.
    #[test]
    fn a_command_whose_answer_a_sleep_lost_is_asked_again_within_awake_patience() {
        let frame = build_frame(1, "t", &serde_json::json!({"kind": "snapshot"}));
        let (addr, cmds) = losing_first_answer();
        // A 1 ms patience: long gone in wall time, none of it awake.
        let asleep = sambl_natives::awake::AwakeClock::fake(|| 1_000);
        let response = cmd_exchange_with(
            &addr,
            frame.trim_end(),
            std::time::Duration::from_millis(300),
            std::time::Duration::from_millis(1),
            &asleep,
        )
        .unwrap();
        assert!(response.body.contains(r#""seqs":[9]"#), "{}", response.body);
        assert_eq!(cmds.load(std::sync::atomic::Ordering::SeqCst), 2);

        let (addr, cmds) = losing_first_answer();
        let origin = std::time::Instant::now();
        // An awake hour per wall millisecond: the 30 s patience passes
        // while the first try waits.
        let awake = sambl_natives::awake::AwakeClock::fake(move || {
            origin.elapsed().as_millis() as u64 * 3_600_000
        });
        let given_up = cmd_exchange_with(
            &addr,
            frame.trim_end(),
            std::time::Duration::from_millis(300),
            std::time::Duration::from_secs(30),
            &awake,
        );
        let Err(error) = given_up else {
            panic!("asked again past the awake patience");
        };
        assert_eq!(cmds.load(std::sync::atomic::Ordering::SeqCst), 1, "{error}");
    }

    /// An awake hour per wall millisecond: any awake limit passes at once.
    fn racing_awake_clock() -> sambl_natives::awake::AwakeClock {
        let origin = std::time::Instant::now();
        sambl_natives::awake::AwakeClock::fake(move || {
            origin.elapsed().as_millis() as u64 * 3_600_000
        })
    }

    /// The connect retry budget counts awake time: a daemon restarting
    /// while the PC slept is still waited for after the wake; awake time
    /// past the budget still gives up.
    #[test]
    fn a_refused_connect_is_retried_for_awake_time_not_a_sleep() {
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .to_string();
        // The daemon comes back after 2.5 s: past the budget in wall time
        // (a wall-clock budget gives up after the third try), none of it
        // awake.
        let serving = addr.clone();
        let server = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(2_500));
            let listener = std::net::TcpListener::bind(&serving).unwrap();
            let _ = listener.accept();
        });
        let asleep = sambl_natives::awake::AwakeClock::fake(|| 1_000);
        let budget = std::time::Duration::from_secs(2);
        assert!(connect_daemon_within(&addr, budget, &asleep).is_ok());
        server.join().unwrap();

        let refused = connect_daemon_within(
            &addr,
            std::time::Duration::from_secs(90),
            &racing_awake_clock(),
        );
        assert!(refused.is_err(), "retried past the awake budget");
    }

    /// `sambl daemon start` waits for the daemon for awake time: a start
    /// the PC slept through is still waited for after the wake; awake time
    /// past the wait still gives up.
    #[test]
    fn the_daemon_start_wait_counts_awake_time_not_a_sleep() {
        let short = std::time::Duration::from_millis(200);
        let asleep = sambl_natives::awake::AwakeClock::fake(|| 1_000);
        let mut looks = 0;
        let up = wait_for_start(
            "127.0.0.1:1",
            &asleep,
            (short, short),
            || {
                looks += 1;
                answers_from(looks >= 5)
            },
            || false,
            || None,
        );
        assert_eq!(
            up,
            StartWait::Answered,
            "gave up on a start the PC slept through"
        );

        let mut looks = 0;
        let up = wait_for_start(
            "127.0.0.1:1",
            &racing_awake_clock(),
            (SUPERVISED_START_WAIT, SUPERVISED_RESTART_WAIT),
            || {
                looks += 1;
                answers_from(looks >= 5)
            },
            || false,
            || None,
        );
        assert_eq!(
            up,
            StartWait::NoAnswer { busy: false },
            "waited past the awake limit"
        );
        assert!(looks <= 1);
    }

    fn answers_from(answers: bool) -> DaemonState {
        if answers {
            DaemonState::Answers
        } else {
            DaemonState::Down
        }
    }

    /// While a start goes on only an answer counts: a crash the supervisor
    /// logs ends the wait at once, also when the bound port still takes
    /// connections; a daemon alive and silent to the end is reported busy.
    #[test]
    fn the_daemon_start_wait_ends_at_a_crash_and_reports_a_busy_daemon() {
        let short = std::time::Duration::from_millis(300);
        let clock = sambl_natives::awake::AwakeClock::system();
        let mut looks = 0;
        let crashed = wait_for_start(
            "127.0.0.1:1",
            &clock,
            (SUPERVISED_START_WAIT, SUPERVISED_RESTART_WAIT),
            || DaemonState::Busy { pid: None },
            || {
                looks += 1;
                looks >= 2
            },
            || None,
        );
        assert_eq!(crashed, StartWait::Crashed);
        assert_eq!(looks, 2);

        let busy = wait_for_start(
            "127.0.0.1:1",
            &clock,
            (short, short),
            || DaemonState::Busy { pid: Some(1) },
            || false,
            || None,
        );
        assert_eq!(busy, StartWait::NoAnswer { busy: true });
    }

    /// A CLI waiting for an answer says why there is none (2026-11-01:
    /// minutes of a bare "os error 10060" around each daemon restart).
    #[test]
    fn no_answer_is_explained_from_the_daemon_health() {
        let refused = describe_health(Err("connection refused (os error 10061)".into()));
        assert!(refused.contains("restarting"), "{refused}");
        let hung = describe_health(Err("no answer (timed out)".into()));
        assert!(hung.contains("does not answer its health check"), "{hung}");
        let busy = describe_health(Ok(concat!(
            "HTTP/1.1 200 OK\r\n\r\n",
            r#"{"service":"sambld","busy":true,"stalled":[],"threads":[{"name":"wake-pump"}],"#,
            r#""lock":{"name":"daemon-lock","held_ms":95000,"holder":"CheckStatus (http.rs:1)"}}"#
        )
        .to_string()));
        assert_eq!(
            busy,
            "the daemon is busy: CheckStatus (http.rs:1) has held its lock for 95 s and requests wait their turn"
        );
        let stuck = describe_health(Ok(concat!(
            "HTTP/1.1 200 OK\r\n\r\n",
            r#"{"service":"sambld","busy":true,"stalled":["daemon-lock"],"threads":[]}"#
        )
        .to_string()));
        assert!(stuck.contains("stalled: daemon-lock"), "{stuck}");
        let fine = describe_health(Ok("HTTP/1.1 200 OK\r\n\r\n{\"stalled\":[]}".into()));
        assert!(fine.contains("waits its turn"), "{fine}");
    }

    #[test]
    fn tailscale_report_shows_what_is_missing_and_failed_output() {
        let report = serde_json::json!({
            "tailscale": {
                "cli": "C:/Program Files/Tailscale/tailscale.exe",
                "backend_state": "Running", "logged_in": true, "running": true,
                "dns_name": "desk.tail1234.ts.net", "magic_dns": true, "https_certs": true,
                "issues": [{"code": "serve-not-enabled", "problem": "Serve is off.", "fix": "Enable it.", "link": "https://login.tailscale.com/f/serve"}]
            },
            "reachable": false,
            "summary": "Remote access is off.",
            "ran": [
                {"command": "tailscale status --json", "code": 0, "output": "{}"},
                {"command": "tailscale serve --bg --https=443 http://127.0.0.1:4500", "code": 1, "output": "Serve is not enabled\n"}
            ],
            "error": "tailscale serve failed; see its output"
        });
        let text = format_tailscale_report(&report);
        assert!(text.contains("missing: Serve is off.\n  fix: Enable it.\n  open: https://login.tailscale.com/f/serve"), "{text}");
        assert!(
            text.contains(
                "$ tailscale serve --bg --https=443 http://127.0.0.1:4500\nServe is not enabled"
            ),
            "{text}"
        );
        assert!(!text.contains("$ tailscale status"), "{text}");
        let missing =
            format_tailscale_report(&serde_json::json!({"tailscale": {}, "summary": "x"}));
        assert!(missing.starts_with("tailscale: not found\n"), "{missing}");
    }

    #[test]
    fn frame_carries_trace_id() {
        let params = serde_json::json!({"kind": "snapshot"});
        let frame = build_frame(3, "t-abc", &params);
        let v: serde_json::Value = serde_json::from_str(frame.trim_end()).unwrap();
        assert_eq!(v["id"], 3);
        assert_eq!(v["trace_id"], "t-abc");
        assert_eq!(v["params"]["kind"], "snapshot");
    }

    #[test]
    fn common_defaults_trace_to_fresh_id() {
        let args = vec!["--project".to_string(), "p".to_string()];
        let (common, rest) = parse_common(&args);
        assert_eq!(common.project, "p");
        assert!(
            common.trace.starts_with("t-"),
            "trace minted: {}",
            common.trace
        );
        assert!(rest.is_empty());
    }

    #[test]
    fn common_honors_explicit_trace() {
        let args = vec![
            "--trace".to_string(),
            "t-mine".to_string(),
            "list".to_string(),
        ];
        let (common, rest) = parse_common(&args);
        assert_eq!(common.trace, "t-mine");
        assert_eq!(rest, vec!["list".to_string()]);
    }

    #[test]
    fn snapshot_loader_sees_daemon_written_runs() {
        let dir = sambl_natives::scratch::TempGuard::unique("cli-snapshot");
        let path = dir.join("journals").join("t.db");
        {
            let mut j = Journal::open(&path).unwrap();
            j.append(&Event::RunCreated {
                run: Run {
                    id: RunId("r1".into()),
                    title: "t".into(),
                    status: RunStatus::Running,
                    pipeline: Pipeline::default(),
                    root: String::new(),
                    archived: false,
                    settings: sambl_wire::PlanSettings::default(),
                    paused: false,
                    paused_at: None,
                    paused_by: None,
                    base_branches: Vec::new(),
                    branches: Vec::new(),
                    workspace_repos: None,
                    kind: sambl_wire::RunKind::Plan,
                    session: None,
                    parent: None,
                    waits: Vec::new(),
                    notes: String::new(),
                    slider_suggestions: Vec::new(),
                    forked_from: None,
                    ownership: Default::default(),
                },
            })
            .unwrap();
        }
        let snap = load_snapshot(&path).unwrap();
        assert_eq!(snap.runs.len(), 1);
        assert_eq!(snap.cursor, 1);
    }

    #[test]
    fn http_response_completes_at_content_length() {
        assert!(!http_response_complete(
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n"
        ));
        assert!(!http_response_complete(
            b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\n{}"
        ));
        assert!(http_response_complete(
            b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\n{\"\"}"
        ));
        // Without a length the reader falls back to EOF.
        assert!(!http_response_complete(b"HTTP/1.1 200 OK\r\n\r\n{}"));
    }

    fn response(status: u16, protocol: Option<u32>, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            protocol,
            notice: None,
            body: body.into(),
        }
    }

    #[test]
    fn parse_response_reads_status_and_protocol() {
        let r = parse_response(
            "HTTP/1.1 409 Conflict\r\nx-sambl-protocol: 7\r\nContent-Length: 2",
            " {}\n",
        );
        assert_eq!(
            (r.status, r.protocol, r.body.as_str()),
            (409, Some(7), "{}")
        );
        let r = parse_response("HTTP/1.1 200 OK\r\nContent-Length: 2", "{}");
        assert_eq!((r.status, r.protocol, r.notice), (200, None, None));
        let r = parse_response(
            "HTTP/1.1 200 OK\r\nX-Sambl-Notice: [Sambl knowledge] 1 entry changed\r\nContent-Length: 2",
            "{}",
        );
        assert_eq!(
            r.notice.as_deref(),
            Some("[Sambl knowledge] 1 entry changed")
        );
    }

    /// The CLI says why a daemon refused it, and keeps working against a
    /// daemon from before the handshake.
    #[test]
    fn refusal_explains_tokens_versions_and_old_daemons() {
        let ours = sambl_wire::PROTOCOL_VERSION;
        let addr = "127.0.0.1:4499";
        assert!(refusal(&response(200, Some(ours), "{}"), addr).is_none());
        // A daemon from before the handshake serves as before.
        assert!(refusal(&response(200, None, "{}"), addr).is_none());
        // A 400 from a current daemon carries its own clear message.
        assert!(refusal(
            &response(400, Some(ours), r#"{"error":"bad rpc: x"}"#),
            addr
        )
        .is_none());
        let why = refusal(
            &response(401, Some(ours), r#"{"error":"missing API token: ..."}"#),
            addr,
        )
        .unwrap();
        assert!(why.contains("refused this CLI: missing API token"), "{why}");
        let why = refusal(
            &response(
                409,
                Some(ours + 1),
                r#"{"error":"the daemon is too new: ..."}"#,
            ),
            addr,
        )
        .unwrap();
        assert!(why.ends_with("the daemon is too new: ..."), "{why}");
        let why = refusal(&response(200, Some(ours - 1), "{}"), addr).unwrap();
        assert!(why.contains("the daemon is too old"), "{why}");
        let why = refusal(
            &response(400, None, r#"{"error":"bad rpc: unknown variant `x"}"#),
            addr,
        )
        .unwrap();
        assert!(why.contains("predates the protocol handshake"), "{why}");
        assert!(why.contains("unknown variant `x"), "{why}");
        assert!(why.contains("sambl daemon stop"), "{why}");
    }

    fn plans_snapshot() -> serde_json::Value {
        serde_json::json!({
            "runs": [
                {"id": "run-1", "title": "one", "root": "C:\\work\\app", "status": "running",
                 "archived": false, "pipeline": {"stages": ["stage-1", "stage-2", "stage-3"]}},
                {"id": "run-2", "title": "two", "root": "C:/work/app/", "status": "done",
                 "archived": true, "pipeline": {"stages": []}},
                {"id": "run-3", "title": "three", "root": "C:\\work\\lib", "status": "running",
                 "archived": false, "pipeline": {"stages": []}},
            ],
            "stages": [
                {"id": "stage-1", "title": "a", "status": "done", "accepted": true},
                {"id": "stage-2", "title": "b", "status": "queued", "accepted": false},
                {"id": "stage-3", "title": "c", "status": "done", "accepted": true},
            ],
        })
    }

    /// A parent with its own step, a running subplan, a waiting one and an
    /// archived one (not counted), plus an unrelated top-level plan.
    fn family_snapshot() -> serde_json::Value {
        let run = |id: &str, title: &str, stages: &[&str]| {
            serde_json::json!({"id": id, "title": title, "root": "C:/q", "status": "running",
                "archived": false, "pipeline": {"stages": stages}})
        };
        let mut runs = vec![
            run("run-10", "Acme Admin", &["p1"]),
            run("run-11", "A", &["a1", "a2", "a3"]),
            run("run-12", "B", &["b1", "b2"]),
            run("run-13", "Old", &["o1"]),
            run("run-14", "Hotfix", &["h1"]),
        ];
        for child in &mut runs[1..4] {
            child["parent"] = "run-10".into();
        }
        runs[2]["waits"] = serde_json::json!([{"run_id": "run-11", "until": "done"}]);
        runs[3]["archived"] = true.into();
        let stage = |id: &str, status: &str| serde_json::json!({"id": id, "title": id, "status": status, "accepted": true});
        serde_json::json!({
            "runs": runs,
            "stages": [
                stage("p1", "done"), stage("a1", "done"), stage("a2", "done"),
                stage("a3", "running"), stage("b1", "queued"), stage("b2", "queued"),
                stage("o1", "queued"), stage("h1", "done"),
            ],
        })
    }

    #[test]
    fn plan_rows_aggregate_subplans_and_list_as_a_tree() {
        let rows = plan_rows(&family_snapshot(), None);
        let parent = &rows[0];
        assert_eq!(
            parent["children"],
            serde_json::json!(["run-11", "run-12", "run-13"])
        );
        assert_eq!(parent["parent"], serde_json::Value::Null);
        // Step-weighted over the parent and its subplans that aren't archived.
        assert_eq!(
            parent["aggregate"],
            serde_json::json!({"status": "running", "done": 3, "total": 6, "percent": 50,
                "children": 2, "running": 1, "waiting": 1, "finished": 1})
        );
        let waiting = &rows[2];
        assert_eq!(waiting["parent"], "run-10");
        assert_eq!(waiting["plan_status"], "waiting");
        assert_eq!(waiting["waiting"], true);
        assert_eq!(
            waiting["waits"],
            serde_json::json!([{"run_id": "run-11", "until": "done", "released": false}])
        );
        assert_eq!(waiting["aggregate"], serde_json::Value::Null);
        assert_eq!(rows[4]["plan_status"], "done");
        assert_eq!(rows[4]["children"], serde_json::json!([]));

        let text = format_plan_tree(&rows, None);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5, "{text}");
        assert!(lines[0].starts_with("run-10  done  \"Acme Admin\"  root C:/q  1 stages (1 done)  2 subplans · 3/6 steps, 50% (running, 1 running, 1 waiting)"), "{text}");
        assert_eq!(
            lines[1],
            "  run-11  running  \"A\"  3 stages (2 done, 1 running)"
        );
        assert_eq!(
            lines[2],
            "  run-12  waiting  \"B\"  waits for run-11 (done)  2 stages (2 queued)"
        );
        assert_eq!(
            lines[3],
            "  run-13  ready  archived  \"Old\"  1 stages (1 queued)"
        );
        // A finished plan reads `done` in text, as `plan_status` in --json,
        // even though its Run.status is still `running`.
        assert!(
            lines[4].starts_with("run-14  done  \"Hotfix\"  root C:/q"),
            "{text}"
        );
        for (row, line) in rows.iter().zip(&lines) {
            let status = line.trim_start().split("  ").nth(1);
            assert_eq!(status, row["plan_status"].as_str(), "{line}");
        }

        // Archiving the parent hides the group; the subplans keep their flags.
        let mut archived = family_snapshot();
        archived["runs"][0]["archived"] = true.into();
        let rows = plan_rows(&archived, None);
        assert_eq!(rows[1]["archived"], false);
        assert_eq!(rows[1]["group_archived"], true);
        assert!(format_plan_tree(&rows, None)
            .lines()
            .nth(1)
            .unwrap()
            .contains("archived with its parent"));
        // Scoped to a root that holds only a subplan: shown at the top level.
        let flat = format_plan_rows(&plan_rows(&family_snapshot(), None)[1..2], None);
        assert_eq!(
            format_plan_tree(&plan_rows(&family_snapshot(), None)[1..2], None),
            flat
        );
    }

    #[test]
    fn plan_rows_count_stage_statuses_and_filter_by_root() {
        let rows = plan_rows(&plans_snapshot(), None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["stage_count"], 3);
        assert_eq!(
            rows[0]["stage_statuses"],
            serde_json::json!({"done": 2, "queued": 1})
        );
        assert_eq!(rows[0]["proposed"], 1);
        assert_eq!(rows[1]["archived"], true);
        assert_eq!(rows[1]["stage_count"], 0);

        // Separator and trailing-slash differences still match one workspace.
        let scoped = plan_rows(&plans_snapshot(), Some("C:/work/app"));
        let ids: Vec<&str> = scoped.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["run-1", "run-2"]);

        let text = format_plan_rows(&scoped, Some("C:/work/app"));
        assert_eq!(
            text,
            "run-1  needs-approval  \"one\"  root C:\\work\\app  3 stages (2 done, 1 queued), 1 proposed\n\
             run-2  ready  archived  \"two\"  root C:/work/app/  0 stages\n"
        );
        assert_eq!(
            format_plan_rows(&[], Some("C:/none")),
            "(no plans under C:/none)\n"
        );
    }

    #[test]
    fn plan_list_and_settings_show_effective_auto_accept() {
        let mut snap = plans_snapshot();
        // Legacy snapshots carry neither setting: both off.
        let rows = plan_rows(&snap, None);
        assert_eq!(rows[0]["auto_accept_stages"], false);
        assert_eq!(rows[0]["auto_accept_knowledge"], false);
        assert_eq!(rows[0]["stages"][0]["auto_accepted"], false);

        snap["settings"] =
            serde_json::json!({"auto_accept_stages": true, "auto_accept_knowledge": false});
        snap["runs"][1]["settings"] = serde_json::json!({"auto_accept_stages": false});
        snap["runs"][2]["settings"] = serde_json::json!({"auto_accept_knowledge": true});
        snap["stages"][0]["auto_accepted"] = true.into();
        let rows = plan_rows(&snap, None);
        let effective: Vec<(bool, bool)> = rows
            .iter()
            .map(|row| {
                (
                    row["auto_accept_stages"].as_bool().unwrap(),
                    row["auto_accept_knowledge"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(effective, [(true, false), (false, false), (true, true)]);
        assert_eq!(rows[0]["stages"][0]["auto_accepted"], true);
        let text = format_plan_rows(&rows, None);
        assert!(text.contains("1 proposed  auto-accepts stages\n"), "{text}");
        assert!(
            text.contains("0 stages  auto-accepts stages and knowledge\n"),
            "{text}"
        );

        let info = settings::plan_info(&snap, &snap["runs"][1]);
        assert_eq!(info["effective"]["auto_accept_stages"], false);
        assert_eq!(info["sources"]["auto_accept_stages"], "plan");
        assert_eq!(info["effective"]["auto_accept_knowledge"], false);
        assert_eq!(info["sources"]["auto_accept_knowledge"], "global");
        let args = |value: &str| vec!["--auto-accept-stages".to_string(), value.to_string()];
        assert_eq!(
            take_switch(&args("on"), "--auto-accept-stages", true),
            Some(true.into())
        );
        assert_eq!(
            take_switch(&args("off"), "--auto-accept-stages", false),
            Some(false.into())
        );
        assert_eq!(
            take_switch(&args("inherit"), "--auto-accept-stages", true),
            Some(serde_json::Value::Null)
        );
        assert_eq!(take_switch(&[], "--auto-accept-stages", true), None);
    }

    #[test]
    fn plan_create_defaults_to_own_run_root_then_cwd() {
        let snap = plans_snapshot();
        let cwd = std::path::Path::new("C:/elsewhere");
        assert_eq!(
            default_plan_root(&snap, Some("run-3"), cwd),
            "C:\\work\\lib"
        );
        assert_eq!(default_plan_root(&snap, None, cwd), "C:/elsewhere");
        assert_eq!(default_plan_root(&snap, Some(""), cwd), "C:/elsewhere");
        assert_eq!(default_plan_root(&snap, Some("run-9"), cwd), "C:/elsewhere");
    }

    #[test]
    fn created_run_is_the_new_run_for_the_root() {
        let before = plans_snapshot();
        let mut after = plans_snapshot();
        after["runs"].as_array_mut().unwrap().extend([
            serde_json::json!({"id": "run-4", "title": "new", "root": "C:\\work\\app"}),
            serde_json::json!({"id": "run-5", "title": "racing", "root": "C:\\other"}),
        ]);
        let run = created_run(&before, &after, "C:\\work\\app").unwrap();
        assert_eq!(run["id"], "run-4");
        assert!(created_run(&before, &before, "C:\\work\\app").is_none());
    }

    #[test]
    fn workspace_id_matches_the_daemon_key() {
        assert_eq!(
            workspace_id_for_root(r"\\?\C:\Work\Booking\"),
            "root:c:/work/booking"
        );
        assert_eq!(workspace_id_for_root("/srv/app"), "root:/srv/app");
    }

    #[test]
    fn plan_create_bases_parse_per_repo_and_spot_the_workspace() {
        let rest: Vec<String> = [
            "create", "--title", "t", "--base", "develop", "--base", "api=main",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            plan_bases(&rest),
            [
                (String::new(), "develop".to_string()),
                ("api".to_string(), "main".to_string())
            ]
        );
        let snapshot = serde_json::json!({"runs": [{"id": "run-1", "root": r"C:\Work\App"}]});
        assert!(workspace_exists(&snapshot, "c:/work/app/"));
        assert!(!workspace_exists(&snapshot, r"C:\Work\Other"));
    }

    #[test]
    fn branches_print_per_repo_with_flags_and_warnings() {
        let listing = sambl_wire::BranchListing {
            root: "C:/w".into(),
            workspace_id: None,
            repos: vec![sambl_wire::RepoBranchList {
                repo: "api".into(),
                path: "C:/w/api".into(),
                checked_out: Some("master".into()),
                origin_head: Some("master".into()),
                branches: vec![
                    sambl_wire::BranchInfo {
                        name: "develop".into(),
                        sha: "0123456789abcdef".into(),
                        committed_at: "2026-09-01T10:00:00+02:00".into(),
                        recommended: true,
                        ..Default::default()
                    },
                    sambl_wire::BranchInfo {
                        name: "master".into(),
                        sha: "fedcba9876543210".into(),
                        committed_at: "2026-08-30T10:00:00+02:00".into(),
                        checked_out: true,
                        origin_head: true,
                        warning: Some("a push of master runs deploy.yml".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
        };
        assert_eq!(
            format_branches(&listing),
            "api  C:/w/api  on master, origin/HEAD master\n\
             \x20 * develop  01234567  2026-09-01  recommended\n\
             \x20   master   fedcba98  2026-08-30  checked out, origin/HEAD\n\
             \x20     ! a push of master runs deploy.yml\n"
        );
    }

    #[test]
    fn preview_shows_push_triggers_and_the_confirming_land_command() {
        use sambl_wire::*;
        let preview = LandingPreview {
            run_id: RunId("run-7".into()),
            repos: vec![RepoLandingPreview {
                repo: String::new(),
                base_branch: "master".into(),
                plan_branch: "sambl/plan/run-7".into(),
                base_sha: "b".repeat(40),
                plan_sha: "p".repeat(40),
                commits: vec![PreviewCommit {
                    sha: "c".repeat(40),
                    subject: "add booking table".into(),
                }],
                files: vec!["prisma/migrations/1_init/migration.sql".into()],
                base_checked_out_at: Some("C:/work/acme-web".into()),
                base_checkout_clean: Some(true),
                blocking: Vec::new(),
                push_triggers: vec![PushTrigger {
                    file: ".github/workflows/deploy.yml".into(),
                    name: "Deploy".into(),
                    class: TriggerClass::Deploy,
                    evidence: ".github/workflows/deploy.yml:12: environment: production".into(),
                }],
                other_ci: Vec::new(),
                pending_migrations: vec![PendingMigration {
                    tool: "prisma".into(),
                    path: "prisma/migrations/1_init/migration.sql".into(),
                    applied_by: None,
                }],
                warnings: vec!["1 new migration (1_init); apply it yourself".into()],
                verification: Some(LandingVerification {
                    check_id: "check-4".into(),
                    verified_sha: "v".repeat(40),
                    commits_since: 2,
                }),
            }],
            confirmation: "Pushing `master` will run deploy.yml (deploy).".into(),
            partially_landed: false,
            failed: Vec::new(),
        };
        let text = format_preview(&preview);
        for expected in [
            "master bbbbbbbbbb <- sambl/plan/run-7 pppppppppp",
            "gains 1 commit(s), 1 file(s)",
            "checked out in C:/work/acme-web (clean)",
            "push runs .github/workflows/deploy.yml [deploy]: .github/workflows/deploy.yml:12: environment: production",
            "prisma migration prisma/migrations/1_init/migration.sql: not applied by any push",
            "warning: 1 new migration",
            "warning: the final verification is stale: verified at vvvvvvvvvv, 2 commits since (check-4)",
            &format!(
                "land with: sambl plan land --run run-7 --base-sha {} --plan-sha {}",
                "b".repeat(40),
                "p".repeat(40)
            ),
            "Pushing `master` will run deploy.yml (deploy).",
        ] {
            assert!(text.contains(expected), "{expected:?} in\n{text}");
        }
    }

    #[test]
    fn land_takes_one_expectation_per_repo() {
        let args: Vec<String> = [
            "land",
            "--expect",
            "api=b1..p1",
            "--expect",
            "tools/cli=b2..p2",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            land_expectations(&args),
            [
                serde_json::json!({"repo": "api", "base_sha": "b1", "plan_sha": "p1"}),
                serde_json::json!({"repo": "tools/cli", "base_sha": "b2", "plan_sha": "p2"}),
            ]
        );
        let single: Vec<String> = ["land", "--base-sha", "b", "--plan-sha", "p"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            land_expectations(&single),
            [serde_json::json!({"repo": "", "base_sha": "b", "plan_sha": "p"})]
        );
        let repos: Vec<String> = ["add", "--repos", "api, web,"].map(String::from).to_vec();
        assert_eq!(take_repos(&repos), Some(vec!["api".into(), "web".into()]));
        assert_eq!(take_repos(&["add".to_string()]), None);
    }

    #[test]
    fn multi_repo_preview_lists_each_repo_and_lands_them_together() {
        use sambl_wire::*;
        let repo = |name: &str, blocking: Vec<String>| RepoLandingPreview {
            repo: name.into(),
            base_branch: "main".into(),
            plan_branch: "sambl/plan/run-7".into(),
            base_sha: format!("{name}-base"),
            plan_sha: format!("{name}-plan"),
            commits: Vec::new(),
            files: Vec::new(),
            base_checked_out_at: None,
            base_checkout_clean: None,
            blocking,
            push_triggers: Vec::new(),
            other_ci: Vec::new(),
            pending_migrations: Vec::new(),
            warnings: Vec::new(),
            verification: None,
        };
        let preview = LandingPreview {
            run_id: RunId("run-7".into()),
            repos: vec![
                repo(
                    "api",
                    vec![
                        "sambl/plan/run-7 has no commits that are not on main; nothing to land"
                            .into(),
                    ],
                ),
                repo("web", Vec::new()),
                repo("tools/cli", Vec::new()),
            ],
            partially_landed: true,
            confirmation: "Landing is local.".into(),
            failed: Vec::new(),
        };
        let text = format_preview(&preview);
        for expected in [
            "api: main api-base <- sambl/plan/run-7 api-plan",
            "web: main web-base <- sambl/plan/run-7 web-plan",
            "land with: sambl plan land --run run-7 --expect web=web-base..web-plan --expect tools/cli=tools/cli-base..tools/cli-plan",
            "partially landed",
        ] {
            assert!(text.contains(expected), "{expected:?} in\n{text}");
        }
        assert!(!text.contains("--base-sha"), "{text}");

        // A repo that could not be previewed is named, and nothing offers
        // a landing that would be refused.
        let mut preview = preview;
        preview.failed.push(RepoPreviewFailure {
            repo: "acme-web".into(),
            error: "repo acme-web: the landing preview did not finish within 120 s".into(),
        });
        let text = format_preview(&preview);
        assert!(
            text.contains(
                "acme-web: not previewed: repo acme-web: the landing preview did not finish within 120 s"
            ),
            "{text}"
        );
        assert!(!text.contains("land with"), "{text}");
    }

    /// A daemon snapshot with plan run-7: a done stage, a running one in
    /// group "ui", a queued peer waiting for its base branch, and a proposed
    /// stage; plus another plan's stage and attention item.
    fn status_snapshot() -> serde_json::Value {
        let stage = |id: &str, title: &str, status: &str, accepted: bool, group: Option<&str>| {
            serde_json::json!({
                "id": id, "title": title, "status": status, "accepted": accepted,
                "parallel_group": group, "progress": if status == "running" { 0.4 } else { 0.0 },
                "done_items": 2, "total_items": if status == "running" { 5 } else { 0 },
            })
        };
        serde_json::json!({
            "runs": [
                {
                    "id": "run-7", "title": "Status plan", "paused": true, "archived": false,
                    "pipeline": {"stages": ["stage-1", "stage-2", "stage-3", "stage-4"]},
                    "branches": [{"repo": "api", "base_branch": "main", "plan_branch": "sambl/plan/j/run-7"}],
                    "base_branches": [{"repo": "api", "base_branch": "main"}, {"repo": "web", "base_branch": "dev"}],
                },
                {"id": "run-8", "title": "Other", "pipeline": {"stages": ["stage-9"]}},
            ],
            "stages": [
                stage("stage-1", "Design", "done", true, None),
                stage("stage-2", "Build UI", "running", true, Some("ui")),
                stage("stage-3", "Build API", "queued", true, Some("ui")),
                stage("stage-4", "Verify", "queued", false, None),
                stage("stage-9", "Elsewhere", "queued", true, None),
            ],
            "attempts": [
                {"id": "attempt-1", "run_id": "run-7", "stage_id": "stage-1", "status": "succeeded", "agent_id": "agent-1"},
                {"id": "attempt-2", "run_id": "run-7", "stage_id": "stage-2", "status": "running", "agent_id": "agent-2", "heartbeat_at": "100"},
                {"id": "attempt-3", "run_id": "run-7", "stage_id": "stage-3", "status": "created", "agent_id": null},
            ],
            "stage_waits": [
                {"run_id": "run-7", "stage_id": "stage-3", "wait_reason": "no base branch for directus-do: HEAD is detached (choose with sambl plan base --run run-7 --repo directus-do --branch main)"},
                {"run_id": "run-7", "stage_id": "stage-4", "wait_reason": "stage not accepted (accept with sambl plan accept --run run-7 --stage stage-4)"},
                {"run_id": "run-8", "stage_id": "stage-9", "wait_reason": "plan paused"},
            ],
            "attention": [
                {"id": "base-branch:run-7:directus-do", "run_id": "run-7", "kind": "base-branch", "stage_id": "stage-3", "label": "Waiting for a base branch for directus-do"},
                {"id": "other", "run_id": "run-8", "kind": "question", "label": "not this plan"},
            ],
        })
    }

    #[test]
    fn plan_status_lists_stages_in_order_with_attempts_and_waits() {
        let status = plan_status(&status_snapshot(), "run-7", None).unwrap();
        let text = format_plan_status(&status);
        assert_eq!(
            text,
            concat!(
                "Plan \"Status plan\" (run-7) · paused\n",
                "  base: api: main → sambl/plan/j/run-7\n",
                "  base: web: dev\n",
                "  needs you [base-branch]: Waiting for a base branch for directus-do\n",
                "  1. stage-1 \"Design\" · done · accepted\n",
                "  2. stage-2 \"Build UI\" · running · accepted · group ui\n",
                "     attempt attempt-2 (worker agent-2) · progress 40% (2/5)\n",
                "  3. stage-3 \"Build API\" · queued · accepted · group ui\n",
                "     attempt attempt-3 (no worker yet)\n",
                "     waiting: no base branch for directus-do: HEAD is detached (choose with sambl plan base --run run-7 --repo directus-do --branch main)\n",
                "  4. stage-4 \"Verify\" · queued · proposed\n",
                "     waiting: stage not accepted (accept with sambl plan accept --run run-7 --stage stage-4)\n",
            )
        );
        assert_eq!(status["stages"][1]["attempt"]["agent_id"], "agent-2");
        assert_eq!(status["stages"][0]["attempt"], serde_json::Value::Null);
        assert_eq!(status["stages"][0]["wait_reason"], serde_json::Value::Null);
        assert_eq!(status["attention"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn plan_status_of_one_stage_and_unknown_ids() {
        let status = plan_status(&status_snapshot(), "run-7", Some("stage-4")).unwrap();
        let stages = status["stages"].as_array().unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0]["position"], 4);
        assert!(stages[0]["wait_reason"]
            .as_str()
            .unwrap()
            .starts_with("stage not accepted"));
        assert_eq!(
            plan_status(&status_snapshot(), "run-7", Some("stage-9")).unwrap_err(),
            "stage stage-9 is not in plan run-7"
        );
        assert_eq!(
            plan_status(&status_snapshot(), "run-1", None).unwrap_err(),
            "unknown plan run-1"
        );
        let other = format_plan_status(&plan_status(&status_snapshot(), "run-8", None).unwrap());
        assert!(other.contains("  base: not chosen yet\n"), "{other}");
        assert!(other.contains("     waiting: plan paused\n"), "{other}");
    }

    #[test]
    fn plan_add_prints_the_stage_id_and_acceptance() {
        assert_eq!(
            added_stage_line(
                &serde_json::json!({"seqs": [4], "stage_id": "stage-12", "accepted": false})
            ),
            "stage-12 proposed"
        );
        assert_eq!(
            added_stage_line(
                &serde_json::json!({"seqs": [4, 5], "stage_id": "stage-13", "accepted": true})
            ),
            "stage-13 accepted"
        );
    }

    #[test]
    fn knowledge_duplicate_hints_in_propose_accept_and_pending() {
        // propose prints the daemon's hints after the outcome.
        let result = serde_json::json!({
            "proposal_id": "kp-9", "knowledge_id": null,
            "possible_duplicates": [{"id": "kn-3", "similarity_pct": 27}],
            "hints": ["Possible duplicate of kn-3 \"Home\" (27% word overlap). If it covers the same thing, propose `--replace kn-3` ...", "Not auto-accepted: ..."],
        });
        let text = propose_message(&result, false);
        assert!(text.starts_with("proposed kp-9; it becomes active once the orchestrator or the user accepts it\nPossible duplicate of kn-3"), "{text}");
        assert!(text.ends_with("\nNot auto-accepted: ..."), "{text}");
        let plain = serde_json::json!({"proposal_id": "kp-1", "knowledge_id": "kn-1"});
        assert!(!propose_message(&plain, false).contains('\n'));

        let snapshot = serde_json::json!({
            "runs": [],
            "knowledge": [{"id": "kn-3", "title": "Home cards"}],
        });
        let proposal = serde_json::json!({
            "id": "kp-9", "section": "screenshots", "title": "Type cards", "body": "b",
            "reason": "r", "author": {"role": "worker", "agent_id": "agent-1"},
            "possible_duplicates": ["kn-3", "kn-8"],
        });
        assert_eq!(
            accepted_duplicates_note(&proposal, &snapshot).unwrap(),
            "It may duplicate kn-3 \"Home cards\", kn-8: merge them (`sambl workspace knowledge edit <kn-id>`) or retire what it replaces (`sambl workspace knowledge retire <kn-id>`)."
        );
        let mut replacement = proposal.clone();
        replacement["target"] = "kn-5".into();
        assert!(accepted_duplicates_note(&replacement, &snapshot)
            .unwrap()
            .starts_with("It is also similar to kn-3"));
        let mut lone = proposal.clone();
        lone["possible_duplicates"] = serde_json::json!([]);
        assert!(accepted_duplicates_note(&lone, &snapshot).is_none());
        let pending = format_knowledge_proposals("booking", &[proposal], &snapshot);
        assert!(
            pending.contains("    possible duplicate of: kn-3 \"Home cards\", kn-8\n"),
            "{pending}"
        );
    }

    #[test]
    fn create_commands_use_the_returned_run_id() {
        let after = serde_json::json!({"runs": [{"id": "run-1"}, {"id": "run-2", "title": "new"}]});
        let run = returned_run(&serde_json::json!({"run_id": "run-2"}), &after).unwrap();
        assert_eq!(run["title"], "new");
        assert!(returned_run(&serde_json::json!({"seqs": [1]}), &after).is_none());
    }

    #[test]
    fn knowledge_preview_says_why_each_full_entry_was_chosen() {
        let row = |id: &str, tier: sambl_wire::KnowledgeTier, full: bool, reason: &str| {
            sambl_wire::KnowledgePreviewEntry {
                id: sambl_wire::KnowledgeId(id.into()),
                section: sambl_wire::KnowledgeSection::Test,
                title: format!("Title {id}"),
                tier,
                full,
                stale: false,
                reason: reason.into(),
                score: 0.21,
                words: vec!["karma".into(), "headless".into(), "test".into()],
            }
        };
        let preview = sambl_wire::KnowledgeBlockPreview {
            block: "Workspace knowledge for booking".into(),
            full: 2,
            index_only: 1,
            entries: vec![
                row(
                    "kn-1",
                    sambl_wire::KnowledgeTier::Linked,
                    true,
                    "title names repo acme-web",
                ),
                row(
                    "kn-2",
                    sambl_wire::KnowledgeTier::Similar,
                    true,
                    "score 0.21: karma, headless, test",
                ),
                row(
                    "kn-3",
                    sambl_wire::KnowledgeTier::Similar,
                    false,
                    "score 0.11: view",
                ),
            ],
            ..Default::default()
        };
        let text = format_knowledge_preview(&preview);
        for expected in [
            "\nkn-1 full  linked: test (title names repo acme-web)",
            "\nkn-2 full  similar: test (score 0.21: karma, headless, test)",
            "\nkn-3 index similar: test",
        ] {
            assert!(text.contains(expected), "{expected:?} in\n{text}");
        }
        assert!(!text.contains("0.11"), "{text}");
        let json = serde_json::to_value(&preview.entries[1]).unwrap();
        assert_eq!(json["reason"], "score 0.21: karma, headless, test");
        assert_eq!(json["words"][0], "karma");
        assert_eq!(json["score"], 0.21);
    }

    #[test]
    fn knowledge_lint_output() {
        let item = |id: &str, detail: &str| sambl_wire::KnowledgeLintItem {
            id: sambl_wire::KnowledgeId(id.into()),
            section: sambl_wire::KnowledgeSection::Run,
            title: format!("Title {id}"),
            chars: 1200,
            detail: detail.into(),
        };
        let report = sambl_wire::KnowledgeLintReport {
            workspace_id: "root:c:/booking".into(),
            active: 40,
            chars: 41_230,
            soft_entries: 25,
            soft_chars: 18_000,
            worker_cap: 6_000,
            duplicates: vec![sambl_wire::KnowledgeDuplicateGroup {
                entries: vec![item("kn-1", ""), item("kn-2", "")],
                similarity_pct: 27,
            }],
            dated: vec![item("kn-3", "dated 2026-09-30 (10 days ago)")],
            stale: vec![item("kn-4", "flagged: contradicts kn-5")],
            never_full: vec![
                item("kn-6", "only in the index of every worker brief"),
                item("kn-7", "only in the index of every worker brief"),
            ],
            missing_repos: vec![item("kn-8", "title names acme-web: add --repos acme-web")],
            open_plans: 2,
            briefs: 5,
            ..Default::default()
        };
        let text = format_knowledge_lint("booking", &report);
        for expected in [
            "Knowledge lint for booking: 40 active entries, 41,230 chars (soft limits 25 entries, 18,000 chars; a worker brief holds 6,000 chars of entries, the rest only as index lines).\n",
            "Likely duplicates (1 groups; merge each into one entry with `propose --replace`, retire the rest):\n- 27% word overlap: [kn-1] \"Title kn-1\", [kn-2] \"Title kn-2\"\n",
            "\n- [kn-3] run: \"Title kn-3\": dated 2026-09-30 (10 days ago)\n",
            "Flagged stale, still active (verify or retire) (1):\n- [kn-4] run: \"Title kn-4\": flagged: contradicts kn-5\n",
            // The advice once in the heading, not on each line.
            "Never shown in full by a worker brief of an open plan (2 open plans, 5 briefs built; shorten each, pin it, merge it or name its id in the stage or plan notes that need it) (2):\n- [kn-6] run: \"Title kn-6\"\n- [kn-7] run: \"Title kn-7\"\n",
            "Title names a repo but no --repos (linked only for stages that name that repo; add --repos) (1):\n- [kn-8] run: \"Title kn-8\": title names acme-web: add --repos acme-web\n",
        ] {
            assert!(text.contains(expected), "{expected:?} in\n{text}");
        }
        assert!(!text.contains("only in the index of every"), "{text}");
        assert!(
            !text.contains("Long (") && !text.contains("Nothing to fix"),
            "{text}"
        );
        let clean = sambl_wire::KnowledgeLintReport {
            active: 3,
            ..Default::default()
        };
        assert!(format_knowledge_lint("x", &clean).ends_with("Nothing to fix.\n"));
    }

    #[test]
    fn knowledge_show_marks_pending_landing_needs_review_and_links() {
        let snapshot = serde_json::json!({
            "runs": [{"id": "run-4", "title": "Plan branches"}],
        });
        let entry = |id: &str, extra: serde_json::Value| {
            let mut entry = serde_json::json!({
                "id": id, "section": "run", "title": format!("Title {id}"), "body": "body",
                "status": "active", "version": 1, "author": {"role": "user"},
                "verified_at": "1789862400000",
            });
            for (key, value) in extra.as_object().unwrap() {
                entry[key] = value.clone();
            }
            entry
        };
        let entries = vec![
            entry(
                "kn-1",
                serde_json::json!({
                    "origin": {"run_id": "run-4", "commit": "abc"},
                    "paths": ["local-dev/dev.cjs"],
                    "anchors": {"cli": ["sambl plan edit"], "settings": ["memory_limit_mb"], "commands": ["pnpm shots"]},
                }),
            ),
            entry(
                "kn-2",
                serde_json::json!({
                    "origin": {"run_id": "run-4", "commit": "abc", "landed_at": "5"},
                    "needs_review": {"run_id": "run-4", "plan_title": "Plan branches", "review_id": "kr-1", "since": "6"},
                    "verified_evidence": "ran pnpm shots: 12 images",
                }),
            ),
            entry(
                "kn-3",
                serde_json::json!({
                    "status": "retired",
                    "retired_reason": "plan \"X\" (run-9) was discarded before landing",
                }),
            ),
        ];
        let text = format_knowledge("battle", "", &entries, &snapshot);
        assert!(text.contains("- [kn-1] PENDING LANDING (proposed on the branch of plan \"Plan branches\" (run-4); only that plan and its subplans get it until it lands) Title kn-1"), "{text}");
        assert!(text.contains("    links: path local-dev/dev.cjs; cli `sambl plan edit`; setting `memory_limit_mb`; command `pnpm shots`"), "{text}");
        assert!(
            text.contains("- [kn-2] NEEDS REVIEW (since plan \"Plan branches\" landed) Title kn-2"),
            "{text}"
        );
        assert!(!text.contains("[kn-2] PENDING"), "landed: workspace-wide");
        // A pending entry's paths are on its plan branch: never STALE for
        // missing under root; once landed they are checked.
        let root = std::env::temp_dir().join("sambl-cli-kn-no-such-root");
        let mut landed = entries[0].clone();
        landed["id"] = "kn-4".into();
        landed["title"] = "Title kn-4".into();
        landed["origin"]["landed_at"] = "5".into();
        let rooted = format_knowledge(
            "battle",
            &root.to_string_lossy(),
            &[entries[0].clone(), landed],
            &snapshot,
        );
        let line = |id: &str| {
            rooted
                .lines()
                .find(|line| line.starts_with(&format!("- [{id}]")))
                .unwrap_or_default()
                .to_string()
        };
        assert!(!line("kn-1").contains("STALE"), "{rooted}");
        assert!(
            line("kn-4").contains("STALE (path local-dev/dev.cjs missing)"),
            "{rooted}"
        );
        assert!(
            text.contains("    last verified by: ran pnpm shots: 12 images"),
            "{text}"
        );
        assert!(
            text.contains(
                "- [kn-3] RETIRED (plan \"X\" (run-9) was discarded before landing) Title kn-3"
            ),
            "{text}"
        );
        let review = serde_json::json!({"items": [
            {"outcome": "unchanged"}, {"outcome": "unchanged"}, {"outcome": "re-verified"}, {"outcome": "unreviewed"},
        ]});
        assert_eq!(
            review_counts(&review),
            "2 unchanged, 1 re-verified, 1 unreviewed"
        );
    }
}
