import { useId, useMemo, useState, type FormEvent, type KeyboardEvent, type MouseEvent } from 'react';
import { newKnowledgeKey, usePool, type KnowledgeEditFields } from './store';
import { useDialogFocus } from './use-dialog-focus';
import { groupLabel, workspaceKey, workspaceLabel } from './runs-model';
import { stagesForRun } from './plan-status';
import {
  KNOWLEDGE_BODY_MAX, KNOWLEDGE_TITLE_MAX, KNOWLEDGE_WORKER_CAP, RISKY_LEVELS, SECTION_HINT, SECTION_LABEL, SECTION_ORDER, TEST_COMMAND_LISTS,
  anchorGroups, authorLabel, byPlanFilter, charCount, commandLines, compactCommands, draftProblem, groupBySection, kb, needsReviewLabel, normalizeGlob, pendingLanding, pendingLandingHint, pendingLandingLabel,
  planFilterOptions, sameCommands, renderedSize, scopeHint, scopeLabel, secretFindings, secretWarning, shortDate, shownCommand, splitList, staleness, type PlanFilter,
  workspaceKnowledge, type KnowledgeAnchors, type KnowledgeDraft, type KnowledgeEntry, type KnowledgeProposal, type KnowledgeSection, type RiskyPath, type TestCommandList, type TestCommands,
} from './knowledge-model';
import { TEST_LEVEL_LABEL, TEST_LEVEL_SUMMARY } from './testing-model';
import type { KnowledgeAuthor, KnowledgeSource, TestLevel } from './wire/snapshot';
import { BusyLabel, SlowHint, useInflight } from './Busy';
import { knowledgeKey } from './inflight';

const OFFLINE = 'Connect to the daemon to change workspace knowledge';
const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;

/**
 * Workspace knowledge: what workers and orchestrators of a workspace are told
 * about setting up, running and testing it. Pending proposals come first
 * (accept, edit & accept, reject), then the entries by section with their
 * stale, pending-landing and needs-review badges. Opened from the sidebar
 * workspace row, the palette, and the "knowledge proposals" attention item.
 */
export function KnowledgePanel() {
  const workspaceId = usePool((s) => s.knowledgeWorkspace);
  return workspaceId ? <KnowledgeDialog key={workspaceId} workspaceId={workspaceId} onClose={() => usePool.getState().openKnowledge(null)} /> : null;
}

/** A workspace id's display name, else its folder name, when no plan of it is loaded. */
function fallbackLabel(workspaceId: string, displayName?: string): string {
  return workspaceId.startsWith('root:') ? workspaceLabel(workspaceId.slice(5), workspaceId, displayName) : displayName ?? workspaceId;
}

