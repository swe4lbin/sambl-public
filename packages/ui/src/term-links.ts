/**
 * term-links: URLs and local paths in a pane terminal (links.ts), through
 * xterm's own link provider (no addon). xterm asks for the links of the line
 * under the pointer only, so this scans one buffer line at a time. Hovered
 * links are underlined; Ctrl+click (Cmd on a Mac) opens them: a URL in a new
 * tab, a path on this PC through `path-open` with the pane's folder as base
 * (Shift too: show it in its folder). A plain click stays the terminal's
 * (selection, the agent's own mouse handling).
 */
import type { IBufferLine, ILink, ILinkProvider, Terminal } from '@xterm/xterm';
import { findLinks, openPath, openWebUrl, type FoundLink } from './links';

/** The tooltip a hovered link shows. */
export function linkHint(link: Pick<FoundLink, 'kind'>): string {
  return link.kind === 'url'
    ? 'Ctrl+click to open'
    : 'Ctrl+click: open on this PC (Ctrl+Shift+click: show in folder)';
}

/** A buffer line's text, and the cell (0-based column) and width behind each UTF-16 unit of it. */
export function lineCells(line: IBufferLine): { text: string; columns: number[]; widths: number[] } {
  let text = '';
  const columns: number[] = [];
  const widths: number[] = [];
  for (let x = 0; x < line.length; x++) {
    const cell = line.getCell(x);
    if (!cell) break;
    const width = cell.getWidth();
    // The second half of a wide character.
    if (width === 0) continue;
    const chars = cell.getChars() || ' ';
    for (let i = 0; i < chars.length; i++) {
      columns.push(x);
      widths.push(width);
    }
    text += chars;
  }
  return { text, columns, widths };
}

export interface LinkActions {
  openUrl: (url: string) => void;
  openLocal: (path: string, reveal: boolean) => void;
  /** Hover in and out (a tooltip on the terminal's host). */
  hover?: (hint: string | null) => void;
}

/** The links of buffer line `y` (1-based, as xterm numbers them). */
export function linksOnLine(term: Pick<Terminal, 'buffer'>, y: number, actions: LinkActions): ILink[] {
  const line = term.buffer.active.getLine(y - 1);
  if (!line) return [];
  const { text, columns, widths } = lineCells(line);
  if (!/[:/\\]/.test(text)) return [];
  return findLinks(text).map((found) => {
    const last = found.end - 1;
    return {
      range: {
        start: { x: columns[found.start] + 1, y },
        end: { x: columns[last] + widths[last], y },
      },
      text: found.text,
      decorations: { pointerCursor: true, underline: true },
      activate: (event: MouseEvent) => {
        if (!(event.ctrlKey || event.metaKey)) return;
        event.preventDefault();
        if (found.kind === 'url') actions.openUrl(found.text);
        else actions.openLocal(found.text, event.shiftKey);
      },
      hover: () => actions.hover?.(linkHint(found)),
      leave: () => actions.hover?.(null),
    };
  });
}

/** The link provider of a pane terminal; `cwd` is read at click time. */
export function paneLinkProvider(term: Pick<Terminal, 'buffer'>, cwd: () => string | undefined, hover?: (hint: string | null) => void, onError?: (message: string) => void): ILinkProvider {
  const actions: LinkActions = {
    openUrl: (url) => {
      openWebUrl(url).catch((error: unknown) => onError?.(error instanceof Error ? error.message : String(error)));
    },
    openLocal: (path, reveal) => {
      openPath(path, cwd(), reveal).then(
        (opened) => { if (opened.note) onError?.(opened.note); },
        (error: unknown) => onError?.(error instanceof Error ? error.message : String(error)),
      );
    },
    hover,
  };
  return { provideLinks: (y, callback) => callback(linksOnLine(term, y, actions)) };
}
