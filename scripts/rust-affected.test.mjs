// node --test scripts/rust-affected.test.mjs: a cargo command below full runs on the changed crates and their
// dependents, and on the whole workspace whenever the change is not inside the crates or the script cannot tell.
import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { loadAreas } from './skip-if-untouched.mjs';
import { membersOf, plan, select } from './rust-affected.mjs';

const AREAS = loadAreas();
const BASE = 'c7daffa3391048c0651f203eb46ae0b70dd53dce';
const ROOT = path.resolve('/work/sambl');
const pkg = (name, dir, deps = []) => ({
  name,
  manifest_path: path.join(ROOT, dir, 'Cargo.toml'),
  dependencies: deps.map(dep => ({ name: dep })),
});
// The workspace's crates and their path dependencies (dev ones included), as in Cargo.toml.
const METADATA = {
  packages: [
    pkg('sambl-wire', 'packages/wire', ['serde']),
    pkg('sambl-journal', 'packages/journal', ['sambl-wire', 'sambl-natives']),
    pkg('sambl-natives', 'packages/natives'),
    pkg('sambl-test-fakes', 'packages/test-fakes', ['sambl-natives']),
    pkg('sambl-daemon', 'packages/daemon', ['sambl-wire', 'sambl-journal', 'sambl-natives', 'sambl-test-fakes']),
    pkg('sambl-harness-omp', 'packages/harness-omp', ['sambl-wire']),
    pkg('sambl-harness-claude', 'packages/harness-claude', ['sambl-natives']),
    pkg('sambl-cli', 'packages/cli', ['sambl-daemon', 'sambl-wire']),
    pkg('sambl-shell', 'apps/shell', ['sambl-wire']),
  ],
};
const MEMBERS = membersOf(METADATA, ROOT);
const fakeGit = (changed = [], status = 0) => args =>
  args[0] === 'diff' ? { status, lines: changed } : { status: 0, lines: [] };
const env = (level = 'change-only') => ({ SAMBL_CHECK_LEVEL: level, SAMBL_STAGE_BASE: BASE });
const cargo = (changed, e = env(), metadata = () => METADATA) =>
  plan(['check', '--all-targets', '-j', '2'], e, fakeGit(changed), metadata, ROOT, AREAS);

test('members: repo-relative dirs and workspace-only deps', () => {
  const daemon = MEMBERS.find(member => member.name === 'sambl-daemon');
  assert.equal(daemon.dir, 'packages/daemon/');
  assert.deepEqual(MEMBERS.find(member => member.name === 'sambl-wire').deps, []);
});

test('a changed crate brings its dependents, never sambl-shell', () => {
  assert.deepEqual(select(['packages/cli/src/main.rs'], MEMBERS, AREAS.rust).packages, ['sambl-cli']);
  assert.deepEqual(select(['packages/daemon/src/checks.rs'], MEMBERS, AREAS.rust).packages, ['sambl-daemon', 'sambl-cli']);
  assert.deepEqual(select(['packages/wire/src/lib.rs'], MEMBERS, AREAS.rust).packages, [
    'sambl-wire',
    'sambl-journal',
    'sambl-daemon',
    'sambl-harness-omp',
    'sambl-cli',
  ]);
  assert.deepEqual(select(['packages/natives/src/lib.rs'], MEMBERS, AREAS.rust).packages, [
    'sambl-journal',
    'sambl-natives',
    'sambl-test-fakes',
    'sambl-daemon',
    'sambl-harness-claude',
    'sambl-cli',
  ]);
});

test('below full: -p for the affected crates, args kept', () => {
  const decided = cargo(['packages/daemon/src/checks.rs', 'docs/x.md']);
  assert.deepEqual(decided.args, ['check', '-p', 'sambl-daemon', '-p', 'sambl-cli', '--all-targets', '-j', '2']);
  assert.match(decided.why, /changed sambl-daemon, dependents sambl-cli since c7daffa339/);
});

test('nothing of the rust area changed: skipped; only apps/shell: skipped too', () => {
  for (const changed of [[], ['docs/fast-checks.md', 'packages/ui/src/App.tsx'], ['apps/shell/src/main.rs']]) {
    const decided = cargo(changed);
    assert.equal(decided.args, null, changed.join());
    assert.match(decided.why, /^skipped: /);
  }
});

const WORKSPACE = ['check', '--workspace', '--exclude', 'sambl-shell', '--all-targets', '-j', '2'];

test('whole workspace: files outside the crates, full, no base, git or metadata errors', () => {
  for (const file of ['Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml', 'packages/ui/src/knowledge-secrets.fixture.json']) {
    assert.deepEqual(cargo([file]).args, WORKSPACE, file);
  }
  assert.deepEqual(cargo(['packages/cli/src/main.rs'], env('full')).args, WORKSPACE);
  assert.deepEqual(cargo(['packages/cli/src/main.rs'], env('')).args, WORKSPACE);
  assert.deepEqual(cargo(['packages/cli/src/main.rs'], { SAMBL_CHECK_LEVEL: 'affected' }).args, WORKSPACE);
  assert.deepEqual(plan(['check'], env(), fakeGit([], 128), () => METADATA, ROOT, AREAS).args, ['check', '--workspace', '--exclude', 'sambl-shell']);
  const broken = cargo(['packages/cli/src/main.rs'], env(), () => {
    throw new Error('no cargo');
  });
  assert.deepEqual(broken.args, WORKSPACE);
  assert.match(broken.why, /cargo metadata failed \(no cargo\)/);
});
