/*
 * `/brief/<id>?home=<home id>`: one brief in full (src/inbox/BriefScreen.tsx),
 * on the given home's connection. The web app's "Open in the app" link,
 * `sambl://brief/<id>?origin=<address>&web_device=<device id>`, lands here too:
 * the address picks the home, and the web device id links the web app on this
 * phone to it (src/notify/links.ts).
 */
import { Stack, useLocalSearchParams } from 'expo-router';
import { useEffect } from 'react';
import { StyleSheet, View } from 'react-native';

import { EmptyState } from '@/components/EmptyState';
import { ConnectionBanner } from '@/components/TabScreen';
import { homes as store, useHomes } from '@/homes';
import { ConnectionProvider } from '@/homes/connection';
import { BriefScreen } from '@/inbox/BriefScreen';
import { homeForBriefLink, webDeviceParam } from '@/notify/links';
import { color } from '@/theme/tokens';

export default function BriefRoute() {
  const { id, home: homeId, origin, web_device: webDevice } = useLocalSearchParams<{ id: string; home?: string; origin?: string; web_device?: string }>();
  const { homes, activeId } = useHomes();
  const home = homeForBriefLink(homes, activeId, { home: homeId, origin });
  const linkId = home?.id;
  const link = webDeviceParam(webDevice);
  useEffect(() => {
    if (linkId && link) void store.setWebDevice(linkId, link);
  }, [linkId, link]);
  return (
    <ConnectionProvider home={home}>
      <Stack.Screen options={{ title: 'Brief', headerBackTitle: 'Inbox' }} />
      <View style={styles.fill}>
        <ConnectionBanner />
        {home ? <BriefScreen id={String(id)} /> : <EmptyState title="Unknown computer" detail="This brief's home is not paired with this app. Pair it from Homes, Pair another computer." />}
      </View>
    </ConnectionProvider>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
});
