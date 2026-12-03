/*
 * A row with swipe actions (app-design, "Inbox": left = Dismiss, right =
 * Later; Plans and Agents rows the same way). Drag past a third of the
 * threshold shows the action under the row; let go past the threshold and it
 * runs. Built on PanResponder, so it needs no gesture library and works with
 * a mouse on the web build. VoiceOver gets the same actions as accessibility
 * actions (swipe up or down, double tap).
 */
import { useMemo, useRef, type ReactNode } from 'react';
import { Animated, PanResponder, StyleSheet, View } from 'react-native';

import { color, space } from '@/theme/tokens';
import { Text } from './Text';

export interface SwipeAction {
  label: string;
  run: () => void;
  /** Red under the row (Dismiss, Kill). */
  danger?: boolean;
}

export interface SwipeRowProps {
  children: ReactNode;
  /** Swiping right to left (the row moves left). */
  left?: SwipeAction | null;
  /** Swiping left to right. */
  right?: SwipeAction | null;
  testID?: string;
}

/** How far (pt) a row must move before letting go runs its action. */
export const SWIPE_AT = 96;

export function SwipeRow({ children, left, right, testID }: SwipeRowProps) {
  const x = useRef(new Animated.Value(0)).current;
  const actions = useRef({ left, right });
  actions.current = { left, right };
  const responder = useMemo(
    () =>
      PanResponder.create({
        // Only a clearly sideways drag takes the touch; scrolling and taps stay with the list and the row.
        onMoveShouldSetPanResponder: (_e, g) => Math.abs(g.dx) > 12 && Math.abs(g.dx) > Math.abs(g.dy) * 2 && (g.dx < 0 ? !!actions.current.left : !!actions.current.right),
        onPanResponderTerminationRequest: () => false,
        onPanResponderMove: (_e, g) => {
          const allowed = g.dx < 0 ? !!actions.current.left : !!actions.current.right;
          x.setValue(allowed ? g.dx : 0);
        },
        onPanResponderRelease: (_e, g) => {
          const action = g.dx <= -SWIPE_AT ? actions.current.left : g.dx >= SWIPE_AT ? actions.current.right : null;
          Animated.timing(x, { toValue: 0, duration: 140, useNativeDriver: false }).start();
          action?.run();
        },
        onPanResponderTerminate: () => Animated.timing(x, { toValue: 0, duration: 140, useNativeDriver: false }).start(),
      }),
    [x],
  );
  if (!left && !right) return <>{children}</>;
  const a11y = [left && { name: 'dismiss', label: left.label }, right && { name: 'later', label: right.label }].filter(Boolean) as { name: string; label: string }[];
  return (
    <View
      testID={testID}
      accessibilityActions={a11y}
      onAccessibilityAction={(e) => (e.nativeEvent.actionName === 'dismiss' ? left?.run() : e.nativeEvent.actionName === 'later' ? right?.run() : undefined)}
      style={styles.wrap}
    >
      <View style={styles.under} pointerEvents="none">
        <Text variant="secondary" tone={right?.danger ? color.bad : color.text}>{right ? right.label : ''}</Text>
        <Text variant="secondary" tone={left?.danger ? color.bad : color.text}>{left ? left.label : ''}</Text>
      </View>
      <Animated.View style={[styles.top, { transform: [{ translateX: x }] }]} {...responder.panHandlers}>
        {children}
      </Animated.View>
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { overflow: 'hidden' },
  under: { ...StyleSheet.absoluteFill, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingHorizontal: space.l, backgroundColor: color.bg3 },
  top: { backgroundColor: color.bg1 },
});
