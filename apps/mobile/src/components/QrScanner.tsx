/*
 * The in-app QR scanner for the desktop's pairing code (expo-camera, no paid
 * service). Until there are universal links the system camera opens the PWA,
 * so the app scans itself (ADR-010 section 4). The camera starts only after
 * the user taps "Scan the code", and asks for permission then.
 */
import { CameraView, useCameraPermissions } from 'expo-camera';
import { useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';

import { color, radius, space } from '@/theme/tokens';
import { Button } from './Button';
import { Text } from './Text';

export function QrScanner({ onScan }: { onScan: (data: string) => void }) {
  const [permission, requestPermission] = useCameraPermissions();
  const [on, setOn] = useState(false);
  const last = useRef('');

  if (!on) {
    return <Button kind="quiet" label="Scan the code" testID="pair-scan" onPress={async () => {
      const answer = permission?.granted ? permission : await requestPermission();
      if (answer.granted) setOn(true);
    }} />;
  }
  if (!permission?.granted) {
    return <Text variant="secondary">Camera access is off. Allow it in Settings, or paste the link below.</Text>;
  }
  return (
    <View style={styles.frame}>
      <CameraView
        style={StyleSheet.absoluteFill}
        facing="back"
        barcodeScannerSettings={{ barcodeTypes: ['qr'] }}
        onBarcodeScanned={({ data }) => {
          if (data === last.current) return;
          last.current = data;
          onScan(data);
        }}
      />
      <View style={styles.close}>
        <Button kind="quiet" label="Stop" onPress={() => setOn(false)} />
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  frame: { height: 260, borderRadius: radius.sheet, overflow: 'hidden', backgroundColor: color.bg2 },
  close: { position: 'absolute', right: space.s, bottom: space.s },
});
