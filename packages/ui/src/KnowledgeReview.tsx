import { useState } from 'react';
import { Icon } from './icons';
import { knowledgeReviewKey, usePool } from './store';
import { SECTION_LABEL, authorLabel, reviewCommand, reviewHeading, reviewIsOpen, reviewOf, reviewSummary, shortDate, type KnowledgeReview } from './knowledge-model';

const OFFLINE = 'Connect to the daemon to reopen the review';
const GROUP_HINT: Record<KnowledgeReview['items'][number]['group'], string> = {
  're-verify': 'Its declared links matched the changes: run it again',
  read: 'Read and judge it against the changes',
  'plan-scoped': 'Scoped to this plan: promote it to the workspace or retire it; left unreviewed, it is retired when the review closes',
};
const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;

/**
 * Plan header: the knowledge review Sambl opened after the plan landed (or
 * its final verification passed). Open, it says how much the plan's
 * orchestrator has to re-verify and read; closed, the outcomes and the
 * workarounds the plan made obsolete. Expanded, every entry with its group,
 * the links that matched the changes, and its outcome and note.
 */
export function KnowledgeReviewSummary({ runId }: { runId: string }) {
  const review = usePool((s) => reviewOf(s.knowledgeReviews, runId));
  if (!review) return null;
  return <ReviewSummary key={review.id} review={review} />;
}

/**
 * The plan header's way to the knowledge review: a chip ("Knowledge" with
 * the amber dot while the review is open) that shows or hides
 * KnowledgeReviewSummary under the header row, so a finished review does not
 * fill the header. Nothing without a review.
 */
export function KnowledgeReviewChip({ runId, shown, onToggle }: { runId: string; shown: boolean; onToggle: () => void }) {
  const review = usePool((s) => reviewOf(s.knowledgeReviews, runId));
  if (!review) return null;
  const open = reviewIsOpen(review);
  const heading = reviewHeading(review);
  return (
    <button type="button" className={'chip kn-review-chip' + (open ? ' need' : '')} data-state={open ? 'open' : 'closed'}
      aria-expanded={shown} aria-controls={shown ? `kn-review-${runId}` : undefined}
      title={`${heading}: ${reviewSummary(review)}. Click to ${shown ? 'hide' : 'show'} it`} onClick={onToggle}>
      <Icon name="book" />Knowledge{open && <span className="num">open</span>}
    </button>
  );
}

function ReviewSummary({ review }: { review: KnowledgeReview }) {
  const canWrite = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const error = usePool((s) => s.knowledgeErrors[knowledgeReviewKey(review.run_id)]);
  const [pending, setPending] = useState(false);
  const open = reviewIsOpen(review);
  const heading = reviewHeading(review);
  const obsolete = review.obsolete_workarounds ?? [];
  const skipped = review.skipped ?? 0;
  const reopen = () => {
    if (pending) return;
    setPending(true);
    void usePool.getState().reopenKnowledgeReview(review.run_id).finally(() => setPending(false));
  };
  return (
    <section id={`kn-review-${review.run_id}`} className="kn-review" aria-label={heading} data-state={open ? 'open' : 'closed'}>
      <p className="kn-review-line">
        <span className="kn-review-h">{heading}</span>
        <span className="kn-review-counts">{reviewSummary(review)}</span>
      </p>
      {open
        ? <p className="kn-review-hint">The plan's orchestrator records the outcomes: <code>{reviewCommand(review.run_id)}</code></p>
        : <p className="kn-review-hint">Closed {shortDate(review.closed_at)} by {authorLabel(review.closed_by)}</p>}
      {!open && obsolete.length > 0 && (
        <div className="kn-review-obsolete">
          <span>Obsolete workarounds</span>
          <ul aria-label="Obsolete workarounds">{obsolete.map((text, i) => <li key={i}>{text}</li>)}</ul>
        </div>
      )}
      <details className="kn-review-details">
        <summary>{plural(review.items.length, 'entry', 'entries')}{skipped > 0 && ` · ${skipped} more not listed`}</summary>
        <ul className="kn-review-items" aria-label={`Entries of the ${heading.toLowerCase()}`}>
          {review.items.map((item) => (
            <li key={item.entry_id} data-entry={item.entry_id} data-group={item.group} data-outcome={item.outcome ?? undefined} data-proposed-here={item.proposed_here ? '' : undefined}>
              <span className="kn-review-item-top">
                <span className="kn-id">{item.entry_id}</span>
                <span className="kn-review-title" title={SECTION_LABEL[item.section]}>{item.title}</span>
                <span className="badge kn-review-group" title={GROUP_HINT[item.group]}>{item.group}</span>
                {item.proposed_here && (
                  <span className="badge kn-review-here" title="Proposed on this plan's branch: is it still useful to other plans now that it landed? Retire it if only this plan needed it">from this plan</span>
                )}
                {item.outcome && <span className="badge kn-outcome" data-outcome={item.outcome}>{item.outcome}</span>}
              </span>
              {(item.matched ?? []).length > 0 && <span className="kn-review-matched">Matched {(item.matched ?? []).map((link) => <code key={link}>{link}</code>)}</span>}
              {item.note && <span className="kn-review-note">{item.note}</span>}
            </li>
          ))}
        </ul>
        <ReviewScope review={review} />
        <div className="kn-actions">
          <button type="button" className="btn ghost sm" onClick={() => usePool.getState().openKnowledge(review.workspace_id)}>Open knowledge</button>
          {!open && (
            <button type="button" className="btn ghost sm" disabled={!canWrite || pending} title={canWrite ? "Ask the plan's orchestrator to review the entries again" : OFFLINE} onClick={reopen}>
              Reopen review
            </button>
          )}
        </div>
      </details>
      {error && <p className="settings-error" role="alert">Not reopened: {error}</p>}
    </section>
  );
}

/** "3 changed files · main 8d1e0c7..b2f4a61", the files and symbols in the title. */
function ReviewScope({ review }: { review: KnowledgeReview }) {
  const files = review.changed_files ?? [];
  const total = review.changed_files_total ?? files.length;
  const symbols = review.changed_symbols ?? [];
  const title = [...files, ...(total > files.length ? [`… ${total - files.length} more`] : []), ...(symbols.length ? [`Symbols: ${symbols.join(', ')}`] : [])].join('\n');
  return (
    <p className="kn-review-scope" title={title || undefined}>
      {plural(total, 'changed file')}
      {review.commits.map((commit) => (
        <span key={`${commit.repo ?? ''}:${commit.base_branch}`}> · {commit.repo ? `${commit.repo}: ` : ''}{commit.base_branch} <code>{commit.from.slice(0, 7)}..{commit.to.slice(0, 7)}</code></span>
      ))}
    </p>
  );
}
