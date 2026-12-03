import type { ReactNode } from 'react';
import { Pressable, StyleSheet } from 'react-native';

import { color, radius, space } from '@/theme/tokens';
import { Text } from './Text';

/** Delivery states of the user's own lines (app-design, "Delivery state"). */
export type Delivery = 'sending' | 'waiting' | 'failed' | 'sent' | 'queued' | 'delivered' | 'undeliverable';

const DELIVERY: Record<Delivery, string> = {
  sending: '◷',
  waiting: 'waiting ◷',
  failed: '! failed',
  sent: '✓',
  queued: 'queued ◷',
  delivered: '✓✓',
  undeliverable: 'not delivered',
};

/** What a screen reader says for each state. */
export const DELIVERY_WORDS: Record<Delivery, string> = {
  sending: 'sending',
  waiting: 'waiting for the computer',
  failed: 'failed',
  sent: 'sent',
  queued: 'queued',
  delivered: 'delivered',
  undeliverable: 'not delivered',
};

export interface ChatBubbleProps {
  text: string;
  /** Rendered content in place of the plain text (an agent reply's markdown). */
  children?: ReactNode;
  /** The user's lines sit on the right on bg3; the agent's on the left on bg2 with a hairline. */
  mine?: boolean;
  /** The meta line: time, and the worker's name for forwarded lines. */
  time?: string | null;
  from?: string | null;
  delivery?: Delivery | null;
  /** A line under the meta: why it failed or was not delivered. */
  note?: string | null;
  /** Shown for a waiting line in place of the state, e.g. "Waiting for Windows PC". */
  waitingFor?: string | null;
  onPress?: () => void;
  onLongPress?: () => void;
  testID?: string;
}

/** A chat bubble: 6 px corners, no tail, at most 82 % of the width. */
export function ChatBubble({ text, children, mine, time, from, delivery, note, waitingFor, onPress, onLongPress, testID }: ChatBubbleProps) {
  const state = mine && delivery ? (delivery === 'waiting' && waitingFor ? `${waitingFor} ◷` : DELIVERY[delivery]) : undefined;
  const meta = [from, time, state].filter(Boolean).join('  ');
  const dim = mine && (delivery === 'sending' || delivery === 'waiting');
  const failed = mine && delivery === 'failed';
  const gone = mine && delivery === 'undeliverable';
  const label = `${mine ? 'You' : (from ?? 'Agent')}: ${text}${delivery && mine ? `, ${DELIVERY_WORDS[delivery]}` : ''}${note ? `, ${note}` : ''}`;
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      onLongPress={onLongPress}
      disabled={!onPress && !onLongPress}
      accessibilityLabel={label}
      accessibilityRole={onPress ? 'button' : undefined}
      style={[styles.bubble, mine ? styles.mine : styles.theirs, dim && styles.dim]}
    >
      {children ?? <Text selectable style={gone ? styles.struck : undefined}>{text}</Text>}
      {meta ? (
        <Text variant="meta" tone={failed ? color.bad : color.faint} style={styles.meta} testID={testID ? `${testID}-meta` : undefined}>{meta}</Text>
      ) : null}
      {note ? <Text variant="secondary" tone={failed ? color.bad : color.faint} style={styles.note}>{note}</Text> : null}
    </Pressable>
  );
}

const styles = StyleSheet.create({
  bubble: { maxWidth: '82%', borderRadius: radius.bubble, paddingHorizontal: space.m, paddingVertical: space.s, gap: 2 },
  mine: { alignSelf: 'flex-end', backgroundColor: color.bg3 },
  theirs: { alignSelf: 'flex-start', backgroundColor: color.bg2, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line3 },
  dim: { opacity: 0.6 },
  meta: { alignSelf: 'flex-end', fontSize: 12 },
  note: { fontSize: 13 },
  struck: { textDecorationLine: 'line-through', color: color.sec },
});
