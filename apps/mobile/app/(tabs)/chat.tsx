// Chat: every home's Coordinators pinned in a section on top, whatever the filter; then the plan
// orchestrators and sessions by the newest line (app-design, "Chat"). The plan filter (a button
// opening a search sheet, under the Coordinators) narrows that list to one plan (its orchestrator
// and its subplans'); the choice is kept.
import { View } from 'react-native';

import { ChatFilter } from '@/chat/ChatFilter';
import { ConversationList } from '@/chat/ConversationList';
import { useFilteredChatList } from '@/chat/hooks';
import { ALL_CHATS } from '@/chat/model';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { TabScreen } from '@/components/TabScreen';
import { useConnection } from '@/homes/connection';
import { useTicker } from '@/sync/react';

export default function ChatScreen() {
  const { home } = useConnection();
  const { coordinators, entries, filters, filter, setFilter, homes, allUnread } = useFilteredChatList();
  // Row times ("14:02", "Yesterday") move on at least each minute.
  const now = useTicker(true, 60_000);
  return (
    <TabScreen
      title="Chat"
      testID="screen-chat"
      chips={
        <>
          {coordinators.length ? (
            <View testID="chat-coordinators">
              <SectionHead>{coordinators.length === 1 ? 'Coordinator' : 'Coordinators'}</SectionHead>
              <ConversationList entries={coordinators} showHome={homes > 1} now={now} testID="chat-coordinator-list" />
            </View>
          ) : null}
          {filters.length ? <ChatFilter filters={filters} filter={filter} allUnread={allUnread} homes={homes} onChange={setFilter} /> : null}
        </>
      }
    >
      {entries.length ? (
        <ConversationList entries={entries} showHome={homes > 1} now={now} />
      ) : filter !== ALL_CHATS ? (
        <EmptyState testID="empty-chat-plan" title="No conversations for this plan" detail="Its orchestrator's chat shows here once the plan has one." />
      ) : coordinators.length ? null : (
        <EmptyState testID="empty-chat" title="No conversations yet" detail={`The Coordinator and the plan orchestrators of ${home?.name ?? 'your computer'} show here.`} />
      )}
    </TabScreen>
  );
}
