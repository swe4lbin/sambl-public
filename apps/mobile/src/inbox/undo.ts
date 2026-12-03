/*
 * The Undo window of an answer (app-design, "Inbox": the toast says "Sent: Drop the cap · Undo";
 * undo withdraws the answer if the daemon has not taken it yet). The phone holds an answer in the
 * outbox this long before it goes, so Undo has something to take back; "Later" lasts an hour.
 * Mutable so tests can turn the hold off.
 */
export const ANSWER_HOLD = { ms: 3_000 };

/** "Later" puts a brief off on this phone for an hour. */
export const LATER_MS = 60 * 60 * 1000;