function KnowledgeDialog({ workspaceId, onClose }: { workspaceId: string; onClose: () => void }) {
  const runs = usePool((s) => s.runs);
  const knowledge = usePool((s) => s.knowledge);
  const proposals = usePool((s) => s.knowledgeProposals);
  const conn = usePool((s) => s.conn);
  const canWrite = conn === 'live' || conn === 'demo';
  const group = useMemo(() => runs.filter((run) => workspaceKey(run.root, run.id) === workspaceId), [runs, workspaceId]);
  const workspaceName = usePool((s) => s.workspaceNames[workspaceId]);
  const label = group.length ? groupLabel(group) : fallbackLabel(workspaceId, workspaceName);
  const repos = group.find((run) => run.workspaceRepos?.length)?.workspaceRepos ?? [];
  const { active, retired, pending } = useMemo(() => workspaceKnowledge(knowledge, proposals, workspaceId), [knowledge, proposals, workspaceId]);
  const [adding, setAdding] = useState(false);
  const [showRetired, setShowRetired] = useState(false);
  const [planFilter, setPlanFilter] = useState<PlanFilter>('all');
  const titleId = useId();
  const dialogRef = useDialogFocus<HTMLDivElement>(true, onClose);
  // Plan-scoped entries reach only their plan's briefs, not every worker's.
  const size = renderedSize(active.filter((entry) => !entry.scope));
  const byId = useMemo(() => new Map(knowledge.map((entry) => [entry.id, entry] as const)), [knowledge]);
  const listed = showRetired ? [...active, ...retired] : active;
  const filters = planFilterOptions(listed, runs);
  const filter = filters.some((option) => option.value === planFilter) ? planFilter : 'all';
  const sections = groupBySection(byPlanFilter(listed, filter));
  const empty = !active.length && !pending.length;
  const needReview = active.filter((entry) => entry.needs_review).length;
  const pendingLandings = active.filter(pendingLanding).length;
  const planScoped = active.filter((entry) => entry.scope).length;

  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };

  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <div ref={dialogRef} className="launch-dialog knowledge-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">Workspace knowledge</span>
            <h2 id={titleId}>{label}</h2>
            <p className="kn-summary">
              {plural(active.length, 'entry', 'entries')}
              {retired.length > 0 && ` · ${retired.length} retired`}
              {needReview > 0 && ` · ${needReview} need${needReview === 1 ? 's' : ''} review`}
              {pendingLandings > 0 && ` · ${pendingLandings} pending landing`}
              {planScoped > 0 && ` · ${planScoped} plan-scoped`}
              {' · '}
              <span className={size > KNOWLEDGE_WORKER_CAP ? 'kn-over' : undefined}
                title={size > KNOWLEDGE_WORKER_CAP ? 'Over the cap: stale and later entries are listed by title only' : 'Approximate size of the block every new worker brief carries (planning entries go to orchestrators only)'}>
                {kb(size)} / {kb(KNOWLEDGE_WORKER_CAP)} KB injected into workers
              </span>
            </p>
          </div>
          <button className="ib" type="button" aria-label="Close" onClick={onClose}>×</button>
        </div>
        <div className="kn-body">
          {!canWrite && <p className="kn-note">{OFFLINE}.</p>}
          {pending.length > 0 && (
            <section className="kn-group kn-pending" aria-labelledby={`${titleId}-pending`}>
              <h3 id={`${titleId}-pending`} className="kn-h">Pending proposals <span className="badge need">{pending.length}</span></h3>
              <ul className="kn-list">
                {pending.map((proposal) => (
                  <ProposalCard key={proposal.id} proposal={proposal} target={proposal.target ? byId.get(proposal.target) : undefined}
                    duplicates={(proposal.possible_duplicates ?? []).map((id) => byId.get(id) ?? id)}
                    canWrite={canWrite} repos={repos} onNavigate={onClose} />
                ))}
              </ul>
            </section>
          )}
          <div className="kn-tools">
            <button type="button" className="btn sm" disabled={!canWrite || adding} title={canWrite ? 'Write an entry yourself' : OFFLINE} onClick={() => setAdding(true)}>Add entry</button>
            {retired.length > 0 && (
              <label className="kn-toggle">
                <input type="checkbox" checked={showRetired} onChange={(event) => setShowRetired(event.target.checked)} />
                Show retired ({retired.length})
              </label>
            )}
            {filters.length > 1 && (
              <label className="kn-toggle kn-plan-filter" title="Plan-scoped entries reach only that plan and its subplans">
                Show
                <select aria-label="Plan filter" value={filter} onChange={(event) => setPlanFilter(event.target.value as PlanFilter)}>
                  {filters.map((option) => <option key={option.value} value={option.value}>{option.label} ({option.count})</option>)}
                </select>
              </label>
            )}
          </div>
          {adding && (
            <EntryEditor
              initial={{ section: 'other', title: '', body: '', paths: [], repos: [], risky: null, test_commands: null }}
              repos={repos}
              submitLabel="Add entry"
              errorKey={newKnowledgeKey(workspaceId)}
              onCancel={() => setAdding(false)}
              onSubmit={(draft) => usePool.getState().writeKnowledge({ workspaceId, ...draft }).then((refusal) => {
                if (!refusal) setAdding(false);
                return refusal;
              })}
            />
          )}
          {empty && !adding && (
            <div className="kn-empty">
              <p><b>{retired.length ? 'No active knowledge.' : `No knowledge for ${label} yet.`}</b></p>
              <p>Workers propose what they had to discover about setting up, running, testing and screenshotting this workspace. Accepted entries go into every new worker brief and orchestrator.</p>
            </div>
          )}
          {sections.map((section) => (
            <section key={section.section} className="kn-group" aria-labelledby={`${titleId}-${section.section}`} data-section={section.section}>
              <h3 id={`${titleId}-${section.section}`} className="kn-h" title={SECTION_HINT[section.section]}>
                {section.label}{section.section === 'planning' && <span className="kn-h-note">orchestrators only</span>}
              </h3>
              <ul className="kn-list">
                {section.entries.map((entry) => <EntryCard key={entry.id} entry={entry} canWrite={canWrite} repos={repos} onNavigate={onClose} />)}
              </ul>
            </section>
          ))}
        </div>
        <div className="launch-actions">
          <button className="btn p" type="button" onClick={onClose}>Done</button>
        </div>
      </div>
    </div>
  );
}

/** `(plan "Booking UI", stage "Screenshots")`, the plan a link to it. */
function SourceNote({ source, onNavigate }: { source?: KnowledgeSource; onNavigate: () => void }) {
  const runId = source?.run_id ?? null;
  const stageId = source?.stage_id ?? null;
  const run = usePool((s) => (runId ? s.runs.find((candidate) => candidate.id === runId) : undefined));
  const stageTitle = usePool((s) => (runId && stageId ? stagesForRun(s, runId).find((stage) => stage.id === stageId)?.title : undefined));
  if (!runId) return null;
  const open = () => {
    const state = usePool.getState();
    if (stageId) state.openStage(runId, stageId);
    else state.selectRun(runId, 'orch');
    onNavigate();
  };
  const plan = run && !run.workspaceArchived
    ? <button type="button" className="kn-link" title={stageId ? 'Open the step in its plan' : 'Open the plan'} onClick={open}>“{run.title}”</button>
    : <>“{run?.title ?? runId}”</>;
  return <> (plan {plan}{stageId && <>, stage “{stageTitle ?? stageId}”</>})</>;
}

