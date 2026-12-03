// Live check that knowledge changes reach live agents as one digest, never as a typed turn
// (docs/subplans-and-workspace-knowledge.md, "Live sessions"; packages/daemon/src/knowledge_digest.rs).
// Runs the real Claude Code on an isolated daemon (never :4499) and costs two short Claude turns.
// Run after `cargo build -p sambl-daemon -p sambl-cli` (this branch's build):
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-knowledge-digest-e2e.mjs
// It copies the binaries into %TEMP%/sambl-knowledge-digest-e2e, builds a fake omp with rustc, starts
// its own daemon on SAMBL_E2E_PORT (default 4705) with the user's own Claude login, and makes three
// plans in one scratch workspace: A with a real Claude Code orchestrator, B with the fake omp as its
// orchestrator, and C without one. 20 proposals are made on C (so their knowledge_proposed notices
// go to C's orchestrator, which does not run, and nothing is typed into A's or B's pane), then all
// 20 are accepted at once (parallel knowledge-resolve requests, as the user would in the UI).
//   - no-typed-turn: neither agent gets a user turn with knowledge text: no prompt in Claude's
//     transcript and no line the omp pane read holds "[Sambl knowledge]" or an entry's title, and no
//     message is queued for either agent.
//   - no-waiting-or-held: in the 30 s after the accept (longer than omp's 20 s turn-end debounce) no
//     new "waiting" (Waiting for your reply) item appears for either agent; no input-held item for
//     either agent during the whole run.
//   - claude-digest-hook: the next user prompt in the Claude pane (typed with session-send) carries
//     the digest once as UserPromptSubmit hook context: the transcript has it in one attachment line
//     of type hook_additional_context (hookEvent UserPromptSubmit), never in a user message, between
//     that prompt and its turn end; the prompt after it carries none. The digest names 20 entries
//     ("and 12 more"). The scratch repo pins Claude Code's default permission mode (kn-81891).
//   - claude-saw-digest: asked afterwards how many entries the context said changed, Claude answers 20.
//   - omp-digest-cli: the fake omp runs `sambl plan status` twice from its own pane (raw keys
//     "run-sambl ...", so the daemon types no text): the first output has the digest once (stderr
//     "sambl: [Sambl knowledge] 20 ..."), the second none.
// Output: docs/verification/knowledge-digest/ (VERIFY_OUT=<dir> writes elsewhere): results.json,
// claude-transcript-digest.json (every transcript line holding the marker, classified),
// claude-prompts.txt, omp-typed.txt, omp-sambl-*.txt, attention-timeline.json, screens, daemon.log.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/knowledge-digest');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4705);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-knowledge-digest-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const OMP_LOG = path.join(SCRATCH, 'omp');
const REPO = path.join(SCRATCH, `repo-${Date.now().toString(36)}`);
const WT_ROOT = path.join(SCRATCH, 'wt');
const DATA = path.join(SCRATCH, 'data');
const DAEMON_LOG = path.join(SCRATCH, 'daemon.log');
const CLAUDE_DIR = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');
// Entry titles carry NONCE; the prompts carry their own tags, never NONCE or the digest marker.
const NONCE = `kd${Date.now().toString(36)}`;
const MARK = '[Sambl knowledge]';
const COUNT = 20;
const QUIET_MS = 30_000;
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 23)}] ${line}`);
const iso = (ms) => (Number.isFinite(ms) ? new Date(ms).toISOString().slice(11, 23) : String(ms));
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='omp.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-knowledge-digest-e2e*' } | Select-Object ProcessId`);
const stopDaemon = () => {
  for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`)) killTree(p.ProcessId);
  for (const p of fakeAgents()) killTree(p.ProcessId);
};
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
async function waitFor(label, fn, timeout = 20_000, every = 500) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  if (body.error) throw new Error(JSON.stringify(body.error));
  return body.result;
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
const rawSend = (agentId, text) => rpc({ kind: 'session-send', agent_id: agentId, text, raw: true, trace_id: 'e2e' });
const typedSend = (agentId, text) => rpc({ kind: 'session-send', agent_id: agentId, text, raw: false, trace_id: 'e2e' });
const tailOf = async (agentId, bytes = 32_768) => String((await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: bytes })).tail ?? '');
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId) => clean(await tailOf(agentId)).replace(/[^\S\n]+\n/g, '\n');

/**
 * The fake omp: draws an input box (kn-80802) and nothing else, so its screen never shows new words
 * (no turn-end item of its own). Every line it reads goes to omp/typed.txt; a line
 * "run-sambl <args>" runs `sambl <args>` from the pane's environment (its SAMBL_AGENT_ID, PATH and
 * daemon) and writes stdout, stderr and the exit code to omp/sambl-<n>.txt.
 */
const FAKE_OMP = `use std::io::{BufRead, Write};
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn millis() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}
fn main() {
    let dir = std::env::var("E2E_OMP_DIR").unwrap_or_else(|_| ".".into());
    let _ = std::fs::create_dir_all(&dir);
    let agent = std::env::var("SAMBL_AGENT_ID").unwrap_or_default();
    let _ = std::fs::write(format!("{dir}/agent.txt"), &agent);
    let mut out = std::io::stdout();
    let _ = write!(out, "{SAMBL_BOX}");
    let _ = out.flush();
    let mut runs = 0;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if let Ok(mut typed) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/typed.txt")) {
            let _ = writeln!(typed, "{} {:?}", millis(), line);
        }
        if let Some(rest) = line.trim().strip_prefix("run-sambl ") {
            runs += 1;
            let args: Vec<&str> = rest.split_whitespace().collect();
            let report = match std::process::Command::new("sambl").args(&args).output() {
                Ok(o) => format!(
                    "at {}\\nargs {:?}\\nexit {:?}\\n--- stdout ---\\n{}\\n--- stderr ---\\n{}",
                    millis(), args, o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)
                ),
                Err(e) => format!("at {}\\nargs {:?}\\nspawn failed: {e}\\n", millis(), args),
            };
            let _ = std::fs::write(format!("{dir}/sambl-{runs}.txt"), report);
        }
        let _ = write!(out, "{SAMBL_BOX}");
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

