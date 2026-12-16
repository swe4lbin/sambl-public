/*
 * One conversation (app-design, "Conversation", "Delivery state", "Scroll
 * and keyboard"): bubbles for the user, the agent's replies and briefs the
 * run raised, each sent line's delivery state with Retry, Edit and Cancel,
 * older pages on scroll-up, pinned to the bottom while at the bottom ("↓ 2
 * new" when not), the composer above the keyboard. The list is inverted:
 * offset 0 is the newest line, so new lines keep a pinned list at the
 * bottom and older pages append at its far end without moving the view.
 * A long-press on a line offers Copy, Reply (quotes it in the composer) and
 * Open in terminal; the working row opens the terminal too. A line written
 * more than 10 minutes ago that has not gone asks "Still send?". Photos and files picked in the
 * composer go with the message (uploaded first, through the outbox) and show in its bubble.
 */
import { useFocusEffect, useRouter } from 'expo-router';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ActivityIndicator, FlatList, KeyboardAvoidingView, Platform, Pressable, StyleSheet, View, type NativeScrollEvent, type NativeSyntheticEvent } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { LineAttachments } from '@/attach/AttachParts';
import { usePendingAttachments } from '@/attach/hooks';
import { Button } from '@/components/Button';
import { ChatBubble } from '@/components/ChatBubble';
import { copyText, haptic } from '@/components/feedback';
import { Sheet } from '@/components/Sheet';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import type { HomeSync } from '@/sync/home-sync';
import { useSyncSelector, useTicker } from '@/sync/react';
import { conversationByRun } from '@/sync/select';
import { paneOfAgent, terminalHref } from '@/terminal/select';
import { pageKey, type SyncState } from '@/sync/types';
import { color, radius, space } from '@/theme/tokens';
import { ChatText } from './ChatText';
import { Composer, type ComposerHandle } from './Composer';
import { chatHref } from './ConversationList';
import { newestKey, newWhileAway, PINNED, pinAfterScroll, useDraft, type Pin } from './hooks';
import { newestAgentAt, placeholderFor, threadItems, type ThreadItem } from './model';

export interface ThreadProps {
  sync: HomeSync;
  homeName: string;
  runId: string;
}

const selectState = (s: SyncState) => s;

function elapsed(since: number | null, now: number): string {
  if (!since) return '';
  const s = Math.max(0, Math.round((now - since) / 1000));
  return s < 60 ? `${s} s` : `${Math.floor(s / 60)} min`;
}

function WorkingRow({ since, onOpen }: { since: number | null; onOpen?: () => void }) {
  const now = useTicker(true, 1_000);
  const label = `· · ·  working${since ? `  ${elapsed(since, now)}` : ''}`;
  // With a live pane the row opens the agent's terminal (app-design, "Streaming").
  if (onOpen) {
    return (
      <Pressable style={styles.working} testID="chat-working" accessibilityRole="button" accessibilityLabel="The agent is working. Open its terminal" onPress={onOpen}>
        <Text variant="meta" tone={color.faint}>{label}  ›</Text>
      </Pressable>
    );
  }
  return (
    <View style={styles.working} testID="chat-working" accessibilityLabel="The agent is working">
      <Text variant="meta" tone={color.faint}>{label}</Text>
    </View>
  );
}

/** "> " before each line of the first 6 lines of `text`, then a blank line: the composer's quote. */
export function quoteOf(text: string): string {
  const lines = text.trim().split('\n');
  const kept = lines.slice(0, 6).map((l) => `> ${l}`.trimEnd());
  if (lines.length > 6) kept.push('> …');
  return `${kept.join('\n')}\n\n`;
}

/** Minutes since `at`, for "Written 14 min ago". */
const minutesAgo = (at: number, now: number) => Math.max(1, Math.round((now - at) / 60_000));

