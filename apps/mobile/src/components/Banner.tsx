import { StyleSheet, View } from 'react-native';

import { color, space } from '@/theme/tokens';
import { Button } from './Button';
import { StatusMark, type Status } from './StatusMark';
import { Text } from './Text';

export interface BannerProps {
  /** The line, e.g. "Reconnecting to Windows PC… (4 s)". */
  text: string;
  /** A second, quieter line. */
  detail?: string;
  /** The mark in front: offline (hollow), waiting (reconnecting), blocking, failed. */
  status?: Status;
  action?: { label: string; onPress: () => void };
  testID?: string;
}

/** A thin line under a header: connection state, a refused token, an old daemon. */
export function Banner({ text, detail, status = 'offline', action, testID }: BannerProps) {
  return (
    <View testID={testID} style={styles.banner} accessibilityRole="alert">
      <StatusMark status={status} />
      <View style={styles.body}>
        <Text variant="secondary" tone={color.text2}>{text}</Text>
        {detail ? <Text variant="secondary" tone={color.faint}>{detail}</Text> : null}
      </View>
      {action ? <Button kind="quiet" label={action.label} onPress={action.onPress} /> : null}
    </View>
  );
}

const styles = StyleSheet.create({
  banner: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.m,
    paddingHorizontal: space.l,
    paddingVertical: space.s,
    backgroundColor: color.bg2,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: color.line2,
  },
  body: { flex: 1, gap: 2 },
});
