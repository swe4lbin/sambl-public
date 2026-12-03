// Smoke run of the real iOS build in the iOS Simulator on the Mac mini (ADR-010 section 3, step 4):
// an isolated sambld on this PC (never :4499, test mode, no agents) with remote access on a loopback
// port, an ssh reverse tunnel that makes it 127.0.0.1:<port> on the Mac, and a simulator of its own
// that installs the Release simulator build, pairs through the sambl://pair deep link and opens each
// tab, a plan and a brief through deep links. Shots come back from `xcrun simctl io screenshot`.
// Then it taps through a plan chat's Attach sheet with XCUITest (scripts/ios-ui-tests: a UI-test
// bundle built on the Mac in seconds that drives the installed app by bundle id) and checks that
// Photo library brings up the system photo picker and Files the document picker (Camera is only
// checked to be offered: the simulator has none, and expo-image-picker aborts the app there).
//
//   node apps/mobile/scripts/mac-ios-build.mjs --simulator --keep     (the build, kept on the Mac)
//   node apps/mobile/scripts/verify-ios-simulator-smoke.mjs [--host mac] [--ssh ssh]
//
// It runs mac-ios-build.mjs --simulator --keep itself when no kept build of HEAD is on the Mac
// (--build forces it), and removes the kept folder at the end unless --keep. The simulator
// (named sambl-smoke-<pid>) is created for the run and deleted afterwards; nothing else on the Mac
// changes. Shots go to MOBILE_SHOTS_OUT, else VERIFY_OUT, else docs/mobile/shots/ios-simulator.
// Scratch goes in a marked e2e folder under %TEMP% (see verify-mobile-web-e2e.mjs).
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { authHeaders, freePort } from '../../../packages/ui/scripts/lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from '../../../packages/ui/scripts/lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '../../..');
const args = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : fallback;
};
const HOST = opt('--host', process.env.SAMBL_MAC_HOST || 'mac');
const SSH = opt('--ssh', process.env.SAMBL_MAC_SSH || 'ssh');
const outDir = path.resolve(process.env.MOBILE_SHOTS_OUT ?? process.env.VERIFY_OUT ?? path.join(repoRoot, 'docs/mobile/shots/ios-simulator'));
const BIN = path.resolve(process.env.SAMBL_E2E_BIN ?? path.join(repoRoot, 'target/debug'));
const SCRATCH = mkdtempSync(path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-ios-smoke-'));
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
const REPO = path.join(SCRATCH, 'acme-web');
const UI_DIR = path.join(SCRATCH, 'no-ui');
const PORT = await freePort();
const REMOTE_PORT = await freePort();
if ([PORT, REMOTE_PORT].includes(4499)) throw new Error('refusing to use the live daemon port 4499');
const MAC_PORT = 47000 + Math.floor(Math.random() * 2000);
const DAEMON = `http://127.0.0.1:${PORT}`;
const PUBLIC_URL = 'https://e2e-desk.tail0000.ts.net';
const SIM = `sambl-smoke-${process.pid}`;

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
async function waitFor(label, fn, timeout = 20_000, every = 500) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try {
      last = await fn();
      if (last) return last;
    } catch (error) {
      last = error;
    }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}

/** Runs one command on the Mac; throws with its output when it fails unless `ok` is set. */
function mac(cmd, { ok = false, input } = {}) {
  const r = spawnSync(SSH, ['-o', 'BatchMode=yes', HOST, cmd], { encoding: input ? undefined : 'utf8', input, maxBuffer: 64 << 20, windowsHide: true });
  if (r.status !== 0 && !ok) throw new Error(`on the Mac: ${cmd}\n${r.stdout ?? ''}${r.stderr ?? ''}`);
  return r;
}

