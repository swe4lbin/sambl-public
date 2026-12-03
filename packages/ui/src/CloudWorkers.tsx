import { useEffect, useId, useState } from 'react';
import { usePool } from './store';
import { workspaceKey } from './runs-model';
import { parseTime } from './plan-status';
import { CLOUD_WAIT } from './RunsOnChip';
import {
  CLAUDE_GITHUB_APP_URL, CLOUD_STATE_LABEL, DEFAULT_CLOUD_MAX_PARALLEL, DEFAULT_CLOUD_POLL_SECONDS,
  attemptAsking, cloudBranches, cloudState, cloudWorkersOn, githubBranchUrl, parseDenyPaths, pushApproval,
} from './cloud-model';
import type { RunsOn, StageAttempt } from './wire/snapshot';

/*
 * Cloud workers in the UI (docs/adr/009-cloud-workers.md): the Local/Cloud
 * choice of a step being added or edited (only where cloud workers are on),
 * the cloud attempt card the step view shows instead of a terminal, and the
 * settings: the machine's switch and caps, and a workspace's own switch,
 * push approval and extra secret paths.
 */

const clock = (ms: number | undefined) => (ms === undefined ? '' : new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }));

/** Whether the plan's workspace offers cloud workers (its own choice, else Settings). */
export function useCloudWorkersOn(runId: string | null): boolean {
  const run = usePool((s) => (runId ? s.runs.find((candidate) => candidate.id === runId) : undefined));
  const global = usePool((s) => s.globalSettings.cloud_workers);
  const own = usePool((s) => (run ? s.workspaceCloudWorkers[workspaceKey(run.root, run.id)] : undefined));
  return cloudWorkersOn(global, own);
}

/**
 * The editable Local/Cloud chip of a step form: the level chip's look, a
 * click switches where the step's worker runs. Offered only while cloud
 * workers are on for the workspace.
 */
export function RunsOnPicker({ value, onChange, disabled }: { value: RunsOn; onChange: (next: RunsOn) => void; disabled?: boolean }) {
  const cloud = value === 'cloud';
  const label = cloud ? 'Cloud' : 'Local';
  return (
    <button type="button" className={'plevel prun' + (cloud ? ' own' : '')} data-runs-on={value} data-runs-on-picker="" disabled={disabled}
      aria-label={`Runs on: ${label}. Switch to ${cloud ? 'Local' : 'Cloud'}`}
      title={cloud
        ? 'Runs as a Claude Code cloud session: Sambl pushes a sambl/cloud/* branch to GitHub and lands the result here. Click to run it in a terminal on this PC.'
        : 'Runs in a terminal on this PC. Click to run it as a Claude Code cloud session.'}
      onClick={() => onChange(cloud ? 'local' : 'cloud')}>{label}</button>
  );
}

/**
 * A cloud attempt, where a local one shows its terminal: the session link,
 * what it is doing (its mailbox and intake), its last status note, the
 * branches Sambl left on GitHub, and the way to run the step here or (after
 * a usage limit) start it again.
 */
