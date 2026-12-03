import { createContext, useContext, useEffect, useState, type MouseEvent as ReactMouseEvent, type ReactNode } from 'react';
import { LINK_SOURCE, LOCAL_LINK_TITLE, inDesktopApp, localHref, openPath, openWebUrl, trimLink, wholeLink, type LinkKind } from './links';
import { isRemoteUi } from './remote';
import './markdown.css';

/*
 * A small markdown renderer for brief text: paragraphs, headings, lists,
 * quotes, fenced code, and inline code, bold, italic and links. It builds
 * React elements (never innerHTML), so agent text cannot inject markup.
 * Step specs turn on a few extras through MarkdownOptions (SPEC_MARKDOWN).
 *
 * Links (links.ts): markdown links and bare http(s) URLs open in a new tab;
 * `file://` URIs, Windows paths and relative paths with a slash and an
 * extension (bare, alone in a code span, or a markdown link's target) open
 * on this PC through the daemon, relative ones against the base folder (the
 * `base` prop, else the nearest LinkBase). Shift+click shows them in their
 * folder. A phone shows local paths as plain mono text.
 */

/** The folder relative paths in markdown below resolve against (a plan root, a pane's folder). */
const LinkBaseContext = createContext<string | undefined>(undefined);

export function LinkBase({ value, children }: { value: string | undefined; children: ReactNode }) {
  return <LinkBaseContext.Provider value={value}>{children}</LinkBaseContext.Provider>;
}

/** How long a local link's note ("not found", "shown in its folder") stays. */
const LINK_NOTE_MS = 6_000;

/** A local path: opens on this PC (Shift: in its folder); on a phone, plain mono text. */
export function LocalLink({ target, children }: { target: string; children: ReactNode }) {
  const base = useContext(LinkBaseContext);
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(null);
  useEffect(() => {
    if (!note) return;
    const timer = setTimeout(() => setNote(null), LINK_NOTE_MS);
    return () => clearTimeout(timer);
  }, [note]);
  if (isRemoteUi()) return <span className="md-path">{children}</span>;
  const onClick = (event: ReactMouseEvent<HTMLAnchorElement>) => {
    event.preventDefault();
    setNote(null);
    openPath(target, base, event.shiftKey).then(
      (opened) => { if (opened.note) setNote({ text: opened.note, error: false }); },
      (error: unknown) => setNote({ text: error instanceof Error ? error.message : String(error), error: true }),
    );
  };
  return (
    <>
      <a href={localHref(target)} className="md-local" title={LOCAL_LINK_TITLE} data-path={target} onClick={onClick}
        onAuxClick={(event) => event.preventDefault()}>{children}</a>
      {note && <span className={'md-link-note' + (note.error ? ' error' : '')} role="status">{note.text}</span>}
    </>
  );
}

/** A web link: a new tab, or in the desktop app the default browser (openWebUrl). */
export function WebLink({ href, children }: { href: string; children: ReactNode }) {
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!error) return;
    const timer = setTimeout(() => setError(null), LINK_NOTE_MS);
    return () => clearTimeout(timer);
  }, [error]);
  const onClick = (event: ReactMouseEvent<HTMLAnchorElement>) => {
    if (!inDesktopApp()) return;
    event.preventDefault();
    setError(null);
    openWebUrl(href).catch((reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason)));
  };
  return (
    <>
      <a href={href} target="_blank" rel="noreferrer noopener" onClick={onClick}>{children}</a>
      {error && <span className="md-link-note error" role="status">{error}</span>}
    </>
  );
}

function link(kind: LinkKind, target: string, label: ReactNode, key: string): ReactNode {
  if (kind === 'url') return <WebLink key={key} href={target}>{label}</WebLink>;
  return <LocalLink key={key} target={target}>{label}</LocalLink>;
}

export interface MarkdownOptions {
  /** A paragraph's leading "Problem:", "Do (ui only):" or "TESTING POLICY:" becomes a small section heading. */
  labels?: boolean;
  /** Indented list items nest under the item above them; indented plain lines continue it. */
  nested?: boolean;
  /** Single line breaks inside a paragraph stay line breaks. */
  breaks?: boolean;
}

export const SPEC_MARKDOWN: MarkdownOptions = { labels: true, nested: true, breaks: true };

