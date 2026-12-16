/*
 * One home's outbox: chat messages and brief answers the user sent, in
 * order, kept in app storage so they survive the app being killed
 * (app-design, "Delivery state"). Each item has a client id (its identity in
 * the UI) and a request id (the `/cmd` idempotency key): a resend after a lost
 * answer, a dropped link or a daemon restart reuses the request id, so the
 * daemon applies it once. Only a retry the user asks for after the daemon
 * refused it takes a fresh one. One Send makes one item: the composer takes its
 * text once (chat/Thread.tsx); the outbox never dedups by text.
 *
 * States: queued (in the outbox, not acknowledged yet), sending, sent
 * (journaled; the recipient may be asleep), delivered (typed into the
 * recipient's session), answered (a brief answer the daemon took), failed
 * (refused or undeliverable; the reason is kept, retry sends it again).
 *
 * A message with attachments uploads them first (`POST /app/attachments`), one by one while
 * sending; each upload's path is kept, so a dropped connection or a restart uploads only what has
 * not arrived yet, and the `message-send` body (with the paths) is fixed once they are all up.
 */
import { freshRequestId } from '@/api/client';
import { attachmentsSubject, bodyWithPaths, type Attachment, type PickedFile } from '@/attach/model';
import type { KeyValue } from '@/storage/kv';
import type { BriefAnswer, Command } from '@/wire/command';

export type OutboxState = 'queued' | 'sending' | 'sent' | 'delivered' | 'answered' | 'failed';

export interface OutboxItem {
  clientId: string;
  requestId: string;
  kind: 'message' | 'answer';
  command: Command;
  /** The conversation's run (messages) or the brief's run, when known. */
  runId: string | null;
  /** The recipient of a message (`to`). */
  to: string | null;
  /** The brief a brief answer answers. */
  briefId: string | null;
  text: string;
  createdAt: number;
  updatedAt: number;
  state: OutboxState;
  /** Sends tried, resends included. */
  attempts: number;
  /** The journaled message's id (`message-send` answer). */
  messageId?: string;
  /** What `message-send` said: delivered, queued, not-running, journaled, routed, held. */
  delivery?: string;
  error?: string;
  /** Failed because the daemon refused it (it applied nothing): a retry takes a fresh request id. */
  refused?: boolean;
  /**
   * Not sent before this time (epoch ms): the Undo window of a brief answer. Queued until then;
   * Undo cancels it. Absent: it goes at once.
   */
  notBefore?: number;
  /** The user said "Send" to a message older than STALE_MS: it goes. */
  confirmed?: boolean;
  /** Files sent with a message, uploaded before it goes (`path` once uploaded). */
  attachments?: Attachment[];
}

/** A chat message older than this asks "Still send?" before it goes (app-design, "Delivery state"). */
export const STALE_MS = 10 * 60 * 1000;

/** A message written long ago that has not gone: it waits for the user's "Send" or "Cancel". */
export const needsConfirm = (item: OutboxItem, now: number) =>
  item.kind === 'message' && item.state === 'queued' && !item.confirmed && now - item.createdAt > STALE_MS;

/** A message the outbox sends: `message-send` from the user. */
export interface NewMessage {
  runId: string;
  to: string;
  text: string;
  /** Files to upload and send with it. */
  attachments?: readonly PickedFile[];
}

/** The attachments of an item not uploaded yet. */
export const pendingUploads = (item: OutboxItem) => (item.attachments ?? []).filter((a) => !a.path);

const SUBJECT_MAX = 80;
/** Finished items go after a day; the newest 200 stay at most. */
const KEEP_DONE_MS = 24 * 60 * 60 * 1000;
const MAX_ITEMS = 200;

export const outboxKey = (homeId: string) => `sambl.outbox.${homeId}`;

/**
 * The `message-send` a chat line becomes (as packages/ui phone-model.ts `chatCommand`); `paths`
 * are its uploaded attachments' paths on the computer, listed after the text.
 */
