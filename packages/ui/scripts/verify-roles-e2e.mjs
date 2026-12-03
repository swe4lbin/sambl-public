// End-to-end check of standing roles and the release train (docs/adr/008-standing-roles.md) against
// an isolated daemon (never :4499) with rustc-built fake agents. Run after
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-roles-e2e.mjs
// It copies the binaries into %TEMP%/sambl-roles-e2e and runs a daemon on SAMBL_E2E_PORT (default
// 4781) for a scratch repo whose `origin` is a local bare repo. The fake `claude`/`omp` logs its
// role, attempt and arguments (a role's wake brief is its last argument) and echoes typed lines.
// CLAUDE_CONFIG_DIR points into the scratch folder. About 2 minutes. Checks:
//   - the Coordinator (created with the workspace's first plan) is kept awake: started fresh once
//     the daemon serves (RoleWoke reason started, its brief says it stays awake); a plan runs a
//     worker and lands, and the plan_landed message is typed into the live pane, no new wake;
//     killed, the Coordinator is restarted after its 10 s backoff (restarted-after-exit);
//   - an agent's message for the sleeping orchestrator of an archived plan is routed to the
//     Coordinator ("routed to Coordinator"), the original archived as routed, and reaches it;
//   - `sambl release status` shows the landed plan as not pushed; `sambl release propose` raises
//     "Release <repo>: push main <old>..<new>" for the user with Push / Not yet;
//   - Push after main moved is refused, the brief withdrawn, the Coordinator told
//     (release_push_failed) and origin untouched;
//   - a new proposal: an agent's Push is refused; the user's Push pushes main to the bare origin,
//     journals ReleasePushed (role show --log, snapshot releases) and tells the Coordinator
//     (release_pushed); nothing is left to release;
//   - production (release by SHA, develop to master): the Coordinator may not change the
//     production config, the user sets master as the release branch and adds fake read,
//     pre-push, deploy and post-push commands; the Coordinator runs the named read check, a
//     worker may not; a worker may not propose; the Coordinator proposes develop's SHA ("Release:
//     push master <old>..<new>"), its own Push answer is refused, the user's Push pushes the SHA
//     to origin/master only (main untouched), runs pre-push, deploy and post-push in that order
//     for that brief (prod log) and journals the push with target_branch master.
// Output: docs/verification/roles-e2e/e2e-results.json and coordinator-wake-brief.md
// (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/roles-e2e');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4781);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-roles-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DATA = path.join(SCRATCH, 'data');
const REPO = path.join(SCRATCH, 'repo');
const ORIGIN = path.join(SCRATCH, 'origin.git');
const WT_ROOT = path.join(SCRATCH, 'wt');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
const GIT_ID = ['-c', 'user.name=roles-e2e', '-c', 'user.email=roles-e2e@example.invalid'];
const COORDINATOR = 'role:coordinator';
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const stopDaemon = () => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`)) killTree(p.ProcessId); };
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE' && key !== 'CLAUDE_CONFIG_DIR'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const short = (sha) => String(sha ?? '').slice(0, 7);
const lastLine = (text) => String(text).trim().split('\n').pop();
async function waitFor(label, fn, timeout = 20_000, every = 500) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
/** The sambl CLI as the user (no agent identity), or as `agent` (SAMBL_AGENT_ID). */
function sb(args, agent) {
  const env = { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA };
  if (agent) env.SAMBL_AGENT_ID = agent;
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { cwd: REPO, env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const sbJson = (args, agent) => {
  const res = sb([...args, '--json'], agent);
  if (!res.ok) throw new Error(`sambl ${args.join(' ')}: ${res.out}`);
  return JSON.parse(res.out.slice(res.out.search(/[[{]/)));
};
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
async function screenOf(agentId) {
  const res = await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 65_536 });
  return res.ok ? clean(String(res.result?.tail ?? '')) : '';
}
const agentLog = () => (existsSync(AGENT_LOG) ? readFileSync(AGENT_LOG, 'utf8').split('\n').filter(Boolean) : []);
const coordinatorOf = (s) => s.roles.find((role) => role.id === COORDINATOR);
const coordinatorPane = (s) => { const role = coordinatorOf(s); return role?.run_id ? `pane-${role.run_id}` : null; };
const coordinatorAgent = (s) => { const pane = coordinatorPane(s); return pane ? s.agents.find((agent) => agent.pane_id === pane) : undefined; };
const toCoordinator = (s, type) => s.messages.filter((m) => m.to === COORDINATOR && (!type || m.message_type === type));
const releaseBrief = (s, id) => s.briefs.find((brief) => brief.id === id);
const originMain = () => git(ORIGIN, 'rev-parse', 'refs/heads/main');

/** Stand-in for `omp`/`claude`: logs who it is and its arguments, then echoes typed lines. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let all = args.join(" ").replace('\\r', "").replace('\\n', "\\\\n");
            let _ = writeln!(f, "role={} attempt={} {}", std::env::var("SAMBL_ROLE_ID").unwrap_or_default(), std::env::var("SAMBL_ATTEMPT_ID").unwrap_or_default(), all);
        }
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready; it echoes each line it got\\r\\n{SAMBL_BOX}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", line);
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
async function createPlan(title) {
  const created = await rpc({ kind: 'run-create', name: title, root: REPO });
  if (!created.ok) throw new Error(`run-create ${title}: ${created.out}`);
  const run = (await snap()).runs.find((r) => r.title === title);
  const set = await rpc({ kind: 'run-set-settings', run_id: run.id, settings: SETTINGS });
  if (!set.ok) throw new Error(`settings ${title}: ${set.out}`);
  return run.id;
}

log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT, CLAUDE_CFG, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'omp.exe'), path.join(FAKEBIN, 'claude.exe'));

// The repo, with a local bare origin at its first commit.
git(SCRATCH, 'init', '-q', '--bare', '-b', 'main', ORIGIN);
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, 'config', 'core.autocrlf', 'false');
writeFileSync(path.join(REPO, 'README.md'), 'roles e2e\n');
git(REPO, 'add', '-A');
git(REPO, ...GIT_ID, 'commit', '-qm', 'init');
git(REPO, 'remote', 'add', 'origin', ORIGIN);
git(REPO, 'push', '-q', 'origin', 'main');
git(REPO, 'fetch', '-q', 'origin');
const INITIAL = git(REPO, 'rev-parse', 'main');

{
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = CLAUDE_CFG;
  env.FAKE_AGENT_LOG = AGENT_LOG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

let wakeBrief = '';
try {
  // ------------------------------------------------------------ 1. a plan lands; the Coordinator wakes
  log('scenario 1: land a plan, the Coordinator wakes');
  const RUN_A = await createPlan('Roles plan A');
  const coordinator = await waitFor('Coordinator', async () => coordinatorOf(await snap()), 10_000);
  record('coordinator-created', coordinator.builtin && !!coordinator.run_id && (coordinator.subscriptions ?? []).includes('plan-landed'),
    `${coordinator.id} "${coordinator.name}" with run ${coordinator.run_id}, subscriptions ${JSON.stringify(coordinator.subscriptions)}`);
  // Kept awake: started fresh once the daemon serves and the workspace has its Coordinator, at the pump's next
  // look after the plan was created (a few seconds; 60 s is headroom).
  const woke = await waitFor('Coordinator started', async () => {
    const s = await snap();
    const agent = coordinatorAgent(s);
    const role = coordinatorOf(s);
    return agent && role?.last_wake?.reason === 'started' ? { agent, role } : null;
  }, 60_000);
  const wakeLine = agentLog().find((line) => line.startsWith(`role=${COORDINATOR} `)) ?? '';
  wakeBrief = wakeLine.replaceAll('\\n', '\n');
  record('coordinator-kept-awake', woke.role.keep_awake !== false && woke.role.last_wake.pane_id === coordinatorPane(await snap())
    && wakeLine.includes('Your pane stays awake') && wakeLine.includes('fresh conversation'),
  `started as ${woke.agent.id} in ${woke.role.last_wake.pane_id} (${woke.role.last_wake.reason}), keep_awake ${woke.role.keep_awake}; wake brief says it stays awake (coordinator-wake-brief.md)`);
  const added = await rpc({ kind: 'plan-add-stage', run_id: RUN_A, stage_kind: 'implementor', title: 'A1: feature', spec: 'Write a.txt', after: null, as_proposed: false, parallel_group: null, repos: [] });
  if (!added.ok) throw new Error(`plan add: ${added.out}`);
  const attempt = await waitFor('A1 running', async () => (await snap()).attempts.find((a) => a.run_id === RUN_A && a.status === 'running' && a.agent_id && a.worktree), 60_000);
  const WORKER = attempt.agent_id;
  writeFileSync(path.join(attempt.worktree.path, 'a.txt'), 'plan A\n');
  git(attempt.worktree.path, 'add', '-A');
  git(attempt.worktree.path, ...GIT_ID, 'commit', '-qm', 'A1: feature');
  const done = await rpc({ kind: 'worker-done', run_id: RUN_A, attempt_id: attempt.id, agent_id: WORKER, outcome: 'succeeded', summary: 'a.txt written' });
  if (!done.ok) throw new Error(`worker-done: ${done.out}`);
  await waitFor('A1 done', async () => (await snap()).stages.find((s) => s.title === 'A1: feature')?.status === 'done', 30_000);
  const pv = sbJson(['plan', 'preview', '--run', RUN_A]).repos[0];
  const land = sb(['plan', 'land', '--run', RUN_A, '--base-sha', pv.base_sha, '--plan-sha', pv.plan_sha]);
  const LANDED = git(REPO, 'rev-parse', 'main');
  record('plan-landed', land.ok && LANDED !== INITIAL && existsSync(path.join(REPO, 'a.txt')),
    `plan land ${RUN_A} -> ${land.ok ? 'ok' : land.out}; main ${short(INITIAL)} -> ${short(LANDED)}`);
  const landedMsg = await waitFor('plan_landed message', async () => toCoordinator(await snap(), 'plan_landed').find((m) => m.run_id === RUN_A), 15_000);
  // Kept awake (ADR-008 amendment of 2026-11-15): typed into the live pane at once, no new wake.
  const delivered = await waitFor('plan_landed typed in', async () => (await snap()).messages.find((m) => m.id === landedMsg.id && m.delivered_at), 30_000).catch(() => null);
  const afterLanding = await snap();
  const agentAfter = coordinatorAgent(afterLanding);
  const screen = agentAfter ? await screenOf(agentAfter.id) : '';
  record('landing-typed-into-live-pane', !!delivered && agentAfter?.id === woke.agent.id && !coordinatorOf(afterLanding)?.last_wake?.messages?.includes(landedMsg.id) && screen.includes(landedMsg.id),
    `${landedMsg.id} "${landedMsg.subject}" delivered_at ${delivered?.delivered_at} into ${agentAfter?.id} (started as ${woke.agent.id}); on its screen: ${screen.includes(landedMsg.id)}; last wake still ${coordinatorOf(afterLanding)?.last_wake?.reason}`);

  // Its agent exits: restarted fresh after the 10 s backoff (1 min when it lived under a minute: a failed start).
  const killed = await rpc({ kind: 'agent-kill', agent_id: woke.agent.id });
  const restarted = await waitFor('Coordinator restarted', async () => {
    const s = await snap();
    const agent = coordinatorAgent(s);
    const role = coordinatorOf(s);
    return agent && agent.id !== woke.agent.id && role?.last_wake?.reason === 'restarted-after-exit' ? { agent, role } : null;
  }, 150_000, 1_000).catch(() => null);
  record('coordinator-restarted-after-exit', killed.ok && !!restarted,
    `agent-kill ${woke.agent.id} -> ${killed.ok ? 'ok' : killed.out}; restarted as ${restarted?.agent.id} (${restarted?.role.last_wake.reason}, wake ${restarted?.role.last_wake.day_wakes} of today)`);

  // ------------------------------------------------------------ 2. a message for an archived plan's orchestrator
  log('scenario 2: routing from an archived plan');
  const RUN_B = await createPlan('Roles plan B');
  const paneB = `pane-orch-${RUN_B}`;
  const spawned = await rpc({ kind: 'agent-spawn', run_id: RUN_B, pane_id: paneB, profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' } });
  if (!spawned.ok) throw new Error(`agent-spawn: ${spawned.out}`);
  await waitFor('orchestrator B live', async () => (await snap()).agents.find((agent) => agent.pane_id === paneB), 20_000);
  const archived = sb(['plan', 'archive', '--run', RUN_B]);
  const asleep = await waitFor('orchestrator B asleep', async () => (await snap()).panes.find((pane) => pane.id === paneB && pane.sleeping), 15_000);
  const sent = sb(['message', 'send', '--run', RUN_B, '--from', WORKER, '--to', 'orchestrator', '--subject', 'bug in plan B', '--body', 'Found a 400 in the endpoint plan B built.']);
  // The CLI names the original and, for an archived plan's pane, the copy: "routed to Coordinator: <original> (routed to
  // role:coordinator as <copy>: ...)".
  const routedId = /as (message-[\w-]+)/.exec(sent.out)?.[1] ?? /routed to Coordinator: (message-[\w-]+)/.exec(sent.out)?.[1];
  const afterSend = await snap();
  const copy = afterSend.messages.find((m) => m.id === routedId);
  const original = afterSend.messages.find((m) => m.run_id === RUN_B && m.from === WORKER && m.to === 'orchestrator');
  record('routed-to-coordinator', archived.ok && asleep.sleeping.reason === 'archived' && sent.ok && copy?.to === COORDINATOR && copy?.route?.routed_from === 'orchestrator' && /archived/.test(copy?.route?.reason ?? '')
    && copy?.route?.original === original?.id && String(original?.undeliverable ?? '').startsWith('routed to role:coordinator'),
  `plan archive -> ${archived.ok ? 'ok' : archived.out}; orchestrator asleep (${asleep.sleeping.reason}); message send -> "${lastLine(sent.out)}"; copy ${routedId} to ${copy?.to} from ${copy?.route?.routed_from} (${copy?.route?.reason}); original ${original?.id}: ${original?.undeliverable}`);
  // Typed into the awake Coordinator, or in its next wake once its batch window passed.
  const reached = await waitFor('routed message reached the Coordinator', async () => (await snap()).messages.find((m) => m.id === routedId && m.delivered_at), 7 * 60_000, 1_000).catch(() => null);
  const roleAfter = coordinatorOf(await snap());
  const how = roleAfter?.last_wake?.messages?.includes(routedId) ? `in wake brief of ${roleAfter.last_wake.agent_id}` : 'typed into the awake pane';
  record('routed-message-reached', !!reached, reached ? `${routedId} delivered ${how}` : `${routedId} not delivered within 7 minutes`);

  // ------------------------------------------------------------ 3. the release train
  log('scenario 3: release train');
  const status = sbJson(['release', 'status', '--root', REPO]);
  const repoState = status.find((state) => state.base_branch === 'main');
  record('release-status', repoState?.has_origin && repoState.ahead > 0 && repoState.behind === 0 && repoState.local_sha === LANDED && repoState.origin_sha === INITIAL && repoState.plans.some((p) => p.run_id === RUN_A),
    `repo "${repoState?.repo}" main ${short(repoState?.origin_sha)}..${short(repoState?.local_sha)}: ahead ${repoState?.ahead}, behind ${repoState?.behind}, plans ${JSON.stringify(repoState?.plans?.map((p) => p.run_id))}`);

  const first = sbJson(['release', 'propose', '--root', REPO]);
  const firstId = first.briefs?.[0];
  const brief1 = releaseBrief(await snap(), firstId);
  record('release-brief', brief1?.kind === 'release' && brief1.status === 'open' && /^Release .+: push main /.test(brief1.title) && brief1.title.endsWith(short(LANDED)) && JSON.stringify(brief1.actions.map((a) => a.id)) === '["push","not-yet"]' && brief1.to === 'user',
    `release propose -> ${firstId}: "${brief1?.title}" for ${JSON.stringify(brief1?.to)}, actions ${JSON.stringify(brief1?.actions?.map((a) => a.id))}`);

  // main moves after the brief: Push is refused and nothing reaches origin.
  writeFileSync(path.join(REPO, 'late.txt'), 'late\n');
  git(REPO, 'add', '-A');
  git(REPO, ...GIT_ID, 'commit', '-qm', 'landed after the brief');
  const MOVED = git(REPO, 'rev-parse', 'main');
  const refused = sb(['brief', 'answer', firstId, '--action', 'push']);
  const afterRefusal = await snap();
  const failedMsg = await waitFor('release_push_failed', async () => toCoordinator(await snap(), 'release_push_failed')[0], 10_000).catch(() => null);
  record('push-refused-when-tips-moved', !refused.ok && /tips moved/.test(refused.out) && releaseBrief(afterRefusal, firstId)?.status === 'withdrawn' && originMain() === INITIAL && !!failedMsg,
    `brief answer --action push after main moved to ${short(MOVED)} -> ${lastLine(refused.out)}; brief ${releaseBrief(afterRefusal, firstId)?.status}; origin main still ${short(originMain())}; Coordinator told: ${failedMsg ? failedMsg.id : 'no'}`);

  const second = sbJson(['release', 'propose', '--root', REPO]);
  const secondId = second.briefs?.[0];
  const brief2 = releaseBrief(await snap(), secondId);
  const coordinatorId = coordinatorAgent(await snap())?.id ?? woke.agent.id;
  const byAgent = sb(['brief', 'answer', secondId, '--action', 'push'], coordinatorId);
  record('agent-push-refused', secondId !== firstId && brief2?.title.endsWith(short(MOVED)) && !byAgent.ok && originMain() === INITIAL && releaseBrief(await snap(), secondId)?.status === 'open',
    `new brief ${secondId} "${brief2?.title}"; Push answered as ${coordinatorId} -> ${lastLine(byAgent.out)}; origin main still ${short(originMain())}`);

  const pushed = sb(['brief', 'answer', secondId, '--action', 'push']);
  const afterPush = await snap();
  const pushedMsg = await waitFor('release_pushed', async () => toCoordinator(await snap(), 'release_pushed')[0], 10_000).catch(() => null);
  const lastPush = await waitFor('release state with the push', async () => {
    const states = sbJson(['release', 'status', '--root', REPO]);
    const state = states.find((s) => s.base_branch === 'main');
    return state?.last_push && state.ahead === 0 ? state : null;
  }, 20_000).catch(() => null);
  // The push runs off the daemon lock: its ReleasePushed (and the log entry) lands after `brief answer` returns.
  const record1 = await waitFor('release-pushed in the role log', async () => [sbJson(['role', 'show', '--role', 'coordinator', '--log', '--root', REPO])].flat().find((entry) => entry.what === 'release-pushed'), 20_000).catch(() => null);
  record('user-push', pushed.ok && originMain() === MOVED && releaseBrief(afterPush, secondId)?.status === 'answered',
    `the user's Push -> ${pushed.ok ? 'ok' : pushed.out}; origin main ${short(INITIAL)} -> ${short(originMain())} (local main ${short(MOVED)}); brief ${releaseBrief(afterPush, secondId)?.status}`);
  record('release-pushed-journaled', !!record1 && lastPush?.last_push?.from === INITIAL && lastPush.last_push.to === MOVED && lastPush.last_push.by === 'user' && lastPush.last_push.plans.includes(RUN_A)
    && (afterPush.releases ?? []).length > 0,
  `role show --log: ${record1 ? `${record1.what} by ${record1.by}: ${record1.text}` : 'no release-pushed entry'}; release status last_push ${JSON.stringify(lastPush?.last_push)}`);
  record('coordinator-told-of-push', !!pushedMsg, `release_pushed message ${pushedMsg ? `${pushedMsg.id}: ${pushedMsg.subject}` : 'missing'}`);
  const nothing = sb(['release', 'propose', '--root', REPO]);
  record('nothing-left', !nothing.ok && /nothing to release/.test(nothing.out), `release propose after the push -> ${lastLine(nothing.out)}`);

  // ------------------------------------------------------------ 4. production: release by SHA
  log('scenario 4: production, a release by SHA from develop to master');
  git(REPO, 'push', '-q', 'origin', `${INITIAL}:refs/heads/master`);
  git(REPO, 'checkout', '-q', '-b', 'develop');
  writeFileSync(path.join(REPO, 'release.txt'), 'release\n');
  git(REPO, 'add', '-A');
  git(REPO, ...GIT_ID, 'commit', '-qm', 'ready for release');
  const DEVELOP = git(REPO, 'rev-parse', 'develop');
  git(REPO, 'checkout', '-q', 'main');
  const originMaster = () => git(ORIGIN, 'rev-parse', 'refs/heads/master');
  const MAIN_BEFORE = originMain();

  const coordAgent = coordinatorAgent(await snap())?.id ?? woke.agent.id;
  const byRole = sb(['workspace', 'prod', 'set', '--release-branch', 'master', '--root', REPO], coordAgent);
  const set = sb(['workspace', 'prod', 'set', '--release-branch', 'master', '--root', REPO]);
  const adds = [
    ['head', 'git rev-parse --abbrev-ref HEAD', 'read'],
    ['credits', 'echo credits ok', 'pre-push'],
    ['deploy', 'echo deployed', 'deploy'],
    ['health', 'echo healthy', 'post-push'],
  ].map(([name, command, when]) => sb(['workspace', 'prod', 'check', 'add', '--name', name, '--command', command, '--when', when, '--timeout', '30s', '--root', REPO]));
  const show = sbJson(['workspace', 'prod', 'show', '--root', REPO]);
  record('prod-config-users-only', !byRole.ok && /only the user/.test(byRole.out) && set.ok && adds.every((a) => a.ok) && show.config?.repos?.[0]?.release_branch === 'master' && show.config.checks.length === 4,
    `Coordinator's prod set -> ${lastLine(byRole.out)}; the user's -> ${set.out}; ${show.config?.checks?.length} named commands`);

  const ranByRole = sb(['prod', 'check', 'run', 'head', '--root', REPO, '--json'], coordAgent);
  const ranByWorker = sb(['prod', 'check', 'run', 'head', '--root', REPO], 'agent-404');
  const adHoc = sb(['prod', 'check', 'run', 'git push', '--root', REPO], coordAgent);
  const ranRun = ranByRole.ok ? JSON.parse(ranByRole.out.slice(ranByRole.out.indexOf('{'))) : null;
  record('prod-read-check', ranRun?.run?.by === coordAgent && !ranRun.run.error && /main/.test(ranRun.output) && !ranByWorker.ok && !adHoc.ok && /ad-hoc/.test(adHoc.out),
    `Coordinator ran head -> ${JSON.stringify(ranRun?.output)}; worker -> ${lastLine(ranByWorker.out)}; ad hoc -> ${lastLine(adHoc.out)}`);

  const workerPropose = sb(['release', 'propose', '--sha', DEVELOP, '--root', REPO], 'agent-404');
  const proposed = sbJson(['release', 'propose', '--sha', DEVELOP.slice(0, 10), '--root', REPO], coordAgent);
  const shaId = proposed.briefs?.[0];
  const shaBrief = releaseBrief(await snap(), shaId);
  const shaText = shaBrief?.blocks?.[0]?.text ?? '';
  record('sha-release-brief', !workerPropose.ok && shaBrief?.kind === 'release' && shaBrief.to === 'user' && shaBrief.title === `Release: push master ${short(INITIAL)}..${short(DEVELOP)}`
    && /Fast-forward: yes/.test(shaText) && /`credits`/.test(shaText) && /`health`/.test(shaText) && shaBrief.actions?.[0]?.command?.kind === 'release-push-sha',
    `worker propose -> ${lastLine(workerPropose.out)}; Coordinator -> ${shaId}: "${shaBrief?.title}"`);

  const shaByRole = sb(['brief', 'answer', shaId, '--action', 'push'], coordAgent);
  const stillOpen = releaseBrief(await snap(), shaId)?.status === 'open' && originMaster() === INITIAL;
  const shaPushed = sb(['brief', 'answer', shaId, '--action', 'push']);
  const prodLog = await waitFor('the release in prod log', async () => {
    const entries = sbJson(['prod', 'log', '--workspace', show.workspace_id]);
    return entries.pushes?.some((push) => push.target_branch === 'master') ? entries : null;
  }, 20_000).catch(() => null);
  const runs = (prodLog?.runs ?? []).filter((run) => run.brief_id === shaId).map((run) => run.name);
  const push = prodLog?.pushes?.find((entry) => entry.target_branch === 'master');
  record('sha-release-pushed', !shaByRole.ok && stillOpen && shaPushed.ok && originMaster() === DEVELOP && originMain() === MAIN_BEFORE
    && JSON.stringify(runs) === '["credits","deploy","health"]' && push?.from === INITIAL && push.to === DEVELOP && push.brief_id === shaId && push.by === 'user',
    `Coordinator's Push -> ${lastLine(shaByRole.out)}; the user's -> ${shaPushed.ok ? 'ok' : shaPushed.out}; origin master ${short(INITIAL)} -> ${short(originMaster())}, main ${short(originMain())}; runs ${JSON.stringify(runs)}; push ${JSON.stringify(push)}`);
} catch (error) {
  record('roles-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  writeFileSync(path.join(outDir, 'coordinator-wake-brief.md'), wakeBrief);
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
