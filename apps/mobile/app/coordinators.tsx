/*
 * The Coordinator chooser (app-design, "Coordinators everywhere"): the header's Coordinator button
 * opens it when there are several (one per workspace, per home). Each row as on the Plans tab: its
 * state, workspace, unread replies and needs-you count; a tap opens its chat in place of the sheet.
 */
import { useRouter } from 'expo-router';
import { useCallback, useMemo } from 'react';
import { ScrollView, StyleSheet, View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';
import { useHomeChats } from '@/chat/hooks';
import { EmptyState } from '@/components/EmptyState';
import { coordinatorRows, type CoordinatorRow } from '@/plans/coordinators';
import { CoordinatorListRow } from '@/plans/rows';
import { color } from '@/theme/tokens';

export default function CoordinatorsScreen() {
  const router = useRouter();
  const homes = useHomeChats();
  const rows = useMemo(() => coordinatorRows(homes, 'all'), [homes]);
  const open = useCallback((row: CoordinatorRow) => router.replace(chatHref(row.homeId, row.runId)), [router]);
  return (
    <View style={styles.fill} testID="screen-coordinators">
      <ScrollView>
        {rows.length ? (
          <View testID="coordinator-chooser">
            {rows.map((row) => <CoordinatorListRow key={row.key} row={row} onPress={open} onTerminal={null} />)}
          </View>
        ) : (
          <EmptyState testID="empty-coordinators" title="No Coordinator yet" detail="Each workspace with a plan has one; it shows here once the computer lists it." />
        )}
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
});
