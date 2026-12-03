// End-to-end check of plan notes (docs/adr/002-cli-contract.md, "plan notes") against an isolated
// daemon (never :4499). Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-plan-notes-e2e.mjs
// It copies the binaries into %TEMP%/sambl-plan-notes-e2e and runs a daemon on SAMBL_E2E_PORT
// (default 4722) with a rustc-built fake `omp`/`claude` that logs its brief and then only echoes
// what is typed into it (`got: <line>`). About 1 minute. Checks:
//   - `sambl plan notes --set` stores the notes; a worker started afterwards has them in its brief,
//     after the acceptance specification and before the generated testing section;
//   - changing them while the worker runs types one plan_notes message into it (normal submit
//     path) and journals one for the orchestrator; the same text again sends nothing;
//   - a subplan shows its parent's notes as a separate part (`plan notes` text and --json);
//   - `--clear` empties them and the worker is told once more.
// Output: docs/verification/plan-notes/e2e-results.json and worker-screen.txt (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/plan-notes');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4722);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-plan-notes-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DATA = path.join(SCRATCH, 'data');
const REPO = path.join(SCRATCH, 'repo');
const WT_ROOT = path.join(SCRATCH, 'wt');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
const NOTES = '- Do not edit term-bind.ts.\n- Never touch the live :4499 daemon.';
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
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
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
function sb(args) {
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
async function screenOf(agentId) {
  const res = await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 65_536 });
  return res.ok ? clean(String(res.result?.tail ?? '')) : '';
}
const count = (text, needle) => text.split(needle).length - 1;
const notesMessages = (s, runId) => s.messages.filter((m) => m.message_type === 'plan_notes' && m.run_id === runId);

/** Stand-in for `omp`/`claude`: logs its brief, then only echoes what is typed into it. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let brief = args.join(" ").replace('\\n', "\\\\n");
            let _ = writeln!(f, "attempt={} {}", std::env::var("SAMBL_ATTEMPT_ID").unwrap_or_default(), brief);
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

function gitInit(dir) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), 'plan notes e2e\n');
  execFileSync('git', ['add', '-A'], { cwd: dir });
  execFileSync('git', ['-c', 'user.name=notes-e2e', '-c', 'user.email=notes-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: dir });
}

log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'omp.exe'), path.join(FAKEBIN, 'claude.exe'));
gitInit(REPO);
{
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.FAKE_AGENT_LOG = AGENT_LOG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

let workerScreen = '';
try {
  const created = await rpc({ kind: 'run-create', name: 'Notes plan', root: REPO });
  if (!created.ok) throw new Error(`run-create: ${created.out}`);
  const run = (await snap()).runs.find((r) => r.title === 'Notes plan');

  const set = sb(['plan', 'notes', '--run', run.id, '--set', NOTES]);
  const stored = (await snap()).runs.find((r) => r.id === run.id)?.notes;
  record('notes-set', set.ok && stored === NOTES && set.out.includes('Do not edit term-bind.ts.'), `plan notes --set: ${set.out}; stored ${JSON.stringify(stored)}`);

  const add = sb(['plan', 'add', '--run', run.id, '--kind', 'implementor', '--title', 'Some work', '--spec', 'Wait for input.']);
  if (!add.ok) throw new Error(`plan add: ${add.out}`);
  const attempt = await waitFor('worker running', async () => (await snap()).attempts.find((a) => a.run_id === run.id && a.status === 'running' && a.agent_id), 60_000);
  const agent = attempt.agent_id;
  const brief = await waitFor('brief logged', async () => existsSync(AGENT_LOG) && readFileSync(AGENT_LOG, 'utf8').split('\n').find((line) => line.startsWith(`attempt=${attempt.id} `)), 20_000);
  const at = (needle) => brief.indexOf(needle);
  record('brief-has-notes', at('Acceptance specification: Wait for input.') >= 0 && at('Plan notes (standing') > at('Acceptance specification') && at('TESTING FOR THIS STAGE') > at('Plan notes (standing')
    && brief.includes('Never touch the live :4499 daemon.') && brief.includes('Order of precedence: the stage specification, then these plan notes'),
  `spec at ${at('Acceptance specification')}, notes at ${at('Plan notes (standing')}, testing at ${at('TESTING FOR THIS STAGE')}`);

  await waitFor('worker ready', async () => (await screenOf(agent)).includes('fake agent ready'), 20_000);
  // The first --set (before the worker existed) already told the orchestrator once.
  const orchestratorBefore = notesMessages(await snap(), run.id).filter((m) => m.to === 'orchestrator').length;
  const changed = sb(['plan', 'notes', '--run', run.id, '--set', `${NOTES}\n- Use isolated daemons only.`]);
  const first = await waitFor('notes message', async () => notesMessages(await snap(), run.id).find((m) => m.to === agent), 10_000);
  await waitFor('message typed', async () => (await screenOf(agent)).includes(`got: [Sambl message ${first.id}]`), 20_000).catch(() => null);
  workerScreen = await screenOf(agent);
  const afterChange = await snap();
  const toOrchestrator = notesMessages(afterChange, run.id).filter((m) => m.to === 'orchestrator').length - orchestratorBefore;
  // ConPTY echoes the typed line; the fake's own `got:` line counts the deliveries.
  const typed = count(workerScreen, `got: [Sambl message ${first.id}]`);
  record('worker-told-once', changed.ok && typed === 1 && workerScreen.includes('Use isolated daemons only.') && notesMessages(afterChange, run.id).filter((m) => m.to === agent).length === 1,
    `message ${first.id} "${first.subject}" typed ${typed} time(s)`);
  record('orchestrator-told', toOrchestrator === 1, `${toOrchestrator} plan_notes message(s) to the orchestrator for the change (${orchestratorBefore} for the first --set)`);

  sb(['plan', 'notes', '--run', run.id, '--set', `${NOTES}\n- Use isolated daemons only.`]);
  await sleep(1_000);
  record('same-text-silent', notesMessages(await snap(), run.id).length === notesMessages(afterChange, run.id).length, 'setting the same notes again sent nothing');

  const child = await rpc({ kind: 'run-create', name: 'Notes child', root: REPO, parent: run.id });
  if (!child.ok) throw new Error(`run-create child: ${child.out}`);
  const childRun = (await snap()).runs.find((r) => r.title === 'Notes child');
  const text = sb(['plan', 'notes', '--run', childRun.id]);
  const json = sb(['plan', 'notes', '--run', childRun.id, '--json']);
  const parsed = json.ok ? JSON.parse(json.out) : null;
  record('subplan-parent-part', text.out.includes(`From parent plan 'Notes plan' (${run.id}):`) && parsed?.parent?.run_id === run.id && parsed?.notes === '',
    `plan notes of the subplan:\n${text.out}`);

  const cleared = sb(['plan', 'notes', '--run', run.id, '--clear']);
  const second = await waitFor('cleared message', async () => notesMessages(await snap(), run.id).filter((m) => m.to === agent)[1], 10_000);
  await waitFor('cleared typed', async () => (await screenOf(agent)).includes(`got: [Sambl message ${second.id}]`), 20_000).catch(() => null);
  workerScreen = await screenOf(agent);
  record('cleared', cleared.ok && (await snap()).runs.find((r) => r.id === run.id)?.notes === undefined && second.subject === 'Plan notes cleared' && workerScreen.includes(`[Sambl message ${second.id}]`),
    `plan notes --clear: ${cleared.out}; message ${second.id} "${second.subject}"`);
} catch (error) {
  record('plan-notes-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  writeFileSync(path.join(outDir, 'worker-screen.txt'), workerScreen);
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
