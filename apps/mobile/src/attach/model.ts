/*
 * Attachments as data (app-design, "Attachments"): a photo, screenshot or
 * file the user adds in the Chat composer or the terminal input. The phone
 * uploads it to the computer, which keeps it and answers its path there:
 *
 * - Chat: `POST /app/attachments?run=<run>` (packages/daemon/src/chat_files.rs)
 *   keeps it in the run's chat files, whether or not the recipient has a
 *   pane (asleep, not started), and the message body ends with the paths
 *   under ATTACHED_HEADER, so the agent opens them when the message reaches it.
 * - Terminal: `POST /panes/<pane>/attachments` (needs "Allow terminal
 *   input"), and the path goes into the input line.
 *
 * Pure: the outbox, the composer and the bubbles use these; the tests check them.
 */

/** Must match `sambl_wire::DEFAULT_ATTACHMENT_MAX_MB` (the computer's default cap). */
export const DEFAULT_ATTACHMENT_MAX_MB = 25;

/** Most attachments on one message. */
export const MAX_ATTACHMENTS = 10;

/** The line in a message body before the attached files' paths, one per line. */
export const ATTACHED_HEADER = 'Attached files (paths on this computer):';

/** A file picked on the phone, not uploaded yet. */
export interface PickedFile {
  /** Local URI (file:// on iOS, blob: or data: on web). */
  uri: string;
  name: string;
  mime: string;
  /** Bytes, when the picker said. */
  size: number | null;
  width?: number;
  height?: number;
}

/** A picked file on its way with a message (kept in the outbox). */
export interface Attachment extends PickedFile {
  id: string;
  /** Its path on the computer once uploaded. */
  path?: string;
  /** `GET` path that serves it back (images), from the upload's answer. */
  url?: string;
  /** Bytes sent of the current upload (not kept across restarts). */
  sent?: number;
}

/** What `POST /app/attachments` and `POST /panes/<pane>/attachments` answer. */
export interface Uploaded {
  path: string;
  name: string;
  bytes: number;
  /** Chat uploads only. */
  url?: string;
}

const IMAGE_EXT = /\.(png|jpe?g|gif|webp|heic|heif|bmp)$/i;

export const isImage = (file: Pick<PickedFile, 'mime' | 'name'>) => /^image\//i.test(file.mime) || IMAGE_EXT.test(file.name);

/** HEIC/HEIF: agents cannot read them. Photos from the library and camera come as JPEG instead. */
export const isHeic = (file: Pick<PickedFile, 'mime' | 'name'>) => /image\/hei[cf]/i.test(file.mime) || /\.hei[cf]$/i.test(file.name);

/** The cap in bytes; a home that does not say (older daemon) has the default. 0: attachments off. */
export function maxBytes(maxMb: number | null | undefined): number {
  const mb = typeof maxMb === 'number' && maxMb >= 0 ? maxMb : DEFAULT_ATTACHMENT_MAX_MB;
  return mb * 1024 * 1024;
}

