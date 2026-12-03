/*
 * Pairing with a home (app-design, "Pairing"): read the scanned or pasted
 * link (or an address and a code), check the address is a Sambl remote
 * listener, `POST /pair`, and keep the home and its token.
 */
import { ApiError, type Fetch, hostOf, pairDevice, probeHome } from '@/api/client';
import { defaultHomeName, normalizeAddress, normalizeCode, parsePairInput } from './pair-link';
import type { Home, HomesStore } from './store';

export interface PairInput {
  /** The scanned or pasted link, or a bare code. */
  link: string;
  /** The address, when the link is a bare code (or to override the link's). */
  address?: string;
  /** This phone's name as the computer lists it. */
  deviceName: string;
  /** The home's name in the app; defaults to the first label of its host. */
  homeName?: string;
}

/** A pairing failure with the sentence the screen shows. */
export class PairingError extends Error {
  constructor(message: string, readonly field: 'link' | 'address' | 'none' = 'none') {
    super(message);
    this.name = 'PairingError';
  }
}

/** The address and code to pair with, or a PairingError saying what is missing. */
export function resolvePairTarget(input: Pick<PairInput, 'link' | 'address'>): { baseUrl: string; code: string } {
  const typedAddress = input.address?.trim() ? normalizeAddress(input.address) : null;
  if (input.address?.trim() && !typedAddress) throw new PairingError('That address does not look right: use the https address the computer shows.', 'address');
  const target = parsePairInput(input.link) ?? (normalizeCode(input.link) ? { code: normalizeCode(input.link)! } : null);
  if (!target) throw new PairingError('Paste the pairing link (…/?pair=CODE) or its 8-character code.', 'link');
  const baseUrl = typedAddress ?? target.baseUrl;
  if (!baseUrl) throw new PairingError('Enter the computer\'s address with the code.', 'address');
  return { baseUrl, code: target.code };
}

export async function pairWithHome(input: PairInput, store: HomesStore, fetchImpl?: Fetch): Promise<Home> {
  const { baseUrl, code } = resolvePairTarget(input);
  const host = hostOf(baseUrl);
  try {
    await probeHome(baseUrl, fetchImpl);
    const paired = await pairDevice(baseUrl, code, input.deviceName.trim() || 'iPhone', fetchImpl);
    return await store.add({ name: input.homeName?.trim() || defaultHomeName(baseUrl), baseUrl, deviceId: paired.device_id, token: paired.token });
  } catch (e) {
    if (!(e instanceof ApiError)) throw e;
    switch (e.kind) {
      case 'unreachable':
        throw new PairingError(`Can't reach ${host}. Is Tailscale on and connected on this phone? Is the computer awake?`);
      case 'not-sambl':
        throw new PairingError(`${host} is not a Sambl computer with remote access on.`, 'address');
      case 'protocol':
        throw new PairingError(`Sambl on ${host} is a different version: ${e.message}`);
      default:
        // 403 from /pair: wrong, used or expired code (the daemon's words).
        throw new PairingError(e.status === 403 ? `The computer refused the code: ${e.message}. Make a new code and try again.` : e.message, 'link');
    }
  }
}
