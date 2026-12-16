/**
 * secret-scan: an exact port of the daemon's `knowledge::secret_findings`
 * (plain string scanning, the same rules: label text and code values next to
 * a secret-named key pass), held to it by the shared cases in
 * knowledge-secrets.fixture.json that the Rust and the TS tests both read.
 * The daemon's refusal stays authoritative.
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

/** The start of `text` whose characters pass `pred`. */
function takeWhile(text: string, pred: (c: string) => boolean): string {
  let out = '';
  for (const c of text) {
    if (!pred(c)) break;
    out += c;
  }
  return out;
}

const isAsciiPunctuation = (c: string) => /^[!-/:-@[-`{-~]$/.test(c);

/** `word` without ASCII punctuation or `…` at either end. */
function trimPunctuation(word: string): string {
  const chars = [...word];
  const keep = (c: string) => !isAsciiPunctuation(c) && c !== '…';
  let start = 0;
  let end = chars.length;
  while (start < end && !keep(chars[start])) start += 1;
  while (end > start && !keep(chars[end - 1])) end -= 1;
  return chars.slice(start, end).join('');
}

/**
 * Whether a word looks random like a key: token characters only, and mixed
 * case with digits, or 16+ long with digits.
 */
function looksRandom(word: string): boolean {
  const chars = [...word];
  return chars.every(isTokenChar) && /[0-9]/.test(word)
    && ((/[A-Z]/.test(word) && /[a-z]/.test(word)) || chars.length >= 16);
}

/**
 * Whether the whole text of a quoted value next to a secret-named key is
 * natural-language UI label text rather than a credential:
 * - a phrase (words split by whitespace: `'Forgot password?'`, `'Glömt
 *   lösenord'`) none of whose words looks random ({@link looksRandom});
 * - one word of letters, around punctuation (`'Password:'`), that is
 *   capitalized (`'Hemlig'`, `'Adgangskode'`) or has non-ASCII letters
 *   (`'lösenord'`), unless the key is an env-style UPPER_CASE name. An
 *   all-lowercase ASCII word (`'hunterhunter'`) stays a hit.
 */
function isLabelText(text: string, envKey: boolean): boolean {
  const words = text.split(/\s+/u).map(trimPunctuation).filter(Boolean);
  if (!words.length || words.some(looksRandom)) return false;
  if (/\s/u.test(text.trim())) return true;
  const word = words[0];
  const [first, ...rest] = [...word];
  return !envKey && /^\p{Alphabetic}+$/u.test(word)
    && (/[^\x00-\x7f]/.test(word) || (/^\p{Uppercase}$/u.test(first) && rest.every((c) => /^\p{Lowercase}$/u.test(c))));
}

const TYPE_NAMES = [
  'string', 'number', 'boolean', 'bigint', 'symbol', 'object', 'any', 'unknown', 'void', 'never', 'null', 'undefined', 'true', 'false',
  'None', 'Some', 'nil', 'NaN', 'Infinity', 'self', 'Self', 'String', 'Option', 'Result', 'PathBuf', 'Duration', 'Instant',
];

/**
 * Whether `value` reads as a code identifier made of words: ASCII letters
 * and `_` only, two or more parts split at `_` and at camelCase humps
 * (`secret_files_on_origin`, `refreshedAccessToken`, `HTTP_TOKEN`), and no
 * one-letter hump inside a camelCase part (`QWxhZGRp` is base64, not words).
 */
function isWordIdentifier(value: string): boolean {
  if (!/^[A-Za-z_]*$/.test(value)) return false;
  let parts = 0;
  for (const part of value.split('_').filter(Boolean)) {
    const humps: number[] = [];
    let start = 0;
    for (let at = 1; at < part.length; at += 1) {
      const upperAfterLower = /[a-z]/.test(part[at - 1]);
      const acronymEnd = /[A-Z]/.test(part[at - 1]) && /[a-z]/.test(part[at + 1] ?? '');
      if (/[A-Z]/.test(part[at]) && (upperAfterLower || acronymEnd)) {
        humps.push(at - start);
        start = at;
      }
    }
    humps.push(part.length - start);
    if (humps.length > 1 && humps.some((len) => len < 2)) return false;
    parts += humps.length;
  }
  return parts >= 2;
}

/**
 * Whether `value` is a plain duration: digits, then a unit `ms`, `s`, `m`,
 * `h`, `d` or `w` (`30s`, `15m`, `1000ms`, `7d`).
 */
function isDuration(value: string): boolean {
  return /^[0-9]+(ms|s|m|h|d|w)$/.test(value);
}

/**
 * Whether `value` is shaped like a path: it has a `/` or `\` and none of its
 * runs of token characters is high-entropy, that is random-looking
 * ({@link looksRandom}) or 16+ long in mixed case and not words
 * ({@link isWordIdentifier}). `/nonexistent`, `/dev/null`, `/tmp/acme/x`,
 * `config/secrets` and the sed pattern `.*\/KEY=1m/` are paths;
 * `Zx81kLmN0pQr/aB3d` is not.
 */
function isPathShape(value: string): boolean {
  const highEntropy = (run: string) => looksRandom(run)
    || ([...run].length >= 16 && /[A-Z]/.test(run) && /[a-z]/.test(run) && !isWordIdentifier(run));
  return /[/\\]/.test(value) && !value.split(/[^A-Za-z0-9_-]/).some(highEntropy);
}

/**
 * Whether the value of a `key=value` pair the scan matched is a literal that
 * may be a secret, rather than code or a reference to one. The shape rules,
 * in order:
 * - quoted (`"s3cret"`, `'x'`, `` `x` ``): a literal, a hit;
 * - random-looking (token characters only, and mixed case with digits, or
 *   16+ long): a hit. An identifier made of words ({@link isWordIdentifier}:
 *   `secret_files_on_origin`, `refreshedAccessToken`) is not random however
 *   long;
 * - a type name, keyword or constant, or a union of them (`string`,
 *   `string|null`, `undefined`, `Duration`, `None`): code;
 * - member access, path, call, index or generic (`args.password`,
 *   `answer?.viewToken`, `foo(`, `process.env.X`, `Map<`, `Vec::new()`,
 *   `crate::x`): code;
 * - an env lookup (`$X`, `${X}`, `%X%`): a reference;
 * - an operator expression (`++x`, `--x`, `!x`, `&x`): code;
 * - a file path (`C:/x`, `C:\x`, `/x`, `./x`, `../x`, `~/x`): a location;
 * - followed by `=` (`const API_KEY: HeaderName = ...`): a type
 *   annotation, code;
 * - a plain word or identifier of letters and `_` without digits
 *   (`showPassword`, `AuthToken`, `some_ident`), unless the key is an
 *   env-style UPPER_CASE name (`CLIENT_SECRET: abcdefgh`,
 *   `DB_PASSWORD=correct_horse` are hits), where only another env-style name
 *   (`TOKEN_VAR=GITHUB_TOKEN`) is code;
 * - anything else: a hit.
 *
 * Before all of these, quoted or not: a plain duration ({@link isDuration}:
 * `30s`, `"15m"`) or a path by shape ({@link isPathShape}: `/nonexistent`,
 * `config/secrets`, `.*\/KEY=1m/`) is not a credential.
 *
 * `then` is the text right after the value.
 */
function isLiteralValue(value: string, quoted: boolean, envKey: boolean, then: string): boolean {
  // A quoted value must end at its closing quote (`"/tmp/x Xk9p.."` is more
  // than a path).
  const whole = !quoted || /^["'`]/.test(then);
  if (whole && (isDuration(value) || isPathShape(value))) return false;
  if (quoted) return true;
  const chars = [...value];
  const identifier = isWordIdentifier(value);
  const random = chars.every(isTokenChar)
    && ((/[A-Z]/.test(value) && /[a-z]/.test(value) && /[0-9]/.test(value)) || (chars.length >= 16 && !identifier));
  if (random) return true;
  const ident = runLength(value, (c) => /^[A-Za-z0-9_$]$/.test(c));
  const rest = value.slice(ident);
  const typeName = value.split('|').every((part) => TYPE_NAMES.includes(part.replace(/(\[\])+$/, '').replace(/\?+$/, '')));
  const member = ident > 0 && !/^[0-9]/.test(value) && ['.', '?.', '!.', '(', '[', '<', '::'].some((next) => rest.startsWith(next));
  const env = /^[$%]/.test(value);
  const operator = ['++', '--', '!', '(', '=', '>', '?', '&', '||'].some((op) => value.startsWith(op));
  const path = /^[A-Za-z]:[/\\]/.test(value) || /^[/~]/.test(value) || value.startsWith('./') || value.startsWith('../');
  const typed = /^[ \t]*=(?![=>])/.test(then);
  const word = /^[\p{Alphabetic}_]*$/u.test(value) && (!envKey || (identifier && !/[a-z]/.test(value)));
  return !(typeName || member || env || operator || path || typed || word);
}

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
    // `https://`, and `SessionToken::new`: a path, not a key.
    if (after.startsWith('//') || (separator === ':' && after.startsWith(':'))) continue;
    const opened = after.replace(/^[ \t]+/, '');
    const quoted = /^["'`]/.test(opened);
    const trimmed = after.replace(/^[ \t"'`]+/, '');
    const value = takeWhile(trimmed, (c) => !/\s/u.test(c) && !'"\'`,;)'.includes(c));
    // `config.API_KEY`: the last part names the key.
    const name = key.slice(key.lastIndexOf('.') + 1);
    const envKey = /[A-Z]/.test(name) && !/[a-z]/.test(name);
    // A quoted value runs to its closing quote on the same line: UI label
    // text (`'Forgot password?'`) is not a secret.
    const open = opened[0] ?? '"';
    const ends = [trimmed.indexOf('\n'), trimmed.indexOf(open)].filter((at) => at >= 0);
    const end = ends.length ? Math.min(...ends) : -1;
    const labelText = quoted && end >= 0 && trimmed.startsWith(open, end) && isLabelText(trimmed.slice(0, end), envKey);
    const then = trimmed.slice(value.length);
    // `KEY= NEXT=x` in a shell line: KEY is empty, NEXT=x the next
    // assignment.
    const nextAssignment = separator === '=' && !quoted && /^[ \t]/.test(after) && /^[A-Z_][A-Z0-9_]*=(?!=)/.test(value);
    if ([...value].length >= 6 && !nextAssignment && !isPlaceholder(value) && !labelText && isLiteralValue(value, quoted, envKey, then)) push(label);
  }
  return found;
}

/** The daemon's refusal wording, for the editor's live warning. */
export function secretWarning(findings: readonly string[]): string | null {
  if (!findings.length) return null;
  return `Looks like it contains a secret (${findings.join(', ')}). Describe where it lives (file and variable name, vault item) instead of its value.`;
}
