/** A journal time as epoch ms: the daemon writes epoch-millisecond strings; older rows may be ISO. 0 when unreadable. */
export function journalAt(value: string | null | undefined): number {
  if (!value) return 0;
  const n = Number(value);
  if (Number.isFinite(n)) return n;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}
