/*
 * The Sambl mark, "Segmented S", and the brand (the mark in a white chip, then
 * the `sambl` wordmark). The paths are packages/ui/src/Logo.tsx's; Logo.test.tsx
 * checks they stay equal, so change both together.
 */
import { StyleSheet, View } from 'react-native';
import Svg, { Path } from 'react-native-svg';

import { color } from '@/theme/tokens';
import { Text } from './Text';

/** The three done segments: top bar, left bend into the middle bar, middle bar into the right bend. */
export const LOGO_DONE_PATH =
  'M9.4 3H20v3.4H9.4Z'
  + 'M7.58 3.098A5.35 5.35 0 0 0 8.6 13.7h2.633v-3.4H8.6a1.95 1.95 0 0 1-.372-3.864Z'
  + 'M12.733 10.3H15.4a5.35 5.35 0 0 1 .779 10.643l-.495-3.364a1.95 1.95 0 0 0-.284-3.879h-2.667Z';
/** The pending segment: the bottom bar, drawn at 35% opacity. */
export const LOGO_PENDING_PATH = 'M4 17.6h10.434V21H4Z';

/** The bare mark, 24x24 units drawn at `size` px. */
export function LogoMark({ size = 24, fill = color.text }: { size?: number; fill?: string }) {
  return (
    <Svg width={size} height={size} viewBox="0 0 24 24" accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
      <Path d={LOGO_DONE_PATH} fill={fill} />
      <Path d={LOGO_PENDING_PATH} fill={fill} opacity={0.35} />
    </Svg>
  );
}

/** The mark in a white chip, then the wordmark. `size` is the chip's edge. */
export function Brand({ size = 22 }: { size?: number }) {
  return (
    <View style={styles.brand} accessibilityRole="header" accessibilityLabel="Sambl">
      <View style={[styles.chip, { width: size, height: size, borderRadius: size * 0.22 }]}>
        <LogoMark size={size * 0.82} fill={color.onLight} />
      </View>
      <Text variant="title" style={[styles.wordmark, { fontSize: size * 0.82 }]}>sambl</Text>
    </View>
  );
}

const styles = StyleSheet.create({
  brand: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  chip: { backgroundColor: color.chip, alignItems: 'center', justifyContent: 'center' },
  wordmark: { letterSpacing: -0.2 },
});
