/*
 * The Coordinator shortcut in the header of every tab (app-design, "Coordinators everywhere"): the
 * Sambl mark in its white chip, as on the Coordinator's chat row, left of the home pill. One
 * Coordinator: a tap opens its chat; several (one per workspace, per home): the chooser. A grey
 * count for unread replies, an amber dot when one needs the user. Hidden while there is none.
 */
import { useRouter } from 'expo-router';
import { useCallback, useMemo, useSyncExternalStore } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';
import { subscribeAll } from '@/chat/hooks';
import { unreadLabel } from '@/chat/model';
import { LogoMark } from '@/components/Logo';
import { Text } from '@/components/Text';
import { useSyncManager } from '@/sync/react';
import { color, radius } from '@/theme/tokens';
import { coordinatorBadge, coordinatorRows, coordinatorTarget } from './coordinators';

/** Where the button goes and its badge, as one string: the header re-renders only when it changes. */
function useShortcutKey(): string {
  const manager = useSyncManager();
  const subscribe = useCallback((listener: () => void) => subscribeAll(manager, listener), [manager]);
  const get = () => {
    const homes = manager ? manager.all().map((sync) => ({ homeId: sync.getState().homeId, homeName: '', state: sync.getState() })) : [];
    const rows = coordinatorRows(homes, 'all');
    const { unread, needsYou } = coordinatorBadge(rows);
    return JSON.stringify([coordinatorTarget(rows), rows.length, unread, needsYou]);
  };
  return useSyncExternalStore(subscribe, get, get);
}

export function CoordinatorButton() {
  const router = useRouter();
  const key = useShortcutKey();
  const [target, count, unread, needsYou] = useMemo(() => JSON.parse(key) as [ReturnType<typeof coordinatorTarget>, number, number, number], [key]);
  if (target.kind === 'none') return null;
  const open = () => (target.kind === 'chat' ? router.push(chatHref(target.homeId, target.runId)) : router.push('/coordinators'));
  const what = target.kind === 'chat' ? 'Coordinator chat' : `Coordinators, ${count}: choose one`;
  return (
    <Pressable
      testID="coordinator-shortcut"
      onPress={open}
      hitSlop={6}
      accessibilityRole="button"
      accessibilityLabel={`${what}.${unread ? ` ${unread} unread.` : ''}${needsYou ? ' Needs you.' : ''}`}
      style={({ pressed }) => [styles.button, pressed && styles.pressed]}
    >
      <View style={styles.chip}>
        <LogoMark size={17} fill={color.onLight} />
      </View>
      {needsYou ? (
        <View style={styles.want} testID="coordinator-shortcut-needs" />
      ) : unread ? (
        <View style={styles.count} testID="coordinator-shortcut-unread">
          <Text variant="meta" tone={color.text} style={styles.countText}>{unreadLabel(unread)}</Text>
        </View>
      ) : null}
    </Pressable>
  );
}

const styles = StyleSheet.create({
  button: { width: 36, height: 36, alignItems: 'center', justifyContent: 'center', borderRadius: radius.pill },
  pressed: { opacity: 0.6 },
  chip: { width: 26, height: 26, borderRadius: 26 * 0.22, backgroundColor: color.chip, alignItems: 'center', justifyContent: 'center' },
  want: { position: 'absolute', top: 3, right: 2, width: 9, height: 9, borderRadius: radius.pill, backgroundColor: color.want, borderWidth: 1.5, borderColor: color.bg },
  count: { position: 'absolute', top: -2, right: -6, minWidth: 18, height: 18, paddingHorizontal: 4, borderRadius: radius.pill, backgroundColor: color.ghost, alignItems: 'center', justifyContent: 'center' },
  countText: { fontSize: 11, lineHeight: 14 },
});