function Author({ author }: { author: KnowledgeAuthor | null | undefined }) {
  return <span className="kn-author">{authorLabel(author)}</span>;
}

function ProposalCard({ proposal, target, duplicates = [], canWrite, repos, onNavigate }: {
  proposal: KnowledgeProposal; target?: KnowledgeEntry; duplicates?: readonly (KnowledgeEntry | string)[]; canWrite: boolean; repos: readonly string[]; onNavigate: () => void;
}) {
  const error = usePool((s) => s.knowledgeErrors[proposal.id]);
  const [mode, setMode] = useState<'view' | 'edit' | 'reject'>('view');
  const [note, setNote] = useState('');
  // In flight until the proposal leaves the list: accept, edit-accept or reject.
  const inflight = useInflight(knowledgeKey(proposal.id));
  const pending = !!inflight;
  const uid = useId();
  const resolve = (accept: boolean, edit?: KnowledgeEditFields, rejectNote?: string) => {
    if (pending) return Promise.resolve('pending');
    return usePool.getState().resolveKnowledge(proposal.id, accept, edit, rejectNote).then((refusal) => {
      if (!refusal) setMode('view');
      return refusal;
    });
  };
  const busyLabel = (action: string, label: string) => (inflight?.action === action ? <BusyLabel label={inflight.label} /> : label);
  const kind = proposal.retire ? 'retire' : proposal.target ? 'edit' : 'new';
  const tag = kind === 'retire' ? `Retire ${proposal.target}` : kind === 'edit' ? `Edit ${proposal.target}` : 'New entry';
  const disabled = !canWrite || pending;
  const offline = canWrite ? undefined : OFFLINE;
  const draft: KnowledgeDraft = { section: proposal.section, title: proposal.title, body: proposal.body, paths: proposal.paths ?? [], repos: proposal.repos ?? [], risky: proposal.risky ?? null, test_commands: proposal.test_commands ?? null };
  return (
    <li className={'kn-card kn-proposal' + (pending ? ' busy' : '')} data-proposal={proposal.id} data-kind={kind}
      data-pending={inflight?.action} aria-busy={pending || undefined}>
      {inflight && inflight.action !== 'reject' && <span className="kn-pending-note" role="status">{inflight.action === 'edit-accept' ? 'Accepting with edits…' : 'Accepting…'}</span>}
      <div className="kn-top">
        <span className="tag">{tag}</span>
        <span className="kn-section">{SECTION_LABEL[proposal.section]}</span>
        <h4 className="kn-title">{proposal.title}</h4>
      </div>
      <p className="kn-meta">
        Proposed {shortDate(proposal.proposed_at)} by <Author author={proposal.author} /><SourceNote source={proposal.source} onNavigate={onNavigate} />
      </p>
      {proposal.reason && <blockquote className="kn-reason">{proposal.reason}</blockquote>}
      {kind === 'new' && <Content content={draft} />}
      {kind !== 'retire' && <Anchors anchors={proposal.anchors} />}
      {proposal.origin && !proposal.origin.landed_at && <PendingOriginNote runId={proposal.origin.run_id} />}
      <ProposalScopeNote proposal={proposal} target={target} />
      {duplicates.length > 0 && <DuplicatesNote duplicates={duplicates} replacement={kind === 'edit'} />}
      {kind !== 'new' && (
        <div className="kn-diff">
          <div className="kn-before">
            <span className="kn-diff-h">Current{target ? ` · v${target.version}` : ''}</span>
            {target ? <Content content={{ section: target.section, title: target.title, body: target.body, paths: target.paths ?? [], repos: target.repos ?? [], risky: target.risky ?? null, test_commands: target.test_commands ?? null }} titled /> : <p className="kn-note">Entry {proposal.target} is no longer listed.</p>}
          </div>
          <div className="kn-after">
            <span className="kn-diff-h">{kind === 'retire' ? 'Proposed' : `Proposed${proposal.base_version != null ? ` · from v${proposal.base_version}` : ''}`}</span>
            {kind === 'retire'
              ? <p className="kn-text kn-retire-note">Retire the entry: workers and orchestrators stop getting it.</p>
              : <Content content={draft} titled changedFrom={target} />}
          </div>
        </div>
      )}
      {target && proposal.base_version != null && target.version !== proposal.base_version && (
        <p className="kn-note">The entry changed since this was proposed (v{proposal.base_version} → v{target.version}); accepting will be refused.</p>
      )}
      {error && <p className="settings-error" role="alert">Not applied: {error}</p>}
      {mode === 'edit' && (
        <EntryEditor initial={draft} repos={repos} submitLabel="Accept with edits" pendingLabel="Accepting…" errorKey={proposal.id} external onCancel={() => setMode('view')}
          onSubmit={(edited) => resolve(true, changedFields(draft, edited))} />
      )}
      {mode === 'reject' && (
        <form className="kn-inline" onSubmit={(event) => { event.preventDefault(); void resolve(false, undefined, note); }}>
          <label htmlFor={`${uid}-note`}>Reject note (optional)</label>
          <div className="plan-create">
            <input id={`${uid}-note`} autoFocus value={note} placeholder="Why, for the proposer" disabled={disabled}
              onChange={(event) => setNote(event.target.value)} onKeyDown={(event) => escapeTo(event, () => setMode('view'))} />
            <button type="submit" className="btn sm" disabled={disabled} aria-busy={inflight?.action === 'reject' || undefined}>{busyLabel('reject', 'Reject')}</button>
            <button type="button" className="btn ghost sm" onClick={() => setMode('view')}>Cancel</button>
          </div>
        </form>
      )}
      {mode === 'view' && (
        <div className="kn-actions">
          <button type="button" className="btn p sm" disabled={disabled} title={offline} aria-busy={inflight?.action === 'accept' || undefined} onClick={() => void resolve(true)}>{busyLabel('accept', 'Accept')}</button>
          {kind !== 'retire' && <button type="button" className="btn sm" disabled={disabled} title={offline} onClick={() => setMode('edit')}>{busyLabel('edit-accept', 'Edit & accept')}</button>}
          <button type="button" className="btn ghost sm" disabled={disabled} title={offline} onClick={() => { setNote(''); setMode('reject'); }}>{busyLabel('reject', 'Reject')}</button>
        </div>
      )}
      <SlowHint entry={inflight} />
    </li>
  );
}

