/*
 * The composer's pending attachments: picked files waiting for Send, with the computer's size cap
 * applied as they are picked (a file over it is not added; the notice says why).
 */
import { useCallback, useRef, useState } from 'react';

import { MAX_ATTACHMENTS, refusal, type PickedFile } from './model';
import { pickFiles, type PickSource } from './pick';

export type PendingFile = PickedFile & { id: string };

let seq = 0;

/** Adds `picked` to `pending` within the cap and the count; what was left out, and why. */
export function addPicked(pending: readonly PendingFile[], picked: readonly PickedFile[], maxMb: number | null | undefined): { pending: PendingFile[]; notice: string | null } {
  const next = [...pending];
  const notes: string[] = [];
  for (const file of picked) {
    const why = refusal(file, maxMb);
    if (why) {
      notes.push(why);
      continue;
    }
    if (next.length >= MAX_ATTACHMENTS) {
      notes.push(`At most ${MAX_ATTACHMENTS} files go with one message.`);
      break;
    }
    seq += 1;
    next.push({ ...file, id: `p${seq}` });
  }
  return { pending: next, notice: notes.length ? notes.join(' ') : null };
}

export function usePendingAttachments(maxMb: number | null | undefined, pick: typeof pickFiles = pickFiles) {
  const [pending, setPending] = useState<PendingFile[]>([]);
  const [notice, setNotice] = useState<string | null>(null);
  // The files as of the last render, emptied at once by `take` (one Send takes them once).
  const latest = useRef(pending);
  latest.current = pending;
  const add = useCallback(
    async (source: PickSource) => {
      setNotice(null);
      try {
        const picked = await pick(source, MAX_ATTACHMENTS - pending.length);
        if (!picked.length) return;
        const result = addPicked(pending, picked, maxMb);
        setPending(result.pending);
        setNotice(result.notice);
      } catch (e) {
        setNotice(e instanceof Error ? e.message : String(e));
      }
    },
    [pending, maxMb, pick],
  );
  const remove = useCallback((id: string) => setPending((list) => list.filter((f) => f.id !== id)), []);
  const clear = useCallback(() => {
    setPending([]);
    setNotice(null);
  }, []);
  /** The pending files, taken for a message: a second call before the next render gets none. */
  const take = useCallback(() => {
    const taken = latest.current;
    latest.current = [];
    clear();
    return taken;
  }, [clear]);
  return { pending, notice, add, remove, clear, take };
}
