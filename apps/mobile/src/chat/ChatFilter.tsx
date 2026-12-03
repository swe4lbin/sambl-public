/*
 * The Chat tab's plan filter (app-design, "Conversation list"): one compact
 * button under the title showing the filter in effect ("All chats" or the
 * plan, with its unread replies) and a clear (x) back to All; it opens a
 * tall sheet with a search field (focused) over a virtualised list: All, then
 * the plans in the Plans tab's order, subplans indented, a head per home with
 * several homes. Picking a row applies it and closes the sheet.
 */
import { memo, useCallback, useMemo, useState } from 'react';
import { FlatList, Pressable, StyleSheet, TextInput, View } from 'react-native';

import { Sheet } from '@/components/Sheet';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { color, font, radius, size, space } from '@/theme/tokens';
import { ALL_CHATS, chatFilterButton, chatFilterItems, unreadLabel, type ChatFilterItem, type ChatPlanFilter } from './model';

export interface ChatFilterProps {
  filters: readonly ChatPlanFilter[];
  /** The filter in effect: ALL_CHATS or a plan's key. */
  filter: string;
  allUnread: number;
  homes: number;
  onChange: (next: string) => void;
}

export function ChatFilter({ filters, filter, allUnread, homes, onChange }: ChatFilterProps) {
  const [open, setOpen] = useState(false);
  const button = chatFilterButton(filters, filter, allUnread);
  const pick = useCallback(
    (key: string) => {
      setOpen(false);
      onChange(key);
    },
    [onChange],
  );
  return (
    <View style={styles.bar}>
      <View style={styles.pill}>
        <Pressable
          testID="chat-filter"
          onPress={() => setOpen(true)}
          accessibilityRole="button"
          accessibilityLabel={`Showing ${button.label}${button.unread ? `, ${button.unread} unread` : ''}. Choose a plan`}
          hitSlop={{ top: 6, bottom: 6 }}
          style={({ pressed }) => [styles.main, !button.all && styles.mainWithClear, pressed && styles.pressed]}
        >
          <Text variant="secondary" numberOfLines={1} tone={button.all ? color.sec : color.text} style={styles.label} testID="chat-filter-label">
            {button.label}
          </Text>
          {button.unread ? <Text variant="meta" tone={color.sec} testID="chat-filter-unread">{unreadLabel(button.unread)}</Text> : null}
          <Text variant="meta" tone={color.faint}>▾</Text>
        </Pressable>
        {button.all ? null : (
          <Pressable
            testID="chat-filter-clear"
            onPress={() => onChange(ALL_CHATS)}
            accessibilityRole="button"
            accessibilityLabel="Show all chats"
            hitSlop={{ top: 6, bottom: 6, right: 8 }}
            style={({ pressed }) => [styles.clear, pressed && styles.pressed]}
          >
            <Text variant="secondary" tone={color.sec}>✕</Text>
          </Pressable>
        )}
      </View>
      {/* Mounted while open only: nothing to keep up to date behind the list, and each opening starts with an empty search. */}
      {open ? <ChatFilterSheet filters={filters} filter={filter} allUnread={allUnread} homes={homes} onPick={pick} onClose={() => setOpen(false)} /> : null}
    </View>
  );
}

