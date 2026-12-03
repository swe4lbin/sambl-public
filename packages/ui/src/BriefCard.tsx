import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { runLabelOf } from './run-label';
import { roleOfRun } from './roles-model';
import { StatusMark } from './StatusMark';
import { createPortal } from 'react-dom';
import { usePool } from './store';
import { isRemoteUi, useDevice } from './remote';
import { useAppBriefLink } from './app-links';
import type { LeavePhase } from './use-leaving';
import {
  URGENCY_LABEL, YOUR_CALL_TEXT, alwaysWithheld, answerSummary, answerableOptions, choiceBlock, departureNote, diffLines, diffStat, effectiveBrief, escalationTrail, excerptMarkdown, historyLine, keyHints, kindWord, orderedActions,
  parseHtmlAnswer, quickReplies, recommendedAnswer, sandboxDocument, briefCreatedAt, HTML_FRAME_CONTENT_TYPE, HTML_FRAME_PATH, HTML_FRAME_READY_TYPE,
  type Brief, type BriefAnswer, type BriefBlock, type BriefUrgency,
} from './briefs-model';
import type { BriefAction } from './wire/snapshot';
import { LinkBase, Markdown } from './markdown';
import { relativeTime } from './home-model';
import { useNow } from './use-now';
import { daemonBase } from './daemon';
import { daemonUrl } from './daemon-auth';
import './briefs.css';

/*
 * BriefCard: one brief, answered in place, the same on a desktop window, in
 * the needs-you inbox, the Plan view and a phone. One card frame (v4,
 * docs/mockups/v4/10-briefs.html): a header line with the urgency mark, the
 * kind, who asks (agent, then plan · step as links), how long it has
 * waited; the escalation trail when the orchestrator handed it over; the
 * title; a body of declarative blocks (markdown, table, diff, image,
 * mermaid, html, and the answer controls its answer_spec asks for: numbered
 * choices with a "rec" mark, text, checklist, typed actions); and a footer
 * with the key hints, the quiet actions (wait for the desk, the trail, the
 * asker's terminal, dismiss) and the primary button. It reads and writes
 * the store only through answerBrief, dismissBrief and markBriefForDesk, so
 * it can sit anywhere.
 *
 * Keys while the card has focus: 1-9 pick a choice, toggle a checklist item
 * or run an action; Enter sends (an ack: Got it); Ctrl+Enter sends from a
 * text field; S waits for the desk; E opens the escalation trail; X
 * dismisses.
 *
 * Compact (the Plan view's step rows and callout, a pane's banner, the
 * Overview strip): the answer controls (choices, text, checklist, actions)
 * stay, everything else (markdown, diff, images, ...) and the quick replies
 * wait behind Details, which sits in the answer row and opens them under
 * it. Slim (the Plan view's step rows and callout) is compact with one
 * header line: urgency, title, and only what the row does not say (who
 * asked, how long ago). Strip (the Overview's needs-you strip) is compact
 * without the key hints.
 *
 * Sheet (the Plan view's reading sheet, v6 docs/mockups/v6/04-brief.html) is
 * full with a choice that selects instead of answering, a note under the
 * choices and one primary "Send answer": 1-9 choose, Enter sends; Dismiss
 * is a quiet text button and the footer adds Esc close.
 *
 * `onOpen` (the Plan view's plan panel): an Open button in the answer row
 * and Enter on the focused card open the brief in the reading sheet, where
 * the full card answers; Ctrl+Enter then sends from the card itself.
 */

type ChoiceBlock = Extract<BriefBlock, { type: 'choice' }>;

/** Blocks a compact card keeps showing: the ones that answer. */
const ANSWER_BLOCKS: ReadonlySet<BriefBlock['type']> = new Set(['choice', 'text-input', 'checklist']);

/** How long the desktop app's html frame may take to say it is ready before the card says where else to open the brief. */
const HTML_FRAME_WAIT_MS = 4_000;
const isTauriApp = () => !!(globalThis as unknown as { isTauri?: boolean }).isTauri;

const isTyping = (target: EventTarget | null) => target instanceof HTMLElement && (target.isContentEditable || /^(TEXTAREA|INPUT|SELECT)$/.test(target.tagName));

/** Keys a focused card answers to (the inbox forwards them to its selected card). */
export const CARD_KEYS = /^([1-9]|Enter|s|e|x)$/;

export type BriefCardVariant = 'full' | 'compact' | 'slim' | 'strip' | 'sheet';

/**
 * `leaving`: the brief left its list (answered or dismissed, here or
 * elsewhere) and the card says what happened for a moment before it goes
 * (use-leaving); `raw` is then the brief as last shown.
 */
