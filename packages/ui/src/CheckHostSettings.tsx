import { useEffect, useId, useState } from 'react';
import { usePool } from './store';
import type { CheckHost, CheckHostFallback, TestLevel, WorkspaceCheckHost } from './wire/snapshot';
import type { CheckHostProbe } from './wire/check_host_probe';
import type { CheckHostKey } from './wire/check_host_key';
import type { CheckHostPower, PowerStatus } from './wire/check_host_power';

/*
 * The machine's remote check host (docs/adr/007-remote-check-host.md,
 * section 1): one Linux box that runs the check commands of every workspace
 * over SSH, and each workspace's override of it (off, commands that stay
 * here). Nothing here is secret: the replies carry public keys and paths
 * only.
 */

export const CHECK_HOST_HELP = 'A Linux box that runs the check commands of every workspace over SSH, in a Linux shell. Agents stay on this PC. When the box cannot be used, the checks run here or wait for it (When the host is down). A workspace can turn it off in its own section.';

export const WORKSPACE_CHECK_HOST_HELP = 'Off runs every check of this workspace on this PC, for workspaces whose tests need Windows.';

const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** The text of a form field: blank for none. */
const text = (value: number | null | undefined) => (value == null ? '' : String(value));

/** A whole number from a field: null when blank, undefined when it is not one or is out of range. */
export function wholeNumber(raw: string, min: number, max = Number.MAX_SAFE_INTEGER): number | null | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!/^\d+$/.test(trimmed)) return undefined;
  const value = Number(trimmed);
  return value >= min && value <= max ? value : undefined;
}

/** A size in MiB, as GiB from 1 GiB on. */
export function sizeLabel(mb: number): string {
  if (mb < 1024) return `${mb} MiB`;
  const gib = mb / 1024;
  return `${Number.isInteger(gib) || gib >= 100 ? Math.round(gib) : gib.toFixed(1)} GiB`;
}

/** A long public key cut in the middle: the type, the start and the end. */
export function shortKey(key: string): string {
  const [type, body = '', ...rest] = key.trim().split(/\s+/);
  const cut = body.length > 24 ? `${body.slice(0, 12)}…${body.slice(-8)}` : body;
  return [type, cut, ...rest].filter(Boolean).join(' ');
}

interface Draft {
  destination: string;
  baseDir: string;
  port: string;
  slots: string;
  memory: string;
}

const draftOf = (host: CheckHost | undefined): Draft => ({
  destination: host?.destination ?? '',
  baseDir: host?.base_dir ?? '',
  port: text(host?.port),
  slots: text(host?.slots),
  memory: text(host?.memory_limit_mb),
});

/** The testing levels, least first, for "Still run here up to". */
const LEVELS: [TestLevel, string][] = [['hotfix', 'Hotfix'], ['change-only', 'Change only'], ['affected', 'Affected'], ['full', 'Full']];

const linesOf = (raw: string) => raw.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);

