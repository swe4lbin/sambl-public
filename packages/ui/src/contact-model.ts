import type { UserContact, UserContactKind } from './wire/snapshot';
import type { ArchiveSuggestion } from './wire/archive_suggestions';
import { shortElapsed } from './sidebar-model';

/** How the user contacted a plan, in words (as `sambl plan list` says it). */
export const CONTACT_KIND_LABEL: Record<UserContactKind, string> = {
  pane_input: 'pane input',
  chat: 'chat',
  brief_answer: 'brief answer',
};

/**
 * A plan's last user contact for its row: `text` is the short muted hint,
 * `title` its tooltip with the kind. Recorded contact says "talked 3d ago",
 * one found in older journal entries "backfilled 3d ago". No contact (or a
 * time that does not parse) is "no recorded contact": never a made-up time.
 * The tooltip tells never (recorded since the plan began) from unknown (a
 * plan from before contact was recorded).
 */
export interface ContactHint {
  state: 'talked' | 'backfilled' | 'never' | 'unknown';
  text: string;
  title: string;
}

export function contactHint(contact: UserContact | null | undefined, recorded: boolean | undefined, now: number): ContactHint {
  const at = contact ? Number(contact.at) : NaN;
  if (!contact || !Number.isFinite(at) || at <= 0) {
    return recorded
      ? { state: 'never', text: 'no recorded contact', title: 'No recorded contact: you have not typed into, chatted with or answered this plan since it began' }
      : { state: 'unknown', text: 'no recorded contact', title: 'No recorded contact: unknown, the plan is from before contact was recorded' };
  }
  const elapsed = now - at;
  const ago = elapsed < 60_000 ? 'just now' : `${shortElapsed(elapsed)} ago`;
  const kind = CONTACT_KIND_LABEL[contact.kind] ?? contact.kind;
  const when = new Date(at).toLocaleString();
  if (contact.backfilled) {
    return { state: 'backfilled', text: `backfilled ${ago}`, title: `Last contact (backfilled): ${kind}, ${when}. Found in older journal entries, not recorded live.` };
  }
  return { state: 'talked', text: `talked ${ago}`, title: `Last contact: ${kind}, ${when}` };
}

/** Why a plan is suggested for archiving: its last contact, when it landed, and its release. */
export function suggestionWhy(suggestion: ArchiveSuggestion, now: number): string {
  const contact = contactHint(suggestion.last_user_contact, suggestion.contact_recorded, now);
  const kind = suggestion.last_user_contact ? CONTACT_KIND_LABEL[suggestion.last_user_contact.kind] : null;
  const parts = [kind && contact.state !== 'never' && contact.state !== 'unknown' ? `${contact.text} (${kind})` : contact.text];
  const landed = Number(suggestion.landed_at);
  parts.push(Number.isFinite(landed) && landed > 0 ? `landed ${shortElapsed(now - landed)} ago` : 'landed');
  const released = suggestion.released;
  if (released.state === 'released') {
    const at = Number(released.at);
    parts.push(released.at && Number.isFinite(at) && at > 0 ? `released ${shortElapsed(now - at)} ago` : 'released');
  } else {
    parts.push('no release train');
  }
  return parts.join(' · ');
}