// --- Claude transcript (as in verify-claude-delivery-e2e.mjs) ---
function transcriptOf(sessionId) {
  const projects = path.join(CLAUDE_DIR, 'projects');
  if (!existsSync(projects)) return null;
  for (const dir of readdirSync(projects)) {
    const file = path.join(projects, dir, `${sessionId}.jsonl`);
    if (existsSync(file)) return file;
  }
  return null;
}
function entries(file) {
  if (!file || !existsSync(file)) return [];
  const out = [];
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    try { out.push(JSON.parse(line)); } catch { /* a line still being written */ }
  }
  return out;
}
const stamp = (entry) => Date.parse(entry.timestamp ?? entry.attachment?.timestamp ?? '');
// Prompt texts of a transcript line: user lines (text, not tool results), queued_command
// attachments and queue-operation enqueues.
function promptTexts(entry) {
  if (entry.type === 'queue-operation' && entry.operation === 'enqueue' && typeof entry.content === 'string') return [entry.content];
  if (entry.type === 'attachment' && entry.attachment?.type === 'queued_command' && typeof entry.attachment.prompt === 'string') return [entry.attachment.prompt];
  if (entry.type === 'user') {
    const content = entry.message?.content;
    if (typeof content === 'string') return [content];
    if (Array.isArray(content)) return content.filter((block) => block.type === 'text' && typeof block.text === 'string').map((block) => block.text);
  }
  return [];
}
// A user prompt line (not a hook's meta line, not a tool result) holding `tag`.
const promptLine = (file, tag) => entries(file).find((entry) => entry.type === 'user' && !entry.isMeta && promptTexts(entry).some((text) => text.includes(tag)));
// The turn_duration entry ending the turn that started at `after`.
const turnEndAfter = (file, after) => entries(file).find((entry) => entry.type === 'system' && entry.subtype === 'turn_duration' && stamp(entry) >= after);
// Whether a turn runs: the last user prompt has no turn_duration after it.
function turnBusy(file) {
  let busy = false;
  for (const entry of entries(file)) {
    if (entry.type === 'system' && entry.subtype === 'turn_duration') busy = false;
    else if (entry.type === 'user' && !entry.isMeta && promptTexts(entry).length) busy = true;
  }
  return busy;
}
// Every transcript line holding the digest marker, classified. Claude Code 2.1.283 records a
// UserPromptSubmit hook's additionalContext as one line {"type":"attachment","attachment":{"type":
// "hook_additional_context","hookEvent":"UserPromptSubmit","content":["<context>"]}} right after the
// prompt's own user line (seen in run-102449, attempt-184320): kind "hook-context", the only kind
// that counts as a delivery. A user prompt holding the marker is a typed turn (wrong); a meta user
// line is context Claude Code injected itself. Other lines carry the marker without being a
// delivery: "prompt_snapshot" attachments (Claude Code's copy of the request it sent, context
// included) and assistant lines quoting it.
function digestLines(file) {
  return entries(file).filter((entry) => JSON.stringify(entry).includes(MARK)).map((entry) => {
    const attachment = entry.attachment;
    const hookEvent = attachment?.hookEvent ?? attachment?.hookName ?? null;
    const context = [attachment?.content].flat();
    const kind = entry.type === 'attachment' && attachment?.type === 'hook_additional_context' && hookEvent === 'UserPromptSubmit'
      && context.some((text) => typeof text === 'string' && text.includes(MARK)) ? 'hook-context'
      : entry.type === 'user' && !entry.isMeta && promptTexts(entry).some((text) => text.includes(MARK)) ? 'user-prompt'
        : entry.type === 'user' && entry.isMeta ? 'user-meta'
          : `other:${entry.type}${attachment?.type ? `/${attachment.type}` : ''}`;
    // A prompt_snapshot holds the whole system prompt and tool list: keep only what names it.
    const kept = attachment?.type === 'prompt_snapshot' ? { type: entry.type, uuid: entry.uuid, timestamp: entry.timestamp, attachment: { type: attachment.type } } : entry;
    return { kind, at: stamp(entry), hookEvent, entry: kept };
  });
}
function assistantText(file, after, before = Infinity) {
  return entries(file).filter((entry) => entry.type === 'assistant' && stamp(entry) >= after && stamp(entry) <= before)
    .flatMap((entry) => (Array.isArray(entry.message?.content) ? entry.message.content : []))
    .filter((block) => block.type === 'text').map((block) => block.text).join(' ').trim();
}
function daemonLines(pattern) {
  if (!existsSync(DAEMON_LOG)) return [];
  return readFileSync(DAEMON_LOG, 'utf8').split('\n').map((line) => line.replace(/\x1b\[[0-9;]*m/g, '').trim()).filter((line) => pattern.test(line));
}
const ompTyped = () => (existsSync(path.join(OMP_LOG, 'typed.txt')) ? readFileSync(path.join(OMP_LOG, 'typed.txt'), 'utf8').split('\n').filter(Boolean) : []);

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, OMP_LOG, REPO, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-omp.rs'), FAKE_OMP);
execFileSync('rustc', ['-O', '--edition', '2021', path.join(SCRATCH, 'fake-omp.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'knowledge digest e2e\n');
// Claude Code 2.1.283 starts in its auto mode unless pinned (kn-81891), and after a first auto-mode
// turn it may open "Teach auto mode about your environment?": the daemon then rightly holds every
// typed prompt until someone closes it. Default mode has no such dialog; the prompts use no tools.
mkdirSync(path.join(REPO, '.claude'), { recursive: true });
writeFileSync(path.join(REPO, '.claude', 'settings.json'), `${JSON.stringify({ permissions: { defaultMode: 'default' } }, null, 2)}\n`);
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=digest-e2e', '-c', 'user.email=digest-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });
// The real `claude` from the user's PATH; the fake omp by its full path.
const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT, CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION: 'false' };
assertIsolatedDaemonEnv(env);
env.E2E_OMP_DIR = OMP_LOG;
const daemonLog = openSync(DAEMON_LOG, 'a');
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', daemonLog, daemonLog], windowsHide: true }).unref();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const key = (p) => p.replace(/\\/g, '/').replace(/\/$/, '').toLowerCase();
async function createPlan(name) {
  const known = new Set((await snap()).runs.map((run) => run.id));
  await rpc({ kind: 'run-create', name, root: REPO, base_branches: [] });
  return waitFor(`plan ${name}`, async () => (await snap()).runs.find((run) => !known.has(run.id) && key(run.root) === key(REPO)), 15_000);
}
const agentOfPane = async (paneId) => (await snap()).agents.find((agent) => agent.pane_id === paneId);
const watched = (item, ids) => (item.kind === 'waiting' || item.kind === 'input-held') && ids.includes(item.agent_id);

let claude = null;
let omp = null;
try {
  const planA = await createPlan('Digest A (Claude orchestrator)');
  const planB = await createPlan('Digest B (omp orchestrator)');
  const planC = await createPlan('Digest C (proposals)');
  log(`plans: A ${planA.id}, B ${planB.id}, C ${planC.id}`);

  // ------------------------------------------------------------ orchestrators
  await rpc({ kind: 'agent-spawn', run_id: planA.id, pane_id: 'pane-digest-claude', profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '', native_session: null } });
  claude = await waitFor('claude agent', () => agentOfPane('pane-digest-claude'), 30_000);
  await rpc({ kind: 'agent-spawn', run_id: planB.id, pane_id: 'pane-digest-omp', profile: { name: 'orchestrator · omp', binary: path.join(FAKEBIN, 'omp.exe'), args: [], profile: '', native_session: null } });
  omp = await waitFor('omp agent', () => agentOfPane('pane-digest-omp'), 30_000);
  log(`claude ${claude.id}, omp ${omp.id}`);
  await waitFor('omp box', async () => (await screenOf(omp.id)).includes('❯'), 30_000);
  const ompAgentFile = path.join(OMP_LOG, 'agent.txt');
  const ompEnvAgent = existsSync(ompAgentFile) ? readFileSync(ompAgentFile, 'utf8').trim() : '';
  if (ompEnvAgent !== omp.id) log(`warning: the fake omp's SAMBL_AGENT_ID is "${ompEnvAgent}", not ${omp.id}`);
  // Claude Code at its prompt (the daemon answers the folder trust prompt), then whatever first turn
  // it runs has ended: the digest must not go to a command of that turn.
  await waitFor('claude prompt', async () => /for shortcuts|shift\+tab|bypass permissions|mode on/i.test((await screenOf(claude.id)).split(/trust this folder/i).pop()), 180_000, 1000);
  const sessionId = await waitFor('native session id', async () => (await snap()).panes.find((pane) => pane.id === claude.pane_id)?.restart?.profile?.native_session?.value, 30_000);
  log(`claude native session ${sessionId}`);
  let since = null;
  await waitFor('claude idle', async () => {
    const file = transcriptOf(sessionId);
    const queued = (await snap()).messages.some((m) => (m.to === claude.id || m.to === omp.id) && !m.delivered_at);
    if ((file && turnBusy(file)) || queued) { since = null; return false; }
    since ??= Date.now();
    return Date.now() - since >= 5000;
  }, 300_000, 500);
  writeFileSync(path.join(outDir, 'claude-screen-before.txt'), await screenOf(claude.id));

  // ------------------------------------------------------------ 20 proposals on C, accepted at once
  const proposals = [];
  for (let n = 1; n <= COUNT; n += 1) {
    const nn = String(n).padStart(2, '0');
    const proposed = await rpc({
      kind: 'knowledge-propose', run_id: planC.id, section: 'other',
      title: `Digest check ${NONCE} entry ${nn}: fact number ${nn} about topic ${String.fromCharCode(96 + n)}`,
      body: `Fact ${nn} for the digest check ${NONCE}: the ${String.fromCharCode(96 + n)} widget lives in folder f${nn}.`,
      reason: `knowledge digest e2e ${NONCE}, entry ${nn}`,
    });
    proposals.push(proposed?.proposal_id ?? proposed?.id ?? null);
  }
  const pending = (await snap()).knowledge_proposals.filter((p) => p.title.includes(NONCE));
  if (pending.length !== COUNT) throw new Error(`${pending.length} of ${COUNT} proposals pending (auto-accept on?)`);
  const before = await snap();
  const baseline = new Set(before.attention.filter((item) => watched(item, [claude.id, omp.id])).map((item) => `${item.id}|${item.label}`));
  const knownMessages = new Set(before.messages.map((m) => m.id));
  const ompTypedBefore = ompTyped().length;
  const acceptAt = Date.now();
  const resolved = await Promise.all(pending.map((p) => rpc({ kind: 'knowledge-resolve', proposal_id: p.id, accept: true }).then(() => true, (error) => String(error))));
  const acceptMs = Date.now() - acceptAt;
  const accepted = (await snap()).knowledge.filter((entry) => entry.title.includes(NONCE) && entry.status === 'active');
  log(`accepted ${resolved.filter((r) => r === true).length}/${COUNT} in ${acceptMs} ms; ${accepted.length} active entries`);
  if (accepted.length !== COUNT) throw new Error(`only ${accepted.length} entries active: ${resolved.filter((r) => r !== true).join('; ')}`);

  // ------------------------------------------------------------ quiet window: nothing typed, nothing raised
  const timeline = [];
  const seen = new Set();
  const noteItems = async (phase) => {
    const state = await snap();
    for (const item of state.attention.filter((a) => watched(a, [claude.id, omp.id]))) {
      const id = `${item.id}|${item.label}`;
      if (seen.has(id)) continue;
      seen.add(id);
      timeline.push({ phase, at: iso(Date.now()), baseline: baseline.has(id), agent: item.agent_id === claude.id ? 'claude' : 'omp', kind: item.kind, label: item.label });
    }
    return state;
  };
  const quietEnd = acceptAt + QUIET_MS;
  while (Date.now() < quietEnd) { await noteItems('quiet'); await sleep(500); }
  const afterQuiet = await noteItems('quiet');
  const quietMessages = afterQuiet.messages.filter((m) => !knownMessages.has(m.id) && (m.to === claude.id || m.to === omp.id || (m.to === 'orchestrator' && [planA.id, planB.id].includes(m.run_id))));
  const transcriptQuiet = transcriptOf(sessionId);
  const quietPrompts = entries(transcriptQuiet).filter((entry) => stamp(entry) >= acceptAt && promptTexts(entry).length);
  const quietOmpLines = ompTyped().slice(ompTypedBefore);
  writeFileSync(path.join(outDir, 'claude-screen-quiet.txt'), await screenOf(claude.id));
  log(`quiet window: ${quietPrompts.length} Claude prompts, ${quietOmpLines.length} omp lines, ${quietMessages.length} messages, ${timeline.filter((t) => !t.baseline).length} new items`);

  // ------------------------------------------------------------ Claude: the next prompt carries the digest
  const tag1 = `[q1-${Date.now().toString(36)}]`;
  const sent1 = Date.now();
  await typedSend(claude.id, `What is 2+2? Reply with just the number. ${tag1}`);
  const prompt1 = await waitFor('prompt 1 in the transcript', () => promptLine(transcriptOf(sessionId), tag1), 90_000, 500);
  const file = transcriptOf(sessionId);
  log(`transcript ${file}`);
  const end1 = await waitFor('turn 1 end', () => turnEndAfter(file, stamp(prompt1)), 180_000, 500);
  await noteItems('turn 1');
  const reply1 = assistantText(file, stamp(prompt1), stamp(end1));
  await sleep(3000);
  const tag2 = `[q2-${Date.now().toString(36)}]`;
  await typedSend(claude.id, `How many workspace knowledge entries did the Sambl context that came with my previous message say had changed? Reply with just the number, or NONE if no such context came. ${tag2}`);
  const prompt2 = await waitFor('prompt 2 in the transcript', () => promptLine(file, tag2), 90_000, 500);
  const end2 = await waitFor('turn 2 end', () => turnEndAfter(file, stamp(prompt2)), 180_000, 500);
  await noteItems('turn 2');
  const reply2 = assistantText(file, stamp(prompt2), stamp(end2));
  writeFileSync(path.join(outDir, 'claude-screen-after.txt'), await screenOf(claude.id));

  // ------------------------------------------------------------ omp: the next sambl command prints it
  const ompRuns = [];
  for (let n = 1; n <= 2; n += 1) {
    const out = path.join(OMP_LOG, `sambl-${n}.txt`);
    await rawSend(omp.id, `run-sambl plan status --run ${planB.id}\r`);
    const text = await waitFor(`omp sambl run ${n}`, () => (existsSync(out) ? readFileSync(out, 'utf8') : null), 60_000, 300).catch(() => `no output in 60 s (${out})`);
    writeFileSync(path.join(outDir, `omp-sambl-${n}.txt`), text);
    ompRuns.push(text);
    await sleep(1000);
  }
  await noteItems('omp runs');

  // ------------------------------------------------------------ verdicts
  const titles = accepted.map((entry) => entry.title);
  const knowledgeText = (text) => text.includes(MARK) || text.includes(NONCE) || titles.some((title) => text.includes(title));
  const allPrompts = entries(file).flatMap((entry) => promptTexts(entry).map((text) => ({ at: stamp(entry), meta: !!entry.isMeta, type: entry.type, text })));
  writeFileSync(path.join(outDir, 'claude-prompts.txt'), allPrompts.map((p) => `${iso(p.at)} ${p.type}${p.meta ? ' (meta)' : ''}: ${p.text.replace(/\s+/g, ' ').slice(0, 400)}`).join('\n'));
  const claudeTurns = allPrompts.filter((p) => !p.meta && knowledgeText(p.text));
  const ompLines = ompTyped();
  writeFileSync(path.join(outDir, 'omp-typed.txt'), ompLines.join('\n'));
  const ompTurns = ompLines.filter((line) => knowledgeText(line));
  const typedLog = daemonLines(/knowledge update|Workspace knowledge updated/);
  record('no-typed-turn', claudeTurns.length === 0 && ompTurns.length === 0 && quietPrompts.length === 0 && quietOmpLines.length === 0 && quietMessages.length === 0 && typedLog.length === 0,
    `Claude prompts with knowledge text: ${claudeTurns.length}; omp lines with knowledge text: ${ompTurns.length}; in the ${QUIET_MS / 1000} s after the accept: ${quietPrompts.length} Claude prompts, ${quietOmpLines.length} lines read by omp, ${quietMessages.length} messages for either agent (${quietMessages.map((m) => `${m.id} ${m.message_type}`).join(', ') || 'none'}); daemon log lines about typed knowledge updates: ${typedLog.length}`);

  const newQuiet = timeline.filter((t) => t.phase === 'quiet' && !t.baseline);
  const held = timeline.filter((t) => t.kind === 'input-held');
  writeFileSync(path.join(outDir, 'attention-timeline.json'), JSON.stringify({ acceptAt: iso(acceptAt), baseline: [...baseline], timeline }, null, 2));
  record('no-waiting-or-held', newQuiet.length === 0 && held.length === 0,
    `new waiting/input-held items in the ${QUIET_MS / 1000} s after the accept: ${newQuiet.map((t) => `${t.agent} ${t.kind} "${t.label}"`).join('; ') || 'none'}; input-held items in the whole run: ${held.length}; later items (after the test's own prompts, expected): ${timeline.filter((t) => t.phase !== 'quiet' && t.kind === 'waiting').map((t) => `${t.phase} ${t.agent} "${t.label}"`).join('; ') || 'none'}`);

  const digest = digestLines(file);
  writeFileSync(path.join(outDir, 'claude-transcript-digest.json'), JSON.stringify(digest.map((d) => ({ ...d, at: iso(d.at) })), null, 2));
  // Deliveries: the hook context lines only, never a user message or a copy of the request.
  const deliveries = digest.filter((d) => d.kind === 'hook-context');
  const inTurn1 = deliveries.filter((d) => d.at >= sent1 - 1000 && d.at <= stamp(end1));
  const afterPrompt2 = deliveries.filter((d) => d.at >= stamp(prompt2) - 1000);
  const hookText = JSON.stringify(deliveries[0]?.entry ?? {});
  const names20 = hookText.includes(`${COUNT} workspace knowledge entries changed`) && hookText.includes(`and ${COUNT - 8} more`);
  const userDigest = digest.filter((d) => d.kind === 'user-prompt');
  record('claude-digest-hook', deliveries.length === 1 && inTurn1.length === 1 && afterPrompt2.length === 0 && userDigest.length === 0 && names20,
    `transcript lines with "${MARK}": ${digest.map((d) => `${d.kind}${d.hookEvent ? `(${d.hookEvent})` : ''}@${iso(d.at)}`).join(', ') || 'none'}; hook-context deliveries ${deliveries.length} (${inTurn1.length} with prompt 1 at ${iso(stamp(prompt1))}, ${afterPrompt2.length} from prompt 2 on); in user prompts: ${userDigest.length}; names ${COUNT} entries with "and ${COUNT - 8} more": ${names20}; reply 1 "${reply1.slice(0, 80)}"`);
  record('claude-saw-digest', /\b20\b/.test(reply2), `asked how many entries the context named: "${reply2.slice(0, 200)}"`);

  const count = (text) => text.split(MARK).length - 1;
  const stderrOf = (text) => text.split('--- stderr ---')[1] ?? '';
  const first = ompRuns[0] ?? '';
  const second = ompRuns[1] ?? '';
  record('omp-digest-cli', count(first) === 1 && count(stderrOf(first)) === 1 && count(second) === 0 && first.includes(`${COUNT} workspace knowledge entries changed`) && /exit Some\(0\)/.test(first),
    `first sambl run: digest ${count(first)}x (stderr ${count(stderrOf(first))}x), exit ${(/exit (.*)/.exec(first) ?? [])[1] ?? '?'}; second run: digest ${count(second)}x; pane agent ${ompEnvAgent || 'unknown'}; stderr line: ${stderrOf(first).split('\n').find((line) => line.includes(MARK))?.slice(0, 200) ?? 'none'}`);
} catch (error) {
  record('run', false, error.stack ?? String(error));
} finally {
  for (const agent of [claude, omp].filter(Boolean)) await rpc({ kind: 'agent-kill', agent_id: agent.id }).catch(() => {});
  stopDaemon();
  try { copyFileSync(DAEMON_LOG, path.join(outDir, 'daemon.log')); } catch { /* none */ }
  writeFileSync(path.join(outDir, 'results.json'), `${JSON.stringify({ at: new Date().toISOString(), port: PORT, nonce: NONCE, results }, null, 2)}\n`);
}
const failed = results.filter((result) => !result.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
