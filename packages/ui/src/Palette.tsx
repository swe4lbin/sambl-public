import { Fragment, useEffect, useMemo, useRef, useState } from 'react';
import { usePool, type ViewMode } from './store';
import { useDialogFocus } from './use-dialog-focus';
import { isMod } from './pool-core';
import { agentCliLabel, canFork, groupLabel, plansInWorkspace, workspaceKey } from './runs-model';
import { PLAN_STATUS_LABEL, planStatus, stagesForRun } from './plan-status';
import { openSessions, sessionAgentLabel, sessionLive, sessionModeLabel } from './sessions-model';
import { pendingCount } from './knowledge-model';
import { Icon, type AppIconName } from './icons';
import { StatusMark, planMarkKind, type MarkKind } from './StatusMark';

/** The palette's groups, in the order they list (docs/mockups/v4/04-brief-and-palette.html). */
export type PaletteGroup = 'Views' | 'Panes' | 'Plans' | 'Sessions' | 'Actions';

interface Row {
  id: string;
  label: string;
  /** The quiet text after the label (a plan's state, an action's where). */
  hint: string;
  group: PaletteGroup;
  icon: AppIconName;
  /** A status mark before the label (a pane's, plan's or session's state) and its words. */
  mark?: { kind: MarkKind; label: string };
  /** Keys that do the same outside the palette, as kbd hints. */
  keys?: string[];
  run: () => void;
}

/** The query's first match in a label, bolded. */
function highlight(text: string, needle: string): React.ReactNode {
  if (!needle) return text;
  const at = text.toLowerCase().indexOf(needle);
  if (at < 0) return text;
  return <>{text.slice(0, at)}<mark>{text.slice(at, at + needle.length)}</mark>{text.slice(at + needle.length)}</>;
}


/**
 * Palette (v6, docs/mockups/v6/05-palette.html): ⌘K/Ctrl+K fuzzy jump over
 * views, panes, plans, sessions and actions, grouped, in 36 px rows: the
 * status mark or icon, the label, its quiet hint on the right and kbd hints
 * for what has a shortcut (↵ on the active row). A raised sheet over a plain
 * dark scrim. Opens from the sidebar search or the keyboard; Esc closes.
 */
