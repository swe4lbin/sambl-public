/*
 * Settings, "Notifications on this phone" (docs/mobile/notifications.md): how briefs reach the
 * phone on the free path (no push for a free Apple ID build: Web Push from the Sambl web app on
 * the Home Screen, the banner while this app is open), a link to each home's web app to turn
 * Web Push on, and whether that home's web app on this phone is linked so it is not notified twice.
 * Above it, "Terminal input": whether each home lets this phone type into terminals (whoami) and
 * where on the computer that is switched (ALLOW_TERMINAL_INPUT_PATH).
 */
import { useEffect } from 'react';
import { Linking, ScrollView, StyleSheet, View } from 'react-native';

import { hostOf } from '@/api/client';
import { Button } from '@/components/Button';
import { useHomeChats } from '@/chat/hooks';
import { ListRow, SectionHead } from '@/components/ListRow';
import { ALLOW_TERMINAL_INPUT_PATH } from '@/components/terminal-input';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { homes as defaultStore, useHomes, type HomesStore } from '@/homes';
import { useSyncManager } from '@/sync/react';
import type { SyncState } from '@/sync/types';
import { color, space } from '@/theme/tokens';

const STEPS = [
  'Open the computer\'s address below in Safari, then Share, Add to Home Screen.',
  'Open Sambl from the Home Screen and pair it with a new code (on the computer: Settings, Remote access).',
  'Tap the bell and turn on Notifications on this phone.',
  'In the same sheet, turn on This phone has the Sambl app. Brief cards then offer Open in the app; open one once to link the two.',
];

/** A home's terminal input as Settings says it: on, off, or not known until it answers. */
export function terminalInputState(state: SyncState | undefined): { label: string; status: 'live' | 'waiting' | 'offline' } {
  const allowed = state?.whoami?.allow_terminal_input;
  if (allowed === undefined) return { label: 'Not known until this computer answers', status: 'offline' };
  return allowed ? { label: 'On: this phone can type into terminals', status: 'live' } : { label: 'Off: chat and briefs only', status: 'waiting' };
}

export function SettingsScreen({ store = defaultStore, openUrl = (url: string) => Linking.openURL(url) }: { store?: HomesStore; openUrl?: (url: string) => Promise<unknown> }) {
  const { homes } = useHomes(store);
  const states = useHomeChats();
  // It may have been switched on the computer just now.
  const manager = useSyncManager();
  useEffect(() => {
    for (const sync of manager?.all() ?? []) void sync.refreshWhoami();
  }, [manager]);
  return (
    <ScrollView style={styles.fill} testID="screen-settings">
      <SectionHead>Terminal input</SectionHead>
      <View style={styles.text}>
        <Text>
          With terminal input this phone can type into an agent&apos;s terminal, send lines starting with / or !, attach files
          there, and sleep, wake or kill agents. Chat, briefs and files sent in Chat work without it.
        </Text>
        <Text variant="secondary" tone={color.text2} testID="settings-terminal-path">{ALLOW_TERMINAL_INPUT_PATH}</Text>
      </View>
      {homes.map((home) => {
        const shown = terminalInputState(states.find((h) => h.homeId === home.id)?.state);
        return (
          <ListRow
            key={`terminal-${home.id}`}
            testID={`settings-terminal-${home.name}`}
            title={home.name}
            subtitle={shown.label}
            leading={<StatusMark status={shown.status} label={shown.label} />}
            accessibilityLabel={`${home.name}: terminal input ${shown.label}`}
          />
        );
      })}
      <SectionHead>Notifications on this phone</SectionHead>
      <View style={styles.text}>
        <Text>
          This app is installed with a free Apple ID, so iOS gives it no push notifications. Briefs that need you reach this
          phone as Web Push from the Sambl web app on your Home Screen. Tapping one opens the brief in the web app, which
          offers Open in the app.
        </Text>
        <Text variant="secondary" tone={color.sec}>
          While this app is open, a new brief shows as a banner at the top and on the Inbox badge.
        </Text>
      </View>
      <SectionHead>Turn on Web Push</SectionHead>
      <View style={styles.text}>
        {STEPS.map((step, i) => (
          <Text key={step} variant="secondary" tone={color.text2}>{`${i + 1}. ${step}`}</Text>
        ))}
      </View>
      {homes.map((home) => (
        <ListRow
          key={home.id}
          testID={`notify-home-${home.name}`}
          title={home.name}
          subtitle={home.webDeviceId ? 'Linked' : 'Not linked yet'}
          leading={<StatusMark status={home.webDeviceId ? 'live' : 'waiting'} label={home.webDeviceId ? 'Linked' : 'Not linked'} />}
          trailing={
            <View style={styles.actions}>
              <Button kind="quiet" label="Web app" testID={`notify-open-${home.name}`} onPress={() => void openUrl(home.baseUrl).catch(() => {})} />
              {home.webDeviceId ? <Button kind="plain" label="Unlink" testID={`notify-unlink-${home.name}`} onPress={() => void store.setWebDevice(home.id, null)} /> : null}
            </View>
          }
          accessibilityLabel={`${home.name}, ${hostOf(home.baseUrl)}`}
        />
      ))}
      <Text variant="secondary" tone={color.faint} style={styles.note}>
        While this app is in front, a linked computer holds back the web app&apos;s notifications, so one brief does not
        reach this phone twice. Push to this app itself (APNs) needs the paid Apple Developer Program (ADR-010).
      </Text>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  text: { paddingHorizontal: space.l, paddingBottom: space.m, gap: space.s },
  actions: { flexDirection: 'row', alignItems: 'center', gap: space.xs },
  note: { padding: space.l },
});