/** The fields an "edit & accept" changes; unchanged ones keep the proposal's value. */
function changedFields(before: KnowledgeDraft, after: KnowledgeDraft): KnowledgeEditFields | undefined {
  const same = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((value, i) => value === b[i]);
  const sameRisky = (a?: RiskyPath | null, b?: RiskyPath | null) => (a?.glob ?? null) === (b?.glob ?? null) && (a?.min_level ?? null) === (b?.min_level ?? null);
  const edit: KnowledgeEditFields = {
    ...(after.section !== before.section ? { section: after.section } : {}),
    ...(after.title.trim() !== before.title ? { title: after.title } : {}),
    ...(after.body.trim() !== before.body ? { body: after.body } : {}),
    ...(!same(after.paths, before.paths) ? { paths: after.paths } : {}),
    ...(!same(after.repos, before.repos) ? { repos: after.repos } : {}),
    ...(after.risky && !sameRisky(after.risky, before.risky) ? { risky: after.risky } : {}),
    ...(after.test_commands && !sameCommands(after.test_commands, before.test_commands) ? { test_commands: after.test_commands } : {}),
  };
  return Object.keys(edit).length ? edit : undefined;
}

function Content({ content, titled, changedFrom }: { content: KnowledgeDraft; titled?: boolean; changedFrom?: KnowledgeEntry }) {
  const changed = (field: 'title' | 'body' | 'section') => changedFrom !== undefined && changedFrom[field] !== content[field];
  const riskyChanged = changedFrom !== undefined && (changedFrom.risky?.glob !== content.risky?.glob || changedFrom.risky?.min_level !== content.risky?.min_level);
  return (
    <>
      {titled && (
        <p className="kn-content-title" data-changed={changed('title') || undefined}>
          {content.title}
          {changed('section') && <span className="kn-section"> → {SECTION_LABEL[content.section]}</span>}
        </p>
      )}
      {content.risky && <RiskyLine risky={content.risky} changed={riskyChanged} />}
      {content.test_commands && <CommandLists commands={content.test_commands} changed={changedFrom !== undefined && !sameCommands(changedFrom.test_commands, content.test_commands)} />}
      <p className="kn-text" data-changed={changed('body') || undefined}>{content.body}</p>
      {(content.paths.length > 0 || content.repos.length > 0) && (
        <p className="kn-files">
          {content.paths.length > 0 && <>Depends on {content.paths.map((path) => <code key={path}>{path}</code>)}</>}
          {content.repos.length > 0 && <> Repos: {content.repos.join(', ')}</>}
        </p>
      )}
    </>
  );
}

