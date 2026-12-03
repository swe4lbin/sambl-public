/*
 * An agent's live terminal (app-design, "Terminal"): the pane at its own PTY
 * size scaled to the screen width (pinch to zoom; the phone never resizes the
 * PTY), Follow and "↓ end", output from the tail and then the home's stream
 * by cursor (feed.ts). With "Allow terminal input" for this phone, a key row
 * and an input bar that work with the iOS keyboard; without it, a read-only
 * line says how to allow it. The bar's paperclip uploads a photo or file into the
 * pane's scratch folder (`POST /panes/<pane>/attachments`) and puts its path in the line.
 */
import { Stack } from 'expo-router';
import { useEffect, useMemo, useRef, useState } from 'react';
import { KeyboardAvoidingView, Platform, Pressable, ScrollView, StyleSheet, TextInput, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { freshRequestId } from '@/api/client';
import { AttachButton, AttachSheet } from '@/attach/AttachParts';
import { addPicked } from '@/attach/hooks';
import { quotePath, sizeText } from '@/attach/model';
import { pickFiles, type PickSource } from '@/attach/pick';
import { Button } from '@/components/Button';
import { EmptyState } from '@/components/EmptyState';
import { copyText } from '@/components/feedback';
import { ConnectionBanner } from '@/components/TabScreen';
import { Text } from '@/components/Text';
import { terminalInputHint } from '@/components/terminal-input';
import type { HomeSync } from '@/sync/home-sync';
import { useSyncSelector } from '@/sync/react';
import type { SyncState } from '@/sync/types';
import { color, font, radius, size, space } from '@/theme/tokens';
import type { AppAgentCard } from '@/wire/app';
import { TermBridge } from './bridge';
import { TerminalFeed, type TailChunk } from './feed';
import { CTRL_C, KeySender, TERMINAL_KEYS, keysCommand, lineCommand, needsInterruptConfirm } from './keys';
import { cannotResume, wakePane } from '@/plans/model';
import { recentTerminals } from './recent';
import { agentByPane, terminalSubtitle } from './select';
import { FALLBACK_SIZE, TERMINAL_FONT_SIZE, TERMINAL_THEME } from './theme';
import { TerminalView } from './TerminalView';

const selectStatus = (s: SyncState) => s.status;
const selectAllowed = (s: SyncState) => s.whoami?.allow_terminal_input ?? null;
const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function TerminalScreen({ sync, paneId }: { sync: HomeSync | null; paneId: string }) {
  const select = useMemo(() => agentByPane(paneId), [paneId]);
  const agent = useSyncSelector(sync, select);
  if (!sync || !agent) {
    return (
      <View style={styles.fill} testID="screen-terminal">
        <Stack.Screen options={{ title: 'Terminal' }} />
        <ConnectionBanner />
        <EmptyState testID="terminal-missing" title="No live agent here" detail="The agent of this terminal has stopped, or this phone has not loaded it yet." />
      </View>
    );
  }
  // Woken, the pane gets a new agent: a new feed for it.
  if (agent.sleeping) return <AsleepTerminal sync={sync} agent={agent} />;
  return <LiveTerminal key={agent.agent_id} sync={sync} agent={agent} />;
}

/**
 * A sleeping pane: no agent runs, so nothing to show live. Wake (terminal input) resumes its
 * conversation; a chat message wakes it too.
 */
function AsleepTerminal({ sync, agent }: { sync: HomeSync; agent: AppAgentCard }) {
  const homeId = sync.getState().homeId;
  useEffect(() => recentTerminals.opened(homeId, agent.pane_id), [homeId, agent.pane_id]);
  const allowed = useSyncSelector(sync, selectAllowed) ?? false;
  const live = useSyncSelector(sync, selectStatus) === 'live';
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const wake = async (fresh = false) => {
    setBusy(true);
    setError(null);
    try {
      await sync.run(wakePane(agent.pane_id, fresh));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <View style={styles.fill} testID="screen-terminal">
      <Stack.Screen options={{ title: agent.title || 'Terminal' }} />
      <ConnectionBanner />
      <EmptyState
        testID="terminal-asleep"
        title="This agent is asleep"
        detail={`${agent.run_title}. ${allowed ? 'Wake it here' : 'Wake it at the computer'}, or send it a chat message: a message wakes it too.`}
      />
      {allowed ? (
        <View style={styles.wake}>
          <Button label="Wake" kind="primary" busy={busy} disabled={!live} onPress={() => void wake()} testID="terminal-wake" />
          {error ? <Text variant="secondary" tone={color.bad} testID="terminal-wake-error">{error}</Text> : null}
          {cannotResume(error ?? undefined) ? <Button label="New conversation" busy={busy} onPress={() => void wake(true)} testID="terminal-wake-fresh" /> : null}
        </View>
      ) : null}
    </View>
  );
}

function LiveTerminal({ sync, agent }: { sync: HomeSync; agent: AppAgentCard }) {
  const agentId = agent.agent_id;
  const cols = agent.cols ?? FALLBACK_SIZE.cols;
  const rows = agent.rows ?? FALLBACK_SIZE.rows;
  const [follow, setFollow] = useState(true);
  const [atBottom, setAtBottom] = useState(true);
  const [feedError, setFeedError] = useState<string | null>(null);
  const insets = useSafeAreaInsets();

  // One bridge and one feed per agent; the page may reload (iOS kills its process) and replays.
  // The Agents tab offers it again under Recent.
  const homeId = sync.getState().homeId;
  useEffect(() => recentTerminals.opened(homeId, agent.pane_id), [homeId, agent.pane_id]);

  const bridge = useMemo(
    () => new TermBridge({ cols, rows, fontSize: TERMINAL_FONT_SIZE, theme: TERMINAL_THEME, follow: true }),
    // The size follows below without a new page.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [agentId],
  );
  useEffect(() => {
    const feed = new TerminalFeed({
      tail: async (maxBytes, after) => {
        const api = sync.api;
        if (!api) throw new Error('not connected yet');
        return api.cmd<TailChunk>({ kind: 'session-tail', agent_id: agentId, max_bytes: maxBytes, ...(after === undefined ? {} : { after }) });
      },
      subscribe: (cursor, onChunk, onDetach) => sync.subscribePane(agentId, cursor, onChunk, onDetach),
      write: (data, reset) => bridge.write(data, reset),
      onError: setFeedError,
    });
    let pages = 0;
    const off = bridge.connectMessages((message) => {
      if (message.type === 'ready') {
        pages += 1;
        if (pages > 1) void feed.restart();
      } else if (message.type === 'scroll') {
        setAtBottom(message.atBottom);
        setFollow(message.follow);
      }
    });
    void feed.start();
    if (Platform.OS === 'web') (globalThis as { __samblTerminal?: unknown }).__samblTerminal = { feed, bridge };
    return () => {
      off();
      feed.close();
    };
  }, [sync, agentId, bridge]);
  useEffect(() => bridge.setSize(cols, rows), [bridge, cols, rows]);

  const toggleFollow = () => {
    const on = !follow;
    setFollow(on);
    bridge.setFollow(on);
  };
  const toBottom = () => {
    setFollow(true);
    bridge.setFollow(true);
  };
  // Copy: the text selected in the terminal, else the lines in view; a note says which.
  const [copied, setCopied] = useState<string | null>(null);
  const copy = async () => {
    const got = await bridge.requestText();
    const ok = !!got && (await copyText(got.text));
    setCopied(!got ? 'Nothing to copy yet' : !ok ? 'Could not copy' : got.selection ? 'Copied the selection' : `Copied the ${got.text ? got.text.split('\n').length : 0} lines in view`);
    setTimeout(() => setCopied(null), 2_000);
  };

  return (
    <View style={styles.fill} testID="screen-terminal">
      <Stack.Screen
        options={{
          title: agent.title,
          headerBackTitle: 'Back',
          headerRight: () => (
            <View style={styles.headerActions}>
              <Pressable testID="terminal-copy" onPress={() => void copy()} accessibilityRole="button" accessibilityLabel="Copy" accessibilityHint="Copies the selected text, or the lines in view" hitSlop={8}>
                <Text tone={color.text2}>Copy</Text>
              </Pressable>
              <Pressable testID="terminal-follow" onPress={toggleFollow} role="switch" aria-checked={follow} accessibilityLabel="Follow" accessibilityHint="Keeps the newest output in view" hitSlop={8} style={styles.follow}>
                <Text tone={follow ? color.text : color.faint}>Follow</Text>
                <View style={[styles.dot, follow && styles.dotOn]} />
              </Pressable>
            </View>
          ),
        }}
      />
      <Text variant="meta" style={styles.subtitle} numberOfLines={1} testID="terminal-subtitle">{terminalSubtitle(agent, cols, rows)}</Text>
      {copied ? <Text variant="meta" tone={color.text} style={styles.subtitle} testID="terminal-copied" accessibilityLiveRegion="polite">{copied}</Text> : null}
      <ConnectionBanner />
      {feedError ? <Text variant="secondary" tone={color.want} style={styles.error} testID="terminal-error">Cannot read the terminal: {feedError}</Text> : null}
      <KeyboardAvoidingView style={styles.fill} behavior={Platform.OS === 'ios' ? 'padding' : undefined} keyboardVerticalOffset={Platform.OS === 'ios' ? insets.top + 44 : 0}>
        <View style={styles.terminal}>
          <TerminalView bridge={bridge} testID="terminal-view" />
          {!atBottom ? (
            <Pressable testID="terminal-jump-bottom" onPress={toBottom} accessibilityRole="button" accessibilityLabel="Jump to the newest output" style={({ pressed }) => [styles.jump, pressed && styles.pressed]}>
              <Text variant="meta" tone={color.text}>↓ end</Text>
            </Pressable>
          ) : null}
        </View>
        <TerminalInput sync={sync} agentId={agentId} paneId={agent.pane_id} />
      </KeyboardAvoidingView>
    </View>
  );
}

/** The key row and the input bar, or the read-only line. */
/**
 * Uploads picked files into a pane (within the computer's cap) and resolves to their quoted paths,
 * for the input line. Shared upload code with Chat: `HomeClient.upload`.
 */
export async function attachToPane(
  sync: HomeSync,
  paneId: string,
  source: PickSource,
  onStatus: (status: string | null) => void,
  pick: typeof pickFiles = pickFiles,
): Promise<string> {
  const picked = await pick(source);
  if (!picked.length) return '';
  const { pending, notice } = addPicked([], picked, sync.getState().whoami?.attachment_max_mb);
  const paths: string[] = [];
  for (const file of pending) {
    const api = sync.api;
    if (!api) throw new Error('not connected');
    onStatus(`Uploading ${file.name}…`);
    const up = await api.upload(`/panes/${encodeURIComponent(paneId)}/attachments`, file, (sent, total) => {
      onStatus(`Uploading ${file.name}: ${total ? Math.round((sent / total) * 100) : 0} % of ${sizeText(total || file.size || 0)}`);
    });
    paths.push(quotePath(up.path));
  }
  onStatus(notice);
  return paths.join(' ');
}

function TerminalInput({ sync, agentId, paneId }: { sync: HomeSync; agentId: string; paneId: string }) {
  const status = useSyncSelector(sync, selectStatus);
  const known = useSyncSelector(sync, selectAllowed);
  // The grant may have changed on the computer since the app connected: ask again on open.
  const [fresh, setFresh] = useState<boolean | null>(null);
  useEffect(() => {
    let live = true;
    sync.api?.whoami().then((w) => live && setFresh(w.allow_terminal_input), () => {});
    return () => {
      live = false;
    };
  }, [sync]);
  const allowed = fresh ?? known ?? false;
  const live = status === 'live';
  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const confirmedAt = useRef<number | null>(null);
  const [choosing, setChoosing] = useState(false);
  const [attachStatus, setAttachStatus] = useState<string | null>(null);
  const [uploading, setUploading] = useState(false);
  // The sheet closes itself and calls this once it is gone (AttachSheet).
  const attach = (source: PickSource) => {
    setError(null);
    setUploading(true);
    attachToPane(sync, paneId, source, setAttachStatus)
      .then((paths) => {
        if (paths) setText((t) => (t && !t.endsWith(' ') ? `${t} ${paths}` : `${t}${paths}`));
      }, (e) => {
        setAttachStatus(null);
        setError(errorText(e));
      })
      .finally(() => setUploading(false));
  };
  const keys = useMemo(
    () => new KeySender((data) => {
      const api = sync.api;
      if (!api) return Promise.reject(new Error('not connected'));
      return api.cmd(keysCommand(agentId, data), { requestId: freshRequestId() });
    }, setError),
    [sync, agentId],
  );

  if (!allowed) {
    return (
      <Text variant="secondary" style={styles.readonly} testID="terminal-readonly">
        Read only. {terminalInputHint('Typing here')}
      </Text>
    );
  }

  const press = (data: string) => {
    if (!live) return;
    if (data === CTRL_C && needsInterruptConfirm(confirmedAt.current, Date.now())) {
      setConfirming(true);
      return;
    }
    keys.press(data);
  };
  const interrupt = () => {
    confirmedAt.current = Date.now();
    setConfirming(false);
    keys.press(CTRL_C);
  };
  const submit = () => {
    // One line in flight: a second Send on a slow link would type it twice.
    if (!live || sending) return;
    const api = sync.api;
    if (!api) return;
    setSending(true);
    setError(null);
    api.cmd(lineCommand(agentId, text), { requestId: freshRequestId() })
      .then(() => setText(''), (e) => setError(errorText(e)))
      .finally(() => setSending(false));
  };

  return (
    <View style={styles.input} testID="terminal-input-area">
      {confirming ? (
        <View style={styles.confirm} testID="terminal-interrupt-confirm">
          <Text variant="secondary" tone={color.text} style={styles.confirmText}>Interrupt the agent? Ctrl+C stops what it is doing.</Text>
          <Pressable testID="terminal-interrupt-yes" onPress={interrupt} accessibilityRole="button" style={({ pressed }) => [styles.confirmButton, pressed && styles.pressed]}>
            <Text tone={color.bad}>Interrupt</Text>
          </Pressable>
          <Pressable testID="terminal-interrupt-no" onPress={() => setConfirming(false)} accessibilityRole="button" style={({ pressed }) => [styles.confirmButton, pressed && styles.pressed]}>
            <Text tone={color.text2}>Cancel</Text>
          </Pressable>
        </View>
      ) : null}
      {/* Taps on keys keep the keyboard up. */}
      <ScrollView horizontal keyboardShouldPersistTaps="always" showsHorizontalScrollIndicator={false} contentContainerStyle={styles.keys} testID="terminal-keys">
        {TERMINAL_KEYS.map((key) => (
          <Pressable
            key={key.id}
            testID={`terminal-key-${key.id}`}
            onPress={() => press(key.data)}
            disabled={!live}
            accessibilityRole="button"
            accessibilityLabel={key.name}
            style={({ pressed }) => [styles.key, pressed && styles.keyPressed, !live && styles.off]}
          >
            <Text style={styles.keyLabel}>{key.label}</Text>
          </Pressable>
        ))}
      </ScrollView>
      <AttachSheet visible={choosing} onClose={() => setChoosing(false)} onPick={attach} testID="terminal-attach-sheet" />
      {attachStatus ? <Text variant="secondary" tone={color.faint} testID="terminal-attach-status">{attachStatus}</Text> : null}
      <View style={styles.bar}>
        <AttachButton testID="terminal-attach" disabled={!live || uploading} onPress={() => setChoosing(true)} />
        <TextInput
          testID="terminal-input"
          value={text}
          onChangeText={setText}
          placeholder="Type a line…"
          placeholderTextColor={color.faint}
          editable={live}
          // Terminal text: no capitals, corrections, smart quotes or dashes the agent would get verbatim.
          autoCapitalize="none"
          autoCorrect={false}
          spellCheck={false}
          autoComplete="off"
          keyboardType={Platform.OS === 'ios' ? 'ascii-capable' : 'default'}
          returnKeyType="send"
          enterKeyHint="send"
          submitBehavior="submit"
          onSubmitEditing={submit}
          accessibilityLabel="Type into the terminal"
          style={styles.field}
        />
        <Pressable testID="terminal-send" onPress={submit} disabled={!live || sending} accessibilityRole="button" accessibilityLabel="Send the line and Enter" hitSlop={6} style={({ pressed }) => [styles.send, pressed && styles.pressed, (!live || sending) && styles.off]}>
          <Text tone={color.onLight} style={styles.sendLabel}>⏎</Text>
        </Pressable>
      </View>
      {error ? <Text variant="secondary" tone={color.bad} testID="terminal-send-error">{error}</Text> : null}
    </View>
  );
}

const styles = StyleSheet.create({
  headerActions: { flexDirection: 'row', alignItems: 'center', gap: space.l },
  fill: { flex: 1, backgroundColor: color.bg1 },
  wake: { paddingHorizontal: space.l, gap: space.s },
  subtitle: { paddingHorizontal: space.l, paddingVertical: space.xs, backgroundColor: color.bg },
  error: { paddingHorizontal: space.l, paddingVertical: space.xs },
  terminal: { flex: 1, backgroundColor: color.bg, borderTopWidth: StyleSheet.hairlineWidth, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: color.line2 },
  follow: { flexDirection: 'row', alignItems: 'center', gap: space.xs, minHeight: size.target - 8 },
  dot: { width: 7, height: 7, borderRadius: radius.pill, borderWidth: 1, borderColor: color.faint },
  dotOn: { backgroundColor: color.text, borderColor: color.text },
  jump: { position: 'absolute', right: space.m, bottom: space.m, paddingHorizontal: space.m, minHeight: 36, justifyContent: 'center', borderRadius: radius.pill, backgroundColor: color.bg3, borderWidth: 1, borderColor: color.line3 },
  readonly: { margin: space.m, padding: space.m, borderRadius: radius.row, borderWidth: 1, borderColor: color.line2 },
  input: { backgroundColor: color.bg, paddingHorizontal: space.m, paddingTop: space.s, paddingBottom: space.s, gap: space.s },
  confirm: { flexDirection: 'row', alignItems: 'center', gap: space.s, padding: space.s, borderRadius: radius.row, backgroundColor: color.bg3 },
  confirmText: { flex: 1 },
  confirmButton: { minHeight: 36, paddingHorizontal: space.m, justifyContent: 'center' },
  keys: { gap: 6 },
  key: { minWidth: size.target, minHeight: 40, paddingHorizontal: 10, alignItems: 'center', justifyContent: 'center', borderRadius: radius.row, borderWidth: 1, borderColor: color.line3, backgroundColor: color.bg2 },
  keyPressed: { backgroundColor: color.bg3 },
  keyLabel: { fontFamily: font.mono, fontSize: 14, color: color.text2 },
  bar: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  field: { flex: 1, minHeight: size.target - 4, paddingHorizontal: space.m, borderRadius: radius.row, borderWidth: 1, borderColor: color.line3, backgroundColor: color.bg2, color: color.text, fontSize: 16, fontFamily: font.mono },
  send: { width: size.target - 4, height: size.target - 4, borderRadius: radius.pill, backgroundColor: color.text, alignItems: 'center', justifyContent: 'center' },
  sendLabel: { fontSize: 18 },
  pressed: { opacity: 0.7 },
  off: { opacity: 0.45 },
});