export function BriefCard({ brief: raw, headingLevel = 3, compact: compactProp = false, slim = false, variant, leaving, onOpen, children }: {
  brief: Brief; headingLevel?: 2 | 3 | 4; compact?: boolean; slim?: boolean; variant?: BriefCardVariant; leaving?: LeavePhase; onOpen?: () => void; children?: React.ReactNode;
}) {
  const strip = variant === 'strip';
  const sheet = variant === 'sheet';
  const slimCard = slim || variant === 'slim';
  const compact = compactProp || slimCard || strip || variant === 'compact';
  const [expanded, setExpanded] = useState(!compact);
  const [trailOpen, setTrailOpen] = useState(false);
  const now = useNow(15_000);
  const pending = usePool((s) => s.briefPending[raw.id]);
  const deskMarked = usePool((s) => !!s.briefDesk[raw.id]);
  const error = usePool((s) => s.briefErrors[raw.id]);
  const outcome = usePool((s) => s.briefOutcome[raw.id]);
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const allowTerminal = useDevice((s) => s.allowTerminalInput);
  const brief = useMemo(() => effectiveBrief(raw, pending, deskMarked), [raw, pending, deskMarked]);
  const linkBase = useBriefLinkBase(raw);
  const appLink = useAppBriefLink(raw.id);
  const open = brief.status === 'open' && (!leaving || leaving === 'live');
  const swipe = useSwipeToDismiss(open && canAct && !pending, () => void usePool.getState().dismissBrief(raw.id));
  const titleId = useId();
  const detailsId = useId();
  const blocks = brief.blocks ?? [];
  const choice = choiceBlock(brief);
  const hasText = blocks.some((block) => block.type === 'text-input');
  const hasChecklist = blocks.some((block) => block.type === 'checklist');
  // The sheet's note under a plain choice question: optional, sent with the choice.
  const note = sheet && !!choice && brief.answer_spec === 'choice' && !hasText && !hasChecklist;
  // With text to add or items to check (or the sheet's note), a choice selects and Send answers; alone, a tap answers.
  const composes = hasText || hasChecklist || note;
  // Typed actions answer an action brief and carry its note (a done report's "Propose follow-up"): no Send.
  const actionAnswered = brief.answer_spec === 'action' && !hasChecklist && orderedActions(brief).some((action) => action.id !== 'open-terminal');

  const [picked, setPicked] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [checked, setChecked] = useState<string[]>(() => blocks.flatMap((block) => (block.type === 'checklist' ? block.items.filter((item) => item.checked).map((item) => item.id) : [])));
  const send = (answer: BriefAnswer) => { if (canAct && open) void usePool.getState().answerBrief(raw.id, answer); };
  const composed = (): BriefAnswer => ({
    ...(picked ? { choice: picked } : {}),
    ...(text.trim() ? { text: text.trim() } : {}),
    ...(hasChecklist ? { checked } : {}),
  });
  const ready = brief.answer_spec === 'choice' ? !!picked || !!text.trim()
    : brief.answer_spec === 'text' ? !!text.trim() || !!picked
    : true;
  const pick = (id: string) => {
    if (!open || !canAct) return;
    if (composes) setPicked((current) => (current === id ? null : id));
    else send({ choice: id });
  };
  const sendsOnEnter = (composes && !actionAnswered) || (brief.answer_spec === 'text' && !hasText);
  const dismissNow = () => { if (open && canAct && !pending) void usePool.getState().dismissBrief(raw.id); };
  const waitForDesk = () => { if (open && canAct && !brief.needs_desk) usePool.getState().markBriefForDesk(raw.id); };
  const trail = escalationTrail(brief, brief.from === 'daemon' ? 'Sambl' : brief.from);
  /** What Enter does on the card: send a composed answer, acknowledge, or run the recommended action. */
  const onEnter = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (sendsOnEnter) { if (ready) { event.preventDefault(); send(composed()); } return; }
    if (brief.answer_spec === 'ack' && brief.source !== 'attention') { event.preventDefault(); send({}); return; }
    if (actionAnswered) {
      const recommended = orderedActions(brief).find((action) => action.recommended && action.id !== 'open-terminal');
      if (recommended) { event.preventDefault(); runAction(brief, recommended, text, send); }
    }
  };
  const onKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (!open || event.altKey || event.metaKey || isTyping(event.target)) return;
    if (event.ctrlKey) {
      if (event.key === 'Enter' && sendsOnEnter && ready) { event.preventDefault(); send(composed()); }
      else if (event.key === 'Enter' && onOpen) onEnter(event);
      return;
    }
    const key = event.key;
    const n = Number(key);
    if (Number.isInteger(n) && n >= 1 && n <= 9) {
      const checklist = blocks.find((block) => block.type === 'checklist');
      const actions = orderedActions(brief).filter((action) => action.id !== 'open-terminal');
      if (choice) {
        const options = answerableOptions(brief, choice, allowTerminal);
        if (n <= options.length) { event.preventDefault(); pick(options[n - 1].id); }
      } else if (checklist?.type === 'checklist' && n <= checklist.items.length) {
        event.preventDefault();
        const id = checklist.items[n - 1].id;
        setChecked((current) => (current.includes(id) ? current.filter((item) => item !== id) : [...current, id]));
      } else if (actionAnswered && n <= actions.length) {
        event.preventDefault();
        runAction(brief, actions[n - 1], text, send);
      }
      return;
    }
    if (key === 'Enter') {
      // The focused card itself (not one of its buttons or links) opens in the reading sheet.
      if (onOpen && !(event.target as HTMLElement).closest?.('button, a, summary, [role="region"]')) { event.preventDefault(); onOpen(); return; }
      onEnter(event);
      return;
    }
    if (key === 's' && !brief.needs_desk) { event.preventDefault(); waitForDesk(); return; }
    if (key === 'e' && trail) { event.preventDefault(); setTrailOpen((current) => !current); return; }
    if (key === 'x') { event.preventDefault(); dismissNow(); }
  };

  if (leaving && leaving !== 'live') return <DepartedCard brief={brief} headingLevel={headingLevel} compact={compact} slim={slimCard} phase={leaving} now={now} />;
  const Heading = `h${headingLevel}` as const;
  const indexed = blocks.map((block, index) => ({ block, index }));
  // Compact: the answer blocks always, the rest under the answer row once opened. Full: all of them, in order.
  const shown = compact ? indexed.filter(({ block }) => ANSWER_BLOCKS.has(block.type)) : indexed;
  const hidden = compact ? indexed.filter(({ block }) => !ANSWER_BLOCKS.has(block.type)) : [];
  const more = compact && (hidden.length > 0 || (open && quickReplies(brief).some((reply) => reply !== 'desk')));
  const renderBlocks = (list: typeof indexed) => (
    <LinkBase value={linkBase}>
      {list.map(({ block, index }) => (
        <BlockView key={index} block={block} index={index} brief={brief} open={open && canAct} slim={slimCard} compact={compact}
          picked={picked} onPick={pick} text={text} onText={setText} onSend={() => ready && send(composed())}
          checked={checked} onCheck={(id, on) => setChecked((current) => (on ? [...current, id] : current.filter((item) => item !== id)))}
          onHtmlAnswer={send} />
      ))}
    </LinkBase>
  );
  // Details keeps its place in the answer row and opens the rest under it.
  const toggle = more || onOpen ? (
    <>
      {more && (
        <button type="button" className="btn ghost xs brief-chip brief-expand" aria-expanded={expanded} aria-controls={expanded ? detailsId : undefined} onClick={() => setExpanded(!expanded)}>
          {expanded ? 'Less' : 'Details'}
        </button>
      )}
      {onOpen && <button type="button" className="btn ghost xs brief-chip brief-open" title="Read it in a wide sheet (Enter)" onClick={onOpen}>Open</button>}
    </>
  ) : null;
  const textAnswer = brief.answer_spec === 'text' && !hasText && (
    <TextAnswer label="Answer" value={text} onChange={setText} disabled={!canAct} rows={slimCard ? 2 : undefined} onSend={() => ready && send(composed())} />
  );
  const asker = brief.from === 'daemon' ? 'Sambl' : brief.from;
  const noteField = note && (
    <TextAnswer className="brief-note-field" label={`Note for ${asker}`} placeholder={`Add a note for ${asker} (optional)`} rows={2} value={text} onChange={setText} disabled={!canAct} onSend={() => ready && send(composed())} />
  );
  const permission = brief.permission && !compact && (
    <div className="bperm">
      <p className="bp-tool"><span className="mono">{brief.permission.tool}</span>{brief.linked && <span className="faint">· the same prompt is open in its terminal; answering here answers it there</span>}</p>
      {brief.permission.rules.length > 0 && <p className="bp-rule">Always allow adds <code>{brief.permission.rules.join(', ')}</code> to this session only</p>}
    </div>
  );
  const classes = ['brief-card', 'bc', `u-${brief.urgency}`, compact && 'compact', slimCard && 'slim', strip && 'strip', sheet && 'sheet', brief.kind && `k-${brief.kind}`].filter(Boolean).join(' ');
  return (
    <article className={classes} data-brief={raw.id} data-urgency={brief.urgency} data-status={brief.status} data-desk={brief.needs_desk || undefined} data-kind={brief.kind ?? undefined}
      data-expanded={compact ? expanded : undefined} aria-labelledby={titleId} tabIndex={-1} onKeyDown={onKeyDown} {...swipe}>
      {slimCard ? (
        <SlimHeader brief={brief} now={now} titleId={titleId} headingLevel={headingLevel} />
      ) : (
        <>
          <BriefHeader brief={brief} now={now} />
          {trail && <Trail hops={trail} open={trailOpen} now={now} />}
          <Heading id={titleId} className="brief-title bc-t">{brief.title}</Heading>
        </>
      )}
      {slimCard && trail && <Trail hops={trail} open={trailOpen} now={now} />}
      {trail?.[1].note && (
        <blockquote className="brief-escalation">
          <cite>{trail[1].who}</cite>
          <span>{trail[1].note}</span>
        </blockquote>
      )}
      {(shown.length > 0 || permission) && <div className="brief-blocks bc-body">{permission}{renderBlocks(shown)}</div>}
      {open ? (
        <>
          {compact && textAnswer}
          {!compact && textAnswer}
          {noteField}
          <AnswerRow brief={brief} canAct={canAct} composes={sendsOnEnter} ready={ready} strip={strip} compact={compact} sheet={sheet}
            onSend={() => send(composed())} onAction={(action) => runAction(brief, action, text, send)} onAck={() => send({})} toggle={toggle}
            onDesk={waitForDesk} onDismiss={dismissNow} trail={trail ? { open: trailOpen, toggle: () => setTrailOpen((current) => !current) } : null} pending={!!pending}>
            {!compact && <QuickReplies brief={brief} canAct={canAct} send={send} />}
          </AnswerRow>
          {appLink && <a className="btn ghost xs brief-chip brief-app" href={appLink}>Open in the app</a>}
          {children}
        </>
      ) : (
        <>
          <p className="brief-outcome bc-res" role="status">
            {pending ? (pending.dismiss ? 'Dismissing…' : `Sending: ${answerSummary(brief, pending.answer) || 'answer'}…`) : historyLine(brief)}
          </p>
          {toggle && <div className="brief-actions">{toggle}</div>}
        </>
      )}
      {outcome === 'elsewhere' && <p className="brief-note" role="status">Already answered elsewhere; your answer was not sent.</p>}
      {error && <p className="brief-error" role="alert">Not sent: {error}</p>}
      {compact && expanded && (
        <div id={detailsId} className="brief-details" role="region" aria-label="Details" tabIndex={0}>
          {hidden.length > 0 && <div className="brief-blocks bc-body">{renderBlocks(hidden)}</div>}
          {open && <QuickReplies brief={brief} canAct={canAct} send={send} />}
        </div>
      )}
    </article>
  );
}

