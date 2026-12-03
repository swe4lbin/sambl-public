import { ActivityIndicator, Pressable, StyleSheet } from 'react-native';

import { color, radius, size, space } from '@/theme/tokens';
import { Text } from './Text';

export interface ButtonProps {
  label: string;
  onPress?: () => void;
  /** primary: the light grey solid (as on the desktop); quiet: outlined; plain: text only; danger: red text. */
  kind?: 'primary' | 'quiet' | 'plain' | 'danger';
  disabled?: boolean;
  busy?: boolean;
  testID?: string;
}

export function Button({ label, onPress, kind = 'quiet', disabled, busy, testID }: ButtonProps) {
  const off = disabled || busy;
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      disabled={off}
      accessibilityRole="button"
      accessibilityLabel={label}
      accessibilityState={{ disabled: !!off, busy: !!busy }}
      style={({ pressed }) => [styles.base, styles[kind], pressed && styles.pressed, off && styles.off]}
    >
      {busy ? <ActivityIndicator size="small" color={kind === 'primary' ? color.onLight : color.sec} /> : null}
      <Text
        variant="heading"
        tone={kind === 'primary' ? color.onLight : kind === 'danger' ? color.bad : color.text}
        style={styles.label}
      >
        {label}
      </Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  base: {
    minHeight: size.target,
    paddingHorizontal: space.l,
    borderRadius: radius.row,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: space.s,
  },
  primary: { backgroundColor: color.text },
  quiet: { borderWidth: 1, borderColor: color.line3 },
  plain: {},
  danger: {},
  pressed: { opacity: 0.75 },
  off: { opacity: 0.45 },
  label: { fontSize: 16 },
});