export function messageCommand({ runId, to, text, attachments = [] }: NewMessage, paths: readonly string[] = []): Command {
  const body = bodyWithPaths(text, paths);
  const first = text.trim().split('\n', 1)[0] || (attachments.length ? attachmentsSubject(attachments) : '');
  return {
    kind: 'message-send',
    run_id: runId,
    from: 'user',
    to,
    message_type: 'message',
    subject: first.length > SUBJECT_MAX ? `${first.slice(0, SUBJECT_MAX - 1)}…` : first,
    body,
  };
}

const done = (state: OutboxState) => state === 'delivered' || state === 'answered';

export class Outbox {
  private list: OutboxItem[] = [];
  private listeners = new Set<() => void>();
  private saving: Promise<void> = Promise.resolve();

  constructor(
    private readonly kv: KeyValue,
    private readonly homeId: string,
    private readonly now: () => number = Date.now,
    private readonly newId: () => string = freshRequestId,
  ) {}

  get items(): readonly OutboxItem[] {
    return this.list;
  }

  subscribe(listener: () => void) {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /** Reads the stored outbox; an item that was sending when the app died goes back to queued. */
  async load(): Promise<void> {
    try {
      const raw = await this.kv.get(outboxKey(this.homeId));
      const parsed = raw ? (JSON.parse(raw) as { items?: OutboxItem[] }) : null;
      const items = Array.isArray(parsed?.items) ? parsed.items.filter((i) => i && typeof i.clientId === 'string' && i.command) : [];
      this.list = items.map((i): OutboxItem => (i.state === 'sending' ? { ...i, state: 'queued' } : i)).map((i) => (i.attachments ? { ...i, attachments: i.attachments.map(({ sent: _sent, ...a }) => a) } : i));
    } catch {
      this.list = [];
    }
    this.emit();
  }

  enqueueMessage(message: NewMessage): OutboxItem {
    const at = this.now();
    const attachments = (message.attachments ?? []).map((file, i) => ({ ...file, id: `a${at.toString(36)}${i}` }));
    return this.add({
      kind: 'message',
      command: messageCommand(message),
      runId: message.runId,
      to: message.to,
      briefId: null,
      text: message.text.trim(),
      ...(attachments.length ? { attachments } : {}),
    });
  }

  /** An attachment arrived on the computer: its path is kept; with the last one the body gets the paths. */
  uploaded(clientId: string, attachmentId: string, path: string, url?: string) {
    const item = this.find(clientId);
    if (!item?.attachments) return;
    const attachments = item.attachments.map((a) => (a.id === attachmentId ? { ...a, path, ...(url ? { url } : {}), sent: undefined } : a));
    const all = attachments.every((a) => a.path);
    const command = all && item.runId && item.to
      ? messageCommand({ runId: item.runId, to: item.to, text: item.text, attachments }, attachments.map((a) => a.path as string))
      : item.command;
    this.update(clientId, { attachments, command });
  }

  /** Upload progress: shown, not stored (a restart starts that upload again). */
  progress(clientId: string, attachmentId: string, sent: number) {
    let changed = false;
    this.list = this.list.map((i) => {
      if (i.clientId !== clientId || !i.attachments) return i;
      changed = true;
      return { ...i, attachments: i.attachments.map((a) => (a.id === attachmentId ? { ...a, sent } : a)) };
    });
    if (changed) this.emit();
  }

  /** `label` is what the answer says in words ("Drop the cap"), for the app's toast and notices. */
  enqueueAnswer(briefId: string, answer: BriefAnswer, runId: string | null = null, label?: string, holdMs = 0): OutboxItem {
    const text = label ?? answer.choice ?? answer.text ?? answer.action ?? (answer.checked ?? []).join(', ');
    return this.add({ kind: 'answer', command: { kind: 'brief-answer', brief_id: briefId, answer }, runId, to: null, briefId, text }, holdMs);
  }

  /**
   * Puts a brief away without an answer (`brief-dismiss`; the daemon takes the brief's default
   * answer when it has one). An answer item, so it is optimistic and rolls back like one.
   */
  enqueueDismiss(briefId: string, runId: string | null = null, label = 'Dismissed', holdMs = 0): OutboxItem {
    return this.add({ kind: 'answer', command: { kind: 'brief-dismiss', brief_id: briefId }, runId, to: null, briefId, text: label }, holdMs);
  }

  /** The oldest item waiting to go whose Undo window is over. */
  nextQueued(): OutboxItem | undefined {
    const now = this.now();
    return this.list.find((i) => i.state === 'queued' && !(i.notBefore !== undefined && i.notBefore > now) && !needsConfirm(i, now));
  }

  /** When the next held item may go (epoch ms), if one waits. */
  nextHold(): number | null {
    const now = this.now();
    let next: number | null = null;
    for (const i of this.list) if (i.state === 'queued' && i.notBefore !== undefined && i.notBefore > now && (next === null || i.notBefore < next)) next = i.notBefore;
    return next;
  }

  find(clientId: string): OutboxItem | undefined {
    return this.list.find((i) => i.clientId === clientId);
  }

  byMessageId(messageId: string): OutboxItem | undefined {
    return this.list.find((i) => i.messageId === messageId);
  }

  update(clientId: string, patch: Partial<OutboxItem>) {
    let changed = false;
    this.list = this.list.map((i) => {
      if (i.clientId !== clientId) return i;
      changed = true;
      return { ...i, ...patch, updatedAt: this.now() };
    });
    if (changed) this.commit();
  }

  /**
   * A failed item goes again. Under a fresh request id only when the daemon refused it (`refused`):
   * nothing was applied, and the refusal it keeps for that id would come back. Any other failure
   * may have been applied, so the retry keeps the id and the daemon answers it with the first
   * try's answer instead of a second message.
   */
  retry(clientId: string) {
    const item = this.find(clientId);
    if (item?.state !== 'failed') return;
    const requestId = item.refused ? this.newId() : item.requestId;
    this.update(clientId, { state: 'queued', requestId, refused: undefined, error: undefined, messageId: undefined, delivery: undefined });
  }

  /** Drops an item that has not gone yet (queued or failed). */
  cancel(clientId: string) {
    const before = this.list.length;
    this.list = this.list.filter((i) => i.clientId !== clientId || !(i.state === 'queued' || i.state === 'failed'));
    if (this.list.length !== before) this.commit();
  }

  /** Everything goes (the home was unpaired). */
  async clear() {
    this.list = [];
    this.emit();
    await this.saving;
    await this.kv.remove(outboxKey(this.homeId));
  }

  /** Waits for the last write. */
  flushed(): Promise<void> {
    return this.saving;
  }

  private add(fields: Pick<OutboxItem, 'kind' | 'command' | 'runId' | 'to' | 'briefId' | 'text' | 'attachments'>, holdMs = 0): OutboxItem {
    const at = this.now();
    const id = this.newId();
    const item: OutboxItem = { ...fields, clientId: `c${id}`, requestId: id, createdAt: at, updatedAt: at, state: 'queued', attempts: 0, ...(holdMs > 0 ? { notBefore: at + holdMs } : {}) };
    this.list = [...this.list, item];
    this.commit();
    return item;
  }

  private commit() {
    const cutoff = this.now() - KEEP_DONE_MS;
    let list = this.list.filter((i) => !(done(i.state) && i.updatedAt < cutoff));
    if (list.length > MAX_ITEMS) {
      // Drop the oldest finished ones first; never a message still on its way.
      const finished = list.filter((i) => done(i.state) || i.state === 'sent').slice(0, list.length - MAX_ITEMS);
      list = list.filter((i) => !finished.includes(i));
    }
    this.list = list;
    this.emit();
    const snapshot = JSON.stringify({ items: list });
    this.saving = this.saving.then(() => this.kv.set(outboxKey(this.homeId), snapshot)).catch(() => {});
  }

  private emit() {
    for (const listener of this.listeners) listener();
  }
}