/**
 * The folder relative paths in a brief resolve against: the asking pane's
 * folder (a worker's worktree), else its session's, else its plan's root.
 */
export function useBriefLinkBase(brief: Brief): string | undefined {
  return usePool((s) => {
    const paneCwd = brief.pane_id ? s.paneMeta[brief.pane_id]?.cwd : undefined;
    if (paneCwd) return paneCwd;
    if (!brief.run_id) return undefined;
    return s.sessions.find((session) => session.id === brief.run_id)?.cwd
      || s.runs.find((run) => run.id === brief.run_id)?.root
      || undefined;
  });
}

/**
 * Carry out a typed action: the client-side ones here, else answer with it (and the typed note,
 * which a done report's "Propose follow-up" passes on): the daemon runs its command, or what the
 * action means for that brief kind.
 */
function runAction(brief: Brief, action: BriefAction, text: string, send: (answer: BriefAnswer) => void) {
  const state = usePool.getState();
  if (action.id === 'open-terminal') { openTerminal(brief); return; }
  if (!action.command && action.id === 'retry') { if (brief.run_id) { state.setNeedsOpen(false); state.openLand(brief.run_id); } return; }
  if (!action.command && brief.source === 'attention') return;
  const note = text.trim();
  send({ action: action.id, ...(note ? { text: note } : {}) });
}

function openTerminal(brief: Brief) {
  const state = usePool.getState();
  state.setNeedsOpen(false);
  state.replyToAgent({
    runId: brief.run_id ?? undefined, agentId: brief.from === 'daemon' ? undefined : brief.from, paneId: brief.pane_id ?? undefined,
    stageId: brief.stage_id ?? undefined, attemptId: brief.attempt_id ?? undefined,
  });
}

/** Open the brief's plan in the Plan view, at its step when it has one. */
function openWhere(brief: Brief, step: boolean) {
  const state = usePool.getState();
  if (!brief.run_id) return;
  state.setNeedsOpen(false);
  const role = roleOfRun(state.roles, brief.run_id);
  if (role) state.openRole(role.workspace_id, role.id);
  else if (step && brief.stage_id) state.openStage(brief.run_id, brief.stage_id);
  else if (state.sessions.some((session) => session.id === brief.run_id)) state.selectSession(brief.run_id);
  else state.selectRun(brief.run_id, 'orch');
}

