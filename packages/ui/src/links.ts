/**
 * links: web URLs and local paths in agent text, as links (markdown.tsx for
 * briefs and step specs, PaneView for terminals).
 *
 * Found in plain text: http(s) URLs, `file://` URIs, Windows absolute paths
 * (`C:\dir\file.ext`, `C:/dir`) and relative paths with a slash and a file
 * extension (`docs/mockups/v3.1-orca/index.html`,
 * `packages/ui/src/Sidebar.tsx:120`). Fractions, versions and words like
 * "and/or" are not paths. A trailing `:line[:col]` stays in the link; the
 * daemon drops it when it opens the file.
 *
 * URLs open in a new tab. Local paths open on the daemon's machine through
 * `path-open` (the daemon reveals programs and scripts instead of running
 * them); Shift reveals the file in its folder. A relative path resolves
 * against a base folder: the plan root, the brief's pane, a terminal's cwd.
 */
import { daemonBase, postCmd } from './daemon';

export type LinkKind = 'url' | 'local';

export interface FoundLink {
  /** Offsets into the scanned text: [start, end). */
  start: number;
  end: number;
  /** The link as written (the target). */
  text: string;
  kind: LinkKind;
}

/** A local link's tooltip. */
export const LOCAL_LINK_TITLE = 'Opens on this PC (Shift+click: show in folder)';

const URL_SOURCE = String.raw`https?:\/\/[^\s<>"'\x60]+`;
const FILE_URI_SOURCE = String.raw`file:\/\/[^\s<>"'\x60]+`;
/** A drive path; not inside a word (`ftp://x` is no `p:/` path). */
const WINDOWS_PATH_SOURCE = String.raw`(?<![A-Za-z0-9_])[A-Za-z]:[\\/][^\s<>"'\x60|*?]+`;
/**
 * Folders with a slash, then a file name with a letter-led extension, then
 * an optional `:line[:col]`; never in the middle of a word or a longer path.
 */
const RELATIVE_PATH_SOURCE = String.raw`(?<![\w.\/\\:@%-])(?:\.{1,2}\/)?(?:[\w@-][\w@.-]*\/)+[\w@-][\w@.-]*\.[A-Za-z][A-Za-z0-9]{0,7}(?::\d+(?::\d+)?)?(?![\w\/\\])`;

/** One alternative per kind: URL, file URI, Windows path, relative path. */
export const LINK_SOURCE = `(${URL_SOURCE})|(${FILE_URI_SOURCE})|(${WINDOWS_PATH_SOURCE})|(${RELATIVE_PATH_SOURCE})`;

const RELATIVE_PATH = new RegExp(`^${RELATIVE_PATH_SOURCE}$`);
const WINDOWS_PATH = /^[A-Za-z]:[\\/]/;
const SCHEME = /^[A-Za-z][A-Za-z0-9+.-]*:/;

const count = (text: string, char: string) => text.split(char).length - 1;

/** `text` without trailing punctuation that ends the sentence rather than the link (an unbalanced `)` too). */
export function trimLink(text: string): string {
  let out = text;
  for (;;) {
    const last = out.at(-1);
    if (!last) return out;
    const closes = { ')': '(', ']': '[', '}': '{' } as const;
    if ('.,;:!?\'"'.includes(last)) out = out.slice(0, -1);
    else if (last in closes && count(out, closes[last as keyof typeof closes]) < count(out, last)) out = out.slice(0, -1);
    else return out;
  }
}

const LINKS = new RegExp(LINK_SOURCE, 'g');

/** Every link in `text`, in order. */
export function findLinks(text: string): FoundLink[] {
  const out: FoundLink[] = [];
  for (const match of text.matchAll(LINKS)) {
    const at = match.index ?? 0;
    const link = trimLink(match[0]);
    // Punctuation alone left (`C:\.`): no link.
    if (link.length <= 3) continue;
    out.push({ start: at, end: at + link.length, text: link, kind: match[1] ? 'url' : 'local' });
  }
  return out;
}

/** What a whole string (a code span, a markdown link's target) links to, if it is one link; spaces are fine here. */
export function wholeLink(text: string, lenient = false): LinkKind | null {
  const target = text.trim();
  if (!target || /[\n<>"]/.test(target)) return null;
  if (/^https?:\/\/\S+$/i.test(target)) return 'url';
  if (/^file:\/\//i.test(target)) return 'local';
  if (WINDOWS_PATH.test(target) && target.length > 3) return 'local';
  if (RELATIVE_PATH.test(target)) return 'local';
  // A markdown link's target: any path without a scheme (`README.md`, `../x`).
  if (lenient && !SCHEME.test(target) && !target.startsWith('#') && !/\s/.test(target)) return 'local';
  return null;
}

/** A `file://` URI for an absolute local path (an href to copy; clicks go through path-open). */
export function localHref(target: string): string {
  if (/^file:\/\//i.test(target)) return target;
  if (WINDOWS_PATH.test(target)) return `file:///${target.replace(/\\/g, '/')}`;
  return '#';
}

/** The daemon's answer to path-open. */
export interface PathOpened {
  path: string;
  action: 'open' | 'reveal';
  /** Why it was shown in its folder rather than opened. */
  note?: string;
}

/** The desktop app (Tauri): its window opens no new windows of its own. */
export function inDesktopApp(): boolean {
  return !!(globalThis as unknown as { isTauri?: boolean }).isTauri;
}

/**
 * Open a web URL in the default browser. The desktop app's window ignores
 * `window.open` and `target="_blank"`, so there the daemon (on the same
 * machine) opens it; a browser or phone opens a new tab itself.
 */
export async function openWebUrl(url: string): Promise<void> {
  if (!inDesktopApp()) {
    window.open(url, '_blank', 'noopener,noreferrer');
    return;
  }
  await openPath(url, undefined, false);
}

/** Open (or with `reveal`, show in its folder) a local path on the daemon's machine. */
export async function openPath(path: string, base: string | undefined, reveal: boolean): Promise<PathOpened> {
  const response = await postCmd(daemonBase(), {
    kind: 'path-open',
    path,
    ...(base ? { base } : {}),
    ...(reveal ? { reveal: true } : {}),
  });
  const result = (response as { result?: PathOpened } | null)?.result;
  return result ?? { path, action: reveal ? 'reveal' : 'open' };
}
