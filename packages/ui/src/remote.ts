/**
 * Remote access (docs/remote-access.md): a phone opens the UI the daemon's
 * remote listener serves, pairs with a one-time code, and from then on its
 * requests carry the device cookie that `POST /pair` set.
 */
import { create } from 'zustand';
import { postCmd } from './daemon';
import type { RemotePairing } from './wire/remote_pairing';
import type { RemoteSettings, RemoteStatusInfo } from './wire/remote_status';
import type { TailscaleReport, TailscaleRun } from './wire/tailscale_report';
import type { RemoteCheckResult } from './wire/remote_check_result';

export type { RemotePairing } from './wire/remote_pairing';
export type { RemoteDeviceInfo, RemoteSettings, RemoteStatusInfo } from './wire/remote_status';
export type { TailscaleIssue, TailscaleReport, TailscaleRun } from './wire/tailscale_report';
export type { RemoteCheckResult } from './wire/remote_check_result';

/** What this browser may do: the desktop (not a remote page) is trusted with everything. */
export interface DeviceState {
  /** The paired device's id on a remote page; null on the desktop or before whoami answered. */
  deviceId: string | null;
  /** The device's "Allow terminal input" (always on for the desktop). */
  allowTerminalInput: boolean;
  /** The daemon refused this device's token (revoked, expired): show pairing again. */
  unpaired: boolean;
  /** Phone push: the daemon's VAPID public key (base64url) to subscribe with. */
  vapidKey?: string | null;
  /** Phone push on this device: null = not subscribed. */
  pushEnabled?: boolean | null;
}

export const useDevice = create<DeviceState>(() => ({
  deviceId: null,
  allowTerminalInput: typeof document === 'undefined' || !isRemoteUi(),
  unpaired: false,
}));

// daemon.ts raises it on any 401 (`UNPAIRED_EVENT`; not imported, so tests that mock the client still load this).
if (typeof window !== 'undefined') {
  window.addEventListener('sambl:unpaired', () => {
    if (!useDevice.getState().unpaired) useDevice.setState({ unpaired: true });
  });
}

/** The daemon marks the `index.html` its remote listener serves. */
export function isRemoteUi(doc: Document = document): boolean {
  return doc.querySelector('meta[name="sambl-remote"]') !== null;
}

/** `?pair=<code>` of a pairing link, normalized; null when absent. */
export function pairingCode(search: string): string | null {
  const code = new URLSearchParams(search).get('pair')?.trim().toUpperCase();
  return code ? code : null;
}

/** The URL without its `pair` parameter, so a reload never reuses the code. */
export function withoutPairing(href: string): string {
  const url = new URL(href);
  url.searchParams.delete('pair');
  return url.toString();
}

/** A device name the phone suggests for itself. */
export function deviceName(userAgent: string): string {
  if (/iPhone/.test(userAgent)) return 'iPhone';
  if (/iPad/.test(userAgent)) return 'iPad';
  const android = /Android[^;)]*;\s*([^;)]+?)(?:\s+Build|\))/.exec(userAgent);
  if (android?.[1] && android[1] !== 'K') return android[1].trim();
  if (/Android/.test(userAgent)) return 'Android phone';
  return 'Phone';
}