function ChatFilterSheet({ filters, filter, allUnread, homes, onPick, onClose }: Omit<ChatFilterProps, 'onChange'> & { onPick: (key: string) => void; onClose: () => void }) {
  const [query, setQuery] = useState('');
  const items = useMemo(() => chatFilterItems(filters, query, allUnread, homes), [filters, query, allUnread, homes]);
  return (
    <Sheet visible title="Show chats" onClose={onClose} doneLabel="Close" tall testID="chat-filter-sheet">
      <View style={styles.searchWrap}>
        <TextInput
          testID="chat-filter-search"
          value={query}
          onChangeText={setQuery}
          placeholder="Search plans"
          placeholderTextColor={color.faint}
          accessibilityLabel="Search plans"
          autoFocus
          autoCapitalize="none"
          autoCorrect={false}
          clearButtonMode="while-editing"
          returnKeyType="search"
          style={styles.search}
        />
      </View>
      <FlatList
        testID="chat-filter-list"
        data={items}
        keyExtractor={(item) => item.key}
        renderItem={({ item }) => <FilterRow item={item} selected={item.key === filter} onPick={onPick} />}
        // A tap picks a row while the keyboard is up; dragging the list puts the keyboard away.
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="on-drag"
        initialNumToRender={16}
        windowSize={7}
        style={styles.list}
        ListEmptyComponent={
          <Text variant="secondary" tone={color.faint} style={styles.empty} testID="chat-filter-no-match">
            No plan matches. Search looks in plan titles and run ids.
          </Text>
        }
      />
    </Sheet>
  );
}

const FilterRow = memo(function FilterRow({ item, selected, onPick }: { item: ChatFilterItem; selected: boolean; onPick: (key: string) => void }) {
  if (item.kind === 'home') {
    return <Text variant="section" style={styles.home} testID={`chat-filter-${item.key}`}>{item.title.toUpperCase()}</Text>;
  }
  const plan = item.kind === 'plan' ? item.filter : null;
  const title = plan ? plan.title : 'All chats';
  const unread = item.kind === 'plan' ? item.filter.unread : item.unread;
  return (
    <Pressable
      testID={plan ? `chat-filter-${plan.runId}` : 'chat-filter-all'}
      onPress={() => onPick(item.key)}
      accessibilityRole="button"
      accessibilityState={{ selected }}
      accessibilityLabel={`${title}${plan ? `, ${plan.statusWord}` : ''}${unread ? `, ${unread} unread` : ''}`}
      style={({ pressed }) => [styles.row, item.kind === 'plan' && item.nested && styles.nested, selected && styles.selected, pressed && styles.pressed]}
    >
      <View style={styles.mark}>{plan ? <StatusMark status={plan.mark} size={8} label={plan.statusWord} /> : null}</View>
      <Text numberOfLines={1} tone={selected ? color.text : color.text2} style={[styles.title, selected && styles.strong]}>{title}</Text>
      {unread ? (
        <View style={styles.count}>
          <Text variant="meta" tone={color.text}>{unreadLabel(unread)}</Text>
        </View>
      ) : null}
      {selected ? <Text variant="meta" tone={color.accent} testID="chat-filter-selected">✓</Text> : null}
    </Pressable>
  );
});

const styles = StyleSheet.create({
  bar: { flexDirection: 'row', paddingHorizontal: space.l, paddingVertical: space.s },
  pill: { flexDirection: 'row', alignItems: 'center', maxWidth: '100%', borderRadius: radius.pill, borderWidth: 1, borderColor: color.line3 },
  main: { flexShrink: 1, minHeight: 34, flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: space.m, paddingRight: space.m, borderRadius: radius.pill },
  mainWithClear: { paddingRight: space.xs },
  label: { flexShrink: 1 },
  clear: { minHeight: 34, minWidth: 34, alignItems: 'center', justifyContent: 'center', paddingRight: space.xs, borderRadius: radius.pill },
  pressed: { opacity: 0.7 },
  searchWrap: { paddingHorizontal: space.l, paddingBottom: space.s },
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
  list: { flex: 1 },
  home: { paddingHorizontal: space.l, paddingTop: space.m, paddingBottom: space.xs },
  row: {
    minHeight: size.target + 4,
    paddingHorizontal: space.l,
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.m,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: color.line2,
  },
  nested: { paddingLeft: space.l + space.xl },
  selected: { backgroundColor: color.sel },
  mark: { width: 12, alignItems: 'center' },
  title: { flex: 1 },
  strong: { fontWeight: '500' },
  count: { minWidth: 22, height: 22, paddingHorizontal: 6, borderRadius: radius.pill, backgroundColor: color.ghost, alignItems: 'center', justifyContent: 'center' },
  empty: { paddingHorizontal: space.l, paddingTop: space.m },
});
