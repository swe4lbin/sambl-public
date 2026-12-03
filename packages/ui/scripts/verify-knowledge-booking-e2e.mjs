// Knowledge injection on the booking workspace's real knowledge (40 entries, export of 2026-10-01),
// against a real, isolated daemon with fake agents. Run once per build to compare them:
//   E2E_MODE=before SAMBL_E2E_BIN=<dir with sambl.exe/sambld.exe of main e729475> node scripts/verify-knowledge-booking-e2e.mjs
//   E2E_MODE=after  SAMBL_E2E_BIN=<dir with this branch's binaries> node scripts/verify-knowledge-booking-e2e.mjs
// Its daemon listens on SAMBL_E2E_PORT (default 4761 before, 4762 after; never 4499). Scratch lives in
// SAMBL_SCRATCH_DIR (else %TEMP%)/sambl-knowledge-booking-e2e-<mode>.
// Setup: a multi-repo workspace shaped like booking (acme-booking and acme-web repos, verify-29681/ and
// local-dev/ beside them, every path the entries declare exists); the user adds the 40 fixture entries
// with `knowledge add` (oldest verification first, so the newest-first order holds; kn-74492 flagged
// stale as in the export; ids are renumbered, reports map them back by title). Three plans, one stage
// each, dispatch to fake agents that record their argv (the worker brief):
//   implementor (acme-booking) whose spec names Karma specs and src/test.ts,
//   verify (acme-booking) browser-checking the admin calendar with screenshots,
//   implementor (acme-web) about a Prisma migration.
// Both modes read the knowledge block from the recorded briefs. The after mode also runs `knowledge
// preview` per stage (and compares it with the brief), `knowledge lint`, the knowledge-size item (CLI
// and the needs-you card), the duplicate hint on a near copy of kn-77741, and plan-scoped entries
// (invisible to a sibling plan; retired or reviewed when their plan lands).
// Output: VERIFY_OUT (default docs/verification/knowledge-booking-e2e/<mode>/).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';

const MODE = process.env.E2E_MODE ?? 'after';
if (!['before', 'after'].includes(MODE)) throw new Error(`E2E_MODE must be before or after, not ${MODE}`);
const AFTER = MODE === 'after';
const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? `../../docs/verification/knowledge-booking-e2e/${MODE}`);
const PORT = Number(process.env.SAMBL_E2E_PORT ?? (AFTER ? 4762 : 4761));
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.SAMBL_SCRATCH_DIR ?? process.env.TEMP, `sambl-knowledge-booking-e2e-${MODE}`);
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const ARGV = path.join(SCRATCH, 'argv');
const WS = path.join(SCRATCH, 'booking');
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
mkdirSync(outDir, { recursive: true });

const FIXTURE = JSON.parse(readFileSync(path.resolve(root, '../daemon/src/knowledge_booking.fixture.json'), 'utf8'));
const byTitle = new Map(FIXTURE.map((entry) => [entry.title, entry]));
const fixture = (id) => FIXTURE.find((entry) => entry.id === id);

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