/** "just now", "5 min ago", "3 h ago", else the date. */
export function lastSeenLabel(millis: string | null | undefined, now: number): string {
  if (!millis) return 'never';
  const at = Number(millis);
  if (!Number.isFinite(at) || at <= 0) return 'never';
  const minutes = Math.floor((now - at) / 60_000);
  if (minutes < 1) return 'just now';
  if (minutes < 60) return `${minutes} min ago`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)} h ago`;
  return new Date(at).toLocaleDateString();
}

/** Exchange a pairing code for this device's cookie. Throws the daemon's reason. */
export async function pairDevice(base: string, code: string, name: string): Promise<void> {
  const res = await fetch(`${base}/pair`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ code, name }),
  });
  if (!res.ok) {
    const body: unknown = await res.json().catch(() => null);
    const error = body && typeof body === 'object' && 'error' in body && typeof body.error === 'string' ? body.error : `pairing failed (${res.status})`;
    throw new Error(error);
  }
}

/** How long the launch check waits for `/remote/whoami` (it takes the daemon lock, often busy for seconds). */
export const WHOAMI_TIMEOUT_MS = 20_000;

/**
 * Whether this browser holds a valid device token for the daemon at `base`;
 * records the device and its terminal-input grant when it does.
 */
export async function isPaired(base: string, timeoutMs = WHOAMI_TIMEOUT_MS): Promise<boolean> {
  // Only a 401 means unpaired; no answer (Tailscale still connecting, a dead link) throws.
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), timeoutMs);
  let res: Response;
  try {
    res = await fetch(`${base}/remote/whoami`, { signal: abort.signal });
  } catch (e) {
    throw abort.signal.aborted ? new Error(`no answer from Sambl in ${Math.round(timeoutMs / 1000)} s`) : e;
  } finally {
    clearTimeout(timer);
  }
  if (res.status === 401) return false;
  if (!res.ok) throw new Error(`whoami ${res.status}`);
  const who: unknown = await res.json().catch(() => null);
  const grant = who && typeof who === 'object'
    ? who as { device_id?: unknown; allow_terminal_input?: unknown; local?: unknown; vapid_public_key?: unknown; push_enabled?: unknown }
    : {};
  useDevice.setState({
    deviceId: typeof grant.device_id === 'string' ? grant.device_id : null,
    allowTerminalInput: grant.local === true || grant.allow_terminal_input === true,
    unpaired: false,
    vapidKey: typeof grant.vapid_public_key === 'string' ? grant.vapid_public_key : null,
    pushEnabled: typeof grant.push_enabled === 'boolean' ? grant.push_enabled : null,
  });
  return true;
}

function resultOf<T>(response: unknown): T {
  return (response as { result: T }).result;
}

export async function fetchRemoteStatus(base: string): Promise<RemoteStatusInfo> {
  return resultOf<RemoteStatusInfo>(await postCmd(base, { kind: 'remote-status' }));
}

export async function saveRemoteSettings(base: string, settings: RemoteSettings): Promise<void> {
  await postCmd(base, { kind: 'remote-set-settings', settings });
}

/** Tailscale on this computer and whether a phone reaches Sambl; the daemon runs the Tailscale CLI. */
export async function fetchTailscale(base: string): Promise<TailscaleReport> {
  return resultOf<TailscaleReport>(await postCmd(base, { kind: 'remote-tailscale' }, { timeoutMs: 30_000 }));
}

/** `tailscale serve` for the listener, the ts.net public URL and remote access on; `replace` replaces another port-443 config. */
export async function setupTailscale(base: string, replace = false): Promise<TailscaleReport> {
  return resultOf<TailscaleReport>(await postCmd(base, { kind: 'remote-setup-tailscale', replace }, { timeoutMs: 90_000 }));
}

/** Fetch `<public url>/remote/whoami` without a token from the daemon: a 401 proves the proxy reaches the listener. */
export async function checkRemote(base: string): Promise<RemoteCheckResult> {
  return resultOf<RemoteCheckResult>(await postCmd(base, { kind: 'remote-check' }, { timeoutMs: 20_000 }));
}

/** The commands of a setup that failed, for showing their output. */
export function failedRuns(report: TailscaleReport): TailscaleRun[] {
  return report.error ? (report.ran ?? []).filter((run) => run.code !== 0) : [];
}

export async function startPairing(base: string): Promise<RemotePairing> {
  return resultOf<RemotePairing>(await postCmd(base, { kind: 'remote-pair-start' }));
}

export async function setTerminalInput(base: string, deviceId: string, allow: boolean): Promise<void> {
  await postCmd(base, { kind: 'remote-device-set', device_id: deviceId, allow_terminal_input: allow });
}

/** A device's phone push as the device list shows it. */
export function pushLabel(enabled: boolean | null | undefined): string {
  if (enabled == null) return 'notifications not set up';
  return enabled ? 'notifications on' : 'notifications off';
}

export async function sendDeviceTestPush(base: string, deviceId: string): Promise<void> {
  await postCmd(base, { kind: 'push-test', device_id: deviceId });
}

export async function revokeDevice(base: string, deviceId: string): Promise<void> {
  await postCmd(base, { kind: 'remote-device-revoke', device_id: deviceId });
}