/** "3.4 MB", "820 KB". */
export function sizeText(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${Math.round((bytes / (1024 * 1024)) * 10) / 10} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

/**
 * Why `file` cannot be attached, or null: over the computer's cap, attachments off there, or a
 * HEIC file from Files (agents cannot read HEIC; the photo library sends it as JPEG).
 */
export function refusal(file: Pick<PickedFile, 'name' | 'mime' | 'size'>, maxMb: number | null | undefined): string | null {
  const cap = maxBytes(maxMb);
  if (cap === 0) return 'Attachments are turned off on the computer (attachment_max_mb is 0).';
  if (file.size !== null && file.size > cap) {
    return `${file.name} is too big to attach: ${sizeText(file.size)}, the computer takes up to ${sizeText(cap)}.`;
  }
  if (isHeic(file)) return `${file.name} is a HEIC photo, which agents cannot open. Pick it from Photo library instead: it is sent as JPEG.`;
  return null;
}

/** A file name for a picked file without one. */
export function fileName(name: string | null | undefined, mime: string, at: Date = new Date()): string {
  const given = (name ?? '').trim().split(/[\\/]/).pop() ?? '';
  if (given) return given;
  const ext = ({ 'image/png': '.png', 'image/jpeg': '.jpg', 'image/gif': '.gif', 'image/webp': '.webp', 'application/pdf': '.pdf', 'text/plain': '.txt' } as Record<string, string>)[mime] ?? '';
  const pad = (n: number) => String(n).padStart(2, '0');
  const stamp = `${at.getFullYear()}${pad(at.getMonth() + 1)}${pad(at.getDate())}-${pad(at.getHours())}${pad(at.getMinutes())}${pad(at.getSeconds())}`;
  return `${mime.startsWith('image/') ? 'photo' : 'file'}-${stamp}${ext}`;
}

/** The message body: the text, then the attached files' paths under ATTACHED_HEADER. */
export function bodyWithPaths(text: string, paths: readonly string[]): string {
  const body = text.trim();
  if (!paths.length) return body;
  const list = `${ATTACHED_HEADER}\n${paths.join('\n')}`;
  return body ? `${body}\n\n${list}` : list;
}

/** A message's subject without text: what it carries. */
export function attachmentsSubject(files: readonly Pick<PickedFile, 'name' | 'mime'>[]): string {
  if (files.length === 1) return files[0]!.name;
  const images = files.filter(isImage).length;
  return images === files.length ? `${files.length} photos` : `${files.length} files`;
}

/** A message body split into its text and the attached files' paths (none: the body as it is). */
export function splitBody(body: string): { text: string; paths: string[] } {
  const at = body.lastIndexOf(ATTACHED_HEADER);
  if (at < 0 || (at > 0 && body[at - 1] !== '\n')) return { text: body, paths: [] };
  const paths = body
    .slice(at + ATTACHED_HEADER.length)
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  return { text: body.slice(0, at).trimEnd(), paths };
}

/** The file name at the end of a path on the computer (Windows or POSIX). */
export const baseName = (path: string) => path.split(/[\\/]/).pop() ?? path;

/**
 * Where the home serves an image a chat message carries: chat files live in
 * `<data dir>/chat-files/<run folder>/<name>`, served at `/app/attachments/<run folder>/<name>`.
 * Null for other paths (a pane upload, a path typed by hand) and for files that are not images.
 */
export function chatImagePath(path: string): string | null {
  const parts = path.split(/[\\/]/);
  const at = parts.lastIndexOf('chat-files');
  if (at < 0 || parts.length !== at + 3) return null;
  const folder = parts[at + 1]!;
  const name = parts[at + 2]!;
  if (!folder || !name || !isImage({ name, mime: '' }) || /\.hei[cf]$/i.test(name)) return null;
  return `/app/attachments/${encodeURIComponent(folder)}/${encodeURIComponent(name)}`;
}

/** A path for the terminal input line, quoted where needed (as packages/ui term-bind.ts `quotePath`). */
export function quotePath(path: string): string {
  return /[\s"'&()[\]{}^=;!,`$%@#|<>]/.test(path) ? `"${path.replace(/"/g, '')}"` : path;
}

/** One attachment of a chat line: from this phone (local URI) or from the home (path). */
export interface LineAttachment {
  key: string;
  name: string;
  image: boolean;
  /** This phone's copy, while it still has one. */
  localUri: string | null;
  /** Where the home serves it (images in chat files). */
  remotePath: string | null;
  /** 0..1 while uploading; null otherwise. */
  progress: number | null;
  /** It has a path on the computer. */
  uploaded: boolean;
}

/** The attachments of a line of this phone's outbox: its own copies, with upload progress. */
export function outboxAttachments(files: readonly Attachment[] | undefined): LineAttachment[] {
  return (files ?? []).map((a) => ({
    key: a.id,
    name: a.name,
    image: isImage(a),
    localUri: a.uri,
    remotePath: a.url ?? null,
    progress: a.sent !== undefined && a.size ? Math.min(1, a.sent / a.size) : a.sent !== undefined ? 0 : null,
    uploaded: !!a.path,
  }));
}

/**
 * The attachments a journaled line's paths name; this phone's copies (by path, from its outbox)
 * show while it has them, else the home serves chat-file images.
 */
export function pathAttachments(paths: readonly string[], mine: readonly Attachment[] | undefined): LineAttachment[] {
  return paths.map((path) => {
    const local = mine?.find((a) => a.path === path);
    const name = baseName(path);
    return { key: path, name, image: isImage({ name, mime: local?.mime ?? '' }), localUri: local?.uri ?? null, remotePath: chatImagePath(path), progress: null, uploaded: true };
  });
}