/**
 * A brief that left its list, for the moment before it goes: its header and
 * title, and one line saying what happened ("Answered ✓ · B", "Answered on
 * your phone", "Dismissed ✓"), announced politely.
 */
function DepartedCard({ brief: shown, headingLevel, compact, slim, phase, now }: { brief: Brief; headingLevel: 2 | 3 | 4; compact: boolean; slim: boolean; phase: LeavePhase; now: number }) {
  const latest = usePool((s) => s.briefs.find((candidate) => candidate.id === shown.id));
  const outcome = usePool((s) => s.briefOutcome[shown.id]);
  const note = departureNote(latest, outcome, isRemoteUi());
  const titleId = useId();
  const Heading = `h${headingLevel}` as const;
  const status = latest?.status ?? 'gone';
  return (
    <article className={`brief-card bc brief-departed u-${shown.urgency} s-${status}` + (compact ? ' compact' : '') + (slim ? ' slim' : '')} data-brief={shown.id} data-urgency={shown.urgency} data-status={status}
      data-leave-phase={phase} data-here={note.here || undefined} aria-labelledby={titleId} tabIndex={-1}>
      {slim ? <SlimHeader brief={latest ?? shown} title={shown.title} now={now} titleId={titleId} headingLevel={headingLevel} /> : (
        <>
          <BriefHeader brief={latest ?? shown} now={now} />
          <Heading id={titleId} className="brief-title bc-t">{shown.title}</Heading>
        </>
      )}
      <p className="brief-outcome brief-departed-note bc-res" role="status"><DoneMark />{note.text}</p>
    </article>
  );
}

/**
 * Swipe a card sideways to dismiss it (phones; touch only, so a mouse still
 * selects text): it follows the finger and goes past a third of its width,
 * else springs back. Inputs and the html frame keep their own gestures.
 */
function useSwipeToDismiss(enabled: boolean, onDismiss: () => void) {
  const start = useRef<{ x: number; y: number; id: number; dx: number; horizontal: boolean | null } | null>(null);
  const reset = (node: HTMLElement) => { node.style.transform = ''; node.style.opacity = ''; node.removeAttribute('data-swiping'); };
  if (!enabled) return {};
  return {
    onPointerDown: (event: ReactPointerEvent<HTMLElement>) => {
      if (event.pointerType !== 'touch' || isTyping(event.target) || (event.target as HTMLElement).closest?.('iframe,.brief-pan,.brief-table,pre')) return;
      start.current = { x: event.clientX, y: event.clientY, id: event.pointerId, dx: 0, horizontal: null };
    },
    onPointerMove: (event: ReactPointerEvent<HTMLElement>) => {
      const swipe = start.current;
      if (!swipe || swipe.id !== event.pointerId) return;
      const dx = event.clientX - swipe.x;
      const dy = event.clientY - swipe.y;
      if (swipe.horizontal === null && Math.hypot(dx, dy) > 10) swipe.horizontal = Math.abs(dx) > Math.abs(dy) * 1.5;
      if (!swipe.horizontal) return;
      swipe.dx = dx;
      const node = event.currentTarget;
      node.setAttribute('data-swiping', '');
      node.style.transform = `translateX(${dx}px)`;
      node.style.opacity = String(Math.max(0.3, 1 - Math.abs(dx) / Math.max(1, node.offsetWidth)));
    },
    onPointerUp: (event: ReactPointerEvent<HTMLElement>) => {
      const swipe = start.current;
      start.current = null;
      if (!swipe?.horizontal) return;
      const node = event.currentTarget;
      if (Math.abs(swipe.dx) > Math.max(80, node.offsetWidth / 3)) { node.removeAttribute('data-swiping'); onDismiss(); }
      else reset(node);
    },
    onPointerCancel: (event: ReactPointerEvent<HTMLElement>) => { start.current = null; reset(event.currentTarget); },
  };
}

/* ------------------------------------------------------------- header */

/** The urgency mark (StatusMark): blocking and soon the amber need mark, fyi the quiet grey ring; the label for screen readers, the tooltip says why. */
export function UrgencyMark({ urgency }: { urgency: BriefUrgency }) {
  const label = URGENCY_LABEL[urgency];
  const title = urgency === 'blocking' ? 'Blocking: its step waits for you' : urgency === 'soon' ? 'Soon' : 'FYI: never counted in Needs you';
  // Blocking and soon are the amber need mark; an FYI is the quiet grey ring.
  return <StatusMark kind={urgency === 'fyi' ? 'queued' : 'need'} className={`brief-urgency bc-u u-${urgency}`} label={label} title={title} />;
}

/** A small green check, the only green: an answered brief, a done update. */
export function DoneMark() {
  return <span className="done-mark" aria-hidden="true"><svg viewBox="0 0 12 12" width="11" height="11"><path d="M2.5 6.5l2.3 2.3L9.5 3.8" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg></span>;
}

/** The plan and step of a brief, as quiet links into the Plan view. */
function Where({ brief }: { brief: Brief }) {
  const runTitle = usePool((s) => runLabelOf(s, brief.run_id)?.name);
  const stageTitle = usePool((s) => (brief.run_id && brief.stage_id ? s.runStages[brief.run_id]?.find((stage) => stage.id === brief.stage_id)?.title : undefined));
  if (!runTitle) return null;
  return (
    <span className="bc-w">
      <button type="button" className="bc-link" title={`Open ${runTitle}`} onClick={() => openWhere(brief, false)}>{runTitle}</button>
      {stageTitle && <> · <button type="button" className="bc-link" title={`Open the step ${stageTitle}`} data-peek="" data-run={brief.run_id ?? undefined} data-step={brief.stage_id ?? undefined} data-pane={brief.pane_id ?? undefined} onClick={() => openWhere(brief, true)}>{stageTitle}</button></>}
    </span>
  );
}

