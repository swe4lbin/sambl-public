/*
 * The Chat tab's icon with its badge: unread replies across every home, a grey count (app-design,
 * "Information architecture"). It subscribes by itself, so a stream event re-renders this icon
 * only when the count changes, never the tab layout.
 */
import { StyleSheet, View, type ColorValue } from 'react-native';

import { TabIcon } from '@/components/TabIcon';
import { Text } from '@/components/Text';
import { color, radius } from '@/theme/tokens';
import { useChatUnread } from './hooks';
import { unreadLabel } from './model';

export function ChatTabIcon({ color: tint }: { color: ColorValue }) {
  const unread = useChatUnread();
  return (
    <View>
      <TabIcon name="chat" color={tint} />
      {unread > 0 ? (
        <View style={styles.badge} testID="tab-chat-badge" accessibilityLabel={`${unread} unread`}>
          <Text variant="meta" tone={color.text} style={styles.count}>{unreadLabel(unread)}</Text>
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create({
  badge: { position: 'absolute', top: -4, left: 16, minWidth: 18, height: 18, paddingHorizontal: 4, borderRadius: radius.pill, backgroundColor: color.ghost, alignItems: 'center', justifyContent: 'center' },
  count: { fontSize: 11, lineHeight: 14 },
});
