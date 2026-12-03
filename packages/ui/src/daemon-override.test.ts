// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { parseDaemonOverride } from './daemon';

const conf = JSON.parse(
  readFileSync(new URL('../../../apps/shell/tauri.conf.json', import.meta.url), 'utf8'),
) as { app: { security: { csp: Record<string, string>; devCsp: Record<string, string> } } };

describe('?daemon= override', () => {
  it('accepts the loopback hosts sambld serves on', () => {
    expect(parseDaemonOverride('http://127.0.0.1:4661')).toBe('http://127.0.0.1:4661');
    expect(parseDaemonOverride('http://localhost:4661/')).toBe('http://localhost:4661');
  });

  it('refuses remote hosts, IPv6 loopback (sambld never listens there) and TLS', () => {
    expect(parseDaemonOverride('http://example.com:4499')).toBeNull();
    expect(parseDaemonOverride('http://[::1]:4499')).toBeNull();
    expect(parseDaemonOverride('https://127.0.0.1:4499')).toBeNull();
    expect(parseDaemonOverride('not a url')).toBeNull();
  });

  // Audit 2026-09-30: the override took localhost and [::1] while the
  // shell's CSP let the page reach 127.0.0.1 only.
  it('every host it accepts is allowed by the desktop shell CSP', () => {
    for (const csp of [conf.app.security.csp, conf.app.security.devCsp]) {
      const sources = csp['connect-src'].split(/\s+/);
      for (const host of ['127.0.0.1', 'localhost']) {
        expect(parseDaemonOverride(`http://${host}:4661`)).not.toBeNull();
        expect(sources).toContain(`http://${host}:*`);
      }
    }
  });
});
