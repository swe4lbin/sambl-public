import { useEffect, useState, type ReactNode } from 'react';
import { usePool } from './store';
import type { RunSummary } from './runs-model';

/** The parent plan's notes a subplan inherits, or null when it has none. */
export function parentNotesOf(runs: RunSummary[], run: RunSummary): { id: string; title: string; notes: string } | null {
  const parent = run.parent ? runs.find((candidate) => candidate.id === run.parent) : undefined;
  return parent?.notes?.trim() ? { id: parent.id, title: parent.title, notes: parent.notes.trim() } : null;
}

/** Inline markdown: `code` and **bold**. */
function inline(text: string): ReactNode[] {
  return text.split(/(`[^`]+`|\*\*[^*]+\*\*)/g).filter(Boolean).map((part, index) => {
    if (part.length > 2 && part.startsWith('`') && part.endsWith('`')) return <code key={index}>{part.slice(1, -1)}</code>;
    if (part.length > 4 && part.startsWith('**') && part.endsWith('**')) return <strong key={index}>{part.slice(2, -2)}</strong>;
    return part;
  });
}

/**
 * A small markdown subset as React elements (never HTML): headings, bullet
 * and numbered lists, fenced code, paragraphs, inline code and bold.
 */
export function NotesMarkdown({ text }: { text: string }) {
  const blocks: ReactNode[] = [];
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    const key = blocks.length;
    if (line.trim().startsWith('```')) {
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].trim().startsWith('```')) code.push(lines[index++]);
      index += 1;
      blocks.push(<pre key={key}><code>{code.join('\n')}</code></pre>);
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      blocks.push(<p key={key} className="notes-heading"><strong>{inline(heading[2])}</strong></p>);
      index += 1;
      continue;
    }
    const list = /^\s*([-*]|\d+[.)])\s+/;
    if (list.test(line)) {
      const ordered = /^\s*\d/.test(line);
      const items: ReactNode[] = [];
      while (index < lines.length && list.test(lines[index]) && /^\s*\d/.test(lines[index]) === ordered) {
        items.push(<li key={items.length}>{inline(lines[index].replace(list, ''))}</li>);
        index += 1;
      }
      blocks.push(ordered ? <ol key={key}>{items}</ol> : <ul key={key}>{items}</ul>);
      continue;
    }
    if (!line.trim()) {
      index += 1;
      continue;
    }
    const paragraph: string[] = [];
    while (index < lines.length && lines[index].trim() && !list.test(lines[index]) && !/^#{1,6}\s/.test(lines[index]) && !lines[index].trim().startsWith('```')) {
      paragraph.push(lines[index].trim());
      index += 1;
    }
    blocks.push(<p key={key}>{inline(paragraph.join(' '))}</p>);
  }
  return <div className="notes-md">{blocks}</div>;
}

/**
 * Plan notes in Plan settings (`run-set-notes`): standing instructions every
 * worker of the plan gets in its brief. Write or Preview; Save replaces the
 * whole text, Clear removes it. A subplan shows its parent's notes below,
 * read-only.
 */
export function PlanNotesField({ run, id, live }: { run: RunSummary; id: string; live: boolean }) {
  const runs = usePool((s) => s.runs);
  const error = usePool((s) => s.planNotesErrors[run.id]);
  const pending = usePool((s) => !!s.planNotesPending[run.id]);
  const demo = usePool((s) => s.conn === 'demo');
  const confirmed = run.notes ?? '';
  const [draft, setDraft] = useState(confirmed);
  const [preview, setPreview] = useState(false);
  const [saved, setSaved] = useState(false);
  // Notes changed elsewhere (the orchestrator, another client) replace an untouched draft.
  const [base, setBase] = useState(confirmed);
  useEffect(() => {
    if (confirmed === base) return;
    if (draft === base) setDraft(confirmed);
    setBase(confirmed);
  }, [confirmed]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const canEdit = (live || demo) && !pending;
  const dirty = draft.trim() !== confirmed.trim();
  const save = (text: string) => {
    if (!canEdit) return;
    setSaved(false);
    void usePool.getState().setPlanNotes(run.id, text).then((ok) => {
      if (!ok) return;
      setDraft(text.trim());
      setSaved(true);
    });
  };
  const parent = parentNotesOf(runs, run);
  return <div className="ps-field ps-notes" data-field={id}>
    <div className="ps-label">
      <span id={`${id}-label`} className="ps-name">Notes</span>
      <span className="ps-saved" role="status">{saved ? 'Saved' : ''}</span>
    </div>
    <div className="ps-notes-tabs" role="group" aria-label="Notes view">
      <button type="button" className={'btn sm' + (preview ? ' ghost' : '')} aria-pressed={!preview} disabled={!live && !demo} onClick={() => setPreview(false)}>Write</button>
      <button type="button" className={'btn sm' + (preview ? '' : ' ghost')} aria-pressed={preview} disabled={!live && !demo} onClick={() => setPreview(true)}>Preview</button>
    </div>
    {preview
      ? <div className="ps-notes-preview" aria-label="Notes preview">{draft.trim() ? <NotesMarkdown text={draft} /> : <p className="ps-help">No notes.</p>}</div>
      : <textarea id={id} className="ps-notes-input" rows={6} value={draft} disabled={!canEdit} aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`}
          placeholder={'- Do not edit term-bind.ts\n- Never touch the live daemon'} onChange={(event) => setDraft(event.target.value)} />}
    <div className="ps-notes-actions">
      <button type="button" className="btn sm p" disabled={!canEdit || !dirty} onClick={() => save(draft)}>Save notes</button>
      {dirty && <button type="button" className="btn sm ghost" disabled={pending} onClick={() => setDraft(confirmed)}>Revert</button>}
      {confirmed.trim() && <button type="button" className="btn sm ghost" disabled={!canEdit} onClick={() => save('')}>Clear</button>}
    </div>
    <small id={`${id}-help`} className="ps-help">Standing instructions for every worker of this plan, e.g. files not to edit. Workers get them after the step spec; running workers and the orchestrator are told when they change. Markdown.</small>
    {error && <small className="ps-error" role="alert">Not applied: {error}</small>}
    {parent && <div className="ps-notes-parent" aria-label="From parent plan">
      <span className="ps-name">From parent plan {parent.title}</span>
      <NotesMarkdown text={parent.notes} />
    </div>}
  </div>;
}

/** First line of the notes, for the header indicator's label. */
function firstLine(text: string): string {
  const line = text.trim().split('\n').find((candidate) => candidate.trim()) ?? '';
  return line.replace(/^\s*([-*]|\d+[.)]|#{1,6})\s+/, '').trim();
}

/**
 * Plan header chip shown while the plan (or its parent) has notes; opens
 * Plan settings. The tooltip holds the notes.
 */
export function PlanNotesIndicator({ run, onOpen }: { run: RunSummary; onOpen: () => void }) {
  const runs = usePool((s) => s.runs);
  const own = run.notes?.trim() ?? '';
  const parent = parentNotesOf(runs, run);
  if (!own && !parent) return null;
  const tooltip = [own, parent ? `From parent plan ${parent.title}:\n${parent.notes}` : ''].filter(Boolean).join('\n\n');
  const label = own ? 'Notes' : 'Parent notes';
  return <button type="button" className="orch-notes" data-notes={own ? 'own' : 'parent'} title={tooltip}
    aria-label={`Plan notes: ${firstLine(own || parent?.notes || '')}. Open plan settings`} aria-haspopup="dialog" onClick={onOpen}>
    {label}
  </button>;
}
