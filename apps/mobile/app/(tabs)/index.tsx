/*
 * Inbox (app-design, "Inbox", "Homes"): the briefs of every paired home that
 * need the user in one list, blocking first, a plan's briefs stacked under its
 * head, each answerable in place through its own home and labelled with that
 * home when several are paired; Updates holds fyi briefs and what left the
 * inbox. `/?brief=<id>&home=<id>` (a chat thread's inline brief card) opens
 * that brief.
 */
import { useLocalSearchParams, useRouter } from 'expo-router';
import { useEffect, useMemo, useState } from 'react';
import { View } from 'react-native';

import { Chip, ChipRow } from '@/components/Chip';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { TabScreen } from '@/components/TabScreen';
import { useHomes } from '@/homes';
import { ConnectionProvider, useConnection } from '@/homes/connection';
import type { Home } from '@/homes/store';
import { InboxAcross } from '@/inbox/BriefCard';
import { updatesCountAcross, useInboxHomes, useInboxItems } from '@/inbox/hooks';
import { AttentionList, LaterToast, RefusedNotices, SentToast, UpdatesList } from '@/inbox/InboxParts';
import { badgeAcross, badge } from '@/inbox/order';
import { shownBriefs, updatesIds } from '@/inbox/select';
import { useHomeSync, useTicker } from '@/sync/react';

/** A home's toasts, refused notices and attention items, on its own connection. */
function HomeParts({ home, label, part }: { home: Home; label: string | null; part: 'top' | 'attention' | 'updates' }) {
  const sync = useHomeSync(home.id);
  if (!sync) return null;
  return (
    <ConnectionProvider home={home}>
      {part === 'top' ? (
        <>
          <SentToast sync={sync} homeName={label} />
          <LaterToast sync={sync} />
          <RefusedNotices sync={sync} />
        </>
      ) : part === 'attention' ? (
        <AttentionList sync={sync} />
      ) : (
        <View testID={`updates-home-${home.id}`}>
          {label ? <SectionHead>{label}</SectionHead> : null}
          <UpdatesList sync={sync} />
        </View>
      )}
    </ConnectionProvider>
  );
}

export default function InboxScreen() {
  const [segment, setSegment] = useState<'needs' | 'updates'>('needs');
  const { home } = useConnection();
  const { homes } = useHomes();
  const several = homes.length > 1;
  // A home that refused this phone waits for pairing again: its cached briefs stay out.
  const live = useMemo(() => homes.filter((h) => !h.refused), [homes]);
  const all = useInboxHomes();
  const states = useMemo(() => all.filter((h) => live.some((l) => l.id === h.homeId)), [all, live]);
  // "Later" ends by the clock: look again each minute.
  const now = useTicker(true, 60_000);
  const items = useInboxItems(states, now);
  const count = badgeAcross(states.map((h) => badge(shownBriefs(h.state, now))));
  const updates = updatesCountAcross(states);
  const params = useLocalSearchParams<{ brief?: string; home?: string }>();
  const router = useRouter();

  const withUpdates = new Set(states.filter((h) => updatesIds(h.state).length || h.state.departed.length).map((h) => h.homeId));

  // A link to one brief: open it over the Inbox on its own home.
  useEffect(() => {
    if (!params.brief) return;
    const target = params.home ?? home?.id;
    if (!target) return;
    const id = params.brief;
    router.setParams({ brief: undefined, home: undefined });
    router.push({ pathname: '/brief/[id]', params: { id, home: target } });
  }, [params.brief, params.home, home?.id, router]);

  const names = several ? 'your computers' : (home?.name ?? 'your computer');
  return (
    <TabScreen
      title="Inbox"
      testID="screen-inbox"
      chips={
        <ChipRow>
          <Chip label="Needs you" count={count.count || undefined} tone={count.blocking ? 'want' : undefined} selected={segment === 'needs'} onPress={() => setSegment('needs')} testID="inbox-needs" />
          <Chip label="Updates" count={updates || undefined} selected={segment === 'updates'} onPress={() => setSegment('updates')} testID="inbox-updates" />
        </ChipRow>
      }
    >
      {live.map((h) => <HomeParts key={`top-${h.id}`} home={h} label={several ? h.name : null} part="top" />)}
      {segment === 'needs' ? (
        <>
          {items.length ? <InboxAcross homes={live} items={items} /> : <EmptyState testID="empty-inbox" title="Nothing needs you" detail={`Briefs from ${names} show here, blocking first.`} />}
          {live.map((h) => <HomeParts key={`att-${h.id}`} home={h} label={several ? h.name : null} part="attention" />)}
        </>
      ) : updates ? (
        live.filter((h) => withUpdates.has(h.id)).map((h) => <HomeParts key={`upd-${h.id}`} home={h} label={several ? h.name : null} part="updates" />)
      ) : (
        <EmptyState testID="empty-updates" title="No updates" detail="Reports and fyi briefs show here." />
      )}
    </TabScreen>
  );
}
