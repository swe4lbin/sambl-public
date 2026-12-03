/*
 * The Inbox's smaller parts: the "Sent: …" toast of an optimistic answer,
 * the notices of refused answers to briefs that closed meanwhile, the
 * attention items, and the Updates list (fyi briefs, and briefs that left:
 * answered elsewhere, withdrawn, expired).
 */
import { useMemo } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';

import { ListRow, SectionHead } from '@/components/ListRow';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import type { HomeSync } from '@/sync/home-sync';
import type { OutboxItem } from '@/sync/outbox';
import { useSyncSelector, useTicker } from '@/sync/react';
import { briefById } from '@/sync/select';
import type { Departure, SyncState } from '@/sync/types';
import { color, radius, space } from '@/theme/tokens';
import { RefusalNote, useOpenBrief } from './BriefCard';
import { kindWord } from './model';
import { age, parseTime } from './order';
import { attentionItems, departures, lastSnooze, refusedClosed, sameJson, updatesIds } from './select';
import { LATER_MS } from './undo';

/** How long "Sent: …" shows. */
export const TOAST_MS = 4_000;

/** The newest answer, unless the daemon refused it (its card or notice says why instead). */
const lastAnswer = (s: SyncState) => {
  const item = s.outbox.findLast((i) => i.kind === 'answer') ?? null;
  return item && item.state !== 'failed' ? item : null;
};

/** How long the toast stays: TOAST_MS, or until 1.5 s after a held answer went. */
const toastUntil = (item: OutboxItem) => Math.max(item.createdAt + TOAST_MS, (item.notBefore ?? 0) + 1_500);

/**
 * "Sent: Drop the cap · Undo" after an answer; Undo takes it back while it waits in the outbox
 * (the hold, `ANSWER_HOLD`), then "Delivered" once the daemon took it. A swipe's Dismiss says
 * "Dismissed" (and the default answer it takes) instead of "Sent".
 */
export function SentToast({ sync, homeName }: { sync: HomeSync; homeName?: string | null }) {
  const item = useSyncSelector(sync, lastAnswer);
  const now = useTicker(!!item && Date.now() < toastUntil(item) + 1_000, 500);
  if (!item || now > toastUntil(item)) return null;
  const label = item.text || 'OK';
  const dismissed = item.command.kind === 'brief-dismiss';
  const undoable = item.state === 'queued';
  const state = item.state === 'answered' ? 'Delivered' : undoable ? null : 'Sending…';
  const text = `${dismissed ? label : `Sent: ${label}`}${homeName ? ` · ${homeName}` : ''}`;
  return (
    <View style={styles.toast} testID="answer-toast" accessibilityRole="alert" accessibilityLiveRegion="polite">
      <Text variant="secondary" tone={color.text} style={styles.flex} numberOfLines={1}>{text}</Text>
      {undoable ? (
        <Pressable testID="answer-undo" accessibilityRole="button" accessibilityLabel={`Undo: ${label}`} hitSlop={8} onPress={() => sync.undoAnswer(item.clientId)}>
          <Text variant="secondary" tone={color.text}>Undo</Text>
        </Pressable>
      ) : null}
      {state ? <Text variant="meta">{state}</Text> : null}
    </View>
  );
}

/** "Later: <title> · back in 1 h" for 4 s after a swipe to Later, with Undo. */
export function LaterToast({ sync }: { sync: HomeSync }) {
  const last = useSyncSelector(sync, lastSnooze, sameJson);
  const at = last ? last.until - LATER_MS : 0;
  const now = useTicker(!!last && Date.now() - at < TOAST_MS + 1_000, 500);
  const brief = useSyncSelector(sync, useMemo(() => briefById(last?.briefId ?? ''), [last?.briefId]));
  if (!last || now - at > TOAST_MS || now < at - 1_000) return null;
  return (
    <View style={styles.toast} testID="later-toast" accessibilityRole="alert" accessibilityLiveRegion="polite">
      <Text variant="secondary" tone={color.text} style={styles.flex} numberOfLines={1}>Later: {brief?.title ?? 'brief'} · back in 1 h</Text>
      <Pressable testID="later-undo" accessibilityRole="button" accessibilityLabel="Undo Later" hitSlop={8} onPress={() => sync.unsnoozeBrief(last.briefId)}>
        <Text variant="secondary" tone={color.text}>Undo</Text>
      </Pressable>
    </View>
  );
}

/** Refused answers whose brief closed meanwhile (already answered, withdrawn, expired). */
export function RefusedNotices({ sync }: { sync: HomeSync }) {
  const items = useSyncSelector(sync, refusedClosed, sameJson);
  const left = useSyncSelector(sync, departures);
  if (!items.length) return null;
  return (
    <View style={styles.notices}>
      {items.map((item) => <RefusalNote key={item.clientId} sync={sync} item={item} title={left.find((d) => d.briefId === item.briefId)?.title} />)}
    </View>
  );
}

export function AttentionList({ sync }: { sync: HomeSync }) {
  const items = useSyncSelector(sync, attentionItems, sameJson);
  if (!items.length) return null;
  return (
    <View testID="attention-list">
      <SectionHead>Attention</SectionHead>
      {items.map((a) => (
        <ListRow key={a.id} testID={`attention-row-${a.id}`} title={a.label} subtitle={`${(a.kind ?? 'sambl').replace(/-/g, ' ')} · handle it on the computer`} leading={<StatusMark status="soon" />} />
      ))}
    </View>
  );
}

const LEFT: Record<string, string> = {
  'brief-answered': 'Answered',
  'brief-withdrawn': 'Withdrawn',
  'brief-expired': 'Expired',
  'brief-dismissed': 'Dismissed',
};

export function departureText(d: Departure): string {
  if (d.kind === 'brief-answered') return d.mine ? 'Answered from this phone' : 'Answered elsewhere';
  return LEFT[d.kind] ?? 'Closed';
}

function UpdateRow({ sync, id }: { sync: HomeSync; id: string }) {
  const brief = useSyncSelector(sync, useMemo(() => briefById(id), [id]));
  const open = useOpenBrief();
  const now = useTicker(true, 60_000);
  if (!brief) return null;
  return <ListRow testID={`update-row-${id}`} title={brief.title} subtitle={kindWord(brief)} leading={<StatusMark status="waiting" />} trailing={age(parseTime(brief.created_at), now)} chevron onPress={() => open(id)} />;
}

export function UpdatesList({ sync }: { sync: HomeSync }) {
  const ids = useSyncSelector(sync, updatesIds, sameJson);
  const left = useSyncSelector(sync, departures);
  const now = useTicker(left.length > 0, 60_000);
  if (!ids.length && !left.length) return null;
  return (
    <View testID="updates-list">
      {ids.map((id) => <UpdateRow key={id} sync={sync} id={id} />)}
      {left.length ? <SectionHead>Left the inbox</SectionHead> : null}
      {left.map((d) => (
        <ListRow key={d.briefId} testID={`departed-row-${d.briefId}`} title={d.title} subtitle={departureText(d)} leading={<StatusMark status="offline" label={departureText(d)} />} trailing={age(d.at, now)} />
      ))}
    </View>
  );
}

const styles = StyleSheet.create({
  toast: { flexDirection: 'row', alignItems: 'center', gap: space.m, marginHorizontal: space.l, marginTop: space.s, paddingHorizontal: space.m, paddingVertical: space.s, borderRadius: radius.row, backgroundColor: color.bg3, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line3 },
  flex: { flex: 1, minWidth: 0 },
  notices: { paddingHorizontal: space.l, paddingTop: space.s, gap: space.s },
});
