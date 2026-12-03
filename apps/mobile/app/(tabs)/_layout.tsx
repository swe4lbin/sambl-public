/*
 * The four tabs (app-design, "Information architecture"): Inbox (default),
 * Chat, Plans, Agents. The header on every tab root: the brand on the left,
 * the Coordinator shortcut and the home pill on the right. No home → pairing; a
 * home that answered 401 → pairing for that home.
 */
import { Redirect, Tabs, useRouter } from 'expo-router';
import { View, type ColorValue } from 'react-native';

import { ChatTabIcon } from '@/chat/ChatTabIcon';
import { Brand } from '@/components/Logo';
import { HomePill } from '@/components/HomePill';
import { TabIcon, type TabIconName } from '@/components/TabIcon';
import { useHomes } from '@/homes';
import { ConnectionProvider } from '@/homes/connection';
import { useInboxBadge } from '@/inbox/hooks';
import { CoordinatorButton } from '@/plans/CoordinatorButton';
import { useHomeStatuses } from '@/sync/react';
import { color, size, space } from '@/theme/tokens';

function Pill() {
  const router = useRouter();
  const { homes, activeId } = useHomes();
  const statuses = useHomeStatuses();
  return <HomePill homes={homes} activeId={activeId} statuses={statuses} onPress={() => router.push('/homes')} />;
}

/** The Coordinator one tap away on every tab, then the homes. */
function HeaderRight() {
  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: space.s }}>
      <CoordinatorButton />
      <Pill />
    </View>
  );
}

const icon = (name: TabIconName) => ({ color: tint }: { color: ColorValue }) => <TabIcon name={name} color={tint} />;

export default function TabsLayout() {
  const { homes, activeId } = useHomes();
  const active = homes.find((h) => h.id === activeId) ?? null;
  // The Inbox badge: open briefs of every home that need the user; amber when any blocks.
  const badge = useInboxBadge();
  if (!active) return <Redirect href="/pair" />;
  if (active.refused) return <Redirect href={{ pathname: '/pair', params: { home: active.id } }} />;
  return (
    <ConnectionProvider home={active}>
      <Tabs
        screenOptions={{
          headerStyle: { backgroundColor: color.bg, borderBottomWidth: 0, shadowOpacity: 0, elevation: 0 },
          headerTitle: '',
          headerLeft: () => <Brand />,
          headerLeftContainerStyle: { paddingLeft: 16 },
          headerRight: () => <HeaderRight />,
          sceneStyle: { backgroundColor: color.bg1 },
          tabBarStyle: { backgroundColor: color.bg, borderTopColor: color.line2, height: size.tabBar + 8 },
          tabBarActiveTintColor: color.text,
          tabBarInactiveTintColor: color.faint,
          tabBarLabelStyle: { fontSize: 11, fontWeight: '500' },
        }}
      >
        <Tabs.Screen name="index" options={{
            title: 'Inbox',
            tabBarIcon: icon('inbox'),
            tabBarButtonTestID: 'tab-inbox',
            tabBarBadge: badge.count || undefined,
            tabBarBadgeStyle: { backgroundColor: badge.blocking ? color.want : color.bg3, color: badge.blocking ? color.onLight : color.text, fontSize: 11 },
          }} />
        <Tabs.Screen name="chat" options={{ title: 'Chat', tabBarIcon: ({ color: tint }) => <ChatTabIcon color={tint} />, tabBarButtonTestID: 'tab-chat' }} />
        <Tabs.Screen name="plans" options={{ title: 'Plans', tabBarIcon: icon('plans'), tabBarButtonTestID: 'tab-plans' }} />
        <Tabs.Screen name="agents" options={{ title: 'Agents', tabBarIcon: icon('agents'), tabBarButtonTestID: 'tab-agents' }} />
      </Tabs>
    </ConnectionProvider>
  );
}
