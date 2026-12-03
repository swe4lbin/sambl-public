/*
 * Lists fed by a home's sync engine. The list selects only ids; each row
 * selects its own object, so a stream event re-renders the rows it touched
 * and nothing else. The Inbox, Chat, Plans and Agents stages build their
 * real rows on this pattern.
 */
import { useRouter } from 'expo-router';
import { memo, useMemo } from 'react';
import { Pressable, View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';

import type { HomeSync } from '@/sync/home-sync';
import { useSyncSelector } from '@/sync/react';
import { briefById, conversationByRun, inboxBriefIds, pendingAnswer, sameItems } from '@/sync/select';
import { ListRow } from './ListRow';
import { StatusMark } from './StatusMark';
import { Text } from './Text';
import { color } from '@/theme/tokens';

const ANSWER_STATE: Record<string, string> = { queued: 'answer waiting', sending: 'answering…', failed: 'answer failed' };

export const BriefRow = memo(function BriefRow({ sync, id }: { sync: HomeSync; id: string }) {
  const select = useMemo(() => briefById(id), [id]);
  const selectPending = useMemo(() => pendingAnswer(id), [id]);
  const brief = useSyncSelector(sync, select);
  const pending = useSyncSelector(sync, selectPending);
  const selectChat = useMemo(() => conversationByRun(brief?.run_id ?? ''), [brief?.run_id]);
  const chat = useSyncSelector(sync, selectChat);
  const router = useRouter();
  if (!brief) return null;
  // The brief's conversation: where the agent that raised it can be asked about it.
  const toChat = chat ? (
    <Pressable testID={`brief-chat-${brief.id}`} accessibilityRole="button" accessibilityLabel="Open its chat" hitSlop={8} onPress={() => router.push(chatHref(sync.getState().homeId, chat.run_id))}>
      <Text variant="secondary" tone={color.text2}>Chat</Text>
    </Pressable>
  ) : null;
  return (
    <ListRow
      testID={`brief-row-${brief.id}`}
      title={brief.title}
      subtitle={[brief.urgency, brief.from].filter(Boolean).join(' · ')}
      leading={<StatusMark status={brief.urgency === 'blocking' ? 'blocking' : brief.urgency === 'soon' ? 'soon' : 'waiting'} />}
      trailing={pending ? <Text variant="meta" tone={pending.state === 'failed' ? color.bad : color.faint}>{ANSWER_STATE[pending.state] ?? pending.state}</Text> : (toChat ?? undefined)}
    />
  );
});

/** The open briefs to the user, most urgent first. Renders nothing while there are none. */
export function BriefList({ sync }: { sync: HomeSync }) {
  const ids = useSyncSelector(sync, inboxBriefIds, sameItems);
  if (ids.length === 0) return null;
  return (
    <View testID="brief-list">
      {ids.map((id) => <BriefRow key={id} sync={sync} id={id} />)}
    </View>
  );
}
