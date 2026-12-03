import { Text as RNText, type TextProps } from 'react-native';

import { type TypeVariant, type } from '@/theme/tokens';

export interface Props extends TextProps {
  /** A step of the type scale (theme/tokens.ts); `body` by default. */
  variant?: TypeVariant;
  /** Text colour, when it differs from the variant's. */
  tone?: string;
}

/** Text on the type scale. Dynamic Type stays on (allowFontScaling). */
export function Text({ variant = 'body', tone, style, ...rest }: Props) {
  return <RNText {...rest} style={[type[variant], tone ? { color: tone } : null, style]} />;
}
