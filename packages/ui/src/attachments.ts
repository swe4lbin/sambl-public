/*
 * Attachments: files and images pasted or dropped on an agent pane reach
 * the agent as paths it can open. A path on the daemon's machine (a file
 * dropped on the desktop app, files copied in Explorer) is typed as it is;
 * anything else (a clipboard image for an agent that cannot read the
 * clipboard, a file from a browser or phone on another machine) is first
 * uploaded to the daemon, which saves it in the pane's scratch folder
 * (`POST /panes/<pane>/attachments`, packages/daemon/src/attachments.rs)
 * and answers with its absolute path. term-bind types the paths through
 * the pane's ordered input queue as one bracketed paste, never with Enter.
 */
import { daemonUrl, checkDaemonResponse } from './daemon-auth';
import { isRemoteUi } from './remote';
import { quotePath, type InsertItem } from './term-bind';

export { quotePath };

/** Something to attach: a path on the daemon's machine, or a file to upload first. */
export type AttachItem = InsertItem;

/** Must match `sambl_wire::DEFAULT_ATTACHMENT_MAX_MB`. */
export const DEFAULT_ATTACHMENT_MAX_MB = 25;

/** Request header with the file's name (`attachments::NAME_HEADER`). */
const NAME_HEADER = 'X-Sambl-File-Name';

/**
 * Whether this window runs on the daemon's machine: then its local paths
 * are the agent's paths, and Claude Code can read the clipboard itself.
 * A page the remote listener served (a phone, another computer) is not.
 */
export function uiOnDaemonMachine(): boolean {
  return typeof document === 'undefined' || !isRemoteUi();
}

/** Paths as one insertion, separated by spaces, quoted where needed. */
export function pathsText(paths: readonly string[]): string {
  return paths.map(quotePath).join(' ');
}

/** Human size, e.g. "31.4 MB". */
function megabytes(bytes: number): string {
  return `${Math.round((bytes / (1 << 20)) * 10) / 10} MB`;
}

/** Thrown before uploading a file over the cap, and for the daemon's refusals. */
export class AttachError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AttachError';
  }
}

/**
 * Upload one file for a pane; resolves to the saved absolute path on the
 * daemon's machine. Files over `maxMb` are refused here, so a large body is
 * never sent only to be cut off.
 */
export async function uploadAttachment(
  base: string,
  paneId: string,
  file: Blob,
  name: string,
  maxMb: number = DEFAULT_ATTACHMENT_MAX_MB,
  fetchImpl: typeof fetch = fetch,
): Promise<string> {
  const label = name || 'the file';
  if (maxMb <= 0) throw new AttachError('Attachments are turned off (attachment_max_mb is 0).');
  if (file.size > maxMb * (1 << 20)) {
    throw new AttachError(`${label} is too big to attach: ${megabytes(file.size)}, the limit is ${maxMb} MB.`);
  }
  let res: Response;
  try {
    res = await fetchImpl(daemonUrl(base, `/panes/${encodeURIComponent(paneId)}/attachments`), {
      method: 'POST',
      headers: {
        'Content-Type': file.type || 'application/octet-stream',
        [NAME_HEADER]: encodeURIComponent(name),
      },
      body: file,
    });
  } catch (error) {
    throw new AttachError(`Upload of ${label} failed: ${error instanceof Error ? error.message : String(error)}`);
  }
  try {
    await checkDaemonResponse(res, 'upload');
  } catch (error) {
    throw new AttachError(`Upload of ${label} failed: ${error instanceof Error ? error.message : String(error)}`);
  }
  const json = (await res.json()) as { path?: unknown };
  if (typeof json.path !== 'string' || !json.path) throw new AttachError(`Upload of ${label} failed: no path in the answer`);
  return json.path;
}

/** A file name for a blob without one: `image.png`, `pasted-image-<time>.png`. */
export function blobName(blob: Blob, fallback = 'attachment'): string {
  const named = (blob as Partial<File>).name;
  if (typeof named === 'string' && named) return named;
  const ext = ({ 'image/png': '.png', 'image/jpeg': '.jpg', 'image/gif': '.gif', 'image/webp': '.webp', 'application/pdf': '.pdf' } as Record<string, string>)[blob.type] ?? '';
  return `${fallback}${ext}`;
}

/** A name for a pasted image, unique enough per paste. */
export function pastedImageName(now: Date = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, '0');
  return `pasted-image-${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}.png`;
}

/**
 * What an HTML5 drop carries: files (`File` objects), else an image dragged
 * from a web page as a `data:` URL (made a file) or an http(s) URL (fetched
 * if the page allows it, else typed as text). Returns null when the drop
 * carries nothing to attach.
 */
export async function dropItems(data: DataTransfer, fetchImpl: typeof fetch = fetch): Promise<{ items: AttachItem[]; text?: string } | null> {
  const files = Array.from(data.files ?? []);
  if (files.length > 0) return { items: files.map((file) => ({ file, name: blobName(file) })) };
  const uri = (data.getData('text/uri-list') || '').split(/\r?\n/).find((line) => line && !line.startsWith('#'))
    ?? imageSrc(data.getData('text/html'));
  if (!uri) return null;
  if (uri.startsWith('data:')) {
    const fetched = await (await fetchImpl(uri)).blob();
    const mime = /^data:([^;,]+)/.exec(uri)?.[1] ?? '';
    const blob = mime && fetched.type !== mime ? new Blob([fetched], { type: mime }) : fetched;
    return { items: [{ file: blob, name: blobName(blob, 'dropped-image') }] };
  }
  if (/^https?:/i.test(uri)) {
    try {
      const res = await fetchImpl(uri);
      if (!res.ok) throw new Error(String(res.status));
      const blob = await res.blob();
      const last = decodeURIComponent(new URL(uri).pathname.split('/').pop() ?? '');
      return { items: [{ file: blob, name: last || blobName(blob, 'dropped-image') }] };
    } catch {
      // The page does not allow reading it (CORS): the URL is the next best thing.
      return { items: [], text: uri };
    }
  }
  return null;
}

function imageSrc(html: string): string | undefined {
  return /<img[^>]+src="([^"]+)"/i.exec(html ?? '')?.[1]?.replace(/&amp;/g, '&');
}

/** Whether a drag carries something a pane can attach. */
export function dragHasAttachable(data: DataTransfer | null): boolean {
  if (!data) return false;
  const types = Array.from(data.types ?? []);
  return types.includes('Files') || types.includes('text/uri-list');
}
