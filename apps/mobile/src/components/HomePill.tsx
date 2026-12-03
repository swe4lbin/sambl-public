import { Pressable, StyleSheet, View } from 'react-native';

import type { ConnectionStatus } from '@/homes/connection';
import type { Home } from '@/homes/store';
import { color, radius, space } from '@/theme/tokens';
import { StatusMark, type Status } from './StatusMark';
import { Text } from './Text';

/** The mark for a home in the pill and the Homes sheet: grey live, amber reconnecting, hollow offline. */
export function homeMark(home: Home, status: ConnectionStatus | undefined): Status {
  if (home.refused || status === 'refused') return 'blocking';
  switch (status) {
    case 'live':
      return 'live';
    case 'protocol':
      return 'failed';
    case 'offline':
    case 'unreachable':
    case 'outdated':
      return 'offline';
    default:
      return 'waiting';
  }
}

/** The header's home pill: one mark per home, the active home's name; opens the Homes sheet. */
export function HomePill({ homes, activeId, statuses, onPress }: { homes: Home[]; activeId: string | null; statuses: Record<string, ConnectionStatus>; onPress: () => void }) {
  const active = homes.find((h) => h.id === activeId);
  const status = active ? (statuses[active.id] ?? 'connecting') : 'connecting';
  return (
    <Pressable
      testID="home-pill"
      onPress={onPress}
      accessibilityRole="button"
      accessibilityLabel={`Homes: ${active?.name ?? 'none'}, ${status}`}
      style={({ pressed }) => [styles.pill, pressed && styles.pressed]}
    >
      <View style={styles.marks}>
        {homes.map((h) => <StatusMark key={h.id} status={homeMark(h, statuses[h.id])} size={7} />)}
      </View>
      <Text variant="secondary" tone={color.text2} numberOfLines={1} style={styles.name}>{active?.name ?? 'No home'}</Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  pill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.s,
    minHeight: 32,
    paddingHorizontal: space.m,
    borderRadius: radius.pill,
    borderWidth: 1,
    borderColor: color.line3,
    marginRight: space.l,
    maxWidth: 180,
  },
  pressed: { backgroundColor: color.bg3 },
  marks: { flexDirection: 'row', gap: 3 },
  name: { flexShrink: 1 },
});
