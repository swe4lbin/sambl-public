// The protocol version and header are not in the schema: check them against the Rust source.
import { readFileSync } from 'node:fs';
import path from 'node:path';

import { PROTOCOL_HEADER, PROTOCOL_VERSION } from './client';

const lib = readFileSync(path.resolve(__dirname, '../../../../packages/wire/src/lib.rs'), 'utf8');

it('names the protocol version sambl_wire speaks', () => {
  expect(lib).toMatch(new RegExp(`pub const PROTOCOL_VERSION: u32 = ${PROTOCOL_VERSION};`));
});

it('uses sambl_wire\'s protocol header', () => {
  expect(lib).toContain(`pub const PROTOCOL_HEADER: &str = "${PROTOCOL_HEADER}";`);
});