/** Who is asking (agent, plan · step), the kind, urgency, age, due time and the desk mark. */
function BriefHeader({ brief, now }: { brief: Brief; now: number }) {
  const runTitle = usePool((s) => runLabelOf(s, brief.run_id)?.name);
  const stageTitle = usePool((s) => (brief.run_id && brief.stage_id ? s.runStages[brief.run_id]?.find((stage) => stage.id === brief.stage_id)?.title : undefined));
  const profile = usePool((s) => s.agents.find((agent) => agent.id === brief.from)?.profile);
  const at = briefCreatedAt(brief);
  const due = brief.due_at && brief.status === 'open' ? Number(brief.due_at) : undefined;
  // A role's brief speaks as the role, whichever wake's agent (or the daemon, for a release) raised it.
  const role = usePool((s) => (brief.run_id ? roleOfRun(s.roles, brief.run_id) : undefined));
  const who = role ? role.name : brief.from === 'daemon' ? 'Sambl' : brief.from;
  return (
    <p className="brief-meta bc-h">
      <UrgencyMark urgency={brief.urgency} />
      <span className="bc-k" title={`kind: ${brief.kind ?? kindWord(brief)}`}>{kindWord(brief)}</span>
      <span className="brief-who" title={[profile ? `${who} · ${profile}` : who, runTitle, stageTitle].filter(Boolean).join(' · ')}>
        <b className="bc-from">{who}</b>
        <Where brief={brief} />
      </span>
      <span className="grow" />
      {due !== undefined && Number.isFinite(due) && (
        <span className="bc-to num" title={`Takes its default answer ${relativeTime(due, now).replace(' ago', '')} from now (${new Date(due).toLocaleString()})`}>
          ⏱ {new Date(due).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}
        </span>
      )}
      {brief.needs_desk && <span className="brief-desk chip" title="Best answered at a desk">At your desk</span>}
      {at !== undefined && <time className="bc-age num" dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>{relativeTime(at, now).replace(' ago', '').replace('just now', 'now')}</time>}
    </p>
  );
}

/**
 * A slim card's header (the Plan view's step rows and callout, which already
 * name the plan and the step): urgency and title on one line, then only who
 * asked and how long ago.
 */
function SlimHeader({ brief, title = brief.title, now, titleId, headingLevel }: {
  brief: Brief; title?: string; now: number; titleId: string; headingLevel: 2 | 3 | 4;
}) {
  const profile = usePool((s) => s.agents.find((agent) => agent.id === brief.from)?.profile);
  const at = briefCreatedAt(brief);
  const Heading = `h${headingLevel}` as const;
  const who = brief.from === 'daemon' ? 'Sambl' : brief.from;
  return (
    <div className="brief-slim-head bc-h">
      <UrgencyMark urgency={brief.urgency} />
      <div className="brief-slim-line">
        <Heading id={titleId} className="brief-title bc-t">{title}</Heading>{' '}
        <span className="brief-slim-meta">
          <span className="brief-who" title={profile ? `${who} · ${profile}` : undefined}>{who}</span>
          {at !== undefined && <> · <time className="num" dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>{relativeTime(at, now)}</time></>}
          {brief.needs_desk && <> · <span className="brief-desk" title="Best answered at a desk">At your desk</span></>}
        </span>
      </div>
    </div>
  );
}

/** The escalation trail: "Worker 4 → Orchestrator → You"; open (E), each hop with its time. */
function Trail({ hops, open, now }: { hops: NonNullable<ReturnType<typeof escalationTrail>>; open: boolean; now: number }) {
  return (
    <div className="bc-trail" data-open={open || undefined} title={open ? undefined : hops.filter((hop) => hop.at).map((hop) => `${hop.who}: ${relativeTime(hop.at!, now)}`).join('\n')}>
      {hops.map((hop, index) => (
        <span key={index} className={'bc-hop' + (index === hops.length - 1 ? ' me' : '')}>
          {index > 0 && <span className="ar" aria-hidden="true">→</span>}
          <span>{hop.who}</span>
          {open && hop.at !== undefined && <time className="num" dateTime={new Date(hop.at).toISOString()}>{relativeTime(hop.at, now)}</time>}
        </span>
      ))}
    </div>
  );
}

/* ------------------------------------------------------------- footer */

const MoonIcon = () => <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path d="M13 9.5A5.5 5.5 0 0 1 6.5 3a5.5 5.5 0 1 0 6.5 6.5Z" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" /></svg>;
const TrailIcon = () => <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path d="M2 12h4a3 3 0 0 0 3-3V4m0 0L6.5 6.5M9 4l2.5 2.5M11 12h3" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" /></svg>;
const TermIcon = () => <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path d="M2.5 3.5h11v9h-11zM5 6.5l2 1.5-2 1.5M8 10h3" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" /></svg>;
const XIcon = () => <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" fill="none" /></svg>;

/**
 * The footer: key hints, then the quiet actions (wait for the desk, the
 * escalation trail, the asker's terminal, dismiss), then typed actions
 * (daemon items), Send for composed answers or Got it for an
 * acknowledgement; `toggle` (Details) sits with them in a compact card.
 */