// Code, bold, italic, a markdown link, then bare links (LINK_SOURCE's four groups). The leftmost match
// wins, so the underscores of a path never start italics.
const INLINE = new RegExp(String.raw`(\x60[^\x60\n]+\x60)|(\*\*[^*\n]+\*\*)|(\*[^*\s][^*\n]*\*|_[^_\s][^_\n]*_)|(\[[^\]\n]+\]\([^)\s]+\))|` + LINK_SOURCE, 'g');
/** INLINE's group of a bare http(s) URL; the local kinds follow it. */
const BARE_URL = 5;

function inline(text: string, key: string): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  let n = 0;
  for (const match of text.matchAll(INLINE)) {
    const at = match.index ?? 0;
    if (at > last) out.push(text.slice(last, at));
    let token = match[0];
    const k = `${key}.${n++}`;
    if (match[1]) {
      const code = token.slice(1, -1);
      const kind = wholeLink(code);
      out.push(kind ? link(kind, code.trim(), <code>{code}</code>, k) : <code key={k}>{code}</code>);
    } else if (match[2]) out.push(<strong key={k}>{inline(token.slice(2, -2), k)}</strong>);
    else if (match[3]) out.push(<em key={k}>{inline(token.slice(1, -1), k)}</em>);
    else if (match[4]) {
      const close = token.indexOf('](');
      const target = token.slice(close + 2, -1);
      const kind = wholeLink(target, true);
      // Other schemes (mailto:, #anchors) stay text, as written.
      out.push(kind ? link(kind, target, token.slice(1, close), k) : token);
    } else {
      // Sentence punctuation after a bare link stays text.
      const trimmed = trimLink(token);
      if (trimmed.length > 3) {
        token = trimmed;
        out.push(link(match[BARE_URL] ? 'url' : 'local', token, token, k));
      } else out.push(token);
    }
    last = at + token.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

// Section words specs open paragraphs with, in any case; an optional "(note)" may follow before the colon.
const LABEL_WORDS = [
  'problem', 'do', "don't", 'do not', 'do not run', 'acceptance', 'acceptance criteria', 'deliverables?', 'goals?', 'non-goals', 'background',
  'context', 'prerequisites?', 'coordination', 'testing', 'testing policy', 'tests?', 'notes?', 'scope', 'out of scope',
  'why', 'how', 'steps', 'done when', 'constraints?', 'requirements?', 'risks?', 'approach', 'plan', 'summary', 'fix',
  'run', 'level', 'deferred to final verification', 'verification', 'important', 'warning', 'examples?', 'output',
];
const NOTE = String.raw`(\s*\([^()\n]{1,120}\))?`;
const KNOWN_LABEL = new RegExp(String.raw`^(${LABEL_WORDS.join('|')})${NOTE}:(?:\s+|$)`, 'i');
// All-caps phrases ("TESTING FOR THIS STAGE:", "NOTE:"); single words need four letters so "API:" stays text.
const CAPS_LABEL = new RegExp(String.raw`^((?:[A-Z][A-Z0-9/&'-]*(?: [A-Z0-9/&'-]+){1,5})|[A-Z]{4,})${NOTE}:(?:\s+|$)`);

function splitLabel(text: string): { label: string; note?: string; rest: string } | null {
  const match = KNOWN_LABEL.exec(text) ?? CAPS_LABEL.exec(text);
  if (!match) return null;
  return { label: match[1], note: match[2]?.trim(), rest: text.slice(match[0].length) };
}

const MARKER = /^\s*(?:([-*+])|(\d+)[.)])\s+(.*)$/;

interface ListItem { text: string; children: ListNode[] }
interface ListNode { ordered: boolean; start: number; items: ListItem[] }

function indentOf(line: string): number {
  return (/^[ \t]*/.exec(line)?.[0] ?? '').replace(/\t/g, '    ').length;
}

/** One list from `start`: siblings at its indent, deeper markers nest, deeper plain lines continue the item. */
function readList(lines: string[], start: number): { node: ListNode; next: number } {
  const first = MARKER.exec(lines[start])!;
  const base = indentOf(lines[start]);
  const ordered = !first[1];
  const node: ListNode = { ordered, start: ordered ? Number(first[2]) : 1, items: [] };
  let i = start;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      // A blank line ends the list unless the next text is indented under it or is a sibling item.
      let j = i + 1;
      while (j < lines.length && !lines[j].trim()) j += 1;
      const after = j < lines.length ? MARKER.exec(lines[j]) : null;
      const deeper = j < lines.length && indentOf(lines[j]) > base + 1;
      const sibling = !!after && !deeper && indentOf(lines[j]) >= base && !after[1] === ordered;
      if (deeper || sibling) { i = j; continue; }
      break;
    }
    const indent = indentOf(line);
    if (indent < base) break;
    const marker = MARKER.exec(line);
    if (marker && indent <= base + 1) {
      if (!marker[1] !== ordered) break;
      node.items.push({ text: marker[3], children: [] });
      i += 1;
      continue;
    }
    const last = node.items[node.items.length - 1];
    if (marker) {
      const sub = readList(lines, i);
      last.children.push(sub.node);
      i = sub.next;
      continue;
    }
    if (indent <= base + 1) break;
    last.text += ' ' + line.trim();
    i += 1;
  }
  return { node, next: i };
}

