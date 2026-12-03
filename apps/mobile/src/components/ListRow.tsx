import type { ReactNode } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';

import { color, size, space } from '@/theme/tokens';
import { Text } from './Text';

export interface ListRowProps {
  title: string;
  /** One quiet line under the title. */
  subtitle?: string;
  /** Left of the title: a status mark, an avatar. */
  leading?: ReactNode;
  /** Right side: a time, a count, a state word. */
  trailing?: ReactNode;
  /** Shows the disclosure chevron. */
  chevron?: boolean;
  onPress?: () => void;
  onLongPress?: () => void;
  selected?: boolean;
  testID?: string;
  accessibilityLabel?: string;
}

/** A flat 56 px list row with a hairline under it (v6: no cards, no shadows). */
export function ListRow({ title, subtitle, leading, trailing, chevron, onPress, onLongPress, selected, testID, accessibilityLabel }: ListRowProps) {
  const content = (
    <>
      {leading ? <View style={styles.leading}>{leading}</View> : null}
      <View style={styles.body}>
        <Text numberOfLines={1}>{title}</Text>
        {subtitle ? <Text variant="secondary" numberOfLines={1}>{subtitle}</Text> : null}
      </View>
      {typeof trailing === 'string' ? <Text variant="meta">{trailing}</Text> : trailing}
      {chevron ? <Text variant="secondary" tone={color.faint} style={styles.chevron}>›</Text> : null}
    </>
  );
  const label = accessibilityLabel ?? (subtitle ? `${title}, ${subtitle}` : title);
  // No action: a plain row. A disabled Pressable would mark controls inside it (trailing links) disabled too.
  if (!onPress && !onLongPress) {
    return (
      <View testID={testID} accessibilityLabel={label} style={[styles.row, selected && styles.pressed]}>
        {content}
      </View>
    );
  }
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      onLongPress={onLongPress}
      accessibilityRole={onPress ? 'button' : undefined}
      accessibilityLabel={label}
      accessibilityState={{ selected: !!selected }}
      style={({ pressed }) => [styles.row, (pressed || selected) && styles.pressed]}
    >
      {content}
    </Pressable>
  );
}

/** A quiet mono section head above a group of rows. */
export function SectionHead({ children }: { children: string }) {
  return <Text variant="section" style={styles.section}>{children.toUpperCase()}</Text>;
}

const styles = StyleSheet.create({
  row: {
    minHeight: size.row,
    paddingHorizontal: space.l,
    paddingVertical: space.s,
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.m,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: color.line2,
  },
  pressed: { backgroundColor: color.bg3 },
  leading: { width: 20, alignItems: 'center' },
  body: { flex: 1, minWidth: 0, gap: 2 },
  chevron: { fontSize: 22, lineHeight: 22 },
  section: { paddingHorizontal: space.l, paddingTop: space.xl, paddingBottom: space.s },
});