// ---------------------------------------------------------------- processes
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq 'claude.exe' -or $_.Name -eq 'omp.exe') -and $_.ExecutablePath -like '*sambl-knowledge-booking-e2e-${MODE}*' } | Select-Object ProcessId`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); for (const p of fakeAgents()) killTree(p.ProcessId); };

/** A session that never exits on its own; records its argv and Sambl ids (fields split by U+001E). */
const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    if let Ok(dir) = std::env::var("E2E_ARGV_DIR") {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut text = String::new();
        for key in ["SAMBL_RUN_ID", "SAMBL_AGENT_ID", "SAMBL_ATTEMPT_ID"] {
            text.push_str(&format!("{}={}\\u{1e}", key, std::env::var(key).unwrap_or_default()));
        }
        for arg in std::env::args() { text.push_str(&arg); text.push('\\u{1e}'); }
        let _ = std::fs::write(format!("{}/{}-{}.txt", dir, nanos, std::process::id()), text);
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        if line.is_err() { break; }
    }
    loop { std::thread::park(); }
}
`;
function launches() {
  if (!existsSync(ARGV)) return [];
  return readdirSync(ARGV).sort().map((file) => {
    const fields = readFileSync(path.join(ARGV, file), 'utf8').split('\u001e');
    const ids = Object.fromEntries(fields.slice(0, 3).map((field) => field.split('=')));
    return { run: ids.SAMBL_RUN_ID, agent: ids.SAMBL_AGENT_ID, attempt: ids.SAMBL_ATTEMPT_ID, text: fields.slice(3).join('\n') };
  });
}
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};C:\\Windows\\System32;${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  env.E2E_ARGV_DIR = ARGV;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', WS, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const snap = async () => (await fetch(`${DAEMON}/snapshot?full=1`)).json();
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
function sb(args, extraEnv = {}, input) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { cwd: WS, env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, ...extraEnv }, encoding: 'utf8', input, stdio: [input == null ? 'ignore' : 'pipe', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const kn = (args, input, env = {}) => sb(['workspace', 'knowledge', ...args, ...(env.SAMBL_RUN_ID ? [] : ['--root', WS])], env, input);
function knJson(args) {
  const res = kn(args);
  if (!res.ok) throw new Error(`sambl workspace knowledge ${args.join(' ')}: ${res.out}`);
  return JSON.parse(res.out);
}
async function rpc(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, out: JSON.stringify(body.result) };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
function writeFiles(dir, files) {
  for (const [file, body] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    writeFileSync(path.join(dir, file), body);
  }
}
function initRepo(dir, files) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'knowledge-booking-e2e');
  git(dir, 'config', 'user.email', 'knowledge-booking-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  writeFiles(dir, files);
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'init');
}

// ---------------------------------------------------------------- block metrics
/** The knowledge block of a brief: from its header to the propose line. */
function blockOf(brief) {
  const start = brief.indexOf('Workspace knowledge for ');
  if (start < 0) return '';
  const end = brief.indexOf('If you had to discover', start);
  return brief.slice(start, end < 0 ? undefined : end).trimEnd();
}
const fixtureId = (title) => byTitle.get(title)?.id ?? `?${title}`;
/** Counts of a block in either format (Also: line at e729475, index since 10fa161). */
function metrics(block, entries) {
  const titleOf = new Map(entries.map((entry) => [entry.id, entry.title]));
  const lines = block.split('\n');
  const total = Number((lines[0].match(/; (\d+) entr/) ?? [])[1] ?? 0);
  const indexAt = lines.findIndex((line) => /^Index of the other|^Also: |^\d+ more entries/.test(line));
  const bodyLines = indexAt < 0 ? lines : lines.slice(0, indexAt);
  const ids = (text) => [...text.matchAll(/\[(kn-\d+)\]/g)].map((m) => m[1]);
  const full = bodyLines.flatMap((line) => (/^- \[kn-\d+\]/.test(line) ? ids(line).slice(0, 1) : []));
  const rest = indexAt < 0 ? [] : lines.slice(indexAt);
  const listed = rest.flatMap((line) => (/^- \[kn-\d+\]|^Also: /.test(line) ? ids(line) : []));
  const counted = Number((block.match(/(\d+) more entries: sambl workspace knowledge show/) ?? [])[1] ?? 0);
  const bodyChars = [...bodyLines.join('\n')].length;
  return {
    applicable: total,
    full: full.length,
    listed: listed.length,
    counted,
    complete: full.length + listed.length === total && counted === 0,
    body_chars: bodyChars,
    block_chars: [...block].length,
    full_entries: full.map((id) => `${fixtureId(titleOf.get(id))} ${titleOf.get(id)}`),
    listed_entries: listed.map((id) => fixtureId(titleOf.get(id))),
  };
}

