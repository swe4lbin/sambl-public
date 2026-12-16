// node --test scripts/skip-if-untouched.test.mjs: the check-command guard skips only below full, only when none of
// its areas changed since the stage base, and runs the command whenever it cannot tell.
import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { decide, loadAreas, matches } from './skip-if-untouched.mjs';

const SCRIPT = fileURLToPath(new URL('./skip-if-untouched.mjs', import.meta.url));
const BASE = 'c7daffa3391048c0651f203eb46ae0b70dd53dce';
const AREAS = loadAreas();
const fakeGit = (changed = [], untracked = [], status = 0) => args =>
  args[0] === 'diff' ? { status, lines: changed } : { status: 0, lines: untracked };
const skips = (argv, env, git = fakeGit()) => decide(argv, env, git, AREAS).skip;
const at = (level, extra = {}) => ({ SAMBL_CHECK_LEVEL: level, SAMBL_STAGE_BASE: BASE, ...extra });

test('below full: untouched areas skip, a changed or untracked file of the area runs', () => {
  for (const level of ['hotfix', 'change-only', 'affected']) {
    assert.equal(skips(['--area=rust'], at(level)), true, level);
    assert.equal(skips(['--area=rust'], at(level), fakeGit(['docs/fast-checks.md'])), true, level);
    assert.equal(skips(['--area=rust'], at(level), fakeGit(['packages/daemon/src/lib.rs'])), false, level);
    assert.equal(skips(['--area=rust'], at(level), fakeGit([], ['packages/cli/src/new.rs'])), false, level);
  }
});

test('full, any other level or none: runs, even untouched', () => {
  for (const level of ['full', 'release', 'verify', '', undefined]) {
    assert.equal(skips(['--area=rust'], at(level)), false, String(level));
  }
});

test('runs when it cannot tell: no base, a git error, an unknown area or argument, nothing to guard', () => {
  assert.equal(skips(['--area=rust'], { SAMBL_CHECK_LEVEL: 'change-only' }), false);
  assert.equal(skips(['--area=rust'], at('change-only'), fakeGit([], [], 128)), false);
  assert.equal(skips(['--area=nope'], at('change-only')), false);
  assert.equal(skips(['--area=rust', '--frobnicate'], at('change-only')), false);
  assert.equal(skips([], at('change-only')), false);
});

test('base: SAMBL_STAGE_BASE first, else SAMBL_BASE', () => {
  const seen = [];
  const git = args => (seen.push(args), { status: 0, lines: [] });
  decide(['--area=rust'], at('affected', { SAMBL_BASE: 'aaaa' }), git, AREAS);
  decide(['--area=rust'], { SAMBL_CHECK_LEVEL: 'affected', SAMBL_BASE: 'bbbb' }, git, AREAS);
  assert.deepEqual(seen.filter(args => args[0] === 'diff').map(args => args[3]), [BASE, 'bbbb']);
});

test('--not-at skips at that level whatever changed; --paths adds globs', () => {
  assert.equal(skips(['--area=ui', '--not-at=affected'], at('affected'), fakeGit(['packages/ui/src/App.tsx'])), true);
  assert.equal(skips(['--paths=docs/**/*.md'], at('change-only'), fakeGit(['docs/a/b.md'])), false);
  assert.equal(skips(['--paths=docs/**/*.md'], at('change-only'), fakeGit(['docs/a/b.txt'])), true);
});

test('the skip line names the areas, the base and the level', () => {
  const { why } = decide(['--area=rust,wire'], at('change-only'), fakeGit(), AREAS);
  assert.equal(why, `skipped: none of rust, wire changed since ${BASE.slice(0, 10)} (SAMBL_STAGE_BASE), level change-only`);
});

test('glob matching: dir/, *, ?, ** and exact files', () => {
  assert.ok(matches('packages/ui/src/App.tsx', 'packages/ui/'));
  assert.ok(!matches('packages/uikit/index.ts', 'packages/ui/'));
  assert.ok(matches('apps/shell/src/main.rs', '**/*.rs'));
  assert.ok(matches('build.rs', '**/*.rs'));
  assert.ok(!matches('docs/a.rs.md', '**/*.rs'));
  assert.ok(matches('scripts/skip-if-untouched.test.mjs', 'scripts/skip-if-untouched*.mjs'));
  assert.ok(!matches('scripts/lib/skip-if-untouched.mjs', 'scripts/skip-if-untouched*.mjs'));
  assert.ok(matches('a/bx.txt', 'a/b?.txt'));
  assert.ok(!matches('a/b/.txt', 'a/b?.txt'));
  assert.ok(matches('Cargo.lock', 'Cargo.lock'));
  assert.ok(!matches('packages/x/Cargo.lock', 'Cargo.lock'));
  assert.ok(matches('packages\\daemon\\src\\lib.rs', 'packages/daemon/'));
});