function AnswerRow({ brief, canAct, composes, ready, strip, compact, sheet = false, onSend, onAction, onAck, toggle, onDesk, onDismiss, trail, pending, children }: {
  brief: Brief; canAct: boolean; composes: boolean; ready: boolean; strip: boolean; compact: boolean; sheet?: boolean; onSend: () => void; onAction: (action: BriefAction) => void; onAck: () => void; toggle?: React.ReactNode;
  onDesk: () => void; onDismiss: () => void; trail: { open: boolean; toggle: () => void } | null; pending: boolean; children?: React.ReactNode;
}) {
  const hasTerminal = usePool((s) => !!brief.pane_id || s.agents.some((agent) => agent.id === brief.from));
  const actions = orderedActions(brief).filter((action) => action.id !== 'open-terminal');
  const offline = canAct ? undefined : 'Connect to the daemon first';
  const hints = keyHints(brief);
  const buttons: React.ReactNode[] = [];
  actions.forEach((action, index) => {
    const clientSide = !action.command;
    const primary = action.recommended || (index === 0 && actions.length === 1);
    buttons.push(
      <button key={action.id} type="button" className={'btn sm brief-btn' + (primary ? ' p' : '')}
        disabled={!clientSide && !canAct} title={offline ?? (action.recommended ? 'Recommended' : undefined)} onClick={() => onAction(action)}>
        {action.label}{action.recommended && <span className="brief-rec"> · rec</span>}
      </button>,
    );
  });
  if (composes) {
    buttons.push(<button key="send" type="button" className="btn sm p brief-btn brief-send" disabled={!canAct || !ready} title={offline} onClick={onSend}>{sheet ? 'Send answer' : 'Send'}</button>);
  } else if (brief.answer_spec === 'ack' && brief.source !== 'attention') {
    buttons.push(<button key="ack" type="button" className="btn sm p brief-btn" disabled={!canAct} title={offline} onClick={onAck}>Got it</button>);
  }
  if (toggle) buttons.push(<span key="toggle" className="brief-toggle-slot">{toggle}</span>);
  const quiet: React.ReactNode[] = [];
  if (!brief.needs_desk) {
    quiet.push(
      <button key="desk" type="button" className="ib sm brief-desk-wait" disabled={!canAct} title="Wait until I'm at my desk (S): keeps it open, after the others" onClick={onDesk}>
        <MoonIcon /><span className="sr-only">Wait until I'm at my desk</span>
      </button>,
    );
  }
  if (trail) {
    quiet.push(
      <button key="trail" type="button" className="ib sm brief-trail-toggle" aria-pressed={trail.open} title="The escalation trail (E)" onClick={trail.toggle}>
        <TrailIcon /><span className="sr-only">Escalation trail</span>
      </button>,
    );
  }
  if (hasTerminal) {
    quiet.push(
      <button key="terminal" type="button" className="ib sm brief-terminal" title="Open the asking agent's terminal" onClick={() => openTerminal(brief)}>
        <TermIcon /><span className="sr-only">Open terminal</span>
      </button>,
    );
  }
  // The sheet's Dismiss is a quiet text button beside Send answer; elsewhere the X among the icons.
  const dismiss = sheet ? (
    <button key="dismiss" type="button" className="btn ghost sm brief-dismiss" aria-label="Dismiss without answering" title="Dismiss without answering (X)" disabled={!canAct || pending} onClick={onDismiss}>
      Dismiss
    </button>
  ) : (
    <button key="dismiss" type="button" className="ib sm brief-dismiss" aria-label="Dismiss without answering" title="Dismiss without answering (X)" disabled={!canAct || pending} onClick={onDismiss}>
      <XIcon />
    </button>
  );
  if (sheet) buttons.unshift(dismiss);
  else quiet.push(dismiss);
  return (
    <div className="brief-actions bc-f">
      {hints && !strip && !compact && (
        <span className="bc-keys" aria-hidden="true">
          {hints.keys && <><span className="kbd">{hints.keys}</span> {hints.verb} · </>}
          {!hints.keys && hints.verb && <>{hints.verb} · </>}
          {brief.answer_spec === 'text' ? <><span className="kbd">Ctrl</span><span className="kbd">↵</span> {hints.enter}</> : <><span className="kbd">↵</span> {hints.enter}</>}
          {sheet && <> · <span className="kbd">Esc</span> close</>}
        </span>
      )}
      {children}
      <span className="grow" />
      <span className="bc-quiet">{quiet}</span>
      {buttons}
    </div>
  );
}

const QUICK_LABEL = { 'your-call': 'Your call', recommended: 'Do the recommended', desk: "Wait until I'm at my desk" } as const;

/** "Your call" and "Do the recommended" as quiet chips; the desk wait is the footer's moon. */
function QuickReplies({ brief, canAct, send }: { brief: Brief; canAct: boolean; send: (answer: BriefAnswer) => void }) {
  const replies = quickReplies(brief).filter((reply) => reply !== 'desk');
  if (!replies.length) return null;
  return (
    <span className="brief-quick" role="group" aria-label="Quick replies">
      {replies.map((reply) => (
        <button key={reply} type="button" className="btn ghost xs brief-chip" disabled={!canAct} data-quick={reply}
          onClick={() => {
            if (reply === 'your-call') send({ text: YOUR_CALL_TEXT });
            else { const answer = recommendedAnswer(brief); if (answer) send(answer); }
          }}>
          {QUICK_LABEL[reply]}
        </button>
      ))}
    </span>
  );
}

interface BlockProps {
  block: BriefBlock;
  /** The block's index in the brief (its image route's `n`). */
  index: number;
  brief: Brief;
  open: boolean;
  picked: string | null;
  onPick: (id: string) => void;
  text: string;
  onText: (text: string) => void;
  onSend: () => void;
  checked: string[];
  onCheck: (id: string, on: boolean) => void;
  onHtmlAnswer: (answer: BriefAnswer) => void;
  /** In a slim card (a step row): fewer text rows. */
  slim?: boolean;
  /** In a compact card: the recommended choice says "rec". */
  compact?: boolean;
}

function BlockView(props: BlockProps) {
  const { block } = props;
  switch (block.type) {
    case 'markdown': return <Markdown text={props.brief.kind === 'waiting' ? excerptMarkdown(block.text) : block.text} className="brief-md" />;
    case 'choice': return <ChoiceView {...props} block={block} />;
    case 'text-input': return <TextAnswer label={block.label || 'Answer'} placeholder={block.placeholder ?? undefined} multiline={block.multiline} rows={props.slim ? (block.multiline === false ? 1 : 2) : undefined} value={props.text} onChange={props.onText} disabled={!props.open} onSend={props.onSend} />;
    case 'checklist': return (
      <fieldset className="brief-checklist" disabled={!props.open}>
        <legend className="sr-only">Checklist</legend>
        {block.items.map((item, index) => (
          <label key={item.id} className="brief-check bci" data-checked={props.checked.includes(item.id) || undefined}>
            <span className="brief-choice-n kbd" aria-hidden="true">{index < 9 ? index + 1 : ''}</span>
            <input type="checkbox" checked={props.checked.includes(item.id)} onChange={(event) => props.onCheck(item.id, event.target.checked)} />
            <span className="brief-check-label">{item.label}</span>
          </label>
        ))}
      </fieldset>
    );
    case 'diff': return <DiffView text={block.text} path={block.path ?? undefined} />;
    case 'image': return <ImageView artifact={block.artifact} alt={block.alt ?? undefined} briefId={props.brief.id} index={props.index} />;
    case 'mermaid': return <MermaidView source={block.source} />;
    case 'table': return (
      <div className="brief-table" role="region" aria-label="Table" tabIndex={0}>
        <table>
          <thead><tr>{block.columns.map((column, index) => <th key={index} scope="col">{column}</th>)}</tr></thead>
          <tbody>{block.rows.map((row, r) => <tr key={r}>{row.map((cell, c) => <td key={c}>{cell}</td>)}</tr>)}</tbody>
        </table>
      </div>
    );
    case 'html': return <HtmlView html={block.html} brief={props.brief} open={props.open} onAnswer={props.onHtmlAnswer} />;
    default: return null;
  }
}

