import { useCallback, useEffect, useId, useState } from 'react';
import { encode } from 'uqr';
import { daemonBase } from './daemon';
import { WebLink } from './markdown';
import {
  checkRemote, failedRuns, fetchRemoteStatus, fetchTailscale, lastSeenLabel, pushLabel, revokeDevice, saveRemoteSettings, sendDeviceTestPush,
  setTerminalInput, setupTailscale, startPairing,
  type RemoteCheckResult, type RemotePairing, type RemoteStatusInfo, type TailscaleReport,
} from './remote';

export const REMOTE_HELP = 'Lets a paired phone reach Sambl over your private network. Sambl listens on this address too; "Set up with Tailscale" puts `tailscale serve` (HTTPS) in front of it and fills in the public address. Off by default; this computer never needs a token.';
export const UNREACHABLE_PAIRING = "Your phone can't reach this address. Set up Tailscale first.";
export const TERMINAL_INPUT_HELP = 'Off: the phone reads plans, terminals and messages, answers questions, accepts, edits or rejects proposed steps, messages orchestrators, picks base branches and lands plans from the landing preview. On: it can also type into terminals, start and stop agents and manage workspaces, worktrees and plans.';

/** Settings → Remote access: the opt-in listener, pairing a phone, and paired devices. */
export function RemoteAccessSection({ live }: { live: boolean }) {
  const headingId = useId();
  const [status, setStatus] = useState<RemoteStatusInfo | null>(null);
  const [draft, setDraft] = useState({ listen: '', public_url: '' });
  const [error, setError] = useState<string | null>(null);
  const [pairing, setPairing] = useState<RemotePairing | null>(null);
  const [tailscale, setTailscale] = useState<TailscaleReport | null>(null);
  const [settingUp, setSettingUp] = useState(false);
  const [checked, setChecked] = useState<RemoteCheckResult | null>(null);
  // Read only once asked for: most visits to Settings are about other things.
  const [open, setOpen] = useState(false);

  const refresh = useCallback(() => {
    fetchRemoteStatus(daemonBase())
      .then((next) => {
        setStatus(next);
        setDraft({ listen: next.settings.listen ?? '', public_url: next.settings.public_url ?? '' });
      })
      .catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  }, []);
  const refreshTailscale = useCallback(() => {
    fetchTailscale(daemonBase()).then(setTailscale, () => setTailscale(null));
  }, []);
  useEffect(() => { if (live && open) { refresh(); refreshTailscale(); } }, [live, open, refresh, refreshTailscale]);

  const run = (action: () => Promise<unknown>, after = refresh) => {
    setError(null);
    action().then(after, (e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  // The listener follows a settings change within a second.
  const save = (enabled: boolean) => run(
    () => saveRemoteSettings(daemonBase(), { ...status?.settings, enabled, listen: draft.listen.trim(), public_url: draft.public_url.trim() }),
    () => { setPairing(null); window.setTimeout(refresh, 1200); },
  );

  const setUp = (replace = false) => {
    setError(null);
    setSettingUp(true);
    setChecked(null);
    setupTailscale(daemonBase(), replace)
      .then((report) => { setTailscale(report); setPairing(null); refresh(); window.setTimeout(refresh, 1200); })
      .catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setSettingUp(false));
  };
  const check = () => run(() => checkRemote(daemonBase()).then(setChecked), () => {});

  const settings = status?.settings;
  const enabled = settings?.enabled ?? false;
  const dirty = !!settings && (draft.listen.trim() !== (settings.listen ?? '') || draft.public_url.trim() !== (settings.public_url ?? ''));
  const disabled = !live || !status;
  return (
    <section className="settings-section remote-access" aria-labelledby={headingId}>
      <div className="settings-section-head">
        <span className="eyebrow">Phone</span>
        <h3 id={headingId}>Remote access</h3>
      </div>
      {!open && (
        <div className="settings-field">
          <button className="btn" type="button" disabled={!live} onClick={() => setOpen(true)}>Set up phone access</button>
          <small>Pair a phone to follow plans, answer questions and land work away from this computer.</small>
        </div>
      )}
      {open && <>
      <ReachLine report={tailscale} checked={checked} disabled={disabled || settingUp} onCheck={check}
        canCheck={!!settings?.public_url && !status?.pair_problem} />
      <TailscaleSetup report={tailscale} busy={settingUp} disabled={disabled} onSetUp={setUp} />
      <div className="skip-field">
        <span className="settings-label switch-row">
          <span id={`${headingId}-switch`}>Serve paired phones</span>
          <button type="button" role="switch" className="switch" aria-checked={enabled} aria-labelledby={`${headingId}-switch`}
            disabled={disabled} onClick={() => save(!enabled)}>
            <span className="switch-track" aria-hidden="true" />
            <span className="switch-text">{enabled ? 'On' : 'Off'}</span>
          </button>
        </span>
        <small>{REMOTE_HELP}</small>
      </div>
      <form className="settings-field" onSubmit={(event) => { event.preventDefault(); if (dirty) save(enabled); }}>
        <label className="settings-label" htmlFor={`${headingId}-listen`}>Listen address</label>
        <input id={`${headingId}-listen`} value={draft.listen} disabled={disabled} placeholder="127.0.0.1:4500"
          onChange={(event) => setDraft({ ...draft, listen: event.target.value })} />
        <label className="settings-label" htmlFor={`${headingId}-url`}>Public address</label>
        <input id={`${headingId}-url`} value={draft.public_url} disabled={disabled} placeholder="https://desk.tail1234.ts.net"
          onChange={(event) => setDraft({ ...draft, public_url: event.target.value })} />
        {dirty && <button className="btn" type="submit" disabled={disabled}>Save</button>}
      </form>
      {status?.listening && <small>Listening on {status.listening}.</small>}
      {status?.error && <small className="settings-error" role="alert">{status.error}</small>}
      {enabled && (
        <div className="settings-field">
          {status?.pair_problem ? (
            <div className="remote-unreachable" role="status">
              <strong>{UNREACHABLE_PAIRING}</strong>
              <small>{status.pair_problem}</small>
              <button className="btn" type="button" disabled={disabled || settingUp} onClick={() => setUp()}>
                {settingUp ? 'Setting up…' : 'Set up with Tailscale'}
              </button>
            </div>
          ) : (
            <button className="btn" type="button" disabled={disabled} onClick={() => run(() => startPairing(daemonBase()).then(setPairing))}>
              Pair a phone
            </button>
          )}
          {pairing && !status?.pair_problem && <PairingCard pairing={pairing} />}
        </div>
      )}
      {status && status.devices.length > 0 && (
        <ul className="remote-devices" aria-label="Paired devices">
          {status.devices.map((device) => (
            <li key={device.id} className="remote-device">
              <div>
                <strong>{device.name}</strong>
                <small> paired {new Date(Number(device.paired_at)).toLocaleDateString()}, last seen {lastSeenLabel(device.last_seen, Date.now())}, {pushLabel(device.push_enabled)}</small>
              </div>
              {device.push_enabled && (
                <button className="btn" type="button" disabled={disabled} onClick={() => run(() => sendDeviceTestPush(daemonBase(), device.id))}>
                  Test notification
                </button>
              )}
              <label className="launch-check" title={TERMINAL_INPUT_HELP}>
                <input type="checkbox" checked={device.allow_terminal_input} disabled={disabled}
                  onChange={(event) => { const allow = event.target.checked; run(() => setTerminalInput(daemonBase(), device.id, allow)); }} />
                <span>Allow terminal input</span>
              </label>
              <button className="btn" type="button" disabled={disabled} onClick={() => run(() => revokeDevice(daemonBase(), device.id))}>
                Revoke
              </button>
            </li>
          ))}
        </ul>
      )}
      {status && status.devices.length > 0 && <small>{TERMINAL_INPUT_HELP}</small>}
      </>}
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </section>
  );
}

/** Where a phone reaches Sambl, or what's wrong, and a Check of the proxy. */
function ReachLine({ report, checked, disabled, canCheck, onCheck }: {
  report: TailscaleReport | null; checked: RemoteCheckResult | null; disabled: boolean; canCheck: boolean; onCheck: () => void;
}) {
  if (!report) return null;
  return (
    <div className="settings-field remote-reach">
      <span className={report.reachable ? 'remote-reach-ok' : 'remote-reach-bad'} role="status">{report.summary}</span>
      {canCheck && (
        <span className="remote-reach-check">
          <button className="btn" type="button" disabled={disabled} onClick={onCheck}>Check</button>
          {checked && <small className={checked.ok ? undefined : 'settings-error'}>{checked.message}</small>}
        </span>
      )}
    </div>
  );
}

/** "Set up with Tailscale": the button, then what is missing with each fix, a serve conflict, or failed commands' output. */
function TailscaleSetup({ report, busy, disabled, onSetUp }: {
  report: TailscaleReport | null; busy: boolean; disabled: boolean; onSetUp: (replace?: boolean) => void;
}) {
  const issues = report?.tailscale.issues ?? [];
  const failed = report ? failedRuns(report) : [];
  return (
    <div className="settings-field tailscale-setup">
      <span className="tailscale-setup-row">
        <button className="btn" type="button" disabled={disabled || busy} onClick={() => onSetUp()}>
          {busy ? 'Setting up…' : 'Set up with Tailscale'}
        </button>
        <small>Runs <code>tailscale serve</code> for the listen address, uses this computer&apos;s ts.net name as the public address and turns remote access on.</small>
      </span>
      {report?.set_up && <small role="status">Set up: your phone opens {report.url}. Remote access is on.</small>}
      {issues.length > 0 && (
        <ul className="tailscale-issues" aria-label="What Tailscale still needs">
          {issues.map((issue) => (
            <li key={issue.code}>
              <strong>{issue.problem}</strong> <small>{issue.fix}</small>
              {issue.command && <code className="pairing-url">{issue.command}</code>}
              {issue.link && <WebLink href={issue.link}>{issue.link}</WebLink>}
            </li>
          ))}
        </ul>
      )}
      {report?.conflict && (
        <div className="tailscale-conflict" role="alert">
          <small>tailscale serve already uses port 443: {report.conflict}. Sambl left it alone.</small>
          <button className="btn" type="button" disabled={disabled || busy} onClick={() => onSetUp(true)}>Replace it</button>
        </div>
      )}
      {failed.map((run) => (
        <pre key={run.command} className="tailscale-output" aria-label={`Output of ${run.command}`}>{`$ ${run.command}\n${run.output ?? ''}`}</pre>
      ))}
    </div>
  );
}

/** QR code of the pairing link, the link and the code, until the code expires. */
function PairingCard({ pairing }: { pairing: RemotePairing }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const left = Math.max(0, Math.ceil((Number(pairing.expires_at) - now) / 1000));
  if (left === 0) return <small className="settings-error" role="status">The pairing code expired. Pair again for a new one.</small>;
  return (
    <div className="pairing-card" role="group" aria-label="Pairing code">
      <QrCode text={pairing.url} />
      <div>
        <small>Scan with the phone's camera, or open:</small>
        <code className="pairing-url">{pairing.url}</code>
        <small>Code <strong className="pairing-code">{pairing.code}</strong>, works once, {Math.floor(left / 60)}:{String(left % 60).padStart(2, '0')} left.</small>
      </div>
    </div>
  );
}

function QrCode({ text }: { text: string }) {
  const { data, size } = encode(text, { ecc: 'M', border: 2 });
  const path = data.flatMap((row, y) => row.map((dark, x) => (dark ? `M${x} ${y}h1v1h-1z` : ''))).join('');
  return (
    <svg className="pairing-qr" viewBox={`0 0 ${size} ${size}`} width={176} height={176} role="img" aria-label="Pairing QR code" shapeRendering="crispEdges">
      <rect width={size} height={size} fill="#fff" />
      <path d={path} fill="#000" />
    </svg>
  );
}
