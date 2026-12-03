import { type ReactNode, useEffect, useRef } from 'react';
import { RefreshControl, ScrollView, StyleSheet, View } from 'react-native';

import { useHomes } from '@/homes';
import { useConnection } from '@/homes/connection';
import { useSyncSelector, useTicker } from '@/sync/react';
import { BACK_ONLINE_MS, connectionLine } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { color, space } from '@/theme/tokens';
import { Banner } from './Banner';
import { Text } from './Text';

const selectLine = (s: SyncState) => s;
const sameLine = (a: SyncState, b: SyncState) => a.status === b.status && a.since === b.since && a.retryAt === b.retryAt && a.data.liveAt === b.data.liveAt && a.error === b.error;

/**
 * The connection line under the header (app-design, "Offline and
 * reconnecting"): nothing while live or for a blip under 2 s, then what is
 * wrong and how old the data on screen is; "Back online" for 1 s after.
 */
export function ConnectionBanner() {
  const { home, sync, retry } = useConnection();
  const state = useSyncSelector(sync, selectLine, sameLine);
  // A line was shown for the outage: "Back online" follows it, a blip gets neither.
  const shownDown = useRef(false);
  const live = state.status === 'live';
  const ticking = state.status === 'connecting' || state.status === 'reconnecting' || (live && shownDown.current);
  const now = Math.max(useTicker(ticking, 500), Date.now());
  const line = home && sync ? connectionLine(state, home.name, now, shownDown.current) : null;
  useEffect(() => {
    if (!live && line) shownDown.current = true;
    if (live && now - state.since >= BACK_ONLINE_MS) shownDown.current = false;
  });
  if (!line) return null;
  return <Banner testID={line.testID} status={line.mark} text={line.text} detail={line.detail} action={line.retry ? { label: 'Retry', onPress: retry } : undefined} />;
}

/**
 * A tab root: large title (with an optional action at its right), an optional chip row, the
 * connection line, then the content. When the only home runs an older Sambl the connection line
 * says so and the content (empty lists, actions it cannot do) is left out; with several homes the
 * tab keeps showing the others'.
 */
export function TabScreen({ title, action, chips, children, testID }: { title: string; action?: ReactNode; chips?: ReactNode; children: ReactNode; testID?: string }) {
  const { status, retry } = useConnection();
  const { homes } = useHomes();
  const outdated = status === 'outdated' && homes.length <= 1;
  return (
    <View testID={testID} style={styles.fill}>
      <ConnectionBanner />
      <ScrollView
        contentContainerStyle={styles.content}
        refreshControl={<RefreshControl refreshing={false} onRefresh={retry} tintColor={color.sec} enabled={status !== 'refused'} />}
      >
        <View style={styles.titleRow}>
          <Text variant="largeTitle" accessibilityRole="header" style={styles.title}>{title}</Text>
          {!outdated && action}
        </View>
        {!outdated && chips}
        {!outdated && children}
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  content: { paddingBottom: space.xxl },
  titleRow: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingRight: space.l },
  title: { flexShrink: 1, paddingHorizontal: space.l, paddingTop: space.s },
});