const sha = execFileSync('git', ['rev-parse', '--short=12', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).trim();
const run = (process.env.SAMBL_RUN_ID || 'manual').replace(/[^A-Za-z0-9-]/g, '');
const REL = `sambl/${run}/mobile-${sha}-simulator`;
const APP_GLOB = `~/${REL}/apps/mobile/build/Build/Products/Release-iphonesimulator/*.app`;

// ---------------------------------------------------------------- the isolated daemon
const git = (dir, ...a) => execFileSync('git', ['-C', dir, ...a], { stdio: 'ignore' });
let daemon = null;
let tunnel = null;
let simCreated = false;
async function must(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: authHeaders(DATA, { 'content-type': 'application/json' }), body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json().catch(() => null);
  if (!res.ok || !body || body.error) throw new Error(`${params.kind}: ${res.status} ${JSON.stringify(body?.error ?? body)}`);
  return body.result;
}

let failedEarly = null;
try {
  mkdirSync(outDir, { recursive: true });
  if (!existsSync(path.join(BIN, 'sambld.exe'))) throw new Error(`no sambld.exe in ${BIN}: cargo build -p sambl-daemon, or set SAMBL_E2E_BIN`);

  // The build, unless HEAD's is kept on the Mac.
  const kept = mac(`ls -d ${APP_GLOB}`, { ok: true }).status === 0;
  if (args.includes('--build') || !kept) {
    log(`no kept simulator build of ${sha} on the Mac: building it`);
    const b = spawnSync(process.execPath, [path.join(here, 'mac-ios-build.mjs'), '--simulator', '--keep', '--host', HOST, '--ssh', SSH], { cwd: repoRoot, stdio: 'inherit' });
    if (b.status !== 0) throw new Error('mac-ios-build.mjs --simulator failed');
  }

  log(`scratch ${SCRATCH}; daemon ${DAEMON}; remote 127.0.0.1:${REMOTE_PORT}, on the Mac 127.0.0.1:${MAC_PORT}; shots ${outDir}`);
  for (const dir of [DATA, WT_ROOT, UI_DIR, REPO]) mkdirSync(dir, { recursive: true });
  markE2eScratch(SCRATCH);
  git(REPO, 'init', '-q', '-b', 'main');
  git(REPO, '-c', 'user.name=ios-smoke', '-c', 'user.email=ios-smoke@example.invalid', 'commit', '-q', '--allow-empty', '-m', 'init');
  const base = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('SAMBL_') && !k.startsWith('CLAUDE_CODE') && k !== 'CLAUDECODE'));
  const env = assertIsolatedDaemonEnv({ ...base, SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT, SAMBL_UI_DIR: UI_DIR, SAMBL_TEST_MODE: '1', SAMBL_TEST_NAME: 'verify-ios-simulator-smoke', CLAUDE_CONFIG_DIR: path.join(SCRATCH, 'claude-config') });
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  daemon = spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, stdio: ['ignore', out, out], windowsHide: true });
  await waitFor('daemon', async () => (await fetch(`${DAEMON}/health`)).ok && existsSync(path.join(DATA, 'daemon-token')), 30_000);
  await must({ kind: 'remote-set-settings', settings: { enabled: true, listen: `127.0.0.1:${REMOTE_PORT}`, public_url: PUBLIC_URL } });
  await waitFor('remote listener', async () => (await must({ kind: 'remote-status' })).listening, 15_000);

  // Something to show: a plan with a blocking brief.
  await must({ kind: 'run-create', name: 'Billing ledger', root: REPO });
  const snapshot = await (await fetch(`${DAEMON}/snapshot?full=1`, { headers: authHeaders(DATA) })).json();
  const runId = snapshot.runs.find((r) => r.title === 'Billing ledger')?.id;
  const brief = await must({ kind: 'brief-create', run_id: runId, from: 'orchestrator', to: 'user', urgency: 'blocking', title: 'Ship the ledger export today?' });

  // The tunnel: the Mac's 127.0.0.1:MAC_PORT is the remote listener.
  const tlog = createWriteStream(path.join(SCRATCH, 'tunnel.log'));
  tunnel = spawn(SSH, ['-o', 'BatchMode=yes', '-o', 'ExitOnForwardFailure=yes', '-o', 'ServerAliveInterval=15', '-N', '-R', `127.0.0.1:${MAC_PORT}:127.0.0.1:${REMOTE_PORT}`, HOST], { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  tunnel.stdout.pipe(tlog);
  tunnel.stderr.pipe(tlog);
  await waitFor('tunnel', () => mac(`curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:${MAC_PORT}/remote/whoami`, { ok: true }).stdout?.trim() === '401', 20_000);
  record('t1-tunnel', true, `the remote listener answers on the Mac (401 without a token)`);

  // The simulator: our own, so nothing another workspace runs is touched.
  const runtimes = JSON.parse(mac('xcrun simctl list runtimes -j available').stdout).runtimes.filter((r) => r.platform === 'iOS' && r.isAvailable);
  const runtime = runtimes.sort((a, b) => b.version.localeCompare(a.version, undefined, { numeric: true }))[0];
  const types = runtime.supportedDeviceTypes.filter((t) => /^iPhone \d+( Pro)?$/.test(t.name));
  const type = types[types.length - 1] ?? runtime.supportedDeviceTypes.find((t) => t.productFamily === 'iPhone');
  const udid = mac(`xcrun simctl create ${SIM} '${type.identifier}' '${runtime.identifier}'`).stdout.trim();
  simCreated = udid;
  log(`simulator ${SIM}: ${type.name}, iOS ${runtime.version}`);
  const bundleId = mac(`plutil -extract CFBundleIdentifier raw -o - ${APP_GLOB}/Info.plist`).stdout.trim();
  mac(`xcrun simctl boot ${udid} && xcrun simctl bootstatus ${udid} -b >/dev/null`);
  // simctl openurl of a custom scheme asks "Open in Sambl?" and waits for a tap. Approving the
  // scheme for the simulator's bridge in its preferences skips that: through the booted
  // simulator's own defaults (a file written before the first boot is ignored; iOS 27.2).
  mac(`xcrun simctl spawn ${udid} defaults write com.apple.launchservices.schemeapproval 'com.apple.CoreSimulator.CoreSimulatorBridge-->sambl' -string ${bundleId}`);
  mac(`xcrun simctl ui ${udid} appearance dark`, { ok: true });
  mac(`xcrun simctl install ${udid} ${APP_GLOB}`);
  const shot = (name) => {
    const r = mac(`f=$(mktemp -t sambl-shot); xcrun simctl io ${udid} screenshot --type=png "$f" >/dev/null 2>&1 && cat "$f"; rm -f "$f"`, { input: Buffer.alloc(0) });
    writeFileSync(path.join(outDir, `${name}.png`), r.stdout);
    return r.stdout.length;
  };
  const openUrl = async (url, settle = 4000) => {
    mac(`xcrun simctl openurl ${udid} '${url}'`);
    await sleep(settle);
  };

  // l1: launch: the app opens on pairing.
  mac(`xcrun simctl launch ${udid} ${bundleId}`);
  await sleep(8000);
  const launched = mac(`xcrun simctl spawn ${udid} launchctl list | grep -c ${bundleId}`, { ok: true }).stdout?.trim() !== '0';
  record('l1-launch', launched && shot('ios-01-launch') > 10_000, `the app runs (${bundleId}) and shows its first screen`);

  // p1: pair through the deep link (the app pairs at once when the link has address and code).
  const pair = await must({ kind: 'remote-pair-start' });
  await openUrl(`sambl://pair?url=${encodeURIComponent(`http://127.0.0.1:${MAC_PORT}`)}&code=${pair.code}`, 8000);
  const paired = await waitFor('paired device', async () => ((await must({ kind: 'remote-status' })).devices ?? []).length > 0, 20_000).catch(() => false);
  shot('ios-02-inbox');
  record('p1-paired', paired, `the daemon lists the simulator's device: ${!!paired}`);

  // tabs, a plan, a brief.
  const tabShots = [];
  for (const [route, name] of [['chat', 'ios-03-chat'], ['plans', 'ios-04-plans'], ['agents', 'ios-05-agents'], [`plan/${runId}`, 'ios-06-plan'], [`brief/${brief.brief_id}`, 'ios-07-brief']]) {
    await openUrl(`sambl:///${route}`);
    const size = shot(name);
    tabShots.push(readFileSync(path.join(outDir, `${name}.png`)).toString('base64'));
    record(`s-${route.split('/')[0]}`, !!paired && size > 10_000, `opened sambl:///${route.replace(/\/.*/, '/…')}`);
  }
  // Each tab draws its own screen: identical shots mean the deep links went nowhere.
  const distinct = new Set(tabShots).size;
  record('s-distinct', distinct === tabShots.length, `${distinct} different screens for ${tabShots.length} deep links`);
  const seen = ((await must({ kind: 'remote-status' })).devices ?? [])[0];
  record('p2-device-used', !!seen?.last_seen, `the device's last seen time is set: ${seen?.last_seen ?? 'none'}`);

  // a1-a3: the Attach sheet's pickers, tapped for real (AttachPickerUITests.swift).
  const UIT = `$HOME/${REL}/apps/mobile/scripts/ios-ui-tests`;
  const XENV = 'export PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin; unset DEVELOPER_DIR;';
  mac(`xcrun simctl addmedia ${udid} $HOME/${REL}/apps/mobile/assets/icon.png`, { ok: true });
  log('building the UI-test bundle on the Mac');
  mac(`${XENV} cd "${UIT}" && GEM_HOME=/opt/homebrew/opt/cocoapods/libexec ruby make-project.rb >/dev/null && xcodebuild build-for-testing -project SamblUITests.xcodeproj -scheme SamblUITests -destination id=${udid} -derivedDataPath dd -quiet 2>&1 | grep -v 'ld: warning' | tail -20; ls dd/Build/Products/*.xctestrun`);
  await openUrl(`sambl:///chat/${runId}`);
  shot('ios-08-chat-thread');
  const uiTest = (name) => {
    const r = mac(`${XENV} cd "${UIT}" && mkdir -p shots && TEST_RUNNER_SAMBL_BUNDLE_ID=${bundleId} TEST_RUNNER_SAMBL_SHOT_DIR="${UIT}/shots" xcodebuild test-without-building -xctestrun dd/Build/Products/*.xctestrun -destination id=${udid} -only-testing:SamblUITests/AttachPickerUITests/${name} 2>&1`, { ok: true });
    const out = `${r.stdout ?? ''}${r.stderr ?? ''}`;
    writeFileSync(path.join(SCRATCH, `uitest-${name}.log`), out);
    const said = out.split('\n').filter((l) => /SAMBL |error:|TEST (EXECUTE )?(SUCCEEDED|FAILED)/.test(l)).slice(0, 6).join(' | ');
    return { pass: r.status === 0 && /TEST EXECUTE SUCCEEDED|TEST SUCCEEDED/.test(out), said };
  };
  const fetchShot = (from, to) => {
    const r = mac(`cat "${UIT}/shots/${from}.png"`, { ok: true, input: Buffer.alloc(0) });
    if (r.status === 0 && r.stdout.length > 10_000) writeFileSync(path.join(outDir, `${to}.png`), r.stdout);
  };
  for (const [test, id, label, from, to] of [
    ['testPhotoLibrary', 'a1-photo-picker', 'Paperclip > Photo library shows the system photo picker', 'photo-picker', 'ios-09-photo-picker'],
    ['testFiles', 'a2-files-picker', 'Paperclip > Files shows the document picker', 'files-picker', 'ios-10-files-picker'],
    // Not tapped: the simulator has no camera and expo-image-picker aborts the app there.
    ['testCameraOffered', 'a3-camera-offered', 'Paperclip offers Camera', 'sheet-camera', 'ios-11-attach-camera'],
  ]) {
    const t = uiTest(test);
    // The test leaves the picker open: the simulator's own shot shows it, else the test's own.
    shot(to);
    if (!t.pass) fetchShot(from, to);
    record(id, t.pass, `${label}: ${t.said || 'see uitest log in scratch'}`);
  }
  fetchShot('sheet-library', 'ios-08-attach-sheet');
} catch (error) {
  failedEarly = error;
  console.error(`FAIL setup: ${error.message}`);
} finally {
  if (simCreated) mac(`xcrun simctl shutdown ${simCreated}; xcrun simctl delete ${simCreated}`, { ok: true });
  if (tunnel) tunnel.kill();
  if (daemon?.pid) spawnSync('taskkill', ['/PID', String(daemon.pid), '/T', '/F'], { stdio: 'ignore' });
  if (!args.includes('--keep')) mac(`rm -rf ~/${REL}; rmdir ~/sambl/${run} 2>/dev/null; true`, { ok: true });
}

const failed = results.filter((r) => !r.pass).length + (failedEarly ? 1 : 0);
console.log(`\n${results.length - results.filter((r) => !r.pass).length}/${results.length} checks passed${failedEarly ? ', setup failed' : ''}`);
if (failed) {
  console.log(`scratch kept: ${SCRATCH}`);
  process.exit(1);
}
rmSync(SCRATCH, { recursive: true, force: true });
