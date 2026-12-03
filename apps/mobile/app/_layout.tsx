import { DarkTheme, Stack, ThemeProvider } from 'expo-router';
import * as SplashScreen from 'expo-splash-screen';
import { StatusBar } from 'expo-status-bar';
import { useEffect } from 'react';

import { watchFailures } from '@/components/feedback';
import { homes, useHomes } from '@/homes';
import { BriefBanner } from '@/notify/BriefBanner';
import { startPresence } from '@/notify/presence';
import { syncManager } from '@/sync';
import { appLifecycle } from '@/sync/platform';
import { SyncContext, useSyncReady } from '@/sync/react';
import { color } from '@/theme/tokens';

void SplashScreen.preventAutoHideAsync().catch(() => {});

const theme = {
  ...DarkTheme,
  colors: { ...DarkTheme.colors, primary: color.accent, background: color.bg1, card: color.bg, text: color.text, border: color.line2, notification: color.want },
};

export default function RootLayout() {
  const { loaded } = useHomes();
  // The splash stays until the homes and their cached state are read, so the first frame shows them.
  const ready = useSyncReady(syncManager) && loaded;
  useEffect(() => {
    if (ready) void SplashScreen.hideAsync().catch(() => {});
  }, [ready]);
  // A light buzz when the daemon refuses something sent from this phone.
  useEffect(() => (ready ? watchFailures(syncManager) : undefined), [ready]);
  // While in front, the web app on this phone gets no Web Push from linked homes (src/notify/presence.ts).
  useEffect(() => (ready ? startPresence({ homes, manager: syncManager, lifecycle: appLifecycle }) : undefined), [ready]);
  if (!ready) return null;
  return (
    <SyncContext.Provider value={syncManager}>
      <ThemeProvider value={theme}>
        <StatusBar style="light" />
        <Stack screenOptions={{ headerStyle: { backgroundColor: color.bg }, headerTintColor: color.text, contentStyle: { backgroundColor: color.bg1 } }}>
          <Stack.Screen name="(tabs)" options={{ headerShown: false }} />
          <Stack.Screen name="pair" options={{ title: 'Pair', headerShown: false }} />
          <Stack.Screen name="homes" options={{ title: 'Homes', presentation: 'modal' }} />
          <Stack.Screen name="new-plan" options={{ title: 'New plan', presentation: 'modal' }} />
          <Stack.Screen name="coordinators" options={{ title: 'Coordinators', presentation: 'modal' }} />
          <Stack.Screen name="settings" options={{ title: 'Settings' }} />
          <Stack.Screen name="design" options={{ title: 'Design system' }} />
          <Stack.Screen name="chat/[run]" options={{ title: 'Chat' }} />
          <Stack.Screen name="plan/[run]" options={{ title: 'Plan' }} />
          <Stack.Screen name="plan/[run]/step/[stage]" options={{ title: 'Step' }} />
          <Stack.Screen name="check/[id]" options={{ title: 'Check' }} />
          <Stack.Screen name="pane/[id]" options={{ title: 'Terminal' }} />
        </Stack>
        <BriefBanner />
      </ThemeProvider>
    </SyncContext.Provider>
  );
}
