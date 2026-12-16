// Regenerates src/wire/*.ts from ../../packages/wire/schema/*.schema.json, as
// packages/ui/scripts/gen-wire.mjs does for the desktop UI (ADR-010 section 8).
// One module per root: each schema is self-contained, so concatenating would
// duplicate shared types. Only the roots the app uses are listed. The generator
// is pinned to packages/ui's version: another one formats differently, and the
// drift check (`gen:wire` then `git diff --exit-code -- apps/mobile/src/wire`)
// fails on any diff. The files are generated: never edit them.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const schemaDir = path.resolve(here, '../../../packages/wire/schema');
const outDir = path.resolve(here, '../src/wire');
const roots = ['app', 'command', 'event', 'snapshot', 'rpc_request', 'rpc_response', 'remote_pairing', 'usage_report'];

// Root names as arguments limit the run to those (the public export regenerates
// the roots its build changed). A root whose schema file is not in the tree is
// skipped: the public export leaves the check host's key roots out.
const only = process.argv.slice(2);
mkdirSync(outDir, { recursive: true });
for (const r of roots) {
  if (only.length && !only.includes(r)) continue;
  if (!existsSync(path.join(schemaDir, `${r}.schema.json`))) continue;
  const out = execFileSync(
    'npx',
    ['-y', 'json-schema-to-typescript@16.0.0', path.join(schemaDir, `${r}.schema.json`)],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], shell: process.platform === 'win32' },
  );
  writeFileSync(path.join(outDir, `${r}.ts`), out);
}
console.log('apps/mobile/src/wire/*.ts regenerated');
