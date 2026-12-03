// Regenerates src/wire/*.ts from ../../packages/wire/schema/*.schema.json.
// One module per root: each schema is self-contained, so concatenating
// would duplicate shared types. Portable (node, no shell loops). The
// generator is pinned: another version formats differently, and CI fails on
// any diff.
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const schemaDir = path.resolve(here, '../../wire/schema');
const outDir = path.resolve(here, '../src/wire');
const roots = ['app', 'command', 'event', 'snapshot', 'rpc_request', 'rpc_response', 'rpc_notification', 'branch_listing', 'remote_status', 'remote_pairing', 'scratch_listing', 'tailscale_report', 'remote_check_result', 'check_host_probe', 'check_host_key', 'check_host_power', 'role_info', 'role_state_history', 'prod_show', 'prod_log'];

mkdirSync(outDir, { recursive: true });
for (const r of roots) {
  const out = execFileSync(
    'npx',
    ['-y', 'json-schema-to-typescript@16.0.0', path.join(schemaDir, `${r}.schema.json`)],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], shell: process.platform === 'win32' },
  );
  writeFileSync(path.join(outDir, `${r}.ts`), out);
}
console.log('src/wire/*.ts regenerated');