test('the input map: which areas each path of docs/fast-checks.md section 2 reaches', () => {
  const reaches = file => Object.keys(AREAS).filter(area => AREAS[area].some(pattern => matches(file, pattern))).sort();
  assert.deepEqual(reaches('docs/fast-checks.md'), []);
  assert.deepEqual(reaches('packages/daemon/src/checks.rs'), ['rust', 'rust-fmt']);
  assert.deepEqual(reaches('packages/cli/src/main.rs'), ['rust', 'rust-fmt']);
  assert.deepEqual(reaches('packages/wire/src/lib.rs'), ['mobile', 'rust', 'rust-fmt', 'ui', 'wire']);
  assert.deepEqual(reaches('packages/wire/schema/snapshot.json'), ['mobile', 'rust', 'ui', 'wire']);
  assert.deepEqual(reaches('Cargo.lock'), ['rust', 'wire']);
  assert.deepEqual(reaches('rust-toolchain.toml'), ['rust', 'rust-fmt', 'wire']);
  assert.deepEqual(reaches('apps/shell/src/main.rs'), ['rust-fmt']);
  assert.deepEqual(reaches('apps/shell/tauri.conf.json'), ['ui']);
  assert.deepEqual(reaches('packages/ui/src/App.tsx'), ['ui']);
  assert.deepEqual(reaches('packages/ui/src/knowledge-secrets.fixture.json'), ['rust', 'ui']);
  assert.deepEqual(reaches('packages/ui/src/Logo.tsx'), ['mobile', 'ui']);
  assert.deepEqual(reaches('packages/ui/package.json'), ['mobile', 'ui']);
  assert.deepEqual(reaches('apps/mobile/src/plans/order.ts'), ['mobile', 'ui']);
  assert.deepEqual(reaches('apps/mobile/app/index.tsx'), ['mobile']);
  assert.deepEqual(reaches('scripts/public-export/deny.json'), ['export']);
  assert.deepEqual(reaches('scripts/check-areas.json'), ['checks']);
});

// A real git repo in a scratch folder, and the guard run as a check command runs it: `guard || command` in cmd.exe
// (sh elsewhere), so the step's exit code is 0 for a skip and the command's own otherwise.
const scratch = fs.mkdtempSync(path.join(process.env.SAMBL_SCRATCH_DIR || os.tmpdir(), 'skip-guard-'));
test.after(() => fs.rmSync(scratch, { recursive: true, force: true }));

function repo() {
  const dir = fs.mkdtempSync(path.join(scratch, 'repo-'));
  const git = (...args) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
  git('init', '-q');
  git('config', 'user.email', 'test@example.invalid');
  git('config', 'user.name', 'test');
  git('config', 'core.autocrlf', 'false');
  write(dir, 'packages/daemon/src/lib.rs', 'fn main() {}\n');
  write(dir, 'packages/ui/src/App.tsx', 'export {}\n');
  write(dir, 'docs/a.md', '# a\n');
  git('add', '-A');
  git('commit', '-qm', 'base');
  return { dir, git, base: git('rev-parse', 'HEAD') };
}

function write(dir, file, text) {
  fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
  fs.writeFileSync(path.join(dir, file), text);
}

function step(dir, guard, env, code = 7) {
  const command = `node "${SCRIPT}" ${guard} || node -e "process.exit(${code})"`;
  const shell = process.platform === 'win32' ? ['cmd.exe', ['/d', '/s', '/c', `"${command}"`]] : ['sh', ['-c', command]];
  const result = spawnSync(shell[0], shell[1], {
    cwd: dir,
    encoding: 'utf8',
    windowsVerbatimArguments: true,
    env: { ...process.env, SAMBL_STAGE_BASE: '', SAMBL_BASE: '', ...env },
  });
  return { code: result.status, out: result.stdout };
}

test('real repo: untouched skips, a committed, uncommitted or untracked change runs, exit code passes through', () => {
  const { dir, git, base } = repo();
  const env = { SAMBL_CHECK_LEVEL: 'change-only', SAMBL_STAGE_BASE: base };

  write(dir, 'docs/a.md', '# docs only\n');
  let r = step(dir, '--area=rust', env);
  assert.equal(r.code, 0, r.out);
  assert.match(r.out, new RegExp(`skipped: none of rust changed since ${base.slice(0, 10)}`));

  write(dir, 'packages/daemon/src/lib.rs', 'fn main() { }\n');
  r = step(dir, '--area=rust', env);
  assert.equal(r.code, 7, r.out);
  assert.match(r.out, /packages\/daemon\/src\/lib.rs of rust changed/);
  git('commit', '-qam', 'daemon');
  assert.equal(step(dir, '--area=rust', env).code, 7, 'committed since the base');
  assert.equal(step(dir, '--area=rust', env, 0).code, 0, 'a passing command passes');

  assert.equal(step(dir, '--area=ui', env).code, 0, 'ui untouched');
  write(dir, 'packages/ui/src/New.tsx', 'export {}\n');
  assert.equal(step(dir, '--area=ui', env).code, 7, 'untracked file counts');
});

test('real repo: level full or release, a missing base and an unknown base run the command', () => {
  const { dir, base } = repo();
  assert.equal(step(dir, '--area=rust', { SAMBL_CHECK_LEVEL: 'full', SAMBL_STAGE_BASE: base }).code, 7);
  assert.equal(step(dir, '--area=rust', { SAMBL_CHECK_LEVEL: 'release', SAMBL_STAGE_BASE: base }).code, 7);
  assert.equal(step(dir, '--area=rust', { SAMBL_CHECK_LEVEL: 'change-only' }).code, 7);
  const r = step(dir, '--area=rust', { SAMBL_CHECK_LEVEL: 'change-only', SAMBL_STAGE_BASE: '0123456789abcdef0123456789abcdef01234567' });
  assert.equal(r.code, 7, r.out);
  assert.match(r.out, /git diff against 0123456789 failed: runs/);
});

test('real repo: the guard sees repo-relative paths from a subfolder (cd packages/ui && ...)', () => {
  const { dir, base } = repo();
  write(dir, 'packages/daemon/src/lib.rs', 'fn main() { }\n');
  const env = { SAMBL_CHECK_LEVEL: 'affected', SAMBL_STAGE_BASE: base };
  assert.equal(step(path.join(dir, 'packages', 'ui'), '--area=rust', env).code, 7);
  assert.equal(step(path.join(dir, 'packages', 'ui'), '--area=ui', env).code, 0);
});
