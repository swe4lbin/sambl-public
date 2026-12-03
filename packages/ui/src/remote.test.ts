// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import { deviceName, isRemoteUi, lastSeenLabel, pairingCode, withoutPairing } from './remote';

describe('remote access model', () => {
  it('takes the pairing code from the link and drops it from the address', () => {
    expect(pairingCode('?pair=ab12cd34')).toBe('AB12CD34');
    expect(pairingCode('?demo=1')).toBeNull();
    expect(withoutPairing('https://desk.example.ts.net/?pair=AB12&x=1')).toBe('https://desk.example.ts.net/?x=1');
  });

  it('knows a page the remote listener served by its marker', () => {
    const doc = document.implementation.createHTMLDocument('');
    expect(isRemoteUi(doc)).toBe(false);
    const meta = doc.createElement('meta');
    meta.name = 'sambl-remote';
    doc.head.append(meta);
    expect(isRemoteUi(doc)).toBe(true);
  });

  it('names the device and its last visit', () => {
    expect(deviceName('Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)')).toBe('iPhone');
    expect(deviceName('Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36')).toBe('Pixel 9');
    expect(lastSeenLabel(undefined, 0)).toBe('never');
    expect(lastSeenLabel(String(1_000_000 - 5 * 60_000), 1_000_000)).toBe('5 min ago');
  });
});