/** A test-commands entry's lists: "Change only: `cargo build`, `cargo fmt --check`". */
function CommandLists({ commands, changed }: { commands: TestCommands; changed?: boolean }) {
  return (
    <dl className="kn-commands" data-changed={changed || undefined}>
      {TEST_COMMAND_LISTS.filter(({ key }) => (commands[key] ?? []).length > 0).map(({ key, label, hint }) => (
        <div key={key} className="kn-commands-row" data-list={key}>
          <dt title={hint}>{label}</dt>
          <dd>{(commands[key] ?? []).map((command, i) => <code key={i} title={shownCommand(command) === command ? undefined : command}>{shownCommand(command)}</code>)}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Declared links besides paths (CLI verbs, setting keys, commands): a landing that changes one asks to re-verify the entry. */
function Anchors({ anchors }: { anchors?: KnowledgeAnchors | null }) {
  const groups = anchorGroups(anchors);
  if (!groups.length) return null;
  return (
    <dl className="kn-commands kn-anchors" aria-label="Linked to">
      {groups.map(({ kind, label, values }) => (
        <div key={kind} className="kn-commands-row" data-anchor={kind}>
          <dt title="A landing that changes one of these asks to re-verify the entry">{label}</dt>
          <dd>{values.map((value) => <code key={value}>{value}</code>)}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Under a proposal made on a plan branch: accepting it keeps it with that plan until the plan lands. */
/** What a proposal does to scope: limits a new entry to a plan, or widens a plan-scoped entry to the workspace. */
function ProposalScopeNote({ proposal, target }: { proposal: KnowledgeProposal; target?: KnowledgeEntry }) {
  const runs = usePool((s) => s.runs);
  if (proposal.retire) return null;
  if (proposal.scope) {
    return <p className="kn-note kn-scope-note">{scopeHint(proposal, runs)}</p>;
  }
  if (target?.scope) {
    return <p className="kn-note kn-scope-note">Widens it to the whole workspace; until now only {target.scope.run_id} and its subplans saw it ({scopeLabel(target, runs)}).</p>;
  }
  return null;
}

/** The active entries a proposal's words overlap most: accept a new entry only if it says something they do not. */
function DuplicatesNote({ duplicates, replacement }: { duplicates: readonly (KnowledgeEntry | string)[]; replacement: boolean }) {
  return (
    <div className="kn-note kn-duplicates" role="note">
      <b>{replacement ? 'Also similar to' : 'Possible duplicate of'}</b>
      <ul>
        {duplicates.map((entry) => typeof entry === 'string'
          ? <li key={entry}><code>{entry}</code> (no longer listed)</li>
          : <li key={entry.id}><code>{entry.id}</code> {entry.title}</li>)}
      </ul>
      <span>{replacement
        ? 'Once accepted, retire what it replaces.'
        : 'Accept it only if it says something they do not; otherwise reject it and merge the text into one of them (Edit). Auto-accept leaves such proposals for you.'}</span>
    </div>
  );
}

function PendingOriginNote({ runId }: { runId: string }) {
  const title = usePool((s) => s.runs.find((run) => run.id === runId)?.title ?? runId);
  return <p className="kn-note">Proposed on the plan branch of “{title}”: once accepted, only that plan and its subplans see it until the plan lands.</p>;
}

/** A risky path's glob and the level it needs: "packages/journal needs Full or higher". */
function RiskyLine({ risky, changed }: { risky: RiskyPath; changed?: boolean }) {
  return (
    <p className="kn-risky" data-changed={changed || undefined} title={`A diff touching it merges only after testing at ${TEST_LEVEL_LABEL[risky.min_level]}: ${TEST_LEVEL_SUMMARY[risky.min_level]}`}>
      <code>{risky.glob}</code> needs <b>{TEST_LEVEL_LABEL[risky.min_level]}</b> or higher
    </p>
  );
}

function EntryCard({ entry, canWrite, repos, onNavigate }: { entry: KnowledgeEntry; canWrite: boolean; repos: readonly string[]; onNavigate: () => void }) {
  const error = usePool((s) => s.knowledgeErrors[entry.id]);
  const [mode, setMode] = useState<'view' | 'edit' | 'flag' | 'retire'>('view');
  const [reason, setReason] = useState('');
  const [pending, setPending] = useState(false);
  const uid = useId();
  const retired = (entry.status ?? 'active') === 'retired';
  const stale = staleness(entry);
  const landingLabel = usePool((s) => pendingLandingLabel(entry, s.runs));
  const landingHint = usePool((s) => pendingLandingHint(entry, s.runs));
  const planLabel = usePool((s) => scopeLabel(entry, s.runs));
  const planHint = usePool((s) => scopeHint(entry, s.runs));
  const reviewLabel = needsReviewLabel(entry);
  const run = (action: () => Promise<string | null>) => {
    if (pending) return Promise.resolve('pending');
    setPending(true);
    return action().then((refusal) => {
      setPending(false);
      if (!refusal) setMode('view');
      return refusal;
    });
  };
  const content: KnowledgeDraft = { section: entry.section, title: entry.title, body: entry.body, paths: entry.paths ?? [], repos: entry.repos ?? [], risky: entry.risky ?? null, test_commands: entry.test_commands ?? null };
  const write = (draft: KnowledgeDraft, retire = false) => run(() => usePool.getState().writeKnowledge({ workspaceId: entry.workspace_id, entryId: entry.id, ...draft, retire }));
  const widen = () => run(() => usePool.getState().writeKnowledge({ workspaceId: entry.workspace_id, entryId: entry.id, ...content, scope: null }));
  const disabled = !canWrite || pending;
  const offline = canWrite ? undefined : OFFLINE;
  const acceptedBy = entry.accepted_by && authorLabel(entry.accepted_by) !== authorLabel(entry.author) ? entry.accepted_by : null;
  return (
    <li className={'kn-card kn-entry' + (retired ? ' retired' : '')} data-entry={entry.id} data-stale={stale?.kind}
      data-pending-landing={landingLabel ? '' : undefined} data-needs-review={reviewLabel ? '' : undefined} data-plan={entry.scope?.run_id}>
      <div className="kn-top">
        <h4 className="kn-title">{entry.title}</h4>
        <span className="kn-id">{entry.id}</span>
        {entry.pinned && !retired && (
          <span className="badge kn-pinned" title="Pinned: goes in full into every worker brief and orchestrator context, before every other entry">pinned</span>
        )}
        {stale && (
          <span className={'badge kn-stale ' + stale.kind}
            title={stale.kind === 'flagged' ? `Flagged stale: ${stale.reason}` : `Not verified for ${stale.days} days; check it still works, then Verify`}>
            {stale.label}
          </span>
        )}
        {planLabel && <span className="badge kn-plan-scope" title={planHint ?? undefined}>{planLabel}</span>}
        {landingLabel && <span className="badge kn-pending-landing" title={landingHint ?? undefined}>{landingLabel}</span>}
        {reviewLabel && entry.needs_review && (
          <span className="badge kn-needs-review"
            title={`The knowledge review after “${entry.needs_review.plan_title}” closed ${shortDate(entry.needs_review.since)} without checking it; Verify or Edit it once checked`}>
            {reviewLabel}
          </span>
        )}
        {retired && <span className="badge">retired</span>}
        {entry.accepted_by?.role === 'auto' && (
          <span className="badge kn-auto" title="Accepted automatically when proposed: auto-accept knowledge was on for its plan">auto-accepted</span>
        )}
      </div>
      {mode === 'edit'
        ? <EntryEditor initial={content} repos={repos} submitLabel="Save" errorKey={entry.id} external onCancel={() => setMode('view')} onSubmit={(draft) => write(draft)} />
        : <><Content content={content} /><Anchors anchors={entry.anchors} /></>}
      {landingLabel && entry.landed_version && (
        <p className="kn-note">Other plans see v{entry.landed_version.version} (“{entry.landed_version.title}”) until it lands.</p>
      )}
      {retired && entry.retired_reason && <p className="kn-note kn-retired-reason">Retired by Sambl: {entry.retired_reason}</p>}
      {entry.stale && (
        <p className="kn-stale-reason">Flagged {shortDate(entry.stale.at)} by <Author author={entry.stale.by} />: {entry.stale.reason}</p>
      )}
      <p className="kn-meta">
        updated {shortDate(entry.updated_at)} by <Author author={entry.author} />
        {acceptedBy && <>, accepted by <Author author={acceptedBy} /></>}
        <SourceNote source={entry.source} onNavigate={onNavigate} />
        {shortDate(entry.verified_at) !== shortDate(entry.updated_at) && <> · verified {shortDate(entry.verified_at)}</>}
      </p>
      {entry.verified_evidence && <p className="kn-meta kn-evidence">Last verification: {entry.verified_evidence}</p>}
      {error && <p className="settings-error" role="alert">Not applied: {error}</p>}
      {mode === 'flag' && (
        <form className="kn-inline" onSubmit={(event) => { event.preventDefault(); if (reason.trim()) void run(() => usePool.getState().markKnowledge(entry.id, { staleReason: reason })); }}>
          <label htmlFor={`${uid}-reason`}>What no longer works?</label>
          <div className="plan-create">
            <input id={`${uid}-reason`} autoFocus value={reason} placeholder="e.g. dev.cjs moved to tools/" disabled={disabled}
              onChange={(event) => setReason(event.target.value)} onKeyDown={(event) => escapeTo(event, () => setMode('view'))} />
            <button type="submit" className="btn sm" disabled={disabled || !reason.trim()}>Flag stale</button>
            <button type="button" className="btn ghost sm" onClick={() => setMode('view')}>Cancel</button>
          </div>
        </form>
      )}
      {mode === 'retire' && (
        <div className="kn-inline kn-confirm" role="group" aria-label={`Retire ${entry.id}`}>
          <p>Workers and orchestrators stop getting this entry. If it ever held a secret, rotate that credential now: the journal keeps every earlier version, so retiring or editing does not erase it.</p>
          <div className="kn-actions">
            <button type="button" className="btn sm danger-btn" disabled={disabled} onClick={() => void write(content, true)}>Retire entry</button>
            <button type="button" className="btn ghost sm" onClick={() => setMode('view')}>Cancel</button>
          </div>
        </div>
      )}
      {mode === 'view' && !retired && (
        <div className="kn-actions">
          <button type="button" className="btn sm" disabled={disabled} title={offline} onClick={() => setMode('edit')}>Edit</button>
          <button type="button" className="btn sm" disabled={disabled} title={offline ?? 'Confirm it still works'} onClick={() => void run(() => usePool.getState().markKnowledge(entry.id, { verify: true }))}>Verify</button>
          <button type="button" className="btn ghost sm kn-pin" aria-pressed={entry.pinned === true} disabled={disabled}
            title={offline ?? (entry.pinned ? 'Stop putting it first in every brief' : 'Put it in full into every brief, before every other entry')}
            onClick={() => void run(() => usePool.getState().pinKnowledge(entry.id, !entry.pinned))}>
            {entry.pinned ? 'Unpin' : 'Pin'}
          </button>
          {entry.scope && (
            <button type="button" className="btn ghost sm" disabled={disabled} title={offline ?? 'Every plan of the workspace gets it from now on'} onClick={() => void widen()}>Make workspace-wide</button>
          )}
          <button type="button" className="btn ghost sm" disabled={disabled} title={offline} onClick={() => { setReason(''); setMode('flag'); }}>Flag stale</button>
          <button type="button" className="btn ghost sm" disabled={disabled} title={offline ?? 'Stop giving it to workers and orchestrators'} onClick={() => setMode('retire')}>Retire</button>
        </div>
      )}
    </li>
  );
}

/** Escape in an inline editor cancels it, not the whole dialog. */
function escapeTo(event: KeyboardEvent, cancel: () => void) {
  if (event.key !== 'Escape') return;
  event.preventDefault();
  event.stopPropagation();
  cancel();
}

/**
 * Inline editor for an entry or proposal: section, title and body with their
 * limits, the paths it depends on and, in a multi-repo workspace, its repos.
 * Warns while typing when the text looks like a secret; the daemon refuses
 * those. `external` errors show on the owning card instead.
 */
function EntryEditor({ initial, repos, submitLabel, pendingLabel = 'Saving…', errorKey, external, onSubmit, onCancel }: {
  initial: KnowledgeDraft; repos: readonly string[]; submitLabel: string; pendingLabel?: string; errorKey: string; external?: boolean;
  onSubmit: (draft: KnowledgeDraft) => Promise<string | null>; onCancel: () => void;
}) {
  const error = usePool((s) => (external ? undefined : s.knowledgeErrors[errorKey]));
  const canWrite = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const [section, setSection] = useState<KnowledgeSection>(initial.section);
  const [title, setTitle] = useState(initial.title);
  const [body, setBody] = useState(initial.body);
  const [paths, setPaths] = useState(initial.paths.join(', '));
  const [repoText, setRepoText] = useState(initial.repos.join(', '));
  const [glob, setGlob] = useState(initial.risky?.glob ?? '');
  const [minLevel, setMinLevel] = useState<TestLevel>(initial.risky?.min_level ?? 'full');
  const [commandText, setCommandText] = useState<Record<TestCommandList, string>>(() => Object.fromEntries(
    TEST_COMMAND_LISTS.map(({ key }) => [key, (initial.test_commands?.[key] ?? []).join('\n')])) as Record<TestCommandList, string>);
  const [pending, setPending] = useState(false);
  const uid = useId();
  const isRisky = section === 'risky-paths';
  const isCommands = section === 'test-commands';
  const optionalTitle = isRisky || isCommands;
  const risky: RiskyPath | null = isRisky ? { glob: normalizeGlob(glob), min_level: minLevel } : null;
  const testCommands: TestCommands | null = isCommands
    ? compactCommands(Object.fromEntries(TEST_COMMAND_LISTS.map(({ key }) => [key, commandLines(commandText[key])])))
    : null;
  const draft: KnowledgeDraft = { section, title: title.trim(), body: body.trim(), paths: splitList(paths), repos: splitList(repoText), risky, test_commands: testCommands };
  const problem = draftProblem({ title, body, section, risky, test_commands: testCommands });
  const warning = secretWarning(secretFindings([title, body, paths, ...(isCommands ? Object.values(commandText) : [])].join('\n')));
  const titleLength = charCount(title.trim());
  const bodyLength = charCount(body.trim());
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (problem || pending || !canWrite) return;
    setPending(true);
    void onSubmit(draft).finally(() => setPending(false));
  };
  const cancelOnEscape = (event: KeyboardEvent) => escapeTo(event, onCancel);
  return (
    <form className="kn-editor" onSubmit={submit} onKeyDown={cancelOnEscape}>
      <div className="kn-editor-row">
        <label htmlFor={`${uid}-section`}>Section</label>
        <select id={`${uid}-section`} className="ps-select" value={section} title={SECTION_HINT[section]}
          onChange={(event) => setSection(event.target.value as KnowledgeSection)}>
          {SECTION_ORDER.map((value) => <option key={value} value={value}>{SECTION_LABEL[value]}</option>)}
        </select>
      </div>
      {isRisky && (
        <>
          <div className="kn-editor-row">
            <label htmlFor={`${uid}-glob`}>Glob</label>
            <input id={`${uid}-glob`} value={glob} placeholder="Repo-relative: packages/journal, **/migrations/*.sql, packages/natives/src/conpty.rs"
              title="* and ? within a path segment, ** across segments; a directory covers everything below it" onChange={(event) => setGlob(event.target.value)} />
          </div>
          <div className="kn-editor-row">
            <label htmlFor={`${uid}-level`}>Minimum level</label>
            <select id={`${uid}-level`} className="ps-select" value={minLevel} title={TEST_LEVEL_SUMMARY[minLevel]}
              onChange={(event) => setMinLevel(event.target.value as TestLevel)}>
              {RISKY_LEVELS.map((level) => <option key={level} value={level}>{TEST_LEVEL_LABEL[level]}</option>)}
            </select>
          </div>
        </>
      )}
      {isCommands && (
        <>
          <p className="kn-note">One command per line. Each level lists what it adds: Affected also runs Change only's commands. Placeholders the worker fills in: {'{changed_files}'}, {'{changed_packages}'}, {'{test_filter}'}.</p>
          {TEST_COMMAND_LISTS.map(({ key, label, hint }) => (
            <div key={key} className="kn-editor-row">
              <label htmlFor={`${uid}-cmd-${key}`} title={hint}>{label}</label>
              <textarea id={`${uid}-cmd-${key}`} rows={2} value={commandText[key]} placeholder={hint}
                onChange={(event) => setCommandText((current) => ({ ...current, [key]: event.target.value }))} />
            </div>
          ))}
        </>
      )}
      <div className="kn-editor-row">
        <span className="kn-field-head">
          <label htmlFor={`${uid}-title`}>{optionalTitle ? 'Title (optional)' : 'Title'}</label>
          <span className={'kn-count' + (titleLength > KNOWLEDGE_TITLE_MAX ? ' over' : '')}>{titleLength}/{KNOWLEDGE_TITLE_MAX}</span>
        </span>
        <input id={`${uid}-title`} autoFocus={!optionalTitle} value={title} placeholder={isRisky ? 'Defaults to the glob, e.g. Journal migrations' : isCommands ? 'Defaults to Test commands' : 'One line, e.g. Start the local stack'} onChange={(event) => setTitle(event.target.value)} />
      </div>
      <div className="kn-editor-row">
        <span className="kn-field-head">
          <label htmlFor={`${uid}-body`}>{isRisky ? 'Why it is risky' : isCommands ? 'Notes (optional)' : 'Body'}</label>
          <span className={'kn-count' + (bodyLength > KNOWLEDGE_BODY_MAX ? ' over' : '')}>{bodyLength}/{KNOWLEDGE_BODY_MAX}</span>
        </span>
        <textarea id={`${uid}-body`} rows={isRisky || isCommands ? 3 : 5} value={body}
          placeholder={isRisky ? 'What broke, or could break, when it was changed with too little testing.' : isCommands ? 'e.g. ng test needs 16-29 GB; use --include <spec>' : 'Commands, file paths and ports. Say where secrets live, never their values.'}
          onChange={(event) => setBody(event.target.value)} />
      </div>
      {!isRisky && !isCommands && (
        <div className="kn-editor-row">
          <label htmlFor={`${uid}-paths`}>Depends on files (optional)</label>
          <input id={`${uid}-paths`} value={paths} placeholder="Workspace-relative, comma-separated: local-dev/dev.cjs" onChange={(event) => setPaths(event.target.value)} />
        </div>
      )}
      {(repos.length > 0 || initial.repos.length > 0) && (
        <div className="kn-editor-row">
          <label htmlFor={`${uid}-repos`}>Repos (optional; empty = all)</label>
          <input id={`${uid}-repos`} value={repoText} placeholder={repos.join(', ')} onChange={(event) => setRepoText(event.target.value)} />
        </div>
      )}
      {warning && <p className="kn-secret" role="alert">{warning}</p>}
      {problem && (titleLength > KNOWLEDGE_TITLE_MAX || bodyLength > KNOWLEDGE_BODY_MAX || title.includes('\n') || (isRisky && glob.trim() !== '' && problem.includes('glob'))) && <p className="settings-error">{problem}</p>}
      {error && <p className="settings-error" role="alert">Not applied: {error}</p>}
      <div className="kn-actions">
        <button type="submit" className="btn p sm" disabled={!!problem || pending || !canWrite} aria-busy={pending || undefined} title={canWrite ? problem ?? undefined : OFFLINE}>{pending ? <BusyLabel label={pendingLabel} /> : submitLabel}</button>
        <button type="button" className="btn ghost sm" onClick={onCancel}>Cancel</button>
      </div>
    </form>
  );
}