function renderList(node: ListNode, key: string): ReactNode {
  const children = node.items.map((item, n) => (
    <li key={n}>
      {inline(item.text, `${key}.${n}`)}
      {item.children.map((child, m) => renderList(child, `${key}.${n}.${m}`))}
    </li>
  ));
  return node.ordered ? <ol key={key} start={node.start !== 1 ? node.start : undefined}>{children}</ol> : <ul key={key}>{children}</ul>;
}

function paragraph(body: string[], key: string, breaks: boolean): ReactNode {
  if (!breaks) return <p key={key}>{inline(body.join(' '), key)}</p>;
  return <p key={key}>{body.flatMap((line, n) => n ? [<br key={`${key}.br${n}`} />, ...inline(line, `${key}.${n}`)] : inline(line, `${key}.${n}`))}</p>;
}

/** `base`: the folder relative paths resolve against (else the nearest LinkBase's). */
export function Markdown({ text, className, options = {}, base }: { text: string; className?: string; options?: MarkdownOptions; base?: string }) {
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const blocks: ReactNode[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const key = String(blocks.length);
    if (!line.trim()) { i += 1; continue; }
    const fence = /^\s*```/.exec(line);
    if (fence) {
      const body: string[] = [];
      i += 1;
      while (i < lines.length && !/^\s*```/.test(lines[i])) body.push(lines[i++]);
      i += 1;
      blocks.push(<pre key={key} className="md-code"><code>{body.join('\n')}</code></pre>);
      continue;
    }
    const heading = /^(#{1,4})\s+(.*)$/.exec(line);
    if (heading) {
      blocks.push(<p key={key} className={`md-h md-h${heading[1].length}`}><strong>{inline(heading[2], key)}</strong></p>);
      i += 1;
      continue;
    }
    if (/^\s*>/.test(line)) {
      const body: string[] = [];
      while (i < lines.length && /^\s*>/.test(lines[i])) body.push(lines[i++].replace(/^\s*>\s?/, ''));
      blocks.push(<blockquote key={key}>{inline(body.join(' '), key)}</blockquote>);
      continue;
    }
    const bullet = /^\s*[-*+]\s+/;
    const numbered = /^\s*\d+[.)]\s+/;
    if (options.nested && MARKER.test(line)) {
      const list = readList(lines, i);
      blocks.push(renderList(list.node, key));
      i = list.next;
      continue;
    }
    if (bullet.test(line) || numbered.test(line)) {
      const ordered = numbered.test(line);
      const pattern = ordered ? numbered : bullet;
      const items: string[] = [];
      while (i < lines.length && pattern.test(lines[i])) items.push(lines[i++].replace(pattern, ''));
      const children = items.map((item, n) => <li key={n}>{inline(item, `${key}.${n}`)}</li>);
      blocks.push(ordered ? <ol key={key}>{children}</ol> : <ul key={key}>{children}</ul>);
      continue;
    }
    const body: string[] = [];
    const startsBlock = /^\s*(```|>|#{1,4}\s|[-*+]\s|\d+[.)]\s)/;
    while (i < lines.length && lines[i].trim() && !startsBlock.test(lines[i]) && !(options.labels && body.length && splitLabel(lines[i].trim()))) body.push(lines[i++].trim());
    if (!body.length) { body.push(line.trim()); i += 1; }
    const label = options.labels ? splitLabel(body[0]) : null;
    if (label) {
      blocks.push(
        <h4 key={`${key}h`} className="md-label">
          {label.label}{label.note && <> <span className="md-label-note">{label.note}</span></>}
        </h4>,
      );
      if (label.rest.trim()) body[0] = label.rest.trim();
      else body.shift();
      if (!body.length) continue;
    }
    blocks.push(paragraph(body, key, !!options.breaks));
  }
  const out = <div className={className ? `md ${className}` : 'md'}>{blocks}</div>;
  return base === undefined ? out : <LinkBase value={base}>{out}</LinkBase>;
}
