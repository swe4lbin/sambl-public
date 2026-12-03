import { useMemo, useRef, useState } from 'react';
import { usePool } from './store';
import { isRemoteUi, useDevice } from './remote';
import { BriefCard, UrgencyMark } from './BriefCard';
import { LeaveRow } from './LeaveRow';
import { useLeaving } from './use-leaving';
import {
  PERMISSION_CHOICES, briefRevision, choiceBlock, departureNote, effectiveBrief, isPermissionBrief, orderedOptions, paneBriefs,
  type Brief,
} from './briefs-model';

/** Choices short enough to answer from the banner line itself. */
const INLINE_CHOICES = 3;

/**
 * A terminal pane's open briefs as a one-line banner over its terminal:
 * urgency, title and the answer itself when it fits on the line (a
 * permission prompt's Allow / Always / Deny, up to three plain choices).
 * Anything else, a Deny with a note, or more than one brief opens the
 * compact cards under the line, answered in place, each with Dismiss. An
 * answered or dismissed brief says so for a moment, then leaves (the
 * banner too, with the last one).
 */
export function PaneBriefBanner({ paneId }: { paneId: string }) {
  // Another pane is another list: nothing of this one "leaves" into it.
  return <PaneBriefs key={paneId} paneId={paneId} />;
}

function PaneBriefs({ paneId }: { paneId: string }) {
  const briefs = usePool((s) => s.briefs);
  const agents = usePool((s) => s.agents);
  const open = useMemo(() => paneBriefs(briefs, paneId, agents), [briefs, paneId, agents]);
  const ref = useRef<HTMLDivElement>(null);
  const shown = useLeaving(open, (brief) => brief.id, { container: ref, revisionOf: briefRevision });
  const [expanded, setExpanded] = useState(false);
  const live = shown.filter((entry) => entry.phase === 'live');
  const first = live[0] ?? shown[0];
  if (!first) return null;
  const lead = first.item;
  const line = (
    <div className="pane-brief-line" role="group" aria-label={`${lead.urgency === 'fyi' ? 'Update' : 'Brief'}: ${lead.title}`}>
      <UrgencyMark urgency={lead.urgency} />
      <b className="pane-brief-title" title={lead.title}>{lead.title}</b>
      {first.phase !== 'live' ? <DepartedLine brief={lead} /> : !expanded && <InlineAnswer brief={lead} />}
      {first.phase === 'live' && (
        <button type="button" className="btn ghost sm pane-brief-more" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
          {expanded ? 'Less' : live.length > 1 ? `All ${live.length}` : 'More'}
        </button>
      )}
      {first.phase === 'live' && !expanded && <DismissLead brief={lead} />}
    </div>
  );
  return (
    <div ref={ref} className="pane-brief" data-urgency={lead.urgency} data-expanded={expanded || undefined} onClick={(event) => event.stopPropagation()}>
      {/* With none left the whole banner leaves with the last one. */}
      {live.length ? line : <LeaveRow leaveKey={first.key} phase={first.phase}>{line}</LeaveRow>}
      {expanded && live.length > 0 && (
        <div className="pane-brief-cards">
          {shown.map((entry) => (
            <LeaveRow key={entry.key} leaveKey={entry.key} phase={entry.phase} updated={entry.updated}>
              <BriefCard key={`${entry.key}
${briefRevision(entry.item)}`} brief={entry.item} headingLevel={4} compact leaving={entry.phase} />
            </LeaveRow>
          ))}
        </div>
      )}
    </div>
  );
}

/** Dismiss the line's brief without answering (each expanded card has its own). */
function DismissLead({ brief }: { brief: Brief }) {
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const pending = usePool((s) => !!s.briefPending[brief.id]);
  return (
    <button type="button" className="ib brief-dismiss" aria-label="Dismiss without answering" title="Dismiss without answering" disabled={!canAct || pending}
      onClick={() => void usePool.getState().dismissBrief(brief.id)}>
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" fill="none" /></svg>
    </button>
  );
}

/** What happened to the banner's brief ("Answered ✓ · Allow", "Answered on your phone"), before it leaves. */
function DepartedLine({ brief }: { brief: Brief }) {
  const latest = usePool((s) => s.briefs.find((candidate) => candidate.id === brief.id));
  const outcome = usePool((s) => s.briefOutcome[brief.id]);
  return <span className="pane-brief-note" role="status" data-departed="">{departureNote(latest, outcome, isRemoteUi()).text}</span>;
}

/** The banner's own answer buttons, when the brief's answer fits on one line. */
function InlineAnswer({ brief: raw }: { brief: Brief }) {
  const pending = usePool((s) => s.briefPending[raw.id]);
  const error = usePool((s) => s.briefErrors[raw.id]);
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  // "Always allow" needs terminal input on a paired device (the daemon checks too).
  const allowTerminal = useDevice((s) => s.allowTerminalInput);
  const brief = effectiveBrief(raw, pending);
  if (brief.status !== 'open') return <span className="pane-brief-note" role="status">{pending?.dismiss ? 'Dismissing…' : 'Sending…'}</span>;
  const send = (choice: string) => { void usePool.getState().answerBrief(raw.id, { choice }); };
  const offline = canAct ? undefined : 'Connect to the daemon first';
  const choice = choiceBlock(brief);
  let buttons: { id: string; label: string; primary?: boolean }[] = [];
  if (isPermissionBrief(brief) && choice) {
    const has = (id: string) => choice.options.some((option) => option.id === id);
    buttons = [
      ...(has(PERMISSION_CHOICES.allow) ? [{ id: PERMISSION_CHOICES.allow, label: 'Allow', primary: true }] : []),
      ...(has(PERMISSION_CHOICES.always) && allowTerminal ? [{ id: PERMISSION_CHOICES.always, label: 'Always' }] : []),
      ...(has(PERMISSION_CHOICES.deny) ? [{ id: PERMISSION_CHOICES.deny, label: 'Deny' }] : []),
    ];
  } else if (choice && brief.answer_spec === 'choice' && choice.options.length <= INLINE_CHOICES
    && !brief.blocks?.some((block) => block.type === 'text-input' || block.type === 'checklist')) {
    buttons = orderedOptions(choice).map((option) => ({ id: option.id, label: option.label, primary: option.id === choice.recommended }));
  }
  return (
    <span className="pane-brief-actions">
      {buttons.map((button) => (
        <button key={button.id} type="button" className={'btn sm' + (button.primary ? ' p' : '')} data-option={button.id} disabled={!canAct} title={offline}
          onClick={() => send(button.id)}>
          {button.label}
        </button>
      ))}
      {error && <span className="pane-brief-error" role="alert" title={error}>Not sent: {error}</span>}
    </span>
  );
}
