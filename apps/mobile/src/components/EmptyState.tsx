import { StyleSheet, View } from 'react-native';

import { color, space } from '@/theme/tokens';
import { LogoMark } from './Logo';
import { Text } from './Text';

/** What an empty list says: a dim mark, one line and an optional detail. */
export function EmptyState({ title, detail, testID }: { title: string; detail?: string; testID?: string }) {
  return (
    <View testID={testID} style={styles.wrap}>
      <LogoMark size={32} fill={color.ghost} />
      <Text variant="heading" tone={color.text2} style={styles.center}>{title}</Text>
      {detail ? <Text variant="secondary" tone={color.faint} style={styles.center}>{detail}</Text> : null}
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { alignItems: 'center', gap: space.s, paddingHorizontal: space.xxl, paddingVertical: 64 },
  center: { textAlign: 'center' },
});
