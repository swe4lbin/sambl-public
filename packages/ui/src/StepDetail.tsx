import { useId, useState, type FormEvent, type MouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { Markdown, SPEC_MARKDOWN } from './markdown';
import type { Stage } from './pipeline-model';
import { setupRepoLabel, setupStatusLabel } from './setup-model';
import { useDialogFocus } from './use-dialog-focus';
import type { AttemptSetup, RunsOn } from './wire/snapshot';
import { usePool } from './store';
import { RunsOnPicker, useCloudWorkersOn } from './CloudWorkers';
import { BusyLabel, SlowHint, useInflight } from './Busy';
import { stageKey } from './inflight';

export const KINDS = ['architect', 'implementor', 'reviewer', 'browser-test', 'parity-sweep', 'verify', 'brief', 'custom'];
export const KIND_LABEL: Record<string, string> = {
  architect: 'Architect',
  implementor: 'Implement',
  reviewer: 'Review',
  'browser-test': 'Browser test',
  'parity-sweep': 'Parity sweep',
  verify: 'Verify',
  brief: 'Brief',
  custom: 'Custom',
};

/**
 * `disabled` actions stay focusable (aria-disabled) so their tooltip explains
 * why. `pending` is the present-tense label while the action's command is in
 * flight (Approving…); `busy` disables it because another command for the
 * step is.
 */
export interface MenuAction { label: string; run: () => void; danger?: boolean; disabled?: string; pending?: string; busy?: boolean }

export const runAction = (action: MenuAction) => { if (!action.disabled && !action.pending && !action.busy) action.run(); };
export const disabledProps = (action: MenuAction) => ({
  ...(action.disabled ? { 'aria-disabled': true, title: action.disabled } : {}),
  ...(action.pending || action.busy ? { disabled: true } : {}),
  ...(action.pending ? { 'aria-busy': true } : {}),
});

/** A step action as a button: spinner and pending label while its command is in flight. */
export function ActionButton({ action, className }: { action: MenuAction; className?: string }) {
  return (
    <button type="button" className={className} {...disabledProps(action)} onClick={() => runAction(action)}>
      {action.pending ? <BusyLabel label={action.pending} /> : action.label}
    </button>
  );
}

export type StepEditFields = { kind: string; title: string; spec: string; parallelGroup: string; runsOn?: RunsOn };

// Without layout (tests, a hidden pane) a spec counts as long by size alone.
export function SetupRows({ setups }: { setups: AttemptSetup[] }) {
  if (!setups.length) return null;
  return (
    <ul className="psetup" aria-label="Worktree setup">
      {setups.map((setup) => (
        <li key={setup.repo} className={'psetup-row ' + setup.status} data-setup-status={setup.status}>
          <span className="psetup-head">Setup{setupRepoLabel(setup)}: <code>{setup.command}</code></span>
          <span className="psetup-state" title={setup.log_path ? `Log: ${setup.log_path}` : undefined}>{setupStatusLabel(setup, Date.now())}</span>
          {setup.status === 'failed' && setup.output_tail && <pre className="psetup-tail">{setup.output_tail}</pre>}
          {setup.log_path && setup.status !== 'running' && <small className="psetup-log">Log: {setup.log_path}</small>}
        </li>
      ))}
    </ul>
  );
}

export interface StepDetailProps {
  stage: Stage;
  index: number;
  tone: string;
  statusWord: string;
  assigned: string;
  setups: AttemptSetup[];
  /** The step's actions; Edit switches this dialog to its edit form. */
  actions: MenuAction[];
  /** The assigned worker: its pane can be opened, or it has none. */
  agent: 'open' | 'unavailable' | null;
  onOpenAgent: () => void;
  editing: boolean;
  onCancelEdit: () => void;
  /** Resolves to the daemon's refusal (shown in the form, which stays open) or null. */
  onSave: (fields: StepEditFields) => Promise<string | null> | void;
  onClose: () => void;
}

/**
 * A step's own dialog: its facts, setup rows and the whole formatted spec at
 * a reading width, with the step's actions and Copy spec. Edit swaps the spec
 * for a large form that saves through the same stageEdit intent.
 */
export function StepDetailModal(props: StepDetailProps) {
  const { stage: s, index, editing, onClose } = props;
  const ref = useDialogFocus<HTMLDivElement>(true, onClose);
  const titleId = useId();
  const [copied, setCopied] = useState('');
  const copy = () => {
    const clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) { setCopied('Copy failed'); return; }
    clipboard.writeText(s.spec).then(() => setCopied('Copied'), () => setCopied('Copy failed'));
  };
  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };

  // On the body: the board's panes and drawers may be transformed or clip overflow.
  return createPortal(
    <div className="launch-layer step-layer" onMouseDown={dismissBackdrop}>
      <div ref={ref} className="launch-dialog step-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} data-step-dialog={s.id}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">{editing ? `Edit step ${index + 1}` : `Step ${index + 1}`}</span>
            <h2 id={titleId}>{s.title}</h2>
          </div>
        </div>
        {editing ? <StepEditForm stage={s} onSave={props.onSave} onCancel={props.onCancelEdit} /> : (
          <>
            <div className="step-dialog-body">
              <dl className="pfacts step-facts">
                <div><dt>Kind</dt><dd>{KIND_LABEL[s.kind] ?? s.kind}</dd></div>
                <div><dt>Status</dt><dd><span className={'pstate ' + props.tone}><i aria-hidden="true" />{props.statusWord}</span></dd></div>
                {s.parallelGroup && <div><dt>Parallel group</dt><dd>{s.parallelGroup}</dd></div>}
                <div><dt>Assigned</dt><dd title={props.assigned}>{props.assigned || 'unassigned'}</dd></div>
                {s.total > 0 && <div><dt>Items</dt><dd>{s.done} of {s.total}</dd></div>}
              </dl>
              <SetupRows setups={props.setups} />
              <div className="step-dialog-spec" role="region" aria-label="Specification" tabIndex={0}>
                {s.spec ? <Markdown text={s.spec} options={SPEC_MARKDOWN} /> : <p className="pnote">No specification provided.</p>}
              </div>
            </div>
            <div className="launch-actions step-dialog-actions">
              <div className="pdetail-actions" role="group" aria-label={`Step ${index + 1} actions`}>
                {props.actions.map((action) => (
                  <ActionButton key={action.label} action={action} className={'btn sm' + (action.danger ? ' ghost danger' : '')} />
                ))}
                {props.agent === 'open' && <button className="btn sm" type="button" onClick={props.onOpenAgent}>Open agent</button>}
                {props.agent === 'unavailable' && <span className="pnote">Agent pane unavailable</span>}
              </div>
              <div className="grow" />
              {copied && <span className="step-copied" role="status">{copied}</span>}
              <button className="btn sm ghost" type="button" disabled={!s.spec} onClick={copy}>Copy spec</button>
              <button className="btn sm" type="button" onClick={onClose}>Close</button>
            </div>
          </>
        )}
      </div>
    </div>,
    document.body,
  );
}

