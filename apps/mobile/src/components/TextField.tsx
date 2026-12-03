import { StyleSheet, TextInput, type TextInputProps, View } from 'react-native';

import { color, font, radius, size, space } from '@/theme/tokens';
import { Text } from './Text';

export interface TextFieldProps extends TextInputProps {
  label: string;
  /** A line under the field: help, or the error when `invalid`. */
  note?: string;
  invalid?: boolean;
  mono?: boolean;
}

/** A labelled 16 px input (16 px keeps iOS from zooming). */
export function TextField({ label, note, invalid, mono, style, ...rest }: TextFieldProps) {
  return (
    <View style={styles.wrap}>
      <Text variant="secondary">{label}</Text>
      <TextInput
        accessibilityLabel={label}
        placeholderTextColor={color.faint}
        autoCapitalize="none"
        autoCorrect={false}
        {...rest}
        style={[styles.input, mono && styles.mono, invalid && styles.invalid, style]}
      />
      {note ? <Text variant="secondary" tone={invalid ? color.bad : color.faint}>{note}</Text> : null}
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { gap: space.xs + 2 },
  input: {
    minHeight: size.target,
    paddingHorizontal: space.m,
    borderRadius: radius.row,
    borderWidth: 1,
    borderColor: color.line3,
    backgroundColor: color.bg2,
    color: color.text,
    fontSize: 16,
    fontFamily: font.sans,
  },
  mono: { fontFamily: font.mono, fontSize: 15 },
  invalid: { borderColor: color.bad },
});
