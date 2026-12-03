/*
 * The in-app banner (docs/mobile/notifications.md): on the free path the app gets no push, so a
 * brief that arrives while the app is open, or that came while it was away and shows up as it
 * comes back to the front, slides in at the top over every screen. A tap opens the brief (several
 * at once: the Inbox); it leaves by itself after BANNER_MS. The Inbox badge counts them too.
 */
import { usePathname, useRouter } from 'expo-router';
import { useEffect, useRef, useState } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { subscribeAll } from '@/chat/hooks';
import { haptic } from '@/components/feedback';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { useHomes } from '@/homes';
import { isSnoozed } from '@/inbox/select';
import { useSyncManager } from '@/sync/react';
import { color, radius, space } from '@/theme/tokens';
import { ArrivalTracker, bannerText, type Arrival } from './arrivals';

/** How long a banner stays. */
export const BANNER_MS = 8_000;

export function BriefBanner() {
  const manager = useSyncManager();
  const router = useRouter();
  const pathname = usePathname();
  const insets = useSafeAreaInsets();
  const { homes } = useHomes();
  const [shown, setShown] = useState<Arrival[]>([]);
  const path = useRef(pathname);
  path.current = pathname;

  useEffect(() => {
    if (!manager) return;
    const tracker = new ArrivalTracker();
    const look = () => {
      const now = Date.now();
      const arrivals = tracker.look(manager.all().map((sync) => {
        const state = sync.getState();
        return { homeId: state.homeId, briefs: state.data.reads.inbox.data?.briefs ?? null, snoozed: (id: string) => isSnoozed(state, id, now) };
      }));
      // The brief on screen already needs no banner.
      const fresh = arrivals.filter((a) => path.current !== `/brief/${a.brief.id}`);
      if (!fresh.length) return;
      if (fresh.some((a) => a.brief.urgency === 'blocking')) haptic('answer');
      setShown(fresh);
    };
    look();
    return subscribeAll(manager, look);
  }, [manager]);

  useEffect(() => {
    if (!shown.length) return;
    const timer = setTimeout(() => setShown([]), BANNER_MS);
    return () => clearTimeout(timer);
  }, [shown]);

  const first = shown[0];
  if (!first) return null;
  const { text, detail } = bannerText(shown);
  const homeName = homes.length > 1 ? homes.find((h) => h.id === first.homeId)?.name : undefined;
  const open = () => {
    setShown([]);
    if (shown.length === 1) router.push({ pathname: '/brief/[id]', params: { id: first.brief.id, home: first.homeId } });
    else router.navigate('/');
  };
  return (
    <View pointerEvents="box-none" style={[styles.wrap, { top: insets.top + space.s }]}>
      <Pressable
        testID="brief-banner"
        accessibilityRole="button"
        accessibilityLabel={`${text}. ${detail ?? ''} Open`}
        accessibilityLiveRegion="polite"
        onPress={open}
        style={({ pressed }) => [styles.banner, pressed && styles.pressed]}
      >
        <StatusMark status={shown.some((a) => a.brief.urgency === 'blocking') ? 'blocking' : 'soon'} />
        <View style={styles.body}>
          <Text numberOfLines={1}>{text}</Text>
          <Text variant="secondary" tone={color.faint} numberOfLines={1}>{[detail, homeName].filter(Boolean).join(' · ')}</Text>
        </View>
        <Pressable testID="brief-banner-close" accessibilityRole="button" accessibilityLabel="Hide" hitSlop={12} onPress={() => setShown([])} style={styles.close}>
          <Text variant="secondary" tone={color.sec}>✕</Text>
        </Pressable>
      </Pressable>
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { position: 'absolute', left: space.m, right: space.m, zIndex: 10 },
  banner: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: space.m,
    minHeight: 56,
    paddingLeft: space.l,
    paddingRight: space.s,
    paddingVertical: space.s,
    borderRadius: radius.sheet,
    backgroundColor: color.bg3,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: color.line2,
  },
  pressed: { opacity: 0.8 },
  body: { flex: 1, gap: 2 },
  close: { minWidth: 44, minHeight: 44, alignItems: 'center', justifyContent: 'center' },
});
