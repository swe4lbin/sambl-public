/**
 * secret-scan: a port of the daemon's `knowledge::secret_findings` (plain
 * string scanning), checked against the shared cases in
 * knowledge-secrets.fixture.json. The daemon's refusal stays authoritative.
 * No imports, so Node runs this file as is (scripts/public-export uses it as
 * its secret gate).
 */

const isTokenChar = (c: string | undefined) => !!c && /^[A-Za-z0-9_-]$/.test(c);

/** Indices where `prefix` starts a word (not preceded by a token character). */
function wordStarts(text: string, prefix: string): number[] {
  const out: number[] = [];
  for (let at = text.indexOf(prefix); at >= 0; at = text.indexOf(prefix, at + 1)) {
    if (!isTokenChar(text[at - 1])) out.push(at);
  }
  return out;
}

/** Length of the run at the start of `text` whose characters pass `pred`. */
function runLength(text: string, pred: (c: string) => boolean): number {
  let n = 0;
  for (const c of text) {
    if (!pred(c)) break;
    n += 1;
  }
  return n;
}

const TOKEN_PREFIXES = ['ghp_', 'gho_', 'github_pat_', 'glpat-', 'xoxa-', 'xoxb-', 'xoxp-', 'xoxr-', 'xoxs-', 'sk-', 'sk_live_', 'rk_live_'];
const SECRET_KEYS: readonly [string, string][] = [
  ['PASSWORD', 'password'],
  ['PASSWD', 'password'],
  ['SECRET', 'secret'],
  ['TOKEN', 'token'],
  ['API_KEY', 'API key'],
  ['APIKEY', 'API key'],
  ['PRIVATE_KEY', 'private key'],
  ['CONNECTION_STRING', 'connection string'],
];

/** `$VAR`, `${VAR}`, `%VAR%`, `<...>`, `{...}`, `***`, `...`, changeme, example, placeholder. */
export function isPlaceholder(value: string): boolean {
  const lower = value.toLowerCase();
  return ['$', '%', '<', '{', '***', '...'].some((start) => value.startsWith(start))
    || ['changeme', 'example', 'placeholder'].some((word) => lower.includes(word));
}

/**
 * Short labels ("private key", "API token", "password", …) for what in `text`
 * looks like a credential, deduplicated in order. Where a secret lives (a file
 * and variable name, a vault item) is fine; its value is not.
 */
export function secretFindings(text: string): string[] {
  const found: string[] = [];
  const push = (label: string) => { if (!found.includes(label)) found.push(label); };
  if (text.includes('-----BEGIN ') && text.includes('PRIVATE KEY-----')) push('private key');
  for (const prefix of ['AKIA', 'ASIA']) {
    if (wordStarts(text, prefix).some((at) => runLength(text.slice(at + 4), (c) => /^[A-Z0-9]$/.test(c)) >= 16)) push('AWS access key');
  }
  for (const prefix of TOKEN_PREFIXES) {
    if (wordStarts(text, prefix).some((at) => runLength(text.slice(at + prefix.length), isTokenChar) >= 20)) push('API token');
  }
  if (wordStarts(text, 'AIza').some((at) => runLength(text.slice(at + 4), isTokenChar) >= 35)) push('API key');
  for (const at of wordStarts(text, 'eyJ')) {
    const rest = text.slice(at);
    const parts = rest.slice(0, runLength(rest, (c) => isTokenChar(c) || c === '.')).split('.');
    if (parts.length === 3 && parts[1].startsWith('eyJ') && parts.every((part) => part.length >= 4)) push('JWT');
  }
  for (let at = text.indexOf('://'); at >= 0; at = text.indexOf('://', at + 1)) {
    const rest = text.slice(at + 3);
    const authority = rest.slice(0, runLength(rest, (c) => !/\s/.test(c) && !'/`\'")'.includes(c)));
    const atSign = authority.lastIndexOf('@');
    if (atSign < 0) continue;
    const userinfo = authority.slice(0, atSign);
    const host = authority.slice(atSign + 1);
    const colon = userinfo.indexOf(':');
    if (colon < 0) continue;
    const user = userinfo.slice(0, colon);
    const pass = userinfo.slice(colon + 1);
    if (user && host && pass && !isPlaceholder(pass)) push('URL with credentials');
  }
  for (let index = 0; index < text.length; index += 1) {
    const separator = text[index];
    if (separator !== '=' && separator !== ':') continue;
    // `"password": "x"` has a quote between key and separator.
    const before = text.slice(0, index).replace(/["' \t]+$/, '');
    const key = before.slice(before.length - runLength([...before].reverse().join(''), (c) => isTokenChar(c) || c === '.'));
    const upper = key.toUpperCase().replaceAll('-', '_');
    const label = SECRET_KEYS.find(([needle]) => upper.includes(needle))?.[1];
    if (!label) continue;
    const after = text.slice(index + 1);
    if (after.startsWith('//')) continue;
    const trimmed = after.replace(/^[ \t"'`]+/, '');
    const value = trimmed.slice(0, runLength(trimmed, (c) => !/\s/.test(c) && !'"\'`,;)'.includes(c)));
    if ([...value].length >= 6 && !isPlaceholder(value)) push(label);
  }
  return found;
}

/** The daemon's refusal wording, for the editor's live warning. */
export function secretWarning(findings: readonly string[]): string | null {
  if (!findings.length) return null;
  return `Looks like it contains a secret (${findings.join(', ')}). Describe where it lives (file and variable name, vault item) instead of its value.`;
}