function StepEditForm({ stage, onSave, onCancel }: { stage: Stage; onSave: StepDetailProps['onSave']; onCancel: () => void }) {
  const [title, setTitle] = useState(stage.title);
  const [kind, setKind] = useState(stage.kind);
  const [spec, setSpec] = useState(stage.spec);
  const [group, setGroup] = useState(stage.parallelGroup ?? '');
  const [runsOn, setRunsOn] = useState<RunsOn>(stage.runsOn ?? 'local');
  // Where the worker runs is a choice only where cloud workers are on.
  const cloudOn = useCloudWorkersOn(usePool((s) => s.runId));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inflight = useInflight(stageKey(stage.id, 'edit'));
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!title.trim() || saving) return;
    setError(null);
    const result = onSave({ kind, title, spec, parallelGroup: group, ...(cloudOn ? { runsOn } : {}) });
    if (!result) return;
    setSaving(true);
    void result.then((refusal) => {
      setSaving(false);
      if (refusal) setError(refusal);
    });
  };
  return (
    <form
      className="pedit step-edit"
      onSubmit={submit}
      // Esc leaves the form, not the dialog.
      onKeyDown={(e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onCancel(); } }}
    >
      <div className="step-dialog-body step-edit-fields">
        <input className="ps-input" aria-label="Step title" value={title} onChange={(e) => setTitle(e.target.value)} required />
        <div className="step-edit-row">
          <select className="ps-select" aria-label="Step kind" value={kind} onChange={(e) => setKind(e.target.value)}>
            {KINDS.map((k) => <option key={k} value={k}>{KIND_LABEL[k] ?? k}</option>)}
          </select>
          <input className="ps-input" aria-label="Parallel group" value={group} onChange={(e) => setGroup(e.target.value)} placeholder="Optional parallel group" />
          {cloudOn && <span className="pform-runs-on">Runs on <RunsOnPicker value={runsOn} onChange={setRunsOn} /></span>}
        </div>
        <textarea className="step-edit-spec" aria-label="Step specification" value={spec} onChange={(e) => setSpec(e.target.value)} rows={20} placeholder="Step specification" spellCheck={false} />
      </div>
      <div className="launch-actions">
        {error && <p className="p-command-error" role="alert" title={error}>Not saved: {error}</p>}
        <SlowHint entry={saving ? inflight : undefined} />
        <div className="grow" />
        <button className="btn sm ghost" type="button" onClick={onCancel}>Cancel</button>
        <button className="btn sm" type="submit" disabled={!title.trim() || saving} aria-busy={saving || undefined}>
          {saving ? <BusyLabel label="Saving…" /> : 'Save changes'}
        </button>
      </div>
    </form>
  );
}
