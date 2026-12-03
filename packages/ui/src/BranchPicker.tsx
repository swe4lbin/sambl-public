import { useId, useMemo, useRef, useState, type FocusEvent, type KeyboardEvent, type ReactNode } from 'react';
import { branchSections, commitAge, deployState, matchesBranch, UNCHECKED_HINT, type BranchInfo } from './branch-model';

/** What a pick means: the workspace default (when offered), or one branch. */
export type BranchChoice = { kind: 'default' } | { kind: 'branch'; branch: BranchInfo };

export interface BranchPickerProps {
  branches: readonly BranchInfo[];
  /** Chosen branch name; null = the default option when offered, else nothing yet. */
  value: string | null;
  onChange: (choice: BranchChoice) => void;
  /** First option, e.g. "Workspace default (develop)". */
  defaultOption?: { label: string; detail?: string };
  /** Id of the element that names the picker (a field label). */
  labelledBy?: string;
  /** Screen-reader name when there is no visible label. */
  label?: string;
  id?: string;
  disabled?: boolean;
  placeholder?: string;
  /** `menu`: a button that opens the list. `inline`: the list is always shown. */
  mode?: 'menu' | 'inline';
  /** Offer the typed text as a branch when nothing matches (the list could not be loaded). */
  freeform?: boolean;
}

type Row =
  | { kind: 'default'; id: string }
  | { kind: 'branch'; id: string; branch: BranchInfo }
  | { kind: 'sambl-toggle'; id: string; count: number }
  | { kind: 'freeform'; id: string; name: string };

const noteOf = (branch: BranchInfo) => (typeof branch.note === 'string' ? branch.note : '');

function Tags({ branch }: { branch: BranchInfo }) {
  const deploy = deployState(branch);
  const note = noteOf(branch);
  return <>
    {branch.checked_out && <span className="bp-tag">checked out</span>}
    {branch.recommended && <span className="bp-tag">recommended</span>}
    {branch.remote_only && <span className="bp-tag">origin only</span>}
    {note && !(branch.checked_out && note === 'checked out') && <span className="bp-tag">{note}</span>}
    {deploy.kind === 'deploys' && <span className="bp-tag bp-deploys">deploys</span>}
  </>;
}

/** Deploy warning with its evidence, the not-checked hint, and what a remote-only pick does. */
export function BranchFacts({ branch, className }: { branch: BranchInfo; className?: string }) {
  const deploy = deployState(branch);
  const lines: ReactNode[] = [];
  if (deploy.kind === 'deploys') {
    lines.push(<span key="deploy" className="bp-warning" title={typeof branch.warning === 'string' ? branch.warning : deploy.summary}>{deploy.headline}: {deploy.summary}</span>);
    for (const line of deploy.evidence) lines.push(<code key={`e-${line}`} className="bp-evidence">{line}</code>);
  } else if (deploy.kind === 'unchecked') {
    lines.push(<span key="unchecked" className="bp-unchecked">{UNCHECKED_HINT}</span>);
  }
  if (branch.remote_only) lines.push(<span key="remote" className="bp-hint">Creates {branch.name} from origin/{branch.name}; nothing is fetched.</span>);
  return lines.length ? <div className={'bp-facts' + (className ? ` ${className}` : '')}>{lines}</div> : null;
}

/**
 * Searchable branch list: recommended first, then local branches by last
 * commit, then branches only on origin, then sambl-owned ones collapsed at
 * the end. Arrows move, Enter picks, Escape closes (or clears the filter),
 * typing filters. The filter keeps DOM focus; the highlighted option is
 * `aria-activedescendant` and carries the focus ring.
 */