function ChoiceView({ block, brief, open, picked, onPick, compact }: BlockProps & { block: ChoiceBlock }) {
  const allowTerminal = useDevice((s) => s.allowTerminalInput);
  const options = answerableOptions(brief, block, allowTerminal);
  const negative = (id: string) => /^(deny|reject|no|cancel)$/i.test(id);
  return (
    <>
      <div className="brief-choices bopts" role="group" aria-label="Options">
        {options.map((option, index) => {
          const recommended = option.id === block.recommended;
          return (
            <button key={option.id} type="button" className={'brief-choice bopt' + (recommended ? ' rec' : '') + (negative(option.id) ? ' neg' : '')} disabled={!open}
              aria-pressed={picked === option.id} data-option={option.id} aria-keyshortcuts={index < 9 ? String(index + 1) : undefined}
              onClick={() => onPick(option.id)}>
              <span className="brief-choice-n kbd" aria-hidden="true">{index < 9 ? index + 1 : ''}</span>
              <span className="brief-choice-text">
                <span className="brief-choice-label">{option.label}</span>
                {/* Full: a small muted word after the label; compact: "rec" at the end of the row. */}
                {recommended && !compact && <span className="brief-rec-badge" title="Recommended">recommended</span>}
                {option.description && <span className="brief-choice-desc">{option.description}</span>}
              </span>
              {recommended && compact && <span className="brief-rec-badge" title="Recommended">rec</span>}
            </button>
          );
        })}
      </div>
      {alwaysWithheld(brief, block, allowTerminal) && <p className="brief-note" data-always-withheld="">{ALWAYS_WITHHELD_NOTE}</p>}
    </>
  );
}

/** Why a device without terminal input gets Allow once and Deny only. */
const ALWAYS_WITHHELD_NOTE = '"Always allow" needs "Allow terminal input" for this device (Settings, Remote access, on the computer).';

function TextAnswer({ label, placeholder, multiline = true, rows, value, onChange, disabled, onSend, className }: {
  label: string; placeholder?: string; multiline?: boolean; rows?: number; value: string; onChange: (text: string) => void; disabled: boolean; onSend: () => void; className?: string;
}) {
  return (
    <label className={'brief-text' + (className ? ' ' + className : '')}>
      <span className="brief-text-label">{label}</span>
      <textarea rows={rows ?? (multiline ? 4 : 2)} value={value} placeholder={placeholder} disabled={disabled} autoCapitalize="sentences" spellCheck
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => { if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) { event.preventDefault(); onSend(); } }} />
    </label>
  );
}

/** A unified diff, collapsed by default; lines colored by kind, scrolling sideways inside the block. */
function DiffView({ text, path }: { text: string; path?: string }) {
  const stat = diffStat(text);
  return (
    <details className="brief-diff">
      <summary><span className="chev" aria-hidden="true">›</span><span className="brief-diff-path mono">{path || 'Diff'}</span><span className="grow" /><span className="brief-diff-stat mono"><ins>+{stat.added}</ins> <del>−{stat.removed}</del></span></summary>
      <pre tabIndex={0} aria-label={`Diff of ${path || 'the change'}`}>
        {diffLines(text).map((line, index) => <span key={index} className={`dl dl-${line.kind}`}>{line.text || ' '}{'\n'}</span>)}
      </pre>
    </details>
  );
}

const DIRECT_SRC = /^(https?:|data:image\/|blob:)/i;

/**
 * Where an image block's picture comes from: a web, data or blob URL as it
 * is; anything else (a `file://` URI the daemon kept a copy of, an artifact
 * id) through the daemon's `/briefs/<id>/images/<n>` route, with this
 * window's token (a phone's requests carry its device cookie). Demo mode has
 * no daemon: null.
 */
export function imageSrc(artifact: string, briefId: string, index: number, demo = false): string | null {
  if (DIRECT_SRC.test(artifact)) return artifact;
  if (demo) return null;
  return daemonUrl(daemonBase(), `/briefs/${encodeURIComponent(briefId)}/images/${index}`);
}

/** An image; tap to zoom into a full-screen view. One that cannot be shown names its path. */
function ImageView({ artifact, alt, briefId, index }: { artifact: string; alt?: string; briefId: string; index: number }) {
  const [zoom, setZoom] = useState(false);
  const [failed, setFailed] = useState(false);
  const demo = usePool((s) => s.conn === 'demo');
  const src = imageSrc(artifact, briefId, index, demo);
  if (!src || failed) {
    return (
      <p className="brief-artifact">
        <span>{alt || 'Image'}</span> <code title={artifact}>{artifact}</code>
        {failed && <span className="brief-note" data-image-missing=""> image not found</span>}
      </p>
    );
  }
  return (
    <>
      <button type="button" className="brief-image" aria-label={`Zoom ${alt || 'image'}`} onClick={() => setZoom(true)}>
        <img src={src} alt={alt ?? ''} loading="lazy" onError={() => setFailed(true)} />
      </button>
      {/* In a portal: a transformed ancestor (a leaving row, a swiped card) would trap position: fixed. */}
      {zoom && createPortal(
        <div className="brief-zoom" role="dialog" aria-modal="true" aria-label={alt || 'Image'} tabIndex={-1}
          onClick={() => setZoom(false)} onPointerDown={(event) => event.stopPropagation()} onKeyDown={(event) => { event.stopPropagation(); if (event.key === 'Escape') setZoom(false); }}
          ref={(node) => node?.focus()}>
          <div className="brief-zoom-bar" onClick={(event) => event.stopPropagation()}>
            <span className="brief-zoom-cap">{alt || 'Image'}</span>
            {!/^(data|blob):/i.test(artifact) && <code className="brief-zoom-path" title={artifact}>{artifact}</code>}
            <span className="grow" />
            <span className="brief-zoom-keys" aria-hidden="true"><span className="kbd">Esc</span> close</span>
            <button type="button" className="ib brief-zoom-close" aria-label="Close" onClick={() => setZoom(false)}>×</button>
          </div>
          <img src={src} alt={alt ?? ''} onClick={(event) => event.stopPropagation()} />
        </div>,
        document.body,
      )}
    </>
  );
}

