import { useLayoutEffect, useMemo, useRef, type CSSProperties, type FocusEvent as ReactFocusEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { WideSheet, useWideSheet } from './WideSheet';
import { usePool } from './store';
import { CARD_KEYS, UrgencyMark } from './BriefCard';
import { InboxBriefCard } from './NeedsDrawer';
import { planBriefsOf, splitPlanBriefs } from './PlanBriefs';
import { briefRevision, kindWord } from './briefs-model';
import type { BriefSheetApi } from './brief-sheet-context';

/*
 * The Plan view's reading sheet: one brief of the plan as the inbox's right
 * pane shows it (the full card, its diff, images, diagrams and html at
 * reading width), in a WideSheet floating over the terminal area left of the
 * plan panel (v6 docs/mockups/v6/04-brief.html: a raised sheet over a plain
 * scrim, as tall as its content, scrolling on its own). The card is the
 * "sheet" variant: a number chooses, an optional note, Enter or Send answer
 * sends. The plan panel's cards open it (Open, or Enter on a focused card); J
 * and K move through the plan's other open briefs, Esc or a click on the
 * scrim closes it and focus goes back to the card in the panel.
 */

const isTyping = (target: EventTarget | null) => target instanceof HTMLElement && (target.isContentEditable || /^(TEXTAREA|INPUT|SELECT)$/.test(target.tagName));
const cardSelector = (briefId: string) => `.brief-card[data-brief="${briefId.replace(/["\\]/g, '\\$&')}"]`;

/** The sheet's state for the Plan view: which brief it shows, the API its panel cards open it with, and close (focus back to the card). */
export function usePlanBriefSheet(runId: string | null, panel: React.RefObject<HTMLElement | null>) {
  const sheet = useWideSheet<string>({
    resetKey: runId,
    // Back to the card of the brief last shown, else (one this tab does not show) the card it was opened from.
    returnTo: (briefId) => panel.current?.querySelector<HTMLElement>(cardSelector(briefId)),
    fallback: () => panel.current?.querySelector<HTMLElement>('.plan-panel-scroll'),
  });
  const { open } = sheet;
  const api = useMemo<BriefSheetApi>(() => ({ open }), [open]);
  return { briefId: sheet.shown, setBriefId: sheet.show, api, close: sheet.close };
}

/**
 * Focus on a card in the plan panel brings its answer row into view (the
 * whole card when it fits), so the choices and Send are never below the fold.
 */
export function revealFocusedCard(event: ReactFocusEvent<HTMLElement>) {
  const card = event.target;
  if (!(card instanceof HTMLElement) || !card.classList.contains('brief-card')) return;
  const scroller = event.currentTarget;
  if (card.offsetHeight <= scroller.clientHeight) card.scrollIntoView?.({ block: 'nearest' });
  else card.querySelector<HTMLElement>('.bc-f')?.scrollIntoView?.({ block: 'nearest' });
}

export function PlanBriefSheet({ runId, briefId, onSelect, onClose, style }: {
  runId: string;
  briefId: string;
  onSelect: (briefId: string) => void;
  onClose: () => void;
  style?: CSSProperties;
}) {
  const briefs = usePool((s) => s.briefs);
  const runs = usePool((s) => s.runs);
  const open = useMemo(() => splitPlanBriefs(planBriefsOf(briefs, runs, runId), Date.now()).open, [briefs, runs, runId]);
  const brief = briefs.find((candidate) => candidate.id === briefId);
  const at = open.findIndex((candidate) => candidate.id === briefId);
  // Answered here, the brief leaves the open list: J goes on to the one that took its place.
  const lastAt = useRef(Math.max(0, at));
  if (at >= 0) lastAt.current = at;
  const body = useRef<HTMLDivElement>(null);

  // Each brief starts at its top; its card (a new one after an answer, too) has focus so its keys work.
  useLayoutEffect(() => {
    if (body.current) body.current.scrollTop = 0;
  }, [briefId]);
  const revision = briefRevision(brief);
  useLayoutEffect(() => {
    const card = body.current?.querySelector<HTMLElement>('.brief-card');
    // Typing in the card, or on one of its controls: leave focus there.
    const active = document.activeElement;
    if (card && active instanceof HTMLElement && active !== card && card.contains(active)) return;
    (card ?? body.current?.closest<HTMLElement>('.wide-sheet'))?.focus({ preventScroll: true });
  }, [briefId, revision]);

  const move = (delta: 1 | -1) => {
    if (!open.length) return;
    const next = at >= 0
      ? open[Math.max(0, Math.min(open.length - 1, at + delta))]
      : open[Math.max(0, Math.min(open.length - 1, delta > 0 ? lastAt.current : lastAt.current - 1))];
    if (next && next.id !== briefId) onSelect(next.id);
  };
  const onKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (event.altKey || event.metaKey || isTyping(event.target)) return;
    const key = event.key;
    if (!event.ctrlKey && (key === 'j' || key === 'k')) {
      event.preventDefault();
      move(key === 'j' ? 1 : -1);
      return;
    }
    // The card's keys (1-9, Enter, S, E, X) reach it from anywhere in the sheet, as in the inbox.
    const card = body.current?.querySelector<HTMLElement>('.brief-card');
    const target = event.target as HTMLElement;
    if (!card || card.contains(target) || target.closest('button, a, summary')) return;
    if ((event.ctrlKey && key === 'Enter') || (!event.ctrlKey && CARD_KEYS.test(key))) {
      event.preventDefault();
      card.focus({ preventScroll: true });
      card.dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey: event.ctrlKey, bubbles: true, cancelable: true }));
    }
  };

  const position = at >= 0 ? `${at + 1} of ${open.length}` : open.length ? `${open.length} open` : 'none open';
  const kind = brief ? kindWord(brief) : 'Brief';
  return (
    <>
      {/* A plain dark scrim over the area the sheet floats in (no blur); a click on it closes the sheet. */}
      <div className="ws-scrim" style={style} aria-hidden="true" onClick={onClose} />
      <WideSheet className="plan-brief-sheet ws-float" label={brief ? `Brief: ${brief.title}` : 'Brief'} style={style} onClose={onClose} onKeyDown={onKeyDown} bodyRef={body} bodyClassName="ib-detail" data-brief={briefId}
        head={<>
          {brief && <UrgencyMark urgency={brief.urgency} />}
          <span className="ws-title">{kind.charAt(0).toUpperCase() + kind.slice(1)}</span>
          <span className="pbs-pos" aria-live="polite">{position}</span>
          <span className="grow" />
          <span className="ws-keys" aria-hidden="true"><span className="kbd">J</span><span className="kbd">K</span> move</span>
          <button type="button" className="ib sm pbs-nav" aria-label="Previous brief" title="Previous brief (K)" disabled={!open.length || at === 0} onClick={() => move(-1)}>‹</button>
          <button type="button" className="ib sm pbs-nav" aria-label="Next brief" title="Next brief (J)" disabled={!open.length || (at >= 0 && at === open.length - 1)} onClick={() => move(1)}>›</button>
        </>}>
        {brief
          ? <InboxBriefCard key={`${brief.id}
${briefRevision(brief)}`} brief={brief} sheet />
          : <div className="ib-empty"><b>This brief is gone</b><span>It was withdrawn or cleared.</span></div>}
      </WideSheet>
    </>
  );
}
