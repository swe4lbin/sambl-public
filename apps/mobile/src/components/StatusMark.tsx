import { StyleSheet, View } from 'react-native';

import { color } from '@/theme/tokens';
import { Text } from './Text';

/**
 * The v6 status marks: amber dot = blocking (needs you), amber ring = soon,
 * red dot = failed, grey dot = live or running, grey ring = waiting or
 * queued, faint ring = offline. Every mark carries a VoiceOver label.
 */
export type Status = 'blocking' | 'soon' | 'failed' | 'live' | 'waiting' | 'offline';

const LOOK: Record<Status, { fill?: string; ring?: string; label: string }> = {
  blocking: { fill: color.want, label: 'Blocking' },
  soon: { ring: color.want, label: 'Soon' },
  failed: { fill: color.bad, label: 'Failed' },
  live: { fill: color.run, label: 'Live' },
  waiting: { ring: color.run, label: 'Waiting' },
  offline: { ring: color.faint, label: 'Offline' },
};

/** A status mark, or "done": a small grey tick (a finished step, a passed check). */
export function StatusMark({ status, size = 8, label }: { status: Status | 'done'; size?: number; label?: string }) {
  if (status === 'done') {
    return (
      <Text accessible accessibilityLabel={label ?? 'Done'} testID="mark-done" variant="meta" tone={color.run} style={[styles.mark, { fontSize: size + 5, lineHeight: size + 7 }]}>
        ✓
      </Text>
    );
  }
  const look = LOOK[status];
  return (
    <View
      accessible
      accessibilityLabel={label ?? look.label}
      testID={`mark-${status}`}
      style={[
        styles.mark,
        { width: size, height: size, borderRadius: size / 2 },
        look.fill ? { backgroundColor: look.fill } : { borderWidth: 1.5, borderColor: look.ring },
      ]}
    />
  );
}

const styles = StyleSheet.create({ mark: { flexShrink: 0 } });
