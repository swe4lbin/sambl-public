import { useEffect, useId, useRef, useState } from 'react';
import { daemonBase, fetchHealth, type DaemonHealth as Health } from './daemon';
import { connStatus } from './icons';
import { capLabel } from './runs-model';
import { checkPlace } from './checks-model';
import { parseTime, relativeTime } from './home-model';
import { usePool } from './store';
import { checkHostPart } from './private-parts';

/**
 * The top bar's daemon state (v4, docs/mockups/v4/shots/02j-health-popover.png):
 * "sambld" with a status dot; clicking it opens a popover with what the app
 * knows about the daemon. Every row is real data: the connection state, the
 * version, protocol and pid from `GET /health` (fetched when the popover
 * opens, live only), when this daemon started (the snapshot's previous-panes
 * record), the machine's memory and caps (the snapshot's memory limits) and
 * the check host (Settings) with the checks running on it now. Rows the
 * daemon did not provide are left out, never estimated.
 */
export function DaemonHealth() {
  const conn = usePool((s) => s.conn);
  const connReason = usePool((s) => s.connReason);
  const reconnecting = usePool((s) => s.reconnecting);
  const previousPanes = usePool((s) => s.previousPanes);
  const memory = usePool((s) => s.memoryLimits);
  const checkHost = usePool((s) => s.globalSettings.check_host ?? null);
  const remoteRunning = usePool((s) => s.checks.filter((check) => check.status === 'running' && checkPlace(check)).length);
  const [open, setOpen] = useState(false);
  const [health, setHealth] = useState<Health | null>(null);
  const [healthError, setHealthError] = useState<string | null>(null);
  const popId = useId();
  const hostRef = useRef<HTMLSpanElement>(null);
  const status = connStatus(conn, connReason, reconnecting);
  const dot = conn === 'live' ? 'live' : conn === 'demo' ? 'need' : reconnecting ? 'need' : 'bad';
  const word = conn === 'live' ? (health?.stalled?.length ? 'stalled' : 'healthy') : conn === 'demo' ? 'demo' : reconnecting ? 'reconnecting' : conn === 'boot' ? 'connecting' : 'offline';

  useEffect(() => {
    if (!open) return;
    setHealth(null);
    setHealthError(null);
    if (conn !== 'live') return;
    let alive = true;
    fetchHealth(daemonBase()).then((found) => { if (alive) setHealth(found); }, (error: unknown) => { if (alive) setHealthError(error instanceof Error ? error.message : String(error)); });
    return () => { alive = false; };
  }, [open, conn]);

  // Esc or a click elsewhere closes it.
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') { e.preventDefault(); setOpen(false); } };
    const onDown = (e: MouseEvent) => { if (!hostRef.current?.contains(e.target as Node)) setOpen(false); };
    window.addEventListener('keydown', onKey);
    window.addEventListener('pointerdown', onDown);
    return () => { window.removeEventListener('keydown', onKey); window.removeEventListener('pointerdown', onDown); };
  }, [open]);

  const startedAt = previousPanes ? parseTime(previousPanes.restarted_at) : undefined;
  const now = Date.now();
  const port = (() => { try { return new URL(daemonBase(), typeof location !== 'undefined' ? location.href : 'http://localhost').port; } catch { return ''; } })();
  const hostState = !checkHost ? 'none' : checkHost.enabled === false ? 'off' : !checkHostPart?.isPinned(checkHost) ? 'not pinned' : 'on';
  return (
    <span className="sb-daemon-host" ref={hostRef}>
      <button type="button" className={'sb-daemon conn-' + conn + (reconnecting ? ' reconnecting' : '')} aria-haspopup="dialog" aria-expanded={open} aria-controls={open ? popId : undefined}
        title={`${status.hint} · click for the daemon's health`} onClick={() => setOpen((was) => !was)}>
        {/* Connected: only the dot shows (the name stays for screen readers and the title); anything else names it. */}
        <b className={conn === 'live' ? 'sr-only' : undefined}>sambld</b><span className={'sdot ' + dot} aria-hidden="true" />
      </button>
      {open && (
        <div id={popId} className="hpop pop m-pop-in" role="dialog" aria-label="Daemon health">
          <div className="hp-h">
            <span className={'sdot ' + dot} aria-hidden="true" />
            <b>sambld</b>
            <span className="mono hp-state" data-state={word}>{word}</span>
            <span className="grow" />
            {port && <span className="mono faint">:{port}</span>}
          </div>
          {conn === 'live' && !health && !healthError && <div className="hp-r" data-row="loading"><span>health</span><b className="mono">…</b></div>}
          {healthError && <div className="hp-r" data-row="error"><span>health</span><b className="mono">{healthError}</b></div>}
          {connReason && conn !== 'live' && <p className="hp-n" data-row="reason">{connReason}</p>}
          {health?.version && <div className="hp-r" data-row="version"><span>version</span><b className="mono">sambld {health.version}{health.protocol_version !== undefined ? ` · protocol ${health.protocol_version}` : ''}</b></div>}
          {health?.pid !== undefined && <div className="hp-r" data-row="pid"><span>pid</span><b className="mono">{health.pid}</b></div>}
          {health?.stalled && health.stalled.length > 0 && <div className="hp-r" data-row="stalled"><span>stalled threads</span><b className="mono">{health.stalled.join(', ')}</b></div>}
          {startedAt !== undefined && (
            <div className="hp-r" data-row="uptime"><span>up</span><b className="mono">{relativeTime(startedAt, now).replace(' ago', '')} · since {new Date(startedAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}</b></div>
          )}
          {memory && (
            <>
              <div className="hp-r" data-row="memory"><span>memory</span><b className="mono">{capLabel(memory.total_ram)} RAM · {capLabel(memory.commit_limit)} commit</b></div>
              <div className="hp-r" data-row="caps"><span>caps</span><b className="mono">{capLabel(memory.pane_limit)} pane · {capLabel(memory.worker_limit)} worker · {capLabel(memory.budget)} all</b></div>
            </>
          )}
          <div className="hp-r" data-row="check-host" data-host-state={hostState}>
            <span>check host</span>
            <b className="mono">{!checkHost ? 'none · checks run on this PC' : `${checkHost.destination} · ${hostState}${hostState === 'on' ? ` · ${remoteRunning} running` : ''}`}</b>
          </div>
          {conn === 'demo' && <p className="hp-n">Demo mode: no daemon is connected, so there is no version, uptime or memory to show.</p>}
        </div>
      )}
    </span>
  );
}