export function Thread({ sync, homeName, runId }: ThreadProps) {
  const router = useRouter();
  const insets = useSafeAreaInsets();
  const selectConversation = useMemo(() => conversationByRun(runId), [runId]);
  const conversation = useSyncSelector(sync, selectConversation);
  const state = useSyncSelector(sync, selectState);
  const recipient = conversation?.recipient ?? null;
  const key = pageKey(runId, recipient);
  const { text: draft, change: changeDraft, set: setDraft, take: takeDraft } = useDraft(sync.getState().homeId, runId);
  const composer = useRef<ComposerHandle>(null);
  const list = useRef<FlatList<ThreadItem>>(null);
  // Where "New" goes: the seen mark when the thread opened, not as it moves while reading.
  const seenAtOpen = useRef<number | null>(sync.getState().data.seen?.[key] ?? null);
  const [pin, setPin] = useState<Pin>(PINNED);
  const [focused, setFocused] = useState(true);
  const now = useTicker(true, 60_000);
  // The line a long-press picked: Copy, Reply, Open in terminal.
  const [picked, setPicked] = useState<{ text: string; id: string } | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const paneId = useSyncSelector(sync, useMemo(() => paneOfAgent(conversation?.agent_id), [conversation?.agent_id]));
  const homeId = sync.getState().homeId;
  const openTerminal = useMemo(() => (paneId ? () => router.push(terminalHref(homeId, paneId)) : undefined), [paneId, homeId, router]);

  // The page is per recipient: wait for the conversation list to know it (a run not in the list,
  // archived for one, reads with none).
  const listLoaded = !!state.data.reads.conversations.data;
  useEffect(() => (listLoaded ? sync.watch(runId, recipient) : undefined), [listLoaded, sync, runId, recipient]);
  useFocusEffect(
    useCallback(() => {
      setFocused(true);
      return () => setFocused(false);
    }, []),
  );

  const items = useMemo(
    () => threadItems({ state, runId, recipient, conversation, seenAtOpen: seenAtOpen.current, now }),
    [state, runId, recipient, conversation, now],
  );
  const data = useMemo(() => [...items].reverse(), [items]);
  const newest = newestKey(items);
  const newestAt = newestAgentAt(items);
  const newCount = newWhileAway(pin, items);

  // Seen: everything up to the newest reply, while the user is at the bottom of an open thread.
  useEffect(() => {
    if (focused && pin.pinned && newestAt) sync.markSeen(runId, recipient, newestAt);
  }, [focused, pin.pinned, newestAt, sync, runId, recipient]);

  // Pinned: a new line keeps the list at the bottom.
  useEffect(() => {
    if (pin.pinned) list.current?.scrollToOffset({ offset: 0, animated: true });
  }, [newest, pin.pinned]);

  // More than a screen unread: open at the "New" divider.
  const opened = useRef(false);
  useEffect(() => {
    if (opened.current || !data.length) return;
    opened.current = true;
    const index = data.findIndex((it) => it.kind === 'new');
    if (index > 0) setTimeout(() => list.current?.scrollToIndex({ index, viewPosition: 1, animated: false }), 50);
  }, [data]);

  const onScroll = useCallback(
    (e: NativeSyntheticEvent<NativeScrollEvent>) => {
      const offset = e.nativeEvent.contentOffset.y;
      setPin((p) => pinAfterScroll(p, offset, newestAt));
    },
    [newestAt],
  );

  const toBottom = useCallback(() => {
    setPin(PINNED);
    list.current?.scrollToOffset({ offset: 0, animated: true });
  }, []);

  const files = usePendingAttachments(state.whoami?.attachment_max_mb);
  // One Send is one message (run-450575): presses queued while the JS thread was busy, or a
  // double tap, run this several times before the next render. The guard is a ref, set at once,
  // and the text and files are taken from refs and emptied in the same step, so every further
  // call finds nothing to send. Send stays disabled until the box is emptied.
  // Send sends what is on screen: it first ends the keyboard's composition, and the text is read
  // after the commit that follows (useDraft's take).
  const taking = useRef(false);
  const [sending, setSending] = useState(false);
  const send = useCallback(() => {
    if (taking.current || !recipient) return;
    taking.current = true;
    setSending(true);
    composer.current?.endComposition();
    takeDraft((taken) => {
      const text = taken.trim();
      const attachments = files.take();
      composer.current?.clear();
      taking.current = false;
      setSending(false);
      if (!text && !attachments.length) return;
      sync.sendMessage({ runId, to: recipient, text, ...(attachments.length ? { attachments: attachments.map(({ id: _id, ...file }) => file) } : {}) });
      haptic('send');
      toBottom();
    });
  }, [recipient, sync, runId, takeDraft, toBottom, files]);

  const coordinator = state.data.reads.conversations.data?.conversations.find((c) => c.kind === 'role');

  const renderItem = useCallback(
    ({ item }: { item: ThreadItem }) => {
      switch (item.kind) {
        case 'older':
          return (
            <View style={styles.center} testID="chat-older">
              {item.loading ? (
                <ActivityIndicator color={color.sec} />
              ) : item.error ? (
                <Pressable onPress={() => void sync.loadOlder(runId, recipient)} accessibilityRole="button">
                  <Text variant="secondary">Couldn’t load older lines. Retry</Text>
                </Pressable>
              ) : (
                <Pressable onPress={() => void sync.loadOlder(runId, recipient)} accessibilityRole="button" testID="chat-load-older">
                  <Text variant="secondary">Earlier lines</Text>
                </Pressable>
              )}
            </View>
          );
        case 'day':
          return (
            <View style={styles.center}>
              <Text variant="meta">{item.label}</Text>
            </View>
          );
        case 'new':
          return (
            <View style={styles.newDivider} testID="chat-new-divider">
              <View style={styles.rule} />
              <Text variant="meta" tone={color.text2}>New</Text>
              <View style={styles.rule} />
            </View>
          );
        case 'brief':
          return (
            <Pressable
              testID={`chat-brief-${item.briefId}`}
              onPress={() => router.push({ pathname: '/', params: { brief: item.briefId, home: sync.getState().homeId } })}
              accessibilityRole="button"
              accessibilityLabel={`Needs you: ${item.title}. Answer`}
              style={styles.brief}
            >
              <StatusMark status={item.blocking ? 'blocking' : 'soon'} />
              <Text style={styles.briefTitle} numberOfLines={2}>Needs you: {item.title}</Text>
              <Text variant="secondary" tone={color.text}>Answer</Text>
            </Pressable>
          );
        case 'working':
          return <WorkingRow since={item.since} onOpen={openTerminal} />;
        case 'line': {
          const mine = item.side === 'user';
          const id = item.clientId ?? item.messageId ?? item.key;
          return (
            <View style={[styles.lineWrap, mine ? styles.right : styles.left]}>
              <ChatBubble
                testID={`chat-line-${id}`}
                text={item.text}
                mine={mine}
                time={item.time}
                from={item.via ? `via ${item.via}` : null}
                delivery={item.delivery}
                waitingFor={`Waiting for ${homeName}`}
                note={item.note}
                onPress={item.delivery === 'failed' && item.clientId ? () => sync.retrySend(item.clientId!) : undefined}
                onLongPress={() => {
                  haptic('answer');
                  setPicked({ text: item.text, id });
                }}
              >
                {item.attachments?.length ? (
                  <>
                    <LineAttachments sync={sync} items={item.attachments} testID={`chat-files-${id}`} />
                    {item.text ? (mine ? <Text selectable>{item.text}</Text> : <ChatText text={item.text} testID={`chat-text-${id}`} />) : null}
                  </>
                ) : mine ? undefined : (
                  <ChatText text={item.text} testID={`chat-text-${id}`} />
                )}
              </ChatBubble>
              {item.delivery === 'failed' && item.clientId ? (
                <View style={styles.actions}>
                  <Pressable testID={`chat-retry-${item.clientId}`} onPress={() => sync.retrySend(item.clientId!)} accessibilityRole="button" hitSlop={8}>
                    <Text variant="secondary" tone={color.text}>Retry</Text>
                  </Pressable>
                  <Pressable
                    testID={`chat-edit-${item.clientId}`}
                    onPress={() => {
                      sync.cancelSend(item.clientId!);
                      setDraft(item.text);
                      composer.current?.focus();
                    }}
                    accessibilityRole="button"
                    hitSlop={8}
                  >
                    <Text variant="secondary" tone={color.text}>Edit</Text>
                  </Pressable>
                </View>
              ) : null}
              {item.stale && item.clientId ? (
                <View style={styles.actions} testID={`chat-stale-${item.clientId}`}>
                  <Text variant="secondary" tone={color.want}>Written {minutesAgo(item.at, now)} min ago. Still send?</Text>
                  <Pressable testID={`chat-stale-send-${item.clientId}`} onPress={() => sync.confirmSend(item.clientId!)} accessibilityRole="button" hitSlop={8}>
                    <Text variant="secondary" tone={color.text}>Send</Text>
                  </Pressable>
                  <Pressable testID={`chat-stale-cancel-${item.clientId}`} onPress={() => sync.cancelSend(item.clientId!)} accessibilityRole="button" hitSlop={8}>
                    <Text variant="secondary" tone={color.text}>Cancel</Text>
                  </Pressable>
                </View>
              ) : item.delivery === 'waiting' && item.clientId ? (
                <View style={styles.actions}>
                  <Pressable testID={`chat-cancel-${item.clientId}`} onPress={() => sync.cancelSend(item.clientId!)} accessibilityRole="button" hitSlop={8}>
                    <Text variant="secondary" tone={color.text}>Cancel</Text>
                  </Pressable>
                </View>
              ) : null}
              {item.delivery === 'undeliverable' && coordinator && coordinator.run_id !== runId ? (
                <View style={styles.actions}>
                  <Pressable
                    testID={`chat-to-coordinator-${id}`}
                    onPress={() => router.push(chatHref(sync.getState().homeId, coordinator.run_id))}
                    accessibilityRole="button"
                    hitSlop={8}
                  >
                    <Text variant="secondary" tone={color.text}>Send to Coordinator instead</Text>
                  </Pressable>
                </View>
              ) : null}
            </View>
          );
        }
      }
    },
    [sync, runId, recipient, router, homeName, setDraft, coordinator, openTerminal, now],
  );

  return (
    <KeyboardAvoidingView style={styles.fill} behavior={Platform.OS === 'ios' ? 'padding' : undefined} keyboardVerticalOffset={Platform.OS === 'ios' ? insets.top + 44 : 0}>
      <View style={styles.fill}>
        <FlatList
          ref={list}
          testID="chat-thread"
          inverted
          data={data}
          keyExtractor={(it) => it.key}
          renderItem={renderItem}
          onScroll={onScroll}
          scrollEventThrottle={32}
          onEndReached={() => void sync.loadOlder(runId, recipient)}
          onEndReachedThreshold={0.3}
          onScrollToIndexFailed={({ averageItemLength, index }) => list.current?.scrollToOffset({ offset: averageItemLength * index, animated: false })}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentContainerStyle={styles.content}
          maintainVisibleContentPosition={pin.pinned ? undefined : { minIndexForVisible: 1 }}
        />
        {newCount > 0 ? (
          <Pressable testID="chat-new-pill" onPress={toBottom} accessibilityRole="button" accessibilityLabel={`${newCount} new, go to the newest`} style={styles.pill}>
            <Text variant="secondary" tone={color.text}>↓ {newCount} new</Text>
          </Pressable>
        ) : null}
      </View>
      <Sheet visible={!!picked} title="Line" onClose={() => setPicked(null)} testID="chat-line-menu">
        <View style={styles.menu}>
          <Button
            label={copied && copied === picked?.id ? 'Copied' : 'Copy'}
            testID="chat-menu-copy"
            onPress={() => {
              const line = picked;
              if (!line) return;
              void copyText(line.text).then((ok) => {
                if (ok) setCopied(line.id);
                setTimeout(() => setPicked(null), 400);
              });
            }}
          />
          <Button
            label="Reply"
            testID="chat-menu-reply"
            onPress={() => {
              if (!picked) return;
              setDraft(quoteOf(picked.text) + draft);
              setPicked(null);
              composer.current?.focus();
            }}
          />
          {openTerminal ? (
            <Button
              label="Open in terminal"
              testID="chat-menu-terminal"
              onPress={() => {
                setPicked(null);
                openTerminal();
              }}
            />
          ) : null}
        </View>
      </Sheet>
      <View style={{ paddingBottom: insets.bottom }}>
        <Composer
          ref={composer}
          value={draft}
          onChange={changeDraft}
          onSend={send}
          sending={sending}
          placeholder={placeholderFor(conversation?.kind)}
          disabled={conversation ? !recipient : false}
          terminalInput={!!state.whoami?.allow_terminal_input}
          pending={files.pending}
          onPick={recipient ? (source) => void files.add(source) : undefined}
          onRemove={files.remove}
          notice={files.notice}
        />
      </View>
    </KeyboardAvoidingView>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  content: { paddingHorizontal: space.m, paddingVertical: space.m, gap: space.s },
  center: { alignItems: 'center', paddingVertical: space.s },
  lineWrap: { gap: space.xs },
  right: { alignItems: 'flex-end' },
  left: { alignItems: 'flex-start' },
  actions: { flexDirection: 'row', gap: space.l, paddingHorizontal: space.xs },
  newDivider: { flexDirection: 'row', alignItems: 'center', gap: space.s, paddingVertical: space.xs },
  rule: { flex: 1, height: StyleSheet.hairlineWidth, backgroundColor: color.line3 },
  brief: {
    alignSelf: 'flex-start',
    maxWidth: '82%',
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.s,
    paddingHorizontal: space.m,
    paddingVertical: space.s,
    borderRadius: radius.bubble,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: color.line3,
    backgroundColor: color.bg2,
  },
  briefTitle: { flexShrink: 1 },
  working: { paddingHorizontal: space.xs, paddingVertical: space.xs },
  menu: { gap: space.s },
  pill: {
    position: 'absolute',
    alignSelf: 'center',
    bottom: space.m,
    paddingHorizontal: space.m,
    paddingVertical: space.xs + 2,
    borderRadius: radius.pill,
    backgroundColor: color.bg3,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: color.line3,
  },
});
