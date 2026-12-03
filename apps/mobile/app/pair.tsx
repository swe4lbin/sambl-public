/*
 * Pairing (app-design, "Pairing"): scan the desktop's code, or paste its link
 * (or type the address and the code). Deep link:
 * sambl://pair?url=<address>&code=<code>. With `home=<id>` it pairs that home
 * again after a 401.
 */
import { useLocalSearchParams, useRouter } from 'expo-router';
import { useEffect, useRef, useState } from 'react';
import { Platform, ScrollView, StyleSheet, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { Banner } from '@/components/Banner';
import { Button } from '@/components/Button';
import { Brand } from '@/components/Logo';
import { QrScanner } from '@/components/QrScanner';
import { Text } from '@/components/Text';
import { TextField } from '@/components/TextField';
import { homes as store, useHomes } from '@/homes';
import { pairWithHome, PairingError } from '@/homes/pairing';
import { parsePairInput } from '@/homes/pair-link';
import { color, space } from '@/theme/tokens';

const DEVICE_NAME = Platform.OS === 'web' ? 'Sambl web (test)' : 'iPhone';

export default function PairScreen() {
  const router = useRouter();
  const insets = useSafeAreaInsets();
  const params = useLocalSearchParams<{ home?: string; url?: string; code?: string }>();
  const { homes, activeId } = useHomes();
  const again = homes.find((h) => h.id === params.home);
  // Where Cancel goes: the active home when it works, else any other working one.
  const other = [homes.find((h) => h.id === activeId), ...homes].find((h) => h && !h.refused && h.id !== again?.id);
  const [link, setLink] = useState(params.code ?? '');
  const [address, setAddress] = useState(params.url ?? again?.baseUrl ?? '');
  const [deviceName, setDeviceName] = useState(DEVICE_NAME);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<PairingError | null>(null);
  const autoTried = useRef(false);

  const submit = async (linkValue = link, addressValue = address) => {
    setBusy(true);
    setError(null);
    try {
      await pairWithHome({ link: linkValue, address: addressValue, deviceName, homeName: again?.name }, store);
      // Back to the tabs already in the stack (from the Homes sheet), or to fresh ones.
      router.dismissTo('/');
    } catch (e) {
      setError(e instanceof PairingError ? e : new PairingError(e instanceof Error ? e.message : String(e)));
    } finally {
      setBusy(false);
    }
  };

  // A deep link with both address and code pairs at once.
  useEffect(() => {
    if (autoTried.current || !params.url || !params.code) return;
    autoTried.current = true;
    void submit(params.code, params.url);
  }, [params.url, params.code]);

  const onLinkChange = (text: string) => {
    setLink(text);
    const parsed = parsePairInput(text);
    if (parsed?.baseUrl) setAddress(parsed.baseUrl);
  };

  const onScan = (data: string) => {
    const parsed = parsePairInput(data);
    if (!parsed) return setError(new PairingError('That code is not a Sambl pairing link.', 'link'));
    setLink(data);
    if (parsed.baseUrl) setAddress(parsed.baseUrl);
    void submit(data, parsed.baseUrl ?? address);
  };

  return (
    <View style={[styles.fill, { paddingTop: insets.top }]} testID="screen-pair">
      {again ? (
        <Banner testID="banner-refused" status="blocking" text={`${again.name} unpaired this phone`} detail="Pair again with a new code from the computer." />
      ) : null}
      <ScrollView contentContainerStyle={[styles.content, { paddingBottom: insets.bottom + space.xxl }]} keyboardShouldPersistTaps="handled">
        <View style={styles.brand}><Brand size={28} /></View>
        <Text variant="largeTitle" accessibilityRole="header">{again ? `Pair ${again.name} again` : 'Pair with a computer'}</Text>
        <Text variant="secondary">
          On the computer: Settings, Remote access, Pair a phone (or run sambl remote pair). Scan its code, or paste its link here.
        </Text>
        <QrScanner onScan={onScan} />
        <TextField
          label="Pairing link or code"
          placeholder="https://desk.example.ts.net/?pair=…"
          value={link}
          onChangeText={onLinkChange}
          invalid={error?.field === 'link'}
          mono
          testID="pair-link"
          returnKeyType="next"
        />
        <TextField
          label="Computer address"
          placeholder="desk.example.ts.net"
          value={address}
          onChangeText={setAddress}
          invalid={error?.field === 'address'}
          note="Filled in from the link. Needed when you type only the code."
          keyboardType="url"
          mono
          testID="pair-address"
        />
        <TextField label="This phone's name on the computer" value={deviceName} onChangeText={setDeviceName} testID="pair-device-name" />
        {error ? <Text variant="secondary" tone={color.bad} testID="pair-error" accessibilityRole="alert">{error.message}</Text> : null}
        <Button kind="primary" label={busy ? 'Pairing…' : 'Pair'} busy={busy} disabled={!link.trim()} onPress={() => void submit()} testID="pair-submit" />
        <Text variant="secondary" tone={color.faint}>Needs Tailscale on this phone, connected to the same tailnet as the computer.</Text>
        {other ? (
          <Button kind="plain" label={again ? `Use ${other.name} instead` : 'Cancel'} onPress={async () => {
            await store.setActive(other.id);
            router.dismissTo('/');
          }} testID="pair-cancel" />
        ) : null}
        {again ? (
          <Button kind="danger" label={`Forget ${again.name}`} onPress={async () => {
            await store.remove(again.id);
            router.dismissTo('/');
          }} testID="pair-forget" />
        ) : null}
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  content: { padding: space.xl, gap: space.l, maxWidth: 560, width: '100%', alignSelf: 'center' },
  brand: { paddingTop: space.xl, paddingBottom: space.s },
});
