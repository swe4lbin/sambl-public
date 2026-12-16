#!/usr/bin/env node
// Check-command guard: skip a check command below full when this stage did not change what it reads.
//
//   node scripts/skip-if-untouched.mjs --area=<name>[,<name>] [--paths=<glob>,...] [--not-at=<level>,...] || <command>
//
// Exit 0 = skip (prints why), exit 1 = run the command. Anything unexpected (no level, no base, a git error, an
// unknown area, this file missing on an older branch) exits non-zero, so the command runs: the guard can only drop
// work, never a failure. It runs under cmd.exe, where `a || b` works as in sh; wrap a compound command in
// parentheses (`guard || (a && b)`), since cmd.exe reads `guard || a && b` as `(guard || a) && b`.
//
//   --area=rust,ui      input areas from scripts/check-areas.json (docs/fast-checks.md, section 2)
//   --paths=a/,b/*.ts   extra repo-relative paths: 'dir/' covers everything below it, '*' and '?' match within a
//                       path segment, '**' across segments, anything else is one file
//   --not-at=affected   skip at these levels whatever changed (another command of that level covers this one)
//   $SAMBL_CHECK_LEVEL  hotfix | change-only | affected: may skip. full, any other value or unset: runs, so Verify,
//                       --final and after-landing checks run every command.
//   base                $SAMBL_STAGE_BASE (the commit this stage attempt started from), else $SAMBL_BASE (the plan's
//                       merge-base with its base branch: counts earlier stages too). Neither set: runs.
//   changed             `git diff --name-only <base>` (committed and uncommitted) plus the untracked files.
//
// Modelled on another workspace's fast checks; scripts/rust-affected.mjs uses the same areas and base.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const SKIP_LEVELS = ['hotfix', 'change-only', 'affected'];
export const AREAS_FILE = path.join(path.dirname(fileURLToPath(import.meta.url)), 'check-areas.json');

export function loadAreas(file = AREAS_FILE) {
  const areas = JSON.parse(readFileSync(file, 'utf8'));
  delete areas._about;
  return areas;
}

/** One area pattern as a RegExp over a repo-relative path with forward slashes. */
export function patternRegExp(pattern) {
  if (pattern.endsWith('/')) return new RegExp(`^${escape(pattern)}`);
  let source = '';
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i];
    if (c === '*' && pattern[i + 1] === '*') {
      i++;
      if (pattern[i + 1] === '/') {
        i++;
        source += '(?:.*/)?';
      } else {
        source += '.*';
      }
    } else if (c === '*') {
      source += '[^/]*';
    } else if (c === '?') {
      source += '[^/]';
    } else {
      source += escape(c);
    }
  }
  return new RegExp(`^${source}$`);
}

const escape = text => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

export const matches = (file, pattern) => patternRegExp(pattern).test(file.replace(/\\/g, '/'));

/** { name, sha } of the base to diff against, or null. */
export function baseOf(env) {
  for (const name of ['SAMBL_STAGE_BASE', 'SAMBL_BASE']) {
    const sha = (env[name] || '').trim();
    if (sha) return { name, sha };
  }
  return null;
}

/** { files } changed since `sha` (committed, uncommitted, untracked), or { error }. git(args) gives { status, lines }. */
export function changedSince(sha, git) {
  const diff = git(['diff', '--name-only', '--no-renames', sha, '--']);
  if (diff.status !== 0) return { error: `git diff against ${sha.slice(0, 10)} failed` };
  const untracked = git(['ls-files', '--others', '--exclude-standard']);
  if (untracked.status !== 0) return { error: 'git ls-files --others failed' };
  return { files: [...new Set([...diff.lines, ...untracked.lines])] };
}

/** Values of `--name=a,b` options. */
export function option(argv, name) {
  return argv
    .filter(arg => arg.startsWith(`--${name}=`))
    .flatMap(arg => arg.slice(name.length + 3).split(','))
    .map(s => s.trim())
    .filter(Boolean);
}

/** { skip, why } for the guard's arguments. */
export function decide(argv, env, git, areas = loadAreas()) {
  const known = ['--area=', '--paths=', '--not-at='];
  const unknown = argv.find(arg => !known.some(prefix => arg.startsWith(prefix)));
  if (unknown) return { skip: false, why: `unknown argument ${unknown} (usage: --area=<name> [--paths=<glob>] [--not-at=<level>]): runs` };
  const names = option(argv, 'area');
  const missing = names.find(name => !Array.isArray(areas[name]));
  if (missing) return { skip: false, why: `unknown area ${missing} (scripts/check-areas.json): runs` };
  const extra = option(argv, 'paths');
  const patterns = [...names.flatMap(name => areas[name]), ...extra];
  if (!patterns.length) return { skip: false, why: 'no --area or --paths given: runs' };

  const level = (env.SAMBL_CHECK_LEVEL || '').trim();
  if (!level) return { skip: false, why: 'SAMBL_CHECK_LEVEL is not set: runs' };
  if (option(argv, 'not-at').includes(level)) return { skip: true, why: `skipped: level ${level}, another command of this level covers it` };
  if (!SKIP_LEVELS.includes(level)) return { skip: false, why: `level ${level}: runs` };

  const base = baseOf(env);
  if (!base) return { skip: false, why: 'neither SAMBL_STAGE_BASE nor SAMBL_BASE is set: runs' };
  const changed = changedSince(base.sha, git);
  if (changed.error) return { skip: false, why: `${changed.error}: runs` };
  const label = [...names, ...extra].join(', ');
  const since = `since ${base.sha.slice(0, 10)} (${base.name})`;
  const counted = changed.files.filter(file => patterns.some(pattern => matches(file, pattern)));
  if (counted.length) {
    const more = counted.length > 1 ? ` and ${counted.length - 1} more` : '';
    return { skip: false, why: `${counted[0]}${more} of ${label} changed ${since}: runs` };
  }
  return { skip: true, why: `skipped: none of ${label} changed ${since}, level ${level}` };
}

/** git in the repo's top folder, so paths are repo-relative wherever the command runs. Null outside a repo. */
export function repoGit(cwd = process.cwd()) {
  const top = spawnSync('git', ['rev-parse', '--show-toplevel'], { cwd, encoding: 'utf8' });
  if (top.status !== 0) return null;
  const root = top.stdout.trim();
  return args => {
    const result = spawnSync('git', ['-c', 'core.quotepath=off', ...args], { cwd: root, encoding: 'utf8', maxBuffer: 64 << 20 });
    return { status: result.status ?? 1, lines: (result.stdout || '').split(/\r?\n/).filter(Boolean) };
  };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  let verdict;
  try {
    const git = repoGit();
    verdict = git ? decide(process.argv.slice(2), process.env, git) : { skip: false, why: 'not in a git repo: runs' };
  } catch (error) {
    verdict = { skip: false, why: `${error.message}: runs` };
  }
  console.log(`skip-if-untouched: ${verdict.why}`);
  process.exit(verdict.skip ? 0 : 1);
}
