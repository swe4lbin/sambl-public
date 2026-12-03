import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { daemonBase } from './daemon';
import { deviceName, isPaired, isRemoteUi, pairDevice, pairingCode, useDevice, withoutPairing } from './remote';

/** Shown when a paired device's token stops working. */
export const REVOKED_NOTICE = 'This device is no longer paired: its access was revoked or has expired. Pair it again.';

/** Retries of an unanswered launch check: 2 s, doubling, at most this. */
export const GATE_RETRY_MAX_MS = 30_000;
const GATE_RETRY_FIRST_MS = 2_000;

type GateState =
  | { kind: 'checking' }
  | { kind: 'paired' }
  | { kind: 'unpaired'; error: string | null }
  /** The daemon did not answer (no network, Tailscale still connecting, a restart, a 5xx): retrying, never pairing. */
  | { kind: 'unreachable'; error: string; retryAt: number };

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * On a page the daemon's remote listener served: redeem a pairing link's
 * code, then show the app only once this browser holds a device token. A
 * token the daemon later refuses (revoked, expired) brings pairing back.
 * Only a 401 means unpaired: when the daemon does not answer, it says so and
 * retries (with a backoff, and at once when the page comes back or goes
 * online). Everywhere else (desktop shell, dev server) it renders the app as is.
 */
export function RemoteGate({ children }: { children: ReactNode }) {
  const [state, setState] = useState<GateState>(() => (isRemoteUi() ? { kind: 'checking' } : { kind: 'paired' }));
  const failures = useRef(0);
  const retryTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const mounted = useRef(true);

  /** whoami: paired, unpaired on a 401, else unreachable with the next retry scheduled. */
  const check = useCallback((unpairedError: string | null = null) => {
    if (retryTimer.current !== undefined) clearTimeout(retryTimer.current);
    retryTimer.current = undefined;
    setState((s) => (s.kind === 'unreachable' ? s : { kind: 'checking' }));
    isPaired(daemonBase()).then(
      (paired) => {
        if (!mounted.current) return;
        failures.current = 0;
        setState(paired ? { kind: 'paired' } : { kind: 'unpaired', error: unpairedError });
      },
      (e: unknown) => {
        if (!mounted.current) return;
        const delay = Math.min(GATE_RETRY_FIRST_MS * 2 ** failures.current, GATE_RETRY_MAX_MS);
        failures.current += 1;
        retryTimer.current = setTimeout(() => check(unpairedError), delay);
        setState({ kind: 'unreachable', error: message(e), retryAt: Date.now() + delay });
      },
    );
  }, []);

  useEffect(() => {
    mounted.current = true;
    if (!isRemoteUi()) return;
    const base = daemonBase();
    const code = pairingCode(window.location.search);
    if (code) {
      pairDevice(base, code, deviceName(navigator.userAgent)).then(
        () => check('Pairing did not take: try again.'),
        (e: unknown) => setState({ kind: 'unpaired', error: message(e) }),
      );
    } else check();
    // A code works once: never leave it in the address bar or history.
    if (code) window.history.replaceState(null, '', withoutPairing(window.location.href));
    return () => {
      mounted.current = false;
      if (retryTimer.current !== undefined) clearTimeout(retryTimer.current);
    };
  }, [check]);

  // Back in front or back online: retry now rather than at the backoff's end.
  const unreachable = state.kind === 'unreachable';
  useEffect(() => {
    if (!unreachable) return;
    const now = () => {
      if (document.visibilityState === 'hidden') return;
      failures.current = 0;
      check();
    };
    document.addEventListener('visibilitychange', now);
    window.addEventListener('pageshow', now);
    window.addEventListener('online', now);
    return () => {
      document.removeEventListener('visibilitychange', now);
      window.removeEventListener('pageshow', now);
      window.removeEventListener('online', now);
    };
  }, [unreachable, check]);

  const unpaired = useDevice((s) => s.unpaired);
  if (state.kind === 'paired' && unpaired && isRemoteUi()) {
    return <PairForm error={REVOKED_NOTICE} onPaired={() => check('Pairing did not take: try again.')} />;
  }
  if (state.kind === 'paired') return <>{children}</>;
  if (state.kind === 'checking') return <div className="remote-gate"><p>Connecting to Sambl…</p></div>;
  if (state.kind === 'unreachable') {
    return <Unreachable error={state.error} retryAt={state.retryAt} onRetry={() => { failures.current = 0; check(); }} />;
  }
  return <PairForm error={state.error} onPaired={() => check('Pairing did not take: try again.')} />;
}

/** No answer from the daemon: what failed, when the next try is, and Retry. */
function Unreachable({ error, retryAt, onRetry }: { error: string; retryAt: number; onRetry: () => void }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  const seconds = Math.max(0, Math.ceil((retryAt - Date.now()) / 1000));
  const offline = typeof navigator !== 'undefined' && navigator.onLine === false;
  return (
    <div className="remote-gate" data-gate="unreachable">
      <h1>Can't reach Sambl</h1>
      <p>{offline
        ? 'This phone has no network. Sambl tries again when it is back online.'
        : 'This phone is still paired. The computer running Sambl did not answer: it may be asleep, restarting, or Tailscale may still be connecting.'}</p>
      <p className="remote-gate-retry" role="status">{seconds > 0 ? `Trying again in ${seconds} s…` : 'Trying again…'}</p>
      <button className="btn p" type="button" onClick={onRetry}>Retry now</button>
      <p className="remote-gate-reason">{error}</p>
    </div>
  );
}

function PairForm({ error, onPaired }: { error: string | null; onPaired: () => void }) {
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState(error);
  const submit = () => {
    setBusy(true);
    setFailure(null);
    pairDevice(daemonBase(), code.trim().toUpperCase(), deviceName(navigator.userAgent))
      .then(onPaired, (e: unknown) => setFailure(message(e)))
      .finally(() => setBusy(false));
  };
  return (
    <div className="remote-gate">
      <h1>Pair this phone with Sambl</h1>
      <p>On the computer running Sambl, open Settings, Remote access, Pair a phone, then scan the QR code or type its code here.</p>
      <form onSubmit={(event) => { event.preventDefault(); if (code.trim()) submit(); }}>
        <input aria-label="Pairing code" value={code} autoCapitalize="characters" autoComplete="one-time-code"
          onChange={(event) => setCode(event.target.value)} />
        <button className="btn p" type="submit" disabled={busy || !code.trim()}>Pair</button>
      </form>
      {failure && <p className="settings-error" role="alert">{failure}</p>}
    </div>
  );
}
