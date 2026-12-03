/*
 * The Agents tab's top (app-design, "Agents list"): a search field, and the
 * terminals this phone opened last that still have a live agent, one tap
 * each.
 */
import { Pressable, ScrollView, StyleSheet, TextInput, View } from 'react-native';

import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { color, font, radius, size, space } from '@/theme/tokens';
import type { RecentTerminal } from './recent';

export function RecentTerminalsRow({ items, onOpen }: { items: readonly RecentTerminal[]; onOpen: (item: RecentTerminal) => void }) {
  if (!items.length) return null;
  return (
    <View testID="recent-terminals">
      <Text variant="section" style={styles.head}>RECENT TERMINALS</Text>
      <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.row}>
        {items.map((item) => (
          <Pressable
            key={item.key}
            testID={`recent-terminal-${item.paneId}`}
            accessibilityRole="button"
            accessibilityLabel={`Open the terminal of ${item.title}${item.detail ? `, ${item.detail}` : ''}${item.sleeping ? ', sleeping' : ''}`}
            onPress={() => onOpen(item)}
            style={({ pressed }) => [styles.card, pressed && styles.pressed]}
          >
            <View style={styles.cardTop}>
              <StatusMark status={item.sleeping ? 'offline' : 'live'} />
              <Text numberOfLines={1} style={styles.title}>{item.title}</Text>
            </View>
            <Text variant="meta" numberOfLines={1}>{item.detail}</Text>
          </Pressable>
        ))}
      </ScrollView>
    </View>
  );
}

export function SearchField({ value, onChange, placeholder, testID }: { value: string; onChange: (text: string) => void; placeholder: string; testID?: string }) {
  return (
    <View style={styles.searchWrap}>
      <TextInput
        testID={testID}
        value={value}
        onChangeText={onChange}
        placeholder={placeholder}
        placeholderTextColor={color.faint}
        accessibilityLabel={placeholder}
        autoCapitalize="none"
        autoCorrect={false}
        clearButtonMode="while-editing"
        returnKeyType="search"
        style={styles.search}
      />
    </View>
  );
}

const styles = StyleSheet.create({
  head: { paddingHorizontal: space.l, paddingTop: space.s },
  row: { paddingHorizontal: space.l, paddingVertical: space.s, gap: space.s },
  card: {
    width: 168,
    minHeight: size.target + 8,
    paddingHorizontal: space.m,
    paddingVertical: space.s,
    gap: 2,
    borderRadius: radius.row,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: color.line3,
    backgroundColor: color.bg2,
  },
  cardTop: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  title: { flex: 1 },
  pressed: { backgroundColor: color.bg3 },
  searchWrap: { paddingHorizontal: space.l, paddingTop: space.s },
  search: {
    minHeight: 40,
    paddingHorizontal: space.m,
    borderRadius: radius.row,
    borderWidth: 1,
    borderColor: color.line3,
    backgroundColor: color.bg2,
    color: color.text,
    fontSize: 16,
    fontFamily: font.sans,
  },
});