// ---------------------------------------------------------------- setup
log(`${MODE}: scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, ARGV, WT_ROOT]) mkdirSync(dir, { recursive: true });
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
initRepo(path.join(WS, 'acme-booking'), {
  'package.json': '{ "name": "acme-booking", "scripts": { "test": "ng test" } }\n',
  'karma.conf.js': '// karma\n',
  'src/test.ts': '// loads every spec\n',
  'src/app/components/admin-top-bar/admin-top-bar.component.html': '<nav></nav>\n',
  'src/app/components/booking-manager/booking-manager.page.ts': '// manager\n',
  'src/app/pages/all-bookings/all-bookings.page.ts': '// all bookings\n',
  'src/app/pages/sign-in/sign-in.page.ts': '// sign in\n',
  'src/app/services/app-settings.service.ts': '// settings\n',
  'src/app/pages/admin/calendar/calendar.page.ts': '// admin calendar\n',
});
initRepo(path.join(WS, 'acme-web'), { 'package.json': '{ "name": "acme-web", "scripts": { "test": "jest" } }\n', 'prisma/schema.prisma': '// schema\n' });
writeFiles(WS, { 'verify-29681/lib.cjs': '// lib\n', 'verify-29681/admin.cjs': '// admin\n', 'local-dev/dev.cjs': '// dev\n' });

process.on('exit', () => { try { stopDaemon(); } catch { /* best effort */ } });
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude', auto_accept_knowledge: false };
const STAGES = {
  karma: {
    plan: 'Acme-booking Karma specs', kind: 'implementor', repos: ['acme-booking'], title: 'Fix the acme-booking Karma specs that fail to load',
    spec: 'The admin-capabilities Karma specs fail to load: src/test.ts loads every *.spec.ts through require.context, and the new booking-manager specs import a module that is missing in the test build. Fix src/test.ts and the failing specs in acme-booking, then run the Karma specs headless and report the spec counts.',
  },
  calendar: {
    plan: 'Admin calendar check', kind: 'verify', repos: ['acme-booking'], title: 'Browser-check the admin calendar with screenshots',
    spec: 'Open the admin calendar in a browser against the local stack as an admin, check the week view, the day view and the booking drawer, and take screenshots of each at desktop and phone widths for the report.',
  },
  prisma: {
    plan: 'Acme-web booking holds', kind: 'implementor', repos: ['acme-web'], title: 'Prisma migration for booking holds',
    spec: 'Add a Prisma migration in acme-web that creates the booking_holds table (prisma/schema.prisma), regenerate the Prisma client, and run the acme-web tests.',
  },
};

// Plans first (the workspace exists once a plan names it), stages after the import.
const plans = {};
for (const [key, stage] of Object.entries(STAGES)) {
  const made = sb(['plan', 'create', '--title', stage.plan, '--root', WS]);
  const run = (made.out.match(/\b(run-\d+)\b/) ?? [])[1];
  if (!run) throw new Error(`plan create: ${made.out}`);
  plans[key] = { run };
}

// The fixture through `knowledge add`, oldest verification first.
const imported = new Map(); // fixture id -> new id
const importNotes = [];
for (const entry of [...FIXTURE].sort((a, b) => Number(a.verified_at) - Number(b.verified_at))) {
  const args = ['add', '--section', entry.section, '--title', entry.title, '--body', '-'];
  for (const p of entry.paths ?? []) args.push('--path', p);
  if (entry.repos?.length) args.push('--repos', entry.repos.join(','));
  for (const [flag, key] of [['--change-only', 'change_only'], ['--affected', 'affected'], ['--hotfix', 'hotfix'], ['--full', 'full']]) {
    for (const command of entry.test_commands?.[key] ?? []) args.push(flag, command);
  }
  const added = kn(args, entry.body);
  if (!added.ok) throw new Error(`add ${entry.id}: ${added.out}`);
  await sleep(20);
  const made = (await snap()).knowledge.find((item) => item.title === entry.title && item.status === 'active');
  if (!made) throw new Error(`add ${entry.id}: not in the snapshot (${added.out})`);
  imported.set(entry.id, made.id);
  if (entry.stale) {
    const flagged = kn(['flag', made.id, '--reason', entry.stale.reason]);
    if (!flagged.ok) throw new Error(`flag ${entry.id}: ${flagged.out}`);
  }
  if (entry.origin) importNotes.push(`${entry.id} was pending landing on ${entry.origin.run_id} in booking; imported as a plain active entry`);
}
const newId = (id) => imported.get(id);
log(`imported ${imported.size} entries`);

// One stage per plan, so all three dispatch at once.
for (const [key, stage] of Object.entries(STAGES)) {
  const run = plans[key].run;
  const set = await rpc({ kind: 'run-set-settings', run_id: run, settings: SETTINGS });
  if (!set.ok) throw new Error(`${key} run-set-settings: ${set.out}`);
  // No Verify plan stage (set after the settings, which replace testing): the imported test commands
  // would run npm in the scratch repos, and plan A must land.
  const testing = sb(['plan', 'testing', '--run', run, '--final-verification', 'none']);
  if (!testing.ok) log(`plan testing ${run}: ${testing.out}`);
  const added = await rpc({ kind: 'plan-add-stage', run_id: run, stage_kind: stage.kind, title: stage.title, spec: stage.spec, after: null, as_proposed: false, parallel_group: null, repos: stage.repos });
  if (!added.ok) throw new Error(`${key} plan-add-stage: ${added.out}`);
}
for (const [key, plan] of Object.entries(plans)) {
  const attempt = await waitFor(`${key} worker`, async () => (await snap()).attempts.find((a) => a.run_id === plan.run && a.status === 'running' && a.agent_id), 90_000);
  plan.attempt = attempt;
  plan.stage = attempt.stage_id;
  plan.env = { SAMBL_RUN_ID: plan.run, SAMBL_AGENT_ID: attempt.agent_id, SAMBL_ATTEMPT_ID: attempt.id };
  plan.brief = (await waitFor(`${key} brief`, async () => launches().find((l) => l.attempt === attempt.id), 30_000)).text;
}
log(`dispatched ${Object.values(plans).map((p) => `${p.run}/${p.attempt.id}`).join(', ')}`);

// ---------------------------------------------------------------- briefs (both modes)
const entries = (await snap()).knowledge;
const report = { mode: MODE, port: PORT, imported: Object.fromEntries(imported), import_notes: importNotes, stages: {}, checks: {} };
for (const [key, plan] of Object.entries(plans)) {
  const block = blockOf(plan.brief);
  writeFileSync(path.join(outDir, `${key}-brief-block.txt`), `${block}\n`);
  const m = metrics(block, entries);
  report.stages[key] = { run: plan.run, stage: plan.stage, brief: m };
  record(`${key}-brief`, block.length > 0, `${m.full} in full, ${m.listed} listed, ${m.counted} only counted of ${m.applicable}; bodies ${m.body_chars} chars, block ${m.block_chars}; complete ${m.complete ? 'yes' : 'no'}`);
}

let browser;
let server;
try {
  if (!AFTER) {
    const lint = kn(['lint']);
    report.checks.lint = lint.out;
    const size = (await snap()).attention.find((item) => item.kind === 'knowledge-size');
    report.checks.size_item = size?.label ?? null;
    record('before-has-no-lint', !lint.ok, lint.out.split('\n')[0]);
    record('before-has-no-size-item', !size, size?.label ?? 'no knowledge-size item');
  } else {
    // ------------------------------------------------------------ preview per stage
    for (const [key, plan] of Object.entries(plans)) {
      const text = kn(['preview', '--run', plan.run, '--stage', plan.stage]);
      const json = knJson(['preview', '--run', plan.run, '--stage', plan.stage, '--json']);
      writeFileSync(path.join(outDir, `${key}-preview.txt`), `${text.out}\n`);
      const titleOf = new Map(entries.map((entry) => [entry.id, entry.title]));
      const shown = json.entries.filter((e) => e.full).map((e) => `${fixtureId(titleOf.get(e.id))} ${e.tier}${e.stale ? ', stale' : ''}: ${e.section}: ${titleOf.get(e.id)}`);
      const indexIds = json.entries.filter((e) => !e.full).map((e) => e.id);
      const inIndex = indexIds.filter((id) => json.block.includes(`- [${id}]`));
      const sameAsBrief = blockOf(plan.brief) === blockOf(json.block + '\nIf you had to discover');
      report.stages[key].preview = {
        full: json.full, index_only: json.index_only, body_chars: json.body_chars, body_cap: json.body_cap,
        index_chars: json.index_chars, index_cap: json.index_cap, applicable: json.entries.length,
        complete: json.full + inIndex.length === json.entries.length, full_entries: shown,
        tiers: json.entries.map((e) => `${fixtureId(titleOf.get(e.id))} ${e.full ? 'full ' : 'index'} ${e.tier}${e.stale ? ', stale' : ''}`),
        same_as_brief: sameAsBrief,
        // Why each entry in full is there (reason, score, top words; since run-79406's fixes stage).
        reasons: json.entries.filter((e) => e.full).map((e) => `${fixtureId(titleOf.get(e.id))} ${e.tier}: ${e.reason ?? ''}`),
        text_has_reasons: json.entries.filter((e) => e.full && e.reason).every((e) => text.out.includes(`${e.id} full  ${e.tier}: ${e.section} (${e.reason})`)),
      };
      const p = report.stages[key].preview;
      record(`${key}-preview`, text.ok && p.complete && sameAsBrief,
        `${p.full} in full (${p.body_chars}/${p.body_cap}), ${p.index_only} index-only (${p.index_chars}/${p.index_cap}), index complete ${p.complete ? 'yes' : 'no'}, block equals the dispatched brief's: ${sameAsBrief}`);
    }

    // ------------------------------------------------------------ fixes stage: plurals, repo-in-title links, reasons
    // REPORT.md findings 1-3: the acme-web stage names acme-web, so its acme-web-titled entries are linked (the
    // test entry and the CRLF warning in full, not the acme-booking Karma one); the calendar stage names
    // no repo and keeps its similar entries; every full entry says why.
    const fullOf = (key) => new Set(report.stages[key].preview.full_entries.map((line) => line.split(' ')[0]));
    const prismaFull = fullOf('prisma');
    record('prisma-gets-acme-web-entries', prismaFull.has('kn-77795') && prismaFull.has('kn-77908') && !prismaFull.has('kn-74498'), [...prismaFull].join(', '));
    const calendarFull = fullOf('calendar');
    record('calendar-keeps-similar', ['kn-77847', 'kn-77765', 'kn-77805', 'kn-77722'].every((id) => calendarFull.has(id)) && !calendarFull.has('kn-74498'), [...calendarFull].join(', '));
    record('preview-reasons', Object.values(report.stages).every((stage) => stage.preview.text_has_reasons && stage.preview.reasons.every((line) => !line.endsWith(': '))),
      report.stages.prisma.preview.reasons.join(' | '));

    // ------------------------------------------------------------ lint on the fixture
    const lint = kn(['lint']);
    writeFileSync(path.join(outDir, 'lint.txt'), `${lint.out}\n`);
    const lintJson = knJson(['lint', '--json']);
    report.checks.lint = lintJson;
    record('lint', lint.ok && lintJson.active === 40, `${lintJson.active} active; ${lintJson.duplicates.length} duplicate group(s), ${lintJson.dated.length} dated, ${lintJson.long.length} long, ${lintJson.unlinked.length} unlinked, ${lintJson.stale.length} stale, ${lintJson.never_full.length} never shown in full of ${lintJson.briefs} brief(s), ${(lintJson.missing_repos ?? []).length} missing --repos`);
    // Finding 10: the never-shown advice once in the heading; --json keeps each detail.
    const missingRepos = (lintJson.missing_repos ?? []).map((item) => fixtureId(entries.find((e) => e.id === item.id)?.title));
    record('lint-text', !lint.out.includes('only in the index of every worker brief') && lintJson.never_full.every((item) => item.detail.length > 0) && missingRepos.includes('kn-77908'),
      `${lint.out.length} chars (13,699 at a072ea1); missing --repos: ${missingRepos.join(', ')}`);

    // ------------------------------------------------------------ size item
    const size = await waitFor('knowledge-size item', async () => (await snap()).attention.find((item) => item.kind === 'knowledge-size'), 10_000).catch(() => null);
    report.checks.size_item = size?.label ?? null;
    record('size-item', !!size && /40 active entries/.test(size.label), size?.label ?? 'no knowledge-size item');

    // ------------------------------------------------------------ duplicate hint on a near copy of kn-77741
    const home = fixture('kn-77741');
    // The same procedure with the first sentence reworded and the seed facts left out.
    const nearCopy = home.body
      .replace('is off in the local seed, and the local DB may lack the column', 'is switched off in the local seed data and the local DB may not have the column yet')
      .replace(/ Seed facts: .*$/, '');
    const proposed = kn(['propose', '--section', 'screenshots', '--title', 'Show the type_cards booking home locally without a DB change', '--body', '-', '--reason', 'Needed the type_cards home for screenshots.'], nearCopy, plans.calendar.env);
    writeFileSync(path.join(outDir, 'propose-near-copy.txt'), `${proposed.out}\n`);
    const held = ((await snap()).knowledge_proposals ?? []).find((p) => p.title === 'Show the type_cards booking home locally without a DB change');
    const dupes = (held?.possible_duplicates ?? []).map((id) => fixtureId(entries.find((e) => e.id === id)?.title));
    report.checks.duplicate = { output: proposed.out, possible_duplicates: dupes };
    // Finding 4: --replace/--retire only for the twin (87%); kn-77691 (32%) and kn-77723 (18%, in lint's
    // group of kn-77741) get a check line.
    record('duplicate-hint', proposed.ok && dupes.includes('kn-77741') && dupes.includes('kn-77723') && proposed.out.includes(`--replace ${newId('kn-77741')}`)
      && !proposed.out.includes('--retire') && proposed.out.includes('check whether it covers the same thing'),
      `possible_duplicates ${JSON.stringify(dupes)}; sambl printed: ${proposed.out.replace(/\n/g, ' | ')}`);
    if (held) kn(['reject', held.id, '--note', 'near copy for the e2e check']);

    // ------------------------------------------------------------ plan-scoped entries
    const A = plans.karma;
    const B = plans.calendar;
    const retireBody = 'Until this plan lands, the booking-manager specs need the HoldsService stub from src/testing/holds.stub.ts; run them with ng test --include src/app/components/booking-manager.';
    const scopedProp = kn(['propose', '--section', 'test', '--title', 'Booking-manager spec stub (this plan only)', '--body', retireBody, '--reason', 'Only on this branch.', '--path', 'acme-booking/src/test.ts', '--plan', A.run, '--on-land', 'retire'], undefined, A.env);
    const kp = (scopedProp.out.match(/\b(kp-\d+)\b/) ?? [])[1];
    const accepted = kp ? kn(['accept', kp]) : { ok: false, out: scopedProp.out };
    const added = kn(['add', '--section', 'run', '--title', 'Walk the holds drawer (this plan only)', '--body', 'Open /admin/calendar, click a booking, then Hold in the drawer; the holds drawer exists only on this plan branch until it lands.', '--plan', A.run]);
    const s1 = await snap();
    const retireEntry = s1.knowledge.find((e) => e.title === 'Booking-manager spec stub (this plan only)');
    const reviewEntry = s1.knowledge.find((e) => e.title === 'Walk the holds drawer (this plan only)');
    record('scoped-written', scopedProp.ok && accepted.ok && added.ok && retireEntry?.scope?.run_id === A.run && retireEntry?.scope?.on_land === 'retire' && reviewEntry?.scope?.on_land === 'review',
      `propose: ${scopedProp.out.split('\n')[0]}; accept: ${accepted.out.split('\n')[0]}; add: ${added.out.split('\n')[0]}; scopes ${JSON.stringify(retireEntry?.scope)} ${JSON.stringify(reviewEntry?.scope)}`);
    const previewA = knJson(['preview', '--run', A.run, '--stage', A.stage, '--json']);
    const previewB = knJson(['preview', '--run', B.run, '--stage', B.stage, '--json']);
    const ids = [retireEntry?.id, reviewEntry?.id];
    const inA = ids.filter((id) => previewA.block.includes(`[${id}]`));
    const inB = ids.filter((id) => previewB.block.includes(`[${id}]`));
    const showB = kn(['show'], undefined, B.env).out;
    const showBAll = kn(['show', '--all'], undefined, B.env).out;
    const replaceB = kn(['propose', '--replace', reviewEntry?.id, '--body', 'Sibling rewrite.', '--reason', 'try', '--path', 'acme-booking/src/test.ts'], undefined, B.env);
    writeFileSync(path.join(outDir, 'scoped-preview-a.txt'), `${kn(['preview', '--run', A.run, '--stage', A.stage]).out}\n`);
    record('scoped-visibility', inA.length === 2 && inB.length === 0 && !ids.some((id) => showB.includes(`[${id}]`)) && ids.every((id) => showBAll.includes(`[${id}]`)) && !replaceB.ok,
      `plan A preview has ${inA.length}/2 (${/PLAN run-\d+/.test(previewA.block) ? 'labelled PLAN' : 'unlabelled'}); sibling preview ${inB.length}, sibling show ${ids.filter((id) => showB.includes(`[${id}]`)).length}, sibling show --all ${ids.filter((id) => showBAll.includes(`[${id}]`)).length}; sibling --replace: ${replaceB.ok ? 'ACCEPTED' : 'refused'} (${replaceB.out.split('\n')[0]})`);

    // Land plan A: a commit in the worker's acme-booking checkout, worker done, plan land.
    const checkout = A.attempt.worktree?.repos?.find((r) => r.repo === 'acme-booking')?.path ?? A.attempt.worktree?.path;
    writeFiles(checkout, { 'src/testing/holds.stub.ts': 'export const holdsStub = {};\n' });
    git(checkout, 'add', '.');
    git(checkout, '-c', 'user.name=e2e', '-c', 'user.email=e2e@example.invalid', 'commit', '-q', '-m', 'holds stub');
    const done = sb(['worker', 'done', '--attempt', A.attempt.id, '--outcome', 'succeeded', '--summary', 'Specs load again. Deferred to final verification: none.'], A.env);
    const settled = await waitFor('plan A attempt settled', async () => {
      const attempt = (await snap()).attempts.find((a) => a.id === A.attempt.id);
      return attempt?.status !== 'running' && attempt;
    }, 60_000).catch(() => null);
    // Stages the daemon adds after the last one (a Verify plan check, a review) finish the same way.
    const extra = [];
    for (let round = 0; round < 5; round++) {
      await sleep(2_000);
      const s = await snap();
      const running = s.attempts.filter((a) => a.run_id === A.run && a.status === 'running' && a.agent_id);
      if (!running.length) break;
      for (const a of running) {
        const stage = (s.stages ?? []).find((st) => st.id === a.stage_id);
        extra.push(`${a.id} (${stage?.kind ?? '?'} "${stage?.title ?? a.stage_id}")`);
        sb(['worker', 'done', '--attempt', a.id, '--outcome', 'succeeded', '--summary', 'Checked. Deferred to final verification: none.'], { SAMBL_RUN_ID: A.run, SAMBL_AGENT_ID: a.agent_id, SAMBL_ATTEMPT_ID: a.id });
      }
    }
    report.checks.extra_attempts = extra;
    { const s = await snap(); writeFileSync(path.join(outDir, 'plan-a-before-land.json'), JSON.stringify({ attempts: s.attempts.filter((a) => a.run_id === A.run), run: s.runs.find((r) => r.id === A.run), stages: s.stages }, null, 2)); }
    const landing = await waitFor('plan A branch gained the commit', async () => {
      const lp = await rpc({ kind: 'run-land-preview', run_id: A.run, repos: null });
      const value = lp.ok ? JSON.parse(lp.out) : null;
      return value?.repos?.some((r) => r.commits.length > 0) && value;
    }, 60_000).catch(() => null);
    writeFileSync(path.join(outDir, 'landing-preview-a.json'), `${JSON.stringify(landing, null, 2)}\n`);
    const expects = (landing?.repos ?? []).flatMap((r) => ['--expect', `${r.repo}=${r.base_sha}..${r.plan_sha}`]);
    const land = sb(['plan', 'land', '--run', A.run, ...expects]);
    const landed = await waitFor('plan A landed', async () => {
      const run = (await snap()).runs.find((r) => r.id === A.run);
      return run?.branches?.some((b) => b.landed) && run;
    }, 60_000).catch(() => null);
    const s2 = await waitFor('scoped retire', async () => {
      const s = await snap();
      return s.knowledge.find((e) => e.id === retireEntry?.id)?.status === 'retired' && s;
    }, 30_000).catch(async () => snap());
    const retiredNow = s2.knowledge.find((e) => e.id === retireEntry?.id);
    const reviewNow = s2.knowledge.find((e) => e.id === reviewEntry?.id);
    const review = kn(['review', '--run', A.run, '--json']);
    writeFileSync(path.join(outDir, 'landing-review-a.json'), `${review.out}\n`);
    const reviewText = kn(['review', '--run', A.run]).out;
    writeFileSync(path.join(outDir, 'landing-review-a.txt'), `${reviewText}\n`);
    record('scoped-land', done.ok && land.ok && !!landed && retiredNow?.status === 'retired' && reviewNow?.status === 'active' && review.out.includes(reviewEntry?.id ?? '-'),
      `worker done: ${done.out.split('\n')[0]} (attempt ${settled?.status}); later attempts finished: ${extra.join(', ') || 'none'}; land: ${land.out.split('\n')[0]}; on-land retire entry ${retiredNow?.status} (${retiredNow?.retired_reason ?? 'no reason'}); on-land review entry ${reviewNow?.status}, in A's landing review: ${review.out.includes(reviewEntry?.id ?? '-')}`);
    report.checks.scoped = { retire: retiredNow, review: reviewNow, review_text: reviewText };

    // ------------------------------------------------------------ the size item in the UI
    if (existsSync(path.join(root, 'dist', 'index.html'))) {
      const { chromium } = await import('playwright-core');
      const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
      server = createServer(async (req, res) => {
        try {
          let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
          if (p === '/') p = '/index.html';
          const data = await readFile(path.join(root, 'dist', p.slice(1)));
          res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
          res.end(data);
        } catch { res.writeHead(404); res.end(); }
      });
      await new Promise((r) => server.listen(0, '127.0.0.1', r));
      const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
      browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
      const page = await (await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 900 } })).newPage();
      await page.goto(`http://127.0.0.1:${server.address().port}/?daemon=${DAEMON}`);
      await page.waitForSelector('.side');
      if (!(await page.locator('.needs-drawer, [role="dialog"].needs').count())) await page.locator('.need-pill:visible').first().evaluate((el) => el.click());
      const card = page.locator('.need-card[data-attention-kind="knowledge-size"]');
      await card.waitFor({ timeout: 10_000 });
      await card.screenshot({ path: path.join(outDir, 'size-item-card.png') });
      await page.screenshot({ path: path.join(outDir, 'needs-drawer.png') });
      const text = (await card.textContent()) ?? '';
      record('size-item-card', /40 active entries/.test(text) && /lint/.test(text), text.trim().replace(/\s+/g, ' ').slice(0, 300));
    } else {
      record('size-item-card', false, 'packages/ui/dist missing: run pnpm build first');
    }
  }
} catch (error) {
  record('script', false, error.stack ?? String(error));
} finally {
  report.results = results;
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(report, null, 2));
  await browser?.close().catch(() => {});
  server?.close();
  stopDaemon();
}
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
