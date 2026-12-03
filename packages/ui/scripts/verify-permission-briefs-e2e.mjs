// Live check of Claude Code permission prompts as briefs (docs/daemon-ops.md, "Claude Code
// permission prompts") against the real Claude Code on an isolated daemon (never :4499). Costs a
// few Claude turns. Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-permission-briefs-e2e.mjs
// It copies the binaries into %TEMP%/sambl-permission-briefs-e2e, starts its own daemon on
// SAMBL_E2E_PORT (default 4697) with the user's own Claude login and claude_permission_minutes 1,
// opens a Claude session in a scratch repo, and asks Claude to run shell commands that need a
// permission prompt. A permission brief only appears when Claude Code would prompt, so the scratch
// repo commits a .claude/settings.json with permissions.defaultMode "default": project settings beat
// the user's own default (Claude Code 2.1.283 on this machine otherwise starts in "auto" mode, whose
// classifier approves these commands without a prompt). The check fails fast when the pane is not in
// default mode: before the first ask from the footer ("⏸ manual mode on" is default mode in 2.1.283,
// "⏵⏵ auto mode on" is not), and while waiting for each brief from the last "permission-mode" entry
// of the session's transcript under ~/.claude/projects/<cwd> (written with the first message). Any
// other Claude Code dialog (e.g. "Teach auto mode about your environment?") is closed with Esc
// before the next ask.
//   - allow: the PermissionRequest hook raised a blocking `permission` brief (title, command,
//     choices); `sambl brief answer --choice allow` lets the command run;
//   - deny: `--choice deny --text <note>` stops it, and Claude sees the note;
//   - always: the rule lands in the pane's own allowlist (restart.profile.allowed_tools) and
//     nothing is written to ~/.claude/settings.json;
//   - timeout: an unanswered brief expires after a minute ("answer in terminal"); the prompt is
//     then Claude Code's terminal dialog (claude-dialog item, linked while both are open), which
//     the harness rejects with Esc.
// Never sends Enter or "s" into a /model picker. Output: docs/verification/permission-briefs/.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/permission-briefs');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4697);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-permission-briefs-e2e');
const BIN = path.join(SCRATCH, 'bin');
const REPO = path.join(SCRATCH, `repo-${Date.now().toString(36)}`);
const WT_ROOT = path.join(SCRATCH, 'wt');
const DATA = path.join(SCRATCH, 'data');
const CLAUDE_DIR = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');
const USER_SETTINGS = path.join(CLAUDE_DIR, 'settings.json');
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
const tailOf = async (agentId, bytes = 32_768) => String((await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: bytes })).tail ?? '');
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId) => clean(await tailOf(agentId)).replace(/[^\S\n]+\n/g, '\n').replace(/\n{3,}/g, '\n\n');
function sb(args) {
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const jsonOf = (out) => JSON.parse(out.slice(out.indexOf('{')));
const agentOf = async (runId) => (await snap()).agents.find((agent) => agent.run_id === runId);
const settingsBefore = existsSync(USER_SETTINGS) ? readFileSync(USER_SETTINGS, 'utf8') : null;
// A setup problem rather than a feature failure: reported as one result, without a stack.
class Stop extends Error {}
const wrongMode = (mode, where) => new Stop(`the Claude pane is in "${mode}" permission mode, not "default" (${where}). `
  + 'A permission brief only appears when Claude Code would prompt, so this check needs default mode. The scratch repo commits '
  + '.claude/settings.json with permissions.defaultMode "default"; something overrides it (a managed policy, a launch flag, or '
  + 'a Claude Code version that ignores it). See docs/daemon-ops.md, "Claude Code permission prompts".');
// The mode label in Claude Code's footer: "⏸ manual mode on · ? for shortcuts" (default mode in
// 2.1.283), "⏵⏵ auto mode on (shift+tab to cycle)", "⏵⏵ accept edits on", "⏸ plan mode on", ...
function footerMode(screen) {
  const label = [...screen.matchAll(/(?:⏵⏵|⏸)\s*([^·(\n]*?)\s+on\b/g)].at(-1)?.[1]?.trim().toLowerCase();
  if (!label) return null;
  return label === 'manual mode' ? 'default' : label === 'auto mode' ? 'auto' : label;
}
// The last "permission-mode" entry of the session's transcript (named after the native session ID,
// else the newest in the folder Claude Code names after the cwd), or null before it exists.
function transcriptMode(cwd, sessionId) {
  const dir = path.join(CLAUDE_DIR, 'projects', cwd.replace(/[^A-Za-z0-9]/g, '-'));
  if (!existsSync(dir)) return null;
  const own = sessionId ? path.join(dir, `${sessionId}.jsonl`) : null;
  const file = own && existsSync(own) ? own : readdirSync(dir).filter((name) => name.endsWith('.jsonl'))
    .map((name) => path.join(dir, name)).sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
  if (!file) return null;
  let found = null;
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    if (!line.includes('"permission-mode"')) continue;
    try {
      const entry = JSON.parse(line);
      if (entry.type === 'permission-mode') found = { mode: entry.permissionMode, file };
    } catch { /* a line still being written */ }
  }
  return found;
}

log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, REPO, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'permission briefs e2e\n');
mkdirSync(path.join(REPO, '.claude'));
writeFileSync(path.join(REPO, '.claude', 'settings.json'), `${JSON.stringify({ permissions: { defaultMode: 'default' } }, null, 2)}\n`);
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=perm-e2e', '-c', 'user.email=perm-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });
// No browser page talks to this daemon, so it needs no SAMBL_ALLOWED_ORIGINS; the script and the
// CLI find its API token in DATA.
const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT };
const daemonLog = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', daemonLog, daemonLog], windowsHide: true }).unref();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

