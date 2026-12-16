#!/usr/bin/env node
// Run a cargo command on the crates this stage changed and the crates that depend on them.
//
//   node scripts/rust-affected.mjs [--dry-run] <cargo subcommand> [args...]
//   e.g. node scripts/rust-affected.mjs check --all-targets -j 2
//
// Below full (SAMBL_CHECK_LEVEL hotfix, change-only, affected) with a base (SAMBL_STAGE_BASE, else SAMBL_BASE; the
// same rules as scripts/skip-if-untouched.mjs) it runs `cargo <subcommand> -p <changed> -p <dependents> [args]`. A
// crate that neither changed nor depends on a changed one cannot break, so this checks the same as the whole
// workspace. Nothing in the `rust` area changed: prints why and exits 0. A changed workspace file outside the crates
// (Cargo.toml, Cargo.lock, rust-toolchain.toml, a fixture a crate includes), level full, no base or any error: runs
// `cargo <subcommand> --workspace --exclude sambl-shell [args]`, as the test-command lists did before.
// --dry-run prints the cargo command instead of running it.
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { SKIP_LEVELS, baseOf, changedSince, loadAreas, matches, repoGit } from './skip-if-untouched.mjs';

export const EXCLUDED = ['sambl-shell'];

/** Workspace members as [{ name, dir, deps }] from `cargo metadata --no-deps` JSON; dir is repo-relative with '/'. */
export function membersOf(metadata, root) {
  const names = new Set(metadata.packages.map(pkg => pkg.name));
  return metadata.packages.map(pkg => ({
    name: pkg.name,
    dir: `${path.relative(root, path.dirname(pkg.manifest_path)).split(path.sep).join('/')}/`,
    deps: [...new Set(pkg.dependencies.map(dep => dep.name).filter(name => names.has(name) && name !== pkg.name))],
  }));
}

/** { packages: [...] } to pass with -p, { workspace: why } for the whole workspace, or { none: why }. */
export function select(files, members, rustArea) {
  const rust = files.filter(file => rustArea.some(pattern => matches(file, pattern)));
  if (!rust.length) return { none: 'no file of the rust area changed' };
  const changed = new Set();
  for (const file of rust) {
    const owner = members.find(member => file.startsWith(member.dir));
    if (!owner) return { workspace: `${file} is outside the crates` };
    changed.add(owner.name);
  }
  const reached = new Set(changed);
  for (let grew = true; grew; ) {
    grew = false;
    for (const member of members) {
      if (!reached.has(member.name) && member.deps.some(dep => reached.has(dep))) {
        reached.add(member.name);
        grew = true;
      }
    }
  }
  const packages = members.map(member => member.name).filter(name => reached.has(name) && !EXCLUDED.includes(name));
  if (!packages.length) return { none: `only ${[...changed].join(', ')} changed, which the lists exclude` };
  return { packages, changed: [...changed] };
}

/** { args, why } for `cargo <args>`; metadata() gives `cargo metadata --no-deps` JSON or throws. */
export function plan(argv, env, git, metadata, root, areas = loadAreas()) {
  const [subcommand, ...rest] = argv;
  const workspace = why => ({ args: [subcommand, '--workspace', ...EXCLUDED.flatMap(name => ['--exclude', name]), ...rest], why });
  const level = (env.SAMBL_CHECK_LEVEL || '').trim();
  if (!SKIP_LEVELS.includes(level)) return workspace(`level ${level || 'unset'}: whole workspace`);
  const base = baseOf(env);
  if (!base) return workspace('neither SAMBL_STAGE_BASE nor SAMBL_BASE is set: whole workspace');
  const changed = changedSince(base.sha, git);
  if (changed.error) return workspace(`${changed.error}: whole workspace`);
  let members;
  try {
    members = membersOf(metadata(), root);
  } catch (error) {
    return workspace(`cargo metadata failed (${error.message}): whole workspace`);
  }
  const since = `since ${base.sha.slice(0, 10)} (${base.name})`;
  const picked = select(changed.files, members, areas.rust);
  if (picked.none) return { args: null, why: `skipped: ${picked.none} ${since}, level ${level}` };
  if (picked.workspace) return workspace(`${picked.workspace}: whole workspace`);
  const dependents = picked.packages.filter(name => !picked.changed.includes(name));
  return {
    args: [subcommand, ...picked.packages.flatMap(name => ['-p', name]), ...rest],
    why: `changed ${picked.changed.join(', ')}${dependents.length ? `, dependents ${dependents.join(', ')}` : ''} ${since}`,
  };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  let argv = process.argv.slice(2);
  const dryRun = argv[0] === '--dry-run';
  if (dryRun) argv = argv.slice(1);
  if (!argv.length) {
    console.error('usage: node scripts/rust-affected.mjs [--dry-run] <cargo subcommand> [args...]');
    process.exit(2);
  }
  const top = spawnSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' });
  const root = top.status === 0 ? path.resolve(top.stdout.trim()) : process.cwd();
  const git = repoGit() ?? (() => ({ status: 1, lines: [] }));
  const metadata = () => {
    const result = spawnSync('cargo', ['metadata', '--no-deps', '--offline', '--format-version', '1'], {
      cwd: root,
      encoding: 'utf8',
      maxBuffer: 64 << 20,
    });
    if (result.status !== 0) throw new Error((result.stderr || `exit ${result.status}`).trim().split(/\r?\n/).pop());
    return JSON.parse(result.stdout);
  };
  let decided;
  try {
    decided = plan(argv, process.env, git, metadata, root);
  } catch (error) {
    decided = plan(argv, {}, git, metadata, root);
    decided.why = `${error.message}: whole workspace`;
  }
  if (!decided.args) {
    console.log(`rust-affected: ${decided.why}`);
    process.exit(0);
  }
  console.log(`rust-affected: cargo ${decided.args.join(' ')} (${decided.why})`);
  if (dryRun) process.exit(0);
  const result = spawnSync('cargo', decided.args, { stdio: 'inherit', cwd: root });
  if (result.error) console.error(`rust-affected: ${result.error.message}`);
  process.exit(result.status ?? 1);
}
