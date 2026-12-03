import type { ReactNode } from 'react';
import { Pressable, ScrollView, StyleSheet, View } from 'react-native';

import { color, radius, space } from '@/theme/tokens';
import { Text } from './Text';

export interface ChipProps {
  label: string;
  /** A count after the label; amber with a dot when `tone` is want (needs you), red when bad. */
  count?: number;
  tone?: 'want' | 'bad';
  selected?: boolean;
  onPress?: () => void;
  testID?: string;
}

/** A filter or segment chip: outlined, filled when selected. */
export function Chip({ label, count, tone, selected, onPress, testID }: ChipProps) {
  const countColor = tone === 'want' ? color.want : tone === 'bad' ? color.bad : color.sec;
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      accessibilityRole="button"
      accessibilityState={{ selected: !!selected }}
      accessibilityLabel={count === undefined ? label : `${label}, ${count}`}
      style={({ pressed }) => [styles.chip, selected && styles.selected, pressed && styles.pressed]}
    >
      <Text variant="secondary" tone={selected ? color.text : color.sec}>{label}</Text>
      {count === undefined ? null : (
        <Text variant="meta" tone={countColor}>{tone ? `● ${count}` : String(count)}</Text>
      )}
    </Pressable>
  );
}

/** A horizontally scrolling row of chips. */
export function ChipRow({ children }: { children: ReactNode }) {
  return (
    <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.row}>
      <View style={styles.inner}>{children}</View>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  chip: {
    minHeight: 32,
    paddingHorizontal: space.m,
    borderRadius: radius.pill,
    borderWidth: 1,
    borderColor: color.line3,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
  },
  selected: { backgroundColor: color.bg3 },
  pressed: { opacity: 0.7 },
  row: { paddingHorizontal: space.l, paddingVertical: space.s },
  inner: { flexDirection: 'row', gap: space.s },
});
