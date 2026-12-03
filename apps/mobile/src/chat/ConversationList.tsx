/*
 * The Chat tab's list (app-design, "Conversation list"): every home's
 * Coordinator first, then plan orchestrators and sessions by their newest
 * line. Each row: avatar, title, home label (with several homes), time,
 * preview, unread count and an amber dot when the plan needs the user.
 */
import { useRouter } from 'expo-router';
import { memo, useEffect } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';

import { LogoMark } from '@/components/Logo';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { useSyncManager } from '@/sync/react';
import { color, radius, size, space } from '@/theme/tokens';
import { listTime, unreadLabel, type ChatListEntry } from './model';

export const chatHref = (homeId: string, runId: string) => ({ pathname: '/chat/[run]' as const, params: { run: runId, home: homeId } });

function Avatar({ entry }: { entry: ChatListEntry }) {
  if (entry.kind === 'role') {
    return (
      <View style={[styles.avatar, styles.logo]}>
        <LogoMark size={18} fill={color.onLight} />
      </View>
    );
  }
  if (entry.kind === 'session') {
    return (
      <View style={styles.avatar}>
        <Text variant="meta" tone={color.sec}>{'>_'}</Text>
      </View>
    );
  }
  return (
    <View style={styles.avatar}>
      <StatusMark status={entry.needsYou ? 'blocking' : entry.working ? 'live' : 'waiting'} size={10} />
    </View>
  );
}

export const ConversationRow = memo(
  function ConversationRow({ entry, showHome, now, onPress }: { entry: ChatListEntry; showHome: boolean; now: number; onPress: (e: ChatListEntry) => void }) {
    const title = showHome ? `${entry.title} · ${entry.homeName}` : entry.title;
    const unread = entry.unread > 0;
    return (
      <Pressable
        testID={`conversation-row-${entry.runId}`}
        onPress={() => onPress(entry)}
        accessibilityRole="button"
        accessibilityLabel={`${title}. ${entry.preview}.${unread ? ` ${entry.unread} unread.` : ''}${entry.needsYou ? ' Needs you.' : ''}`}
        style={({ pressed }) => [styles.row, pressed && styles.pressed]}
      >
        <Avatar entry={entry} />
        <View style={styles.body}>
          <View style={styles.line}>
            <Text numberOfLines={1} style={[styles.title, unread && styles.strong]}>{title}</Text>
            <Text variant="meta" tone={unread ? color.text2 : color.faint}>{listTime(entry.lastAt, now)}</Text>
          </View>
          <View style={styles.line}>
            {entry.needsYou ? <StatusMark status="blocking" size={7} label="Needs you" /> : null}
            <Text variant="secondary" numberOfLines={1} style={styles.preview} tone={unread ? color.text2 : color.sec} testID={`conversation-preview-${entry.runId}`}>
              {entry.preview}
            </Text>
            {unread ? (
              <View style={styles.count} testID={`conversation-unread-${entry.runId}`}>
                <Text variant="meta" tone={color.text}>{unreadLabel(entry.unread)}</Text>
              </View>
            ) : null}
          </View>
        </View>
      </Pressable>
    );
  },
  (a, b) => a.showHome === b.showHome && a.onPress === b.onPress && a.now === b.now && sameEntry(a.entry, b.entry),
);

const sameEntry = (a: ChatListEntry, b: ChatListEntry) =>
  a === b ||
  (a.key === b.key && a.title === b.title && a.preview === b.preview && a.lastAt === b.lastAt && a.unread === b.unread && a.needsYou === b.needsYou && a.working === b.working && a.homeName === b.homeName);

/**
 * Pages of conversations with unseen replies are read once, so the count is the number of
 * replies rather than "at least one". The engine keeps them fresh from then on (chat hints).
 */
function usePeekUnread(entries: readonly ChatListEntry[]) {
  const manager = useSyncManager();
  const want = entries.filter((e) => e.unread > 0).map((e) => `${e.homeId}\n${e.runId}\n${e.recipient ?? ''}`).join('\t');
  useEffect(() => {
    if (!manager || !want) return;
    for (const item of want.split('\t')) {
      const [homeId, runId, recipient] = item.split('\n') as [string, string, string];
      const stop = manager.get(homeId)?.watch(runId, recipient || null);
      stop?.();
    }
  }, [manager, want]);
}

export function ConversationList({ entries, showHome, now, testID = 'conversation-list' }: { entries: readonly ChatListEntry[]; showHome: boolean; now: number; testID?: string }) {
  const router = useRouter();
  usePeekUnread(entries);
  const open = (e: ChatListEntry) => router.push(chatHref(e.homeId, e.runId));
  return (
    <View testID={testID}>
      {entries.map((entry) => (
        <ConversationRow key={entry.key} entry={entry} showHome={showHome} now={now} onPress={open} />
      ))}
    </View>
  );
}

const styles = StyleSheet.create({
  row: {
    minHeight: size.row + 12,
    paddingHorizontal: space.l,
    paddingVertical: space.s + 2,
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.m,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: color.line2,
  },
  pressed: { backgroundColor: color.bg3 },
  avatar: { width: 32, height: 32, borderRadius: radius.row, alignItems: 'center', justifyContent: 'center', backgroundColor: color.bg2, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line3 },
  logo: { backgroundColor: color.chip, borderWidth: 0 },
  body: { flex: 1, minWidth: 0, gap: 2 },
  line: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  title: { flex: 1 },
  strong: { fontWeight: '500' },
  preview: { flex: 1 },
  count: { minWidth: 22, height: 22, paddingHorizontal: 6, borderRadius: radius.pill, backgroundColor: color.ghost, alignItems: 'center', justifyContent: 'center' },
});