/** "Remote check host" in Settings: the machine's, for every workspace. */
export function CheckHostSettings({ live }: { live: boolean }) {
  const stored = usePool((s) => s.globalSettings.check_host ?? undefined);
  const demo = usePool((s) => s.conn === 'demo');
  const editable = live || demo;
  const id = useId();
  const [draft, setDraft] = useState(() => draftOf(stored));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => setDraft(draftOf(stored)), [stored]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);

  const port = wholeNumber(draft.port, 1, 65535);
  const slots = wholeNumber(draft.slots, 1);
  const memory = wholeNumber(draft.memory, 0);
  const destination = draft.destination.trim();
  const baseDir = draft.baseDir.trim();
  const invalid = port === undefined ? 'The port is a number from 1 to 65535.'
    : slots === undefined ? 'Slots is a number, at least 1.'
    : memory === undefined ? 'The memory cap is a number of MiB, or empty for automatic.'
    : null;
  const dirty = !stored || destination !== stored.destination || baseDir !== stored.base_dir
    || port !== (stored.port ?? null) || slots !== (stored.slots ?? null) || memory !== (stored.memory_limit_mb ?? null);
  const ready = !!destination && !!baseDir && !invalid;

  const send = (host: CheckHost | null) => {
    if (!editable || pending) return;
    setPending(true);
    setError(null);
    setSaved(false);
    void usePool.getState().setCheckHost(host).then((refusal) => {
      setPending(false);
      if (refusal) setError(refusal);
      else setSaved(true);
    });
  };
  const save = () => {
    if (!ready || !dirty || port === undefined || slots === undefined || memory === undefined) return;
    // A different address or port is another box: its pinned key goes.
    const sameBox = !!stored && stored.destination === destination && (stored.port ?? null) === port;
    send({
      ...stored,
      destination,
      base_dir: baseDir,
      port,
      slots,
      memory_limit_mb: memory,
      host_key: sameBox ? stored.host_key ?? null : null,
      enabled: stored?.enabled ?? true,
    });
  };
  const field = (key: keyof Draft) => ({
    value: draft[key],
    disabled: !editable || pending,
    onChange: (event: { target: { value: string } }) => setDraft((current) => ({ ...current, [key]: event.target.value })),
  });
  const enabled = stored?.enabled ?? true;

  return (
    <div className="settings-field check-host" role="group" aria-labelledby={`${id}-label`}>
      <span className="settings-label">
        <span id={`${id}-label`}>Remote check host</span>
        <span className="ps-saved" role="status">{saved ? 'Saved' : pending ? 'Saving…' : ''}</span>
      </span>
      <small>{CHECK_HOST_HELP}</small>
      {stored && (
        <span className="settings-label switch-row check-host-switch">
          <span id={`${id}-on`}>Run checks there</span>
          <button type="button" role="switch" className="switch" aria-checked={enabled} aria-labelledby={`${id}-on`}
            disabled={!editable || pending} onClick={() => send({ ...stored, enabled: !enabled })}>
            <span className="switch-track" aria-hidden="true" />
            <span className="switch-text">{enabled ? 'On' : 'Off'}</span>
          </button>
        </span>
      )}
      {stored && !enabled && <small>Off: the settings stay, and every check of every workspace runs on this PC.</small>}
      <form className="check-host-form" onSubmit={(event) => { event.preventDefault(); save(); }}>
        <label>
          <span>Address</span>
          <input className="ps-input" name="destination" placeholder="sambl@203.0.113.7" spellCheck={false} autoComplete="off" {...field('destination')} />
          <small>user@address: an IP, a DNS name or a Tailscale name. Not an SSH config alias.</small>
        </label>
        <label>
          <span>Base folder</span>
          <input className="ps-input" name="base_dir" placeholder="/srv/sambl" spellCheck={false} autoComplete="off" {...field('baseDir')} />
          <small>An absolute folder on the box. Sambl keeps its checkouts and caches there.</small>
        </label>
        <div className="check-host-numbers">
          <label>
            <span>Port</span>
            <input className="ps-input" name="port" inputMode="numeric" placeholder="22" {...field('port')} />
          </label>
          <label>
            <span>Slots</span>
            <input className="ps-input" name="slots" inputMode="numeric" placeholder="1" {...field('slots')} />
          </label>
          <label>
            <span>Memory cap (MiB)</span>
            <input className="ps-input" name="memory_limit_mb" inputMode="numeric" placeholder="Automatic" {...field('memory')} />
          </label>
        </div>
        <small>Slots: commands that run there at once, shared by all workspaces. Memory cap: for each command; empty splits the box's memory between the slots, 0 is no cap.</small>
        <div className="plan-create check-host-actions">
          <button className="btn sm p" type="submit" disabled={!editable || pending || !dirty || !ready}>Save</button>
          {stored && <button className="btn sm ghost" type="button" disabled={!editable || pending} onClick={() => send(null)}>Remove</button>}
        </div>
        {stored && (stored.destination !== destination || (stored.port ?? null) !== (port ?? null)) && stored.host_key
          && <small>A new address or port drops the pinned key. Pin the new box's key after saving.</small>}
        {invalid && <small className="settings-error" role="alert">{invalid}</small>}
        {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
      </form>
      {stored && (
        <div className="check-host-numbers check-host-fallback">
          <label>
            <span>When the host is down</span>
            <select className="ps-select" name="fallback" value={stored.fallback ?? 'local'} disabled={!editable || pending}
              onChange={(event) => send({ ...stored, fallback: event.target.value as CheckHostFallback })}>
              <option value="local">Run checks on this PC</option>
              <option value="wait">Wait for the host</option>
            </select>
          </label>
          {stored.fallback === 'wait' && (
            <label>
              <span>Still run here up to</span>
              <select className="ps-select" name="local_up_to" value={stored.local_up_to ?? 'hotfix'} disabled={!editable || pending}
                onChange={(event) => send({ ...stored, local_up_to: event.target.value as TestLevel })}>
                {LEVELS.map(([level, label]) => <option key={level} value={level}>{label}</option>)}
              </select>
            </label>
          )}
        </div>
      )}
      {stored && (
        <small>
          {stored.fallback === 'wait'
            ? `While the host cannot be used, checks wait for it (probed every 2 min, their time limit stopped). Checks up to ${LEVELS.find(([level]) => level === (stored.local_up_to ?? 'hotfix'))?.[1]}, --where local ones and Windows-only commands still run on this PC; Verify plan and after-landing checks wait.`
            : 'While the host cannot be used, its commands run on this PC, and the check says so.'}
        </small>
      )}
      {stored && <HostKeyLine host={stored} />}
      {stored && <CheckHostTest live={live} host={stored} />}
      {stored && <LoginKey live={live} host={stored} />}
      {stored && <PowerGroup live={live} host={stored} />}
    </div>
  );
}

/** Says nothing the machine's host does not: no override at all. */
const isDefaultOwn = (own: WorkspaceCheckHost) =>
  own.enabled !== false && !own.local_commands?.length && !own.setup_commands?.length;

/** "Remote check host" in the workspace section of Settings: on, off, or an override of the machine's host. */
export function WorkspaceCheckHostSettings({ workspaceId, live }: { workspaceId: string; live: boolean }) {
  const machine = usePool((s) => s.globalSettings.check_host ?? null);
  const own = usePool((s) => s.workspaceCheckHosts[workspaceId]);
  const demo = usePool((s) => s.conn === 'demo');
  const editable = live || demo;
  const id = useId();
  const storedLocal = (own?.local_commands ?? []).join('\n');
  const [local, setLocal] = useState(storedLocal);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => setLocal(storedLocal), [storedLocal]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const enabled = own?.enabled ?? true;
  const mode = !own ? 'on' : !enabled ? 'off' : 'override';
  const current: WorkspaceCheckHost = { enabled, local_commands: own?.local_commands ?? [], setup_commands: own?.setup_commands ?? [] };
  const send = (next: WorkspaceCheckHost) => {
    if (!editable || pending) return;
    setPending(true);
    setError(null);
    setSaved(false);
    void usePool.getState().setWorkspaceCheckHost(workspaceId, isDefaultOwn(next) ? null : next).then((refusal) => {
      setPending(false);
      if (refusal) setError(refusal);
      else setSaved(true);
    });
  };
  const lines = linesOf(local);
  const dirty = lines.join('\n') !== storedLocal;
  const status = !machine ? 'This machine has no check host: every check runs on this PC. Set one under Remote check host above.'
    : !machine.enabled ? `The check host ${machine.destination} is off: every check runs on this PC.`
    : mode === 'off' ? 'Off: every check of this workspace runs on this PC.'
    : mode === 'override' ? `Override: checks run on ${machine.destination}, with this workspace's own commands below.`
    : `On: checks run on ${machine.destination}.`;

  return (
    <div className="settings-field check-host workspace-check-host" role="group" aria-labelledby={`${id}-label`} data-mode={mode}>
      <span className="settings-label">
        <span id={`${id}-label`}>Remote check host</span>
        <span className="ps-saved" role="status">{saved ? 'Saved' : pending ? 'Saving…' : ''}</span>
      </span>
      <small className="check-host-mode">{status}</small>
      {machine && (
        <span className="settings-label switch-row check-host-switch">
          <span id={`${id}-on`}>Run this workspace's checks there</span>
          <button type="button" role="switch" className="switch" aria-checked={enabled} aria-labelledby={`${id}-on`}
            disabled={!editable || pending} onClick={() => send({ ...current, enabled: !enabled })}>
            <span className="switch-track" aria-hidden="true" />
            <span className="switch-text">{enabled ? 'On' : 'Off'}</span>
          </button>
        </span>
      )}
      {machine && <small>{WORKSPACE_CHECK_HOST_HELP}</small>}
      {machine && enabled && (
        <form className="check-host-form" onSubmit={(event) => { event.preventDefault(); if (dirty) send({ ...current, local_commands: lines }); }}>
          <label>
            <span>Commands that always run here</span>
            <textarea className="ps-input check-host-local" name="local_commands" rows={3} spellCheck={false}
              placeholder="node scripts/verify-*-e2e.mjs" value={local} disabled={!editable || pending}
              onChange={(event) => setLocal(event.target.value)} />
            <small>One per line: the exact command, or a pattern with *. The others run there in a Linux shell as they are, so they must be POSIX.</small>
          </label>
          {current.setup_commands!.length > 0 && (
            <small className="check-host-setups">Setup on the box: {current.setup_commands!.map((setup) => `${setup.repo || '(root)'}: ${setup.command}`).join('; ')}</small>
          )}
          <div className="plan-create check-host-actions">
            <button className="btn sm p" type="submit" disabled={!editable || pending || !dirty}>Save</button>
          </div>
        </form>
      )}
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}

/** The pinned host key, or why nothing runs there yet. */
function HostKeyLine({ host }: { host: CheckHost }) {
  return host.host_key
    ? <small className="check-host-pinned">Host key: pinned · <code title={host.host_key}>{shortKey(host.host_key)}</code></small>
    : <small className="check-host-unpinned">Host key: not pinned yet. Nothing runs there until it is. Test the connection to see the key to pin.</small>;
}

/** "Test connection": the probe, and the key to pin. */
function CheckHostTest({ live, host }: { live: boolean; host: CheckHost }) {
  const [busy, setBusy] = useState<'test' | 'pin' | null>(null);
  const [probe, setProbe] = useState<CheckHostProbe | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A probe of another address says nothing about this one.
  useEffect(() => { setProbe(null); setError(null); }, [host.destination, host.port, host.base_dir]);
  const run = (pin?: string) => {
    if (!live || busy) return;
    setBusy(pin ? 'pin' : 'test');
    setError(null);
    usePool.getState().testCheckHost(pin)
      .then((result) => setProbe(result), (failure) => setError(errorText(failure)))
      .finally(() => setBusy(null));
  };
  const facts = probe ? [
    probe.git ? `Git: ${probe.git}` : probe.reachable ? 'Git: not found' : null,
    probe.os === 'darwin' ? 'Host: macOS. Memory caps: soft (the RSS of each command\'s process group, sampled each second; swap stays on)' : null,
    probe.os !== 'darwin' && probe.reachable && probe.systemd != null ? `Memory caps (systemd): ${probe.systemd ? 'yes' : 'no'}` : null,
    probe.os === 'darwin' && probe.case_sensitive != null
      ? probe.case_sensitive ? 'Base folder: case-sensitive volume' : 'Base folder: case-insensitive volume. Checks miss file-name case errors Linux catches; use a case-sensitive APFS volume.'
      : null,
    ...(probe.missing ?? []).map((missing) => `Missing: ${missing}`),
    probe.memory_mb != null ? `Memory: ${sizeLabel(probe.memory_mb)}` : null,
    probe.disk_free_mb != null ? `Free disk: ${sizeLabel(probe.disk_free_mb)}` : null,
  ].filter((fact): fact is string => !!fact) : [];
  return (
    <div className="check-host-test" aria-busy={!!busy}>
      <div className="plan-create">
        <button className="btn sm" type="button" disabled={!live || !!busy} onClick={() => run()}>
          {busy === 'test' ? 'Testing…' : 'Test connection'}
        </button>
        {busy && <small role="status">This can take up to 30 s.</small>}
      </div>
      {probe && (
        <div className="check-host-probe" data-ok={probe.ok}>
          <small className={probe.ok ? 'check-host-ok' : 'check-host-problem'} role="status">
            {probe.pinned ? 'Key pinned. ' : ''}{probe.ok ? 'Checks can run there now.' : probe.problem ?? (probe.reachable ? 'The host answered, but checks cannot run there yet.' : 'The host cannot be reached.')}
          </small>
          {facts.length > 0 && <ul className="check-host-facts">{facts.map((fact) => <li key={fact}>{fact}</li>)}</ul>}
          {probe.offered_fingerprint && !probe.pinned && (
            <div className="check-host-offer">
              <small>The host offers this key:</small>
              <code className="check-host-fingerprint">{probe.offered_fingerprint}</code>
              <small>Compare it with the fingerprint your provider's console shows for this server. Pin it only when they match.</small>
              <div className="plan-create">
                <button className="btn sm p" type="button" disabled={!live || !!busy} onClick={() => run(probe.offered_fingerprint!)}>
                  {busy === 'pin' ? 'Pinning…' : 'Pin this key'}
                </button>
              </div>
            </div>
          )}
        </div>
      )}
      {!live && <small>Connect to the daemon to test the connection.</small>}
      {error && <small className="settings-error" role="alert">Not tested: {error}</small>}
    </div>
  );
}

/** The login key's public half, for the host's authorized_keys. */
function LoginKey({ live, host }: { live: boolean; host: CheckHost }) {
  const [key, setKey] = useState<CheckHostKey | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState('');
  useEffect(() => {
    if (!live) return;
    let alive = true;
    setError(null);
    usePool.getState().checkHostKey(false)
      .then((result) => { if (alive) setKey(result); }, (failure) => { if (alive) setError(errorText(failure)); });
    return () => { alive = false; };
  }, [live, host.destination, host.port, host.base_dir, host.identity_file]);
  const generate = () => {
    if (!live || busy) return;
    setBusy(true);
    setError(null);
    usePool.getState().checkHostKey(true)
      .then((result) => setKey(result), (failure) => setError(errorText(failure)))
      .finally(() => setBusy(false));
  };
  const line = key?.authorized_keys_line ?? key?.public_key ?? null;
  const copy = () => {
    const clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard;
    if (!line || !clipboard?.writeText) { setCopied('Copy failed'); return; }
    clipboard.writeText(line).then(() => setCopied('Copied'), () => setCopied('Copy failed'));
  };
  return (
    <div className="check-host-key">
      <span className="settings-label">
        <span>Login key</span>
        <span className="ps-saved" role="status">{copied}</span>
      </span>
      {key && line && <>
        <pre className="check-host-key-line" aria-label="authorized_keys line">{line}</pre>
        <div className="plan-create">
          <button className="btn sm" type="button" onClick={copy}>Copy</button>
        </div>
        <small>Add this line to ~/.ssh/authorized_keys of the user on the box. The private key stays on this PC: {key.identity_file}.</small>
      </>}
      {key && !line && <>
        <small>No login key yet{key.identity_file ? ` (${key.identity_file})` : ''}.</small>
        {!host.identity_file && (
          <div className="plan-create">
            <button className="btn sm p" type="button" disabled={!live || busy} onClick={generate}>{busy ? 'Making…' : 'Make a key'}</button>
          </div>
        )}
      </>}
      {!live && <small>Connect to the daemon to see the login key.</small>}
      {error && <small className="settings-error" role="alert">Key not read: {error}</small>}
    </div>
  );
}

/** What the power badge says for each state. */
export const POWER_STATE_LABEL: Record<PowerStatus, string> = {
  off: 'Off', starting: 'Starting', up: 'Up', stopping: 'Stopping', error: 'Error',
};

/** "HH:MM" of an epoch-ms string. */
const clockTime = (ms: string) => new Date(Number(ms)).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

/** How often the open group reads the power state again. */
const POWER_POLL_MS = 15_000;

interface PowerDraft {
  provider: 'none' | 'scaleway';
  zone: string;
  serverId: string;
  powerOn: 'auto' | 'ask';
  idle: string;
}

const powerDraftOf = (host: CheckHost): PowerDraft => ({
  provider: host.power ? 'scaleway' : 'none',
  zone: host.power?.provider.zone ?? '',
  serverId: host.power?.provider.server_id ?? '',
  powerOn: host.power?.power_on ?? 'auto',
  idle: text(host.power?.idle_minutes),
});

/** Power: the box's state, who powers it on and off, and the API token. */
function PowerGroup({ live, host }: { live: boolean; host: CheckHost }) {
  const demo = usePool((s) => s.conn === 'demo');
  const reachable = live || demo;
  const id = useId();
  const [power, setPower] = useState<CheckHostPower | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [busy, setBusy] = useState<'on' | 'off' | null>(null);
  const [draft, setDraft] = useState(() => powerDraftOf(host));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => setDraft(powerDraftOf(host)), [host]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  useEffect(() => {
    if (!reachable) return;
    let alive = true;
    const read = () => usePool.getState().checkHostPower('status')
      .then((result) => { if (alive) { setPower(result); setReadError(null); } }, (failure) => { if (alive) setReadError(errorText(failure)); });
    void read();
    const timer = setInterval(() => { void read(); }, POWER_POLL_MS);
    return () => { alive = false; clearInterval(timer); };
  }, [reachable, host.power]);

  const powerNow = (action: 'on' | 'off') => {
    if (!reachable || busy) return;
    setBusy(action);
    setReadError(null);
    usePool.getState().checkHostPower(action)
      .then((result) => setPower(result), (failure) => setReadError(errorText(failure)))
      .finally(() => setBusy(null));
  };

  const idle = wholeNumber(draft.idle, 0);
  const zone = draft.zone.trim();
  const serverId = draft.serverId.trim();
  const invalid = draft.provider === 'none' ? null
    : !zone || !serverId ? 'Scaleway needs the zone and the server ID.'
    : idle === undefined ? 'Power off after is a number of minutes, or empty for 30.'
    : null;
  const stored = host.power ?? null;
  const dirty = draft.provider === 'none' ? !!stored
    : !stored || zone !== stored.provider.zone || serverId !== stored.provider.server_id
      || draft.powerOn !== (stored.power_on ?? 'auto') || (idle ?? null) !== (stored.idle_minutes ?? null);
  const save = () => {
    if (!reachable || pending || !dirty || invalid || idle === undefined) return;
    const next: CheckHost = {
      ...host,
      power: draft.provider === 'none' ? null : {
        provider: { kind: 'scaleway', zone, server_id: serverId },
        power_on: draft.powerOn,
        idle_minutes: idle,
      },
    };
    setPending(true);
    setError(null);
    setSaved(false);
    void usePool.getState().setCheckHost(next).then((refusal) => {
      setPending(false);
      if (refusal) setError(refusal);
      else setSaved(true);
    });
  };
  const field = (key: 'zone' | 'serverId' | 'idle') => ({
    value: draft[key],
    disabled: !reachable || pending,
    onChange: (event: { target: { value: string } }) => setDraft((current) => ({ ...current, [key]: event.target.value })),
  });
  const state = power?.state ?? null;

  return (
    <div className="check-host-power" role="group" aria-labelledby={`${id}-label`}>
      <span className="settings-label">
        <span id={`${id}-label`}>Power</span>
        <span className="ps-saved" role="status">{saved ? 'Saved' : pending ? 'Saving…' : ''}</span>
      </span>
      {stored ? (
        <div className="check-host-power-state">
          <span className="check-host-power-badge" data-state={state ?? 'unknown'}>{state ? POWER_STATE_LABEL[state] : 'Unknown'}</span>
          {power?.provider && <small>{power.provider}</small>}
        </div>
      ) : <small>No power control: the box is on, or you start it yourself.</small>}
      {stored && power?.detail && (state === 'error'
        ? <small className="settings-error check-host-power-detail" role="alert">{power.detail}</small>
        : <small className="check-host-power-detail">{power.detail}</small>)}
      {stored && power?.kept_on_by && <small>Kept on: {power.kept_on_by}</small>}
      {stored && power?.idle_off_at && <small>Powers off at {clockTime(power.idle_off_at)} if unused</small>}
      {stored && (
        <div className="plan-create">
          <button className="btn sm" type="button" disabled={!reachable || !!busy} onClick={() => powerNow('on')}>{busy === 'on' ? 'Powering on…' : 'Power on'}</button>
          <button className="btn sm ghost" type="button" disabled={!reachable || !!busy} onClick={() => powerNow('off')}>{busy === 'off' ? 'Powering off…' : 'Power off'}</button>
        </div>
      )}
      {stored && power && (power.token_set
        ? <small className="check-host-token">API token: set{power.token_file ? ` (${power.token_file})` : ''}.</small>
        : <small className="check-host-token check-host-problem">API token: not set. Set it from a terminal: sambl check-host power --token-file &lt;file&gt;. Sambl keeps it in a file only you can read, never in the settings.</small>)}
      {stored && readError && <small className="settings-error" role="alert">Power not read: {readError}</small>}
      <form className="check-host-form" onSubmit={(event) => { event.preventDefault(); save(); }}>
        <label>
          <span>Provider</span>
          <select className="ps-select" name="power_provider" value={draft.provider} disabled={!reachable || pending}
            onChange={(event) => setDraft((current) => ({ ...current, provider: event.target.value as PowerDraft['provider'] }))}>
            <option value="none">None</option>
            <option value="scaleway">Scaleway</option>
          </select>
        </label>
        {draft.provider === 'scaleway' && <>
          <div className="check-host-numbers check-host-power-ids">
            <label>
              <span>Zone</span>
              <input className="ps-input" name="power_zone" placeholder="nl-ams-1" spellCheck={false} autoComplete="off" {...field('zone')} />
            </label>
            <label>
              <span>Server ID</span>
              <input className="ps-input" name="power_server_id" spellCheck={false} autoComplete="off" {...field('serverId')} />
            </label>
          </div>
          <label>
            <span>Power on</span>
            <select className="ps-select" name="power_on" value={draft.powerOn} disabled={!reachable || pending}
              onChange={(event) => setDraft((current) => ({ ...current, powerOn: event.target.value as PowerDraft['powerOn'] }))}>
              <option value="auto">Auto</option>
              <option value="ask">Ask</option>
            </select>
            <small>{draft.powerOn === 'auto' ? 'Sambl powers it on when a stage starts or a check needs it.' : 'Each power-on waits for your approval.'}</small>
          </label>
          <label>
            <span>Power off after (minutes idle)</span>
            <input className="ps-input" name="power_idle_minutes" inputMode="numeric" placeholder="30" {...field('idle')} />
            <small>Idle: no remote check and no running plan in a workspace that uses it. Empty is 30, 0 is never.</small>
          </label>
          <small>Sambl only powers this server on and off. It never creates, deletes or resizes servers or volumes.</small>
        </>}
        <div className="plan-create check-host-actions">
          <button className="btn sm p" type="submit" disabled={!reachable || pending || !dirty || !!invalid}>Save power</button>
        </div>
        {draft.provider === 'scaleway' && invalid && <small className="settings-error" role="alert">{invalid}</small>}
        {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
      </form>
    </div>
  );
}