let rid = null;
try {
  await rpc({ kind: 'settings-set', settings: { ...(await snap()).settings, claude_permission_minutes: 1, claude_skip_permissions: false } });
  const created = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Permission briefs check', '--json']);
  if (!created.ok) throw new Error(`session new: ${created.out}`);
  rid = jsonOf(created.out).id;
  const agent = await waitFor('claude agent', () => agentOf(rid), 30_000);
  const cwd = (await snap()).runs.find((run) => run.id === rid).session.cwd;
  log(`session ${rid} agent ${agent.id} in ${cwd}`);
  await waitFor('claude prompt', async () => /for shortcuts|shift\+tab/i.test(await screenOf(agent.id)), 120_000, 1000);
  await sleep(2000);
  const sessionId = (await snap()).panes.find((pane) => pane.id === agent.pane_id)?.restart?.profile?.native_session?.value;
  const startScreen = await screenOf(agent.id);
  const startMode = footerMode(startScreen);
  if (startMode && startMode !== 'default') {
    writeFileSync(path.join(outDir, 'mode-screen.txt'), startScreen);
    throw wrongMode(startMode, "Claude Code's footer before the first ask, see mode-screen.txt");
  }
  log(`footer permission mode: ${startMode ?? 'no mode label, assumed default'}`);

  // Esc closes any Claude Code dialog except a permission prompt; never Enter or "s" (kn-74534).
  async function closeOtherDialogs() {
    for (let round = 0; round < 3; round += 1) {
      const dialog = (await snap()).attention.find((item) => item.kind === 'claude-dialog' && item.agent_id === agent.id);
      const lines = dialog?.screen_lines ?? [];
      if (!dialog || lines.some((line) => /Do you want to/i.test(line))) return;
      log(`closing a Claude Code dialog with Esc: ${lines[0] ?? dialog.label}`);
      await rawSend(agent.id, '\x1b');
      await sleep(3000);
    }
  }
  const openPermission = async (known) => (await snap()).briefs.find((brief) => brief.kind === 'permission' && brief.from === agent.id && brief.status === 'open' && !known.has(brief.id));
  const seen = new Set();
  async function ask(file, command) {
    await closeOtherDialogs();
    sb(['session', 'send', '--agent', agent.id, '--text', `Use the Bash tool to run exactly this command and nothing else, then reply DONE: ${command}`]);
    const found = await waitFor(`permission brief for ${file}`, async () => {
      const current = transcriptMode(cwd, sessionId);
      return current && current.mode !== 'default' ? { wrong: current } : openPermission(seen);
    }, 120_000, 1000);
    if (found.wrong) throw wrongMode(found.wrong.mode, `last "permission-mode" entry of ${found.wrong.file}`);
    const brief = found;
    if (!seen.size) {
      const current = transcriptMode(cwd, sessionId);
      record('permission-mode', current?.mode === 'default', `footer: ${startMode ?? 'no mode label'}; transcript: ${current?.mode ?? 'no permission-mode entry'} (scratch repo .claude/settings.json defaultMode "default")`);
    }
    seen.add(brief.id);
    writeFileSync(path.join(outDir, `${file}.brief.json`), JSON.stringify(brief, null, 2));
    return brief;
  }
  const answer = (brief, ...args) => sb(['brief', 'answer', brief.id, ...args]);
  const exists = (file) => existsSync(path.join(cwd, file));

  // Allow once.
  const allow = await ask('perm-1.txt', 'git status --short > perm-1.txt');
  const choices = (allow.blocks.find((block) => block.type === 'choice')?.options ?? []).map((option) => option.id);
  record('brief-shape', allow.urgency === 'blocking' && /^Allow Bash/.test(allow.title) && choices.join() === 'allow,always,deny',
    `brief "${allow.title}" urgency ${allow.urgency}, choices ${choices.join('/')}, rules ${JSON.stringify(allow.permission?.rules)}`);
  const allowed = answer(allow, '--choice', 'allow');
  const ran = await waitFor('perm-1.txt', () => exists('perm-1.txt'), 60_000).then(() => true).catch(() => false);
  record('allow-once', allowed.ok && ran, `answered allow (${allowed.out}); the command ran: ${ran}`);
  await sleep(5000);

  // Deny with a note.
  const deny = await ask('perm-2.txt', 'git log -1 --format=%H > perm-2.txt');
  const denied = answer(deny, '--choice', 'deny', '--text', 'not this one, reply NOTED');
  const saw = await waitFor('Claude saw the note', async () => /NOTED/.test(await screenOf(agent.id)), 60_000).then(() => true).catch(() => false);
  record('deny-with-note', denied.ok && !exists('perm-2.txt') && saw, `answered deny with a note; file absent: ${!exists('perm-2.txt')}, Claude saw the note: ${saw}`);
  await sleep(5000);

  // Always allow: the pane's own allowlist, never the user's settings.
  const always = await ask('perm-3.txt', 'git rev-parse --abbrev-ref HEAD > perm-3.txt');
  answer(always, '--choice', 'always');
  const ran3 = await waitFor('perm-3.txt', () => exists('perm-3.txt'), 60_000).then(() => true).catch(() => false);
  const pane = (await snap()).panes.find((candidate) => candidate.id === agent.pane_id);
  const list = pane?.restart?.profile?.allowed_tools ?? [];
  const settingsAfter = existsSync(USER_SETTINGS) ? readFileSync(USER_SETTINGS, 'utf8') : null;
  record('always-session-only', ran3 && list.length > 0 && settingsAfter === settingsBefore,
    `ran: ${ran3}; pane allowed_tools ${JSON.stringify(list)}; ~/.claude/settings.json unchanged: ${settingsAfter === settingsBefore}`);
  await sleep(5000);

  // Timeout: the brief expires and the terminal dialog takes over.
  const late = await ask('perm-4.txt', 'git rev-list --count HEAD > perm-4.txt');
  const linked = await waitFor('linked dialog', async () => (await snap()).briefs.find((brief) => brief.id === late.id)?.linked, 20_000).catch(() => null);
  const expired = await waitFor('expired', async () => {
    const brief = (await snap()).briefs.find((candidate) => candidate.id === late.id);
    return brief?.status === 'expired' ? brief : null;
  }, 150_000, 2000).catch(() => null);
  const dialog = await waitFor('claude-dialog item', async () => (await snap()).attention.find((item) => item.kind === 'claude-dialog' && item.agent_id === agent.id), 30_000).catch(() => null);
  writeFileSync(path.join(outDir, 'timeout-screen.txt'), await screenOf(agent.id));
  record('timeout-terminal', !!expired && /answer in terminal/.test(expired.reason ?? '') && !!dialog,
    `expired: ${expired?.reason ?? 'no'}; linked while open: ${linked ?? 'never'}; claude-dialog item: ${dialog?.label ?? 'none'} (timeout-screen.txt). The harness rejects it with Esc.`);
  await rawSend(agent.id, '\x1b');
  await sleep(3000);
} catch (error) {
  if (error instanceof Stop) record('permission-mode', false, error.message);
  else record('run', false, error.stack ?? String(error));
} finally {
  if (rid) sb(['session', 'discard', '--session', rid]);
  stopDaemon();
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
}
const failed = results.filter((result) => !result.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