export function Palette() {
  const open = usePool((s) => s.paletteOpen);
  const [q, setQ] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (open) {
      setQ('');
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [open ]);

  const mac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
  const mod = mac ? '⌘' : 'Ctrl';
  const rows = useMemo<Row[]>(() => {
    const st = usePool.getState();
    const out: Row[] = [];
    const views: { id: Exclude<ViewMode, 'session'>; label: string; keys: string[] }[] = [
      { id: 'home', label: 'Overview', keys: [mod, 'Shift', 'D'] }, { id: 'orch', label: 'Plan', keys: [mod, '1'] }, { id: 'work', label: 'Terminals', keys: [mod, '2'] },
    ];
    for (const v of views) {
      out.push({
        id: `view-${v.id}`, label: `Go to ${v.label}`, hint: 'view', group: 'Views', icon: v.id === 'work' ? 'terminal' : 'brief', keys: v.keys,
        run: () => (v.id === 'home' ? st.goHome() : st.setView(v.id)),
      });
    }
    for (const p of st.core.ordered()) {
      const meta = st.paneMeta[p.id];
      const run = st.runs.find((r) => r.id === p.runId) ?? st.sessions.find((session) => session.id === p.runId);
      out.push({
        id: `pane-${p.id}`, label: p.title, hint: run?.title ?? 'pane', group: 'Panes', icon: 'terminal',
        mark: meta?.lifecycle === 'sleeping' ? { kind: 'asleep', label: 'Asleep' } : meta?.lifecycle === 'stopped' ? { kind: 'skipped', label: 'Stopped' }
          : st.agents.some((a) => a.pane_id === p.id) ? { kind: 'running', label: 'Agent running' } : { kind: 'queued', label: 'Idle' },
        run: () => st.openPane(p.id),
      });
    }
    for (const r of st.runs) {
      if (r.workspaceArchived) continue;
      const plan = planStatus(stagesForRun(st, r.id), { paused: r.paused });
      out.push({
        id: `run-${r.id}`, label: r.title, hint: `${PLAN_STATUS_LABEL[plan.status].toLowerCase()} · ${plan.done}/${plan.total}`, group: 'Plans', icon: 'brief',
        mark: { kind: planMarkKind(plan.status), label: PLAN_STATUS_LABEL[plan.status] },
        run: () => st.selectRun(r.id),
      });
    }
    for (const session of openSessions(st.sessions)) {
      const live = sessionLive(session.id, st.agents);
      out.push({
        id: `session-${session.id}`, label: session.title, group: 'Sessions', icon: 'terminal', mark: live ? { kind: 'running', label: 'Live' } : { kind: 'queued', label: 'Idle' },
        hint: `${sessionAgentLabel(session).toLowerCase()} · ${sessionModeLabel(session.mode)} · ${live ? 'live' : 'idle'}`,
        run: () => st.selectSession(session.id),
      });
    }
    const act = (row: Omit<Row, 'group' | 'icon'> & { icon?: AppIconName }): Row => ({ group: 'Actions', icon: 'plus', ...row });
    if (st.conn === 'live' || st.conn === 'demo') {
      out.push(act({ id: 'act-session', label: 'New session…', hint: 'agent or terminal, no plan needed', icon: 'terminal', run: () => st.setLaunch('agent') }));
    }
    const current = st.runs.find((r) => r.id === st.runId && !r.workspaceArchived);
    if (current && (st.conn === 'live' || st.conn === 'demo')) {
      out.push(current.paused
        ? act({ id: 'act-resume', label: 'Resume plan', hint: current.title, icon: 'resume', run: () => st.resumePlan(current.id, { source: 'palette' }) })
        : act({ id: 'act-pause', label: 'Pause plan', hint: current.title, icon: 'pause', run: () => st.pausePlan(current.id, { source: 'palette' }) }));
    }
    if (current && (st.conn === 'live' || st.conn === 'demo')) {
      const workspace = plansInWorkspace(st.runs, current.id);
      out.push(act({
        id: 'act-rename-workspace', label: 'Rename workspace…', hint: groupLabel(workspace), icon: 'pencil',
        run: () => { st.setSide(true); st.setRenamingWorkspace(workspaceKey(current.root, current.id)); },
      }));
    }
    // Only top-level plans take subplans, as the sidebar's New subplan.
    if (current && st.conn === 'live' && !current.parent && !current.archived && current.root) {
      out.push(act({
        id: 'act-new-subplan', label: 'New subplan…', hint: `under ${current.title}`,
        run: () => { st.setSide(true); st.setSubplanForm(current.id); },
      }));
    }
    // As the sidebar row and the plan header offer it: not for archived plans.
    if (current && (st.conn === 'live' || st.conn === 'demo') && canFork(current, st.runs)) {
      out.push(act({
        id: 'act-fork', label: 'Fork plan…', hint: `a paused copy of ${current.title}`, icon: 'fork',
        run: () => st.setForkForm(current.id),
      }));
    }
    if (current) {
      const workspaceId = workspaceKey(current.root, current.id);
      const pending = pendingCount(st.knowledgeProposals, workspaceId);
      out.push(act({
        id: 'act-knowledge', label: 'Workspace knowledge', icon: 'book',
        hint: `${groupLabel(plansInWorkspace(st.runs, current.id))}${pending ? ` · ${pending} to review` : ''}`,
        run: () => st.openKnowledge(workspaceId),
      }));
    }
    out.push(act({
      id: 'act-brief', label: 'What needs you', hint: 'the needs-you drawer', icon: 'brief',
      run: () => st.setNeedsOpen(!st.needsOpen),
    }));
    if (st.conn === 'live') {
      out.push(act({
        id: 'act-terminal', label: 'Open terminal', hint: 'a shell in this workspace', icon: 'terminal',
        run: () => st.spawnTerminals('terminal', 1),
      }));
      out.push(act({
        id: 'act-agent', label: `Open coding agent (${agentCliLabel(st.agentCliFor(st.runId))})`, hint: 'in this workspace', icon: 'terminal',
        run: () => st.spawnTerminals('agent', 1),
      }));
      out.push(act({
        id: 'act-settings', label: 'Settings (default agent CLI)', hint: 'daemon-wide settings', icon: 'gear',
        run: () => st.setSettingsOpen(true),
      }));
      out.push(act({
        id: 'act-reconnect', label: 'Reconnect to daemon', hint: 'sambld', icon: 'wake',
        run: () => st.connect(),
      }));
    }
    const needle = q.trim().toLowerCase();
    if (!needle) return out;
    // Label matches first (the plan you typed before the panes that name it), then hint and group matches; each in list order.
    const byLabel = out.filter((r) => r.label.toLowerCase().includes(needle));
    const byHint = out.filter((r) => !byLabel.includes(r) && (r.hint + ' ' + r.group).toLowerCase().includes(needle));
    return [...byLabel, ...byHint];
  }, [q, open, mod]);

  const close = () => usePool.getState().setPalette(false);
  const dialogRef = useDialogFocus<HTMLDivElement>(open, close);
  const pick = (r: Row) => { close(); r.run(); };

  // Global ⌘K/CtrlK toggle lives here so it works above every view.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isMod(e) && (e.key === 'k' || e.key === 'K')) {
        e.preventDefault();
        usePool.getState().setPalette(!usePool.getState().paletteOpen);
      }
      if (e.key === 'Escape' && usePool.getState().paletteOpen) close();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const [active, setActive] = useState(0);
  useEffect(() => setActive(0), [q, open]);
  // The active row stays in view while the arrows move it.
  useEffect(() => {
    if (open) document.querySelector('.pal-i[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [active, open]);
  if (!open) return null;

  const needle = q.trim().toLowerCase();
  let group: PaletteGroup | null = null;
  return (
    <div className="scrim pal-scrim" onClick={close}>
      <div ref={dialogRef} className="pal" onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label="Jump">
        <div className="pal-in">
          <Icon name="search" />
          <input
            ref={inputRef}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              // preventDefault: otherwise the same Enter activates the button focus is restored to on close.
              if (e.key === 'Enter' && rows[active]) { e.preventDefault(); pick(rows[active]); }
              if (e.key === 'ArrowDown') { e.preventDefault(); setActive((a) => Math.min(a + 1, rows.length - 1)); }
              if (e.key === 'ArrowUp') { e.preventDefault(); setActive((a) => Math.max(a - 1, 0)); }
            }}
            placeholder="Search plans, panes, sessions, actions…"
            aria-label="Jump to view, pane, plan"
            role="combobox"
            aria-expanded="true"
            aria-controls="pal-list"
            aria-activedescendant={rows[active] ? `pal-${rows[active].id}` : undefined}
            autoComplete="off"
          />
          <kbd className="kbd">Esc</kbd>
        </div>
        <div className="pal-list" id="pal-list" role="listbox" aria-label="Matches">
          {rows.map((r, i) => {
            const head = r.group !== group ? <div className="pal-g" role="presentation">{r.group}</div> : null;
            group = r.group;
            return (
              <Fragment key={r.id}>
                {head}
                <button type="button" id={`pal-${r.id}`} className={'pal-i row' + (i === active ? ' on' : '')} role="option" aria-selected={i === active} data-group={r.group}
                  onMouseMove={() => { if (i !== active) setActive(i); }} onClick={() => pick(r)}>
                  <span className="ico">{r.mark ? <StatusMark kind={r.mark.kind} label={r.mark.label} /> : <Icon name={r.icon} />}</span>
                  <span className="lb"><span className="t">{highlight(r.label, needle)}</span></span>
                  <small className="tag">{r.hint}</small>
                  {r.keys && <span className="hint">{r.keys.map((key) => <kbd key={key} className="kbd">{key}</kbd>)}</span>}
                  {i === active && !r.keys && <span className="hint pal-enter" aria-hidden="true"><kbd className="kbd">↵</kbd></span>}
                </button>
              </Fragment>
            );
          })}
          {rows.length === 0 && <div className="pal-empty pal-g">No matches</div>}
        </div>
        <div className="pal-foot">
          <span><kbd className="kbd">↑</kbd><kbd className="kbd">↓</kbd> move</span>
          <span><kbd className="kbd">↵</kbd> run</span>
          <span className="grow" />
          <span className="pal-count">{rows.length} result{rows.length === 1 ? '' : 's'}</span>
          <span className="pal-anywhere">{mod} K anywhere</span>
        </div>
      </div>
    </div>
  );
}