export function BranchPicker({ branches, value, onChange, defaultOption, labelledBy, label, id, disabled, placeholder = 'Choose a branch', mode = 'menu', freeform }: BranchPickerProps) {
  const uid = useId();
  const triggerId = id ?? `${uid}-trigger`;
  const listId = `${uid}-list`;
  const inline = mode === 'inline';
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [showSambl, setShowSambl] = useState(false);
  const [active, setActive] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const shown = inline || open;

  const selected = value == null ? undefined : branches.find((branch) => branch.name === value);
  const sections = useMemo(() => branchSections(branches), [branches]);
  const filtering = query.trim().length > 0;

  // Rows in display order, each with a stable id; headings are not rows.
  const { rows, groups } = useMemo(() => {
    const rows: Row[] = [];
    const groups: { label: string; rows: Row[] }[] = [];
    const rowId = (name: string) => `${uid}-o-${encodeURIComponent(name)}`;
    if (defaultOption && (!filtering || matchesBranch(defaultOption.label, query))) {
      const row: Row = { kind: 'default', id: `${uid}-o-default` };
      rows.push(row);
      groups.push({ label: '', rows: [row] });
    }
    for (const section of sections) {
      const matching = section.branches.filter((branch) => !filtering || matchesBranch(branch.name, query));
      if (!matching.length) continue;
      if (section.group === 'sambl' && !filtering && !showSambl) {
        const row: Row = { kind: 'sambl-toggle', id: `${uid}-o-sambl`, count: matching.length };
        rows.push(row);
        groups.push({ label: '', rows: [row] });
        continue;
      }
      const sectionRows: Row[] = matching.map((branch) => ({ kind: 'branch', id: rowId(branch.name), branch }));
      rows.push(...sectionRows);
      groups.push({ label: section.label, rows: sectionRows });
    }
    const typed = query.trim();
    if (freeform && typed && !branches.some((branch) => branch.name === typed)) {
      const row: Row = { kind: 'freeform', id: `${uid}-o-typed`, name: typed };
      rows.push(row);
      groups.push({ label: '', rows: [row] });
    }
    return { rows, groups };
  }, [sections, filtering, query, showSambl, defaultOption, freeform, branches, uid]);

  const currentRowId = value == null
    ? (defaultOption ? `${uid}-o-default` : null)
    : rows.find((row) => row.kind === 'branch' && row.branch.name === value)?.id ?? null;
  const activeRow = rows.find((row) => row.id === active) ?? null;

  const moveTo = (row: Row | undefined) => {
    if (!row) return;
    setActive(row.id);
    queueMicrotask(() => document.getElementById(row.id)?.scrollIntoView?.({ block: 'nearest' }));
  };
  const openList = (seed = '') => {
    if (disabled) return;
    setQuery(seed);
    setOpen(true);
    setActive(seed ? null : currentRowId);
    queueMicrotask(() => inputRef.current?.focus());
  };
  const close = (refocus: boolean) => {
    setOpen(false);
    setQuery('');
    setActive(null);
    if (refocus) queueMicrotask(() => triggerRef.current?.focus());
  };
  const pick = (row: Row) => {
    if (disabled) return;
    if (row.kind === 'sambl-toggle') {
      setShowSambl(true);
      const first = sections.find((section) => section.group === 'sambl')?.branches[0];
      if (first) setActive(`${uid}-o-${encodeURIComponent(first.name)}`);
      return;
    }
    if (row.kind === 'default') onChange({ kind: 'default' });
    else if (row.kind === 'branch') onChange({ kind: 'branch', branch: row.branch });
    else onChange({ kind: 'branch', branch: { name: row.name, sha: '', committed_at: '' } });
    if (inline) setQuery('');
    else close(true);
  };

  const onFilterKey = (event: KeyboardEvent<HTMLInputElement>) => {
    const index = activeRow ? rows.indexOf(activeRow) : -1;
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        moveTo(rows[index < 0 ? 0 : Math.min(rows.length - 1, index + 1)]);
        break;
      case 'ArrowUp':
        event.preventDefault();
        moveTo(rows[index < 0 ? rows.length - 1 : Math.max(0, index - 1)]);
        break;
      case 'Home':
      case 'PageUp':
        if (event.key === 'Home' && query) break;
        event.preventDefault();
        moveTo(rows[0]);
        break;
      case 'End':
      case 'PageDown':
        if (event.key === 'End' && query) break;
        event.preventDefault();
        moveTo(rows[rows.length - 1]);
        break;
      case 'Enter': {
        // Consumed either way: a form or dialog around the picker must not act on it.
        event.preventDefault();
        event.stopPropagation();
        const row = activeRow ?? (filtering ? rows.find((candidate) => candidate.kind !== 'default') : undefined);
        if (row) pick(row);
        break;
      }
      case 'Escape':
        if (inline) {
          if (!query) return;
          event.preventDefault();
          event.stopPropagation();
          setQuery('');
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        close(true);
        break;
      case 'Tab':
        if (!inline) close(false);
        break;
    }
  };
  const onTriggerKey = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      openList();
    } else if (event.key.length === 1 && event.key !== ' ' && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      openList(event.key);
    }
  };
  const onBlur = (event: FocusEvent<HTMLDivElement>) => {
    if (inline || !open) return;
    const next = event.relatedTarget as Node | null;
    if (next && event.currentTarget.contains(next)) return;
    close(false);
  };

  const rowContent = (row: Row) => {
    if (row.kind === 'default') {
      return <span className="bp-name"><span className="bp-default">{defaultOption!.label}</span></span>;
    }
    if (row.kind === 'sambl-toggle') {
      return <span className="bp-name bp-more">Show {row.count} sambl {row.count === 1 ? 'branch' : 'branches'}</span>;
    }
    if (row.kind === 'freeform') {
      return <span className="bp-name">Use <code>{row.name}</code></span>;
    }
    const age = commitAge(row.branch.committed_at);
    return <>
      <span className="bp-name"><code>{row.branch.name}</code><Tags branch={row.branch} /></span>
      {age && <span className="bp-age" title={row.branch.committed_at}>{age}</span>}
    </>;
  };

  // Inline, the picked branch's facts stay shown while nothing is highlighted.
  const detailRow = activeRow ?? (inline ? rows.find((row) => row.id === currentRowId) ?? null : null);
  const activeDetail = detailRow?.kind === 'branch'
    ? <BranchFacts branch={detailRow.branch} />
    : detailRow?.kind === 'default' && defaultOption?.detail
      ? <div className="bp-facts"><span className="bp-hint">{defaultOption.detail}</span></div>
      : detailRow?.kind === 'freeform'
        ? <div className="bp-facts"><span className="bp-unchecked">Not in the loaded list; the daemon checks that it exists.</span></div>
        : null;

  const valueLabel = value == null
    ? (defaultOption ? <span className="bp-default">{defaultOption.label}</span> : <span className="bp-placeholder">{placeholder}</span>)
    : <><code>{value}</code>{selected && <Tags branch={selected} />}</>;

  const names = [labelledBy, label ? undefined : triggerId].filter(Boolean).join(' ') || undefined;

  return (
    <div className="bp" data-mode={mode} data-open={shown || undefined} onBlur={onBlur}>
      {!inline && (
        <button ref={triggerRef} id={triggerId} type="button" className="bp-trigger" disabled={disabled}
          aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? listId : undefined}
          aria-labelledby={label ? undefined : names} aria-label={label}
          onClick={() => (open ? close(true) : openList())} onKeyDown={onTriggerKey}>
          <span className="bp-value">{valueLabel}</span>
          <span className="bp-caret" aria-hidden="true">▾</span>
        </button>
      )}
      {!inline && !open && selected && <BranchFacts branch={selected} className="bp-selected-facts" />}
      {shown && (
        <div className="bp-pop">
          <input ref={inputRef} className="bp-filter" type="text" role="combobox" value={query} disabled={disabled}
            aria-label={label ? `Filter ${label.toLowerCase()}` : 'Filter branches'} aria-expanded="true" aria-controls={listId} aria-autocomplete="list"
            aria-activedescendant={activeRow?.id} placeholder="Type to filter" spellCheck={false} autoComplete="off"
            onChange={(event) => { setQuery(event.target.value); setActive(null); }} onKeyDown={onFilterKey} />
          <ul id={listId} className="bp-list" role="listbox" aria-labelledby={labelledBy} aria-label={labelledBy ? undefined : (label ?? 'Branches')}>
            {groups.map((group) => (
              <li key={group.rows[0].id} role="presentation" className="bp-group">
                {group.label && <span className="bp-group-label" aria-hidden="true">{group.label}</span>}
                <ul role="group" aria-label={group.label || undefined}>
                  {group.rows.map((row) => (
                    <li key={row.id} id={row.id} role="option" className="bp-opt" data-kind={row.kind}
                      aria-selected={row.id === activeRow?.id} data-active={row.id === activeRow?.id || undefined}
                      data-current={row.id === currentRowId || undefined} aria-disabled={disabled || undefined}
                      onMouseDown={(event) => event.preventDefault()} onMouseMove={() => { if (active !== row.id) setActive(row.id); }}
                      onClick={() => pick(row)}>
                      <span className="bp-check" aria-hidden="true">{row.id === currentRowId ? '✓' : ''}</span>
                      {rowContent(row)}
                    </li>
                  ))}
                </ul>
              </li>
            ))}
            {!rows.length && <li role="presentation" className="bp-empty">{branches.length ? `No branch matches “${query.trim()}”.` : 'No branches.'}</li>}
          </ul>
          <div className="bp-detail" aria-live="polite">{activeDetail}</div>
        </div>
      )}
    </div>
  );
}