let mermaidSeq = 0;

/** Mermaid rendered to SVG (strict security: no scripts, sanitized labels), with pan and zoom. */
function MermaidView({ source }: { source: string }) {
  const [svg, setSvg] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [view, setView] = useState({ x: 0, y: 0, scale: 1 });
  const drag = useRef<{ x: number; y: number; ox: number; oy: number } | null>(null);
  useEffect(() => {
    let live = true;
    setSvg(null);
    setFailed(null);
    import('mermaid')
      .then(async ({ default: mermaid }) => {
        mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: 'dark' });
        const { svg: rendered } = await mermaid.render(`brief-mermaid-${++mermaidSeq}`, source);
        if (live) setSvg(rendered);
      })
      .catch((error: unknown) => { if (live) setFailed(error instanceof Error ? error.message : String(error)); });
    return () => { live = false; };
  }, [source]);
  if (failed || !svg) {
    return (
      <figure className="brief-mermaid" data-state={failed ? 'error' : 'loading'}>
        <pre>{source}</pre>
        {failed && <figcaption className="brief-note">Diagram not rendered: {failed}</figcaption>}
      </figure>
    );
  }
  const zoomBy = (factor: number) => setView((current) => ({ ...current, scale: Math.min(6, Math.max(0.3, current.scale * factor)) }));
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    drag.current = { x: event.clientX, y: event.clientY, ox: view.x, oy: view.y };
    event.currentTarget.setPointerCapture?.(event.pointerId);
  };
  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const start = drag.current;
    if (start) setView((current) => ({ ...current, x: start.ox + event.clientX - start.x, y: start.oy + event.clientY - start.y }));
  };
  return (
    <figure className="brief-mermaid" data-state="ready">
      <div className="brief-pan" onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={() => { drag.current = null; }} onPointerCancel={() => { drag.current = null; }}
        onWheel={(event) => { if (event.ctrlKey || event.metaKey) { event.preventDefault(); zoomBy(event.deltaY < 0 ? 1.15 : 1 / 1.15); } }}>
        <div className="brief-pan-inner" style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})` }} dangerouslySetInnerHTML={{ __html: svg }} />
      </div>
      <figcaption className="brief-pan-tools">
        <button type="button" className="btn ghost brief-chip" aria-label="Zoom in" onClick={() => zoomBy(1.25)}>+</button>
        <button type="button" className="btn ghost brief-chip" aria-label="Zoom out" onClick={() => zoomBy(0.8)}>−</button>
        <button type="button" className="btn ghost brief-chip" onClick={() => setView({ x: 0, y: 0, scale: 1 })}>Reset</button>
      </figcaption>
    </figure>
  );
}

/**
 * Agent html in a sandboxed iframe: scripts only (no same origin, so no
 * cookies, storage or parent DOM), a strict CSP with no network, and no
 * daemon connection. It can answer only by posting one validated message
 * (`sambl.answer({...})`) from its own opaque origin; anything else is
 * ignored and noted. The CSP cannot stop the frame navigating itself (to a
 * web page, or a data: page without the CSP), so any load after the first
 * puts the brief's own document back.
 *
 * In the desktop app (Tauri) the app's CSP also binds srcdoc frames, so the
 * block's scripts could not run: there the frame is the daemon's static
 * `/brief-frame` page (its own CSP, no network, still sandboxed and
 * opaque), which says it is ready and then gets the html in one message.
 * When it never says so (an older daemon), the card says where to open it.
 */
export function HtmlView({ html, brief, open, onAnswer, hosted = isTauriApp() }: {
  html: string; brief: Brief; open: boolean; onAnswer: (answer: BriefAnswer) => void; hosted?: boolean;
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [rejected, setRejected] = useState(0);
  const loads = useRef(0);
  const [reloads, setReloads] = useState(0);
  const [ready, setReady] = useState(false);
  const [stuck, setStuck] = useState(false);
  const sent = useRef(false);
  const onLoad = () => {
    loads.current += 1;
    if (loads.current > 1) {
      loads.current = 0;
      sent.current = false;
      setReady(false);
      setReloads((n) => n + 1);
    }
  };
  const latest = useRef({ brief, open, onAnswer, html });
  latest.current = { brief, open, onAnswer, html };
  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      const target = frame.current?.contentWindow;
      if (!target || event.source !== target) return;
      if (event.origin !== 'null' || loads.current > 1) { setRejected((n) => n + 1); return; }
      const data: unknown = event.data;
      if (hosted && !sent.current && data && typeof data === 'object' && (data as { type?: unknown }).type === HTML_FRAME_READY_TYPE) {
        sent.current = true;
        target.postMessage({ type: HTML_FRAME_CONTENT_TYPE, html: latest.current.html }, '*');
        setReady(true);
        return;
      }
      const answer = parseHtmlAnswer(data, latest.current.brief);
      if (!answer || !latest.current.open) { setRejected((n) => n + 1); return; }
      latest.current.onAnswer(answer);
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [hosted]);
  useEffect(() => {
    if (!hosted || ready) { setStuck(false); return; }
    const timer = setTimeout(() => setStuck(true), HTML_FRAME_WAIT_MS);
    return () => clearTimeout(timer);
  }, [hosted, ready, reloads]);
  const doc = useMemo(() => (hosted ? '' : sandboxDocument(html)), [html, hosted]);
  return (
    <div className="brief-html">
      {hosted
        ? <iframe key={reloads} ref={frame} sandbox="allow-scripts" src={daemonBase() + HTML_FRAME_PATH} title="Brief content" referrerPolicy="no-referrer" onLoad={onLoad} />
        : <iframe key={reloads} ref={frame} sandbox="allow-scripts" srcDoc={doc} title="Brief content" referrerPolicy="no-referrer" loading="lazy" onLoad={onLoad} />}
      {stuck && <p className="brief-note" role="status">This content cannot run in this window. Open the brief on your phone or in a browser to answer it there.</p>}
      {reloads > 0 && <p className="brief-note" role="status">This content tried to open another page; it was put back.</p>}
      {rejected > 0 && <p className="brief-note" role="status">Ignored {rejected === 1 ? 'a message' : `${rejected} messages`} from this content that {rejected === 1 ? 'was' : 'were'} not a valid answer.</p>}
    </div>
  );
}
