// One conversation: /chat/<run>?home=<home id> (deep link `sambl://<home>/chat/<run>`). Outside the
// tabs, so the tab bar hides while the user writes (app-design, "Scroll and keyboard").
import { Stack, useLocalSearchParams, useRouter } from 'expo-router';
import { useMemo } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';

import { conversationTitle } from '@/chat/model';
import { Thread } from '@/chat/Thread';
import { EmptyState } from '@/components/EmptyState';
import { ConnectionBanner } from '@/components/TabScreen';
import { Text } from '@/components/Text';
import { useHomes } from '@/homes';
import { ConnectionProvider } from '@/homes/connection';
import { useHomeSync, useSyncSelector } from '@/sync/react';
import { conversationByRun } from '@/sync/select';
import { paneOfAgent, terminalHref } from '@/terminal/select';
import { color, space } from '@/theme/tokens';

const ROLE: Record<string, string> = { role: 'Coordinator', plan: 'Orchestrator', session: 'Session' };

export default function ChatThreadScreen() {
  const router = useRouter();
  const params = useLocalSearchParams<{ run: string; home?: string }>();
  const { homes, activeId } = useHomes();
  const home = homes.find((h) => h.id === (params.home ?? activeId)) ?? null;
  const sync = useHomeSync(home?.id);
  const runId = String(params.run ?? '');
  const select = useMemo(() => conversationByRun(runId), [runId]);
  const conversation = useSyncSelector(sync, select);
  const role = conversation ? `${ROLE[conversation.kind] ?? ''}${conversation.working ? ' · working…' : ''}${homes.length > 1 && home ? ` · ${home.name}` : ''}` : '';
  const plan = conversation && conversation.kind !== 'role';
  const paneId = useSyncSelector(sync, useMemo(() => paneOfAgent(conversation?.agent_id), [conversation?.agent_id]));
  return (
    <ConnectionProvider home={home}>
      <Stack.Screen
        options={{
          title: conversation ? conversationTitle(conversation) : 'Chat',
          headerBackTitle: 'Chat',
          headerRight: (plan || paneId) && home
            ? () => (
                <View style={styles.links}>
                  {paneId ? (
                    <Pressable testID="chat-open-terminal" accessibilityRole="button" accessibilityLabel="Open the agent's terminal" hitSlop={8} onPress={() => router.push(terminalHref(home.id, paneId))}>
                      <Text tone={color.text2}>Terminal</Text>
                    </Pressable>
                  ) : null}
                  {plan ? (
                    <Pressable testID="chat-open-plan" accessibilityRole="button" accessibilityLabel="Open the plan" hitSlop={8} onPress={() => router.push({ pathname: '/plan/[run]', params: { run: runId, home: home.id } })}>
                      <Text tone={color.text2}>{conversation?.kind === 'session' ? 'Session' : 'Plan'}</Text>
                    </Pressable>
                  ) : null}
                </View>
              )
            : undefined,
        }}
      />
      <View style={styles.fill} testID="screen-chat-thread">
        {role ? <Text variant="meta" style={styles.role} testID="chat-thread-role">{role}</Text> : null}
        <ConnectionBanner />
        {sync && home ? (
          <Thread sync={sync} homeName={home.name} runId={runId} />
        ) : (
          <EmptyState testID="chat-no-home" title="This home is not paired" detail="Pair the computer again to read this conversation." />
        )}
      </View>
    </ConnectionProvider>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  links: { flexDirection: 'row', alignItems: 'center', gap: space.l },
  role: { paddingHorizontal: space.l, paddingVertical: space.xs, backgroundColor: color.bg },
});