export function CloudAttemptCard({ runId, stageId, attempt }: { runId: string; stageId: string; attempt: StageAttempt }) {
  const asking = usePool((s) => attemptAsking(s.briefs, attempt.id));
  const runLocally = usePool((s) => s.stageRunLocally);
  const startAgain = usePool((s) => s.cloudStartRetry);
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const cloud = attempt.cloud;
  const held = !cloud && attempt.status === 'created' && !!attempt.exit_reason?.startsWith(CLOUD_WAIT);
  const state = cloud ? cloudState(attempt, asking) : undefined;
  const run = (action: string, command: () => Promise<string | null>) => {
    if (pending) return;
    setPending(action);
    setError(null);
    void command().then((refusal) => {
      setPending(null);
      if (refusal) setError(refusal);
    });
  };
  const waits = attempt.status === 'created' || attempt.status === 'failed';
  const branches = cloud ? cloudBranches(cloud) : [];
  const noteAt = parseTime(cloud?.status_at);
  return (
    <section className="sv-term sv-cloud-card" aria-label="Cloud worker" data-attempt={attempt.id} data-cloud-state={state ?? (held ? 'waiting' : 'none')}>
      <header className="sv-term-head">
        <b>Cloud worker</b>
        {cloud?.session && <code className="mono faint">{cloud.session}</code>}
      </header>
      <div className="sv-cloud-body">
        <p className="sv-cloud-state" data-cloud-state={state ?? 'waiting'}>
          {state ? CLOUD_STATE_LABEL[state] : 'Waiting for cloud'}
          {cloud?.intake && cloud.intake.round > 1 && <span className="faint"> · round {cloud.intake.round}</span>}
        </p>
        {held && <p className="sv-cloud-reason">{attempt.exit_reason}</p>}
        {cloud?.start_held && <p className="sv-cloud-reason" data-cloud-held="">{cloud.start_held}</p>}
        {cloud && (
          cloud.url
            ? <p className="sv-cloud-session">Session: <a href={cloud.url} target="_blank" rel="noreferrer" className="mono" data-cloud-session-link="">{cloud.url}</a></p>
            : <p className="sv-cloud-session faint">{cloud.start_begun_at ? 'Session not confirmed yet: its status branch will name it.' : 'No session yet.'}</p>
        )}
        {cloud?.status_note && (
          <p className="sv-cloud-note" data-cloud-note="">
            <span className="faint">Last status{noteAt !== undefined ? ` · ${clock(noteAt)}` : ''}: </span>{cloud.status_note}
          </p>
        )}
        {cloud?.intake?.returned && <p className="sv-cloud-reason">Sent back: {cloud.intake.returned}</p>}
        {(waits || cloud?.start_held) && attempt.status !== 'running' && (
          <div className="sv-cloud-actions" role="group" aria-label="Cloud worker actions">
            {cloud?.start_held && (
              <button type="button" className="btn sm" disabled={!!pending} data-cloud-action="start-again"
                title="Start the cloud session again: Sambl never retries on its own, as each start may spend usage"
                onClick={() => run('start', () => startAgain(attempt.id))}>{pending === 'start' ? 'Starting…' : 'Start in the cloud again'}</button>
            )}
            <button type="button" className="btn sm" disabled={!!pending} data-cloud-action="run-locally"
              title="Run this step's worker in a terminal on this PC instead"
              onClick={() => run('local', () => runLocally(runId, stageId))}>{pending === 'local' ? 'Switching…' : 'Run locally'}</button>
          </div>
        )}
        {error && <p className="p-command-error" role="alert" title={error}>{error}</p>}
        {branches.length > 0 && (
          <div className="sv-cloud-branches" aria-label="Branches on GitHub">
            <div className="sv-sub">Branches on GitHub</div>
            <ul>
              {branches.map((branch) => {
                const url = cloud ? githubBranchUrl(cloud.origin, branch) : undefined;
                return <li key={branch} data-cloud-branch={branch}>{url ? <a href={url} target="_blank" rel="noreferrer" className="mono">{branch}</a> : <span className="mono">{branch}</span>}</li>;
              })}
            </ul>
            <small className="faint">Sambl never deletes them. Delete them on GitHub (the repo's Branches page) once the step has landed, or with <code>git push origin --delete &lt;branch&gt;</code>.</small>
          </div>
        )}
      </div>
    </section>
  );
}

/** The machine's cloud worker switch, cap and poll interval (Settings). */
export function CloudWorkersSettings({ live, demo }: { live: boolean; demo: boolean }) {
  const cloud = usePool((s) => s.globalSettings.cloud_workers);
  const headingId = useId();
  const enabled = cloud?.enabled ?? false;
  const maxParallel = cloud?.max_parallel ?? DEFAULT_CLOUD_MAX_PARALLEL;
  const pollSeconds = cloud?.poll_seconds ?? DEFAULT_CLOUD_POLL_SECONDS;
  const disabled = !live && !demo;
  const save = (change: { enabled?: boolean; max_parallel?: number; poll_seconds?: number }) => {
    usePool.getState().setGlobalSettings({ cloud_workers: { enabled, max_parallel: maxParallel, poll_seconds: pollSeconds, ...change } });
  };
  return (
    <section className="settings-section" aria-labelledby={headingId} data-cloud-settings="global">
      <div className="settings-section-head">
        <span className="eyebrow">All workspaces</span>
        <h3 id={headingId}>Cloud workers</h3>
      </div>
      <div className="skip-field">
        <span className="settings-label switch-row">
          <span id={`${headingId}-label`}>Run chosen steps as Claude Code cloud sessions</span>
          <button type="button" role="switch" className="switch" aria-checked={enabled} aria-labelledby={`${headingId}-label`} disabled={disabled}
            onClick={() => save({ enabled: !enabled })}>
            <span className="switch-track" aria-hidden="true" />
            <span className="switch-text">{enabled ? 'On' : 'Off'}</span>
          </button>
        </span>
        <small>Off by default. A step chosen to run in the cloud then gets its own sambl/cloud/* branch pushed to GitHub, runs as a session on claude.ai/code and lands its result here, where its checks run. Workspaces may override it below.</small>
      </div>
      <label>
        <span>Cloud sessions at once</span>
        <select className="ps-select" aria-label="Cloud sessions at once" value={maxParallel} disabled={disabled}
          onChange={(event) => save({ max_parallel: Number(event.target.value) })}>
          {[1, 2, 3, 4, 6, 8].concat([1, 2, 3, 4, 6, 8].includes(maxParallel) ? [] : [maxParallel]).sort((a, b) => a - b)
            .map((n) => <option key={n} value={n}>{n}</option>)}
        </select>
        <small>Across all plans: usage limits are per account. Further cloud steps wait for a cloud slot; they never take a plan's local worker slots.</small>
      </label>
      <label>
        <span>Look at cloud status every</span>
        <select className="ps-select" aria-label="Look at cloud status every" value={pollSeconds} disabled={disabled}
          onChange={(event) => save({ poll_seconds: Number(event.target.value) })}>
          {[30, 60, 120, 300].concat([30, 60, 120, 300].includes(pollSeconds) ? [] : [pollSeconds]).sort((a, b) => a - b)
            .map((n) => <option key={n} value={n}>{n < 60 ? `${n} s` : `${n / 60} min`}</option>)}
        </select>
        <small>How often Sambl reads the status branches of running cloud sessions (one git ls-remote, no usage).</small>
      </label>
    </section>
  );
}

const CLOUD_CHOICES = [
  { value: 'follow', label: 'Follow Settings' },
  { value: 'on', label: 'On' },
  { value: 'off', label: 'Off' },
] as const;

/**
 * A workspace's cloud workers: on, off or following Settings; its push
 * approval (with Ask again after a "Not now"); and its own secret paths
 * the preflight refuses.
 */
export function WorkspaceCloudSettings({ workspaceId, live }: { workspaceId: string; live: boolean }) {
  const own = usePool((s) => s.workspaceCloudWorkers[workspaceId]);
  const global = usePool((s) => s.globalSettings.cloud_workers?.enabled ?? false);
  const briefs = usePool((s) => s.briefs);
  const demo = usePool((s) => s.conn === 'demo');
  const id = useId();
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const current = own?.enabled == null ? 'follow' : own.enabled ? 'on' : 'off';
  const [choice, setChoice] = useState<string | null>(null);
  const shown = choice ?? current;
  const storedPaths = (own?.deny_paths ?? []).join('\n');
  const [paths, setPaths] = useState(storedPaths);
  useEffect(() => setPaths(storedPaths), [storedPaths]);
  const approval = pushApproval(workspaceId, own, briefs);
  const canEdit = live || demo;
  const act = (action: string, command: () => Promise<string | null>, done?: () => void) => {
    if (!canEdit || pending) return;
    setPending(action);
    setError(null);
    setSaved(false);
    void command().then((refusal) => {
      setPending(null);
      if (refusal) setError(refusal);
      else done?.();
    });
  };
  const choose = (value: string) => {
    if (value === shown) return;
    setChoice(value);
    act('switch', () => usePool.getState().setWorkspaceCloudWorkers(workspaceId, value === 'follow' ? null : value === 'on'));
  };
  useEffect(() => { if (pending !== 'switch') setChoice(null); }, [pending, current]);
  const pathsDirty = parseDenyPaths(paths).join('\n') !== storedPaths;
  const on = cloudWorkersOn({ enabled: global }, own);
  return (
    <div className="settings-field cloud-ws" data-cloud-settings="workspace">
      <label htmlFor={`${id}-on`} className="settings-label">Cloud workers</label>
      <select id={`${id}-on`} className="ps-select" value={shown} disabled={!canEdit || !!pending} onChange={(event) => choose(event.target.value)}>
        {CLOUD_CHOICES.map((option) => (
          <option key={option.value} value={option.value}>
            {option.value === 'follow' ? `${option.label} (${global ? 'on' : 'off'})` : option.label}
          </option>
        ))}
      </select>
      <small>{on
        ? 'Steps of this workspace may be chosen to run as Claude Code cloud sessions (the Local/Cloud chip when adding or editing a step).'
        : 'Steps of this workspace run in terminals on this PC; a step chosen for the cloud waits.'}</small>
      <p className="cloud-approval" data-push-approval={approval.state} role="status">
        <b>Push approval: </b>
        {approval.state === 'approved' && <>approved for <span className="mono">{approval.origin}</span>{approval.at !== undefined ? ` on ${clock(approval.at)}` : ''}.</>}
        {approval.state === 'waiting' && <>waiting for your answer to the approval brief ({approval.briefId}) under Needs you.</>}
        {approval.state === 'declined' && <>you said Not now{approval.at !== undefined ? ` on ${clock(approval.at)}` : ''}; cloud steps wait. </>}
        {approval.state === 'not-asked' && <>not asked yet: the first cloud step asks you once.</>}
        {approval.state === 'declined' && (
          <button type="button" className="btn sm" disabled={!live || !!pending} data-cloud-action="ask-again"
            onClick={() => act('ask', () => usePool.getState().cloudPushAskAgain(workspaceId))}>{pending === 'ask' ? 'Asking…' : 'Ask again'}</button>
        )}
      </p>
      <small>Sambl pushes only sambl/cloud/* branches (the plan's tip plus the step's brief) to the repo's GitHub origin, never forced, and deletes none: delete them on GitHub when the step has landed. The repo needs the Claude GitHub App ({CLAUDE_GITHUB_APP_URL}, Only select repositories). Before each push Sambl refuses secret files, credential-looking text and workflows that may deploy.</small>
      <form className="cloud-deny" onSubmit={(event) => { event.preventDefault(); if (pathsDirty) act('paths', () => usePool.getState().setWorkspaceCloudDenyPaths(workspaceId, parseDenyPaths(paths)), () => setSaved(true)); }}>
        <span className="settings-label">
          <label htmlFor={`${id}-deny`}>Extra secret paths</label>
          <span className="ps-saved" role="status">{saved ? 'Saved' : pending === 'paths' ? 'Saving…' : ''}</span>
        </span>
        <textarea id={`${id}-deny`} className="ps-input" rows={3} value={paths} spellCheck={false} disabled={!canEdit || !!pending}
          placeholder={'config/prod.yml\n*.secret\nprivate/'} onChange={(event) => { setPaths(event.target.value); setSaved(false); }} />
        <small>One per line, relative to the repo: a file, a glob or a folder ending in /. A cloud step whose commit holds one is refused before anything is pushed, as are secrets.env, *.pem, keys and tokens.</small>
        <div className="pform-actions">
          <button className="btn sm p" type="submit" disabled={!canEdit || !!pending || !pathsDirty}>Save paths</button>
        </div>
      </form>
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}
