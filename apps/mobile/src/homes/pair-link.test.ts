import { defaultHomeName, normalizeAddress, normalizeCode, parsePairInput } from './pair-link';

describe('parsePairInput', () => {
  it('reads the desktop\'s pairing link', () => {
    expect(parsePairInput('https://desk.example.ts.net/?pair=ABCD2345')).toEqual({ baseUrl: 'https://desk.example.ts.net', code: 'ABCD2345' });
    expect(parsePairInput('  http://127.0.0.1:4722/?pair=abcd2345\n')).toEqual({ baseUrl: 'http://127.0.0.1:4722', code: 'ABCD2345' });
  });

  it('reads the app\'s deep link, with or without an address', () => {
    expect(parsePairInput('sambl://pair?url=desk.example.ts.net&code=ABCD2345')).toEqual({ baseUrl: 'https://desk.example.ts.net', code: 'ABCD2345' });
    expect(parsePairInput('sambl://pair?code=ABCD2345')).toEqual({ code: 'ABCD2345' });
  });

  it('takes a bare code, with spaces or dashes', () => {
    expect(parsePairInput('abcd-2345')).toEqual({ code: 'ABCD2345' });
  });

  it('refuses links without a valid code and other text', () => {
    expect(parsePairInput('https://desk.example.ts.net/')).toBeNull();
    expect(parsePairInput('https://desk.example.ts.net/?pair=ABC')).toBeNull();
    expect(parsePairInput('ftp://desk.example.ts.net/?pair=ABCD2345')).toBeNull();
    expect(parsePairInput('hello there')).toBeNull();
    expect(parsePairInput('')).toBeNull();
  });
});

describe('normalizeCode', () => {
  it('accepts the daemon\'s alphabet only (no I, L, O, 0, 1)', () => {
    expect(normalizeCode('ABCDEFGH')).toBe('ABCDEFGH');
    expect(normalizeCode('ABCDEFG1')).toBeNull();
    expect(normalizeCode('ABCDEFGO')).toBeNull();
    expect(normalizeCode('ABCDEFG')).toBeNull();
  });
});

describe('normalizeAddress', () => {
  it('adds https and keeps the origin', () => {
    expect(normalizeAddress('desk.example.ts.net')).toBe('https://desk.example.ts.net');
    expect(normalizeAddress('https://desk.example.ts.net/some/path?x=1')).toBe('https://desk.example.ts.net');
    expect(normalizeAddress('http://127.0.0.1:4722/')).toBe('http://127.0.0.1:4722');
  });

  it('refuses other schemes and empty text', () => {
    expect(normalizeAddress('ftp://desk')).toBeNull();
    expect(normalizeAddress('  ')).toBeNull();
  });
});

describe('defaultHomeName', () => {
  it('names a home after its host\'s first label', () => {
    expect(defaultHomeName('https://desk.example.ts.net')).toBe('Desk');
    expect(defaultHomeName('http://127.0.0.1:4722')).toBe('127.0.0.1');
  });
});
