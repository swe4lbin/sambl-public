/*
 * A brief's image block, fetched from `/briefs/<id>/images/<n>` with the
 * device token (app-design, "Body blocks in the sheet"). Native `<Image>`
 * sends the Bearer header itself; a browser image cannot, so the web build
 * fetches the bytes with the token and shows an object URL. Shown fitted;
 * a tap opens it full screen, where two fingers zoom up to 5× (the iOS
 * scroll view's own pinch zoom; double tap goes back to fit) and Close or a
 * tap at fit closes it.
 */
import { useEffect, useRef, useState } from 'react';
import { Image, Modal, Platform, Pressable, ScrollView, StyleSheet, View, type ScrollViewInstance } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { Text } from '@/components/Text';
import type { HomeSync } from '@/sync/home-sync';
import { color, radius, space } from '@/theme/tokens';

type Source = { uri: string; headers?: Record<string, string> };

function useImageSource(sync: HomeSync | null, briefId: string, n: number): { source: Source | null; error: string | null } {
  const [state, setState] = useState<{ source: Source | null; error: string | null }>({ source: null, error: null });
  const api = sync?.api ?? null;
  useEffect(() => {
    if (!api) return;
    if (Platform.OS !== 'web') {
      setState({ source: api.briefImageSource(briefId, n), error: null });
      return;
    }
    let live = true;
    let url: string | null = null;
    api.briefImage(briefId, n).then(
      (blob) => {
        if (!live) return;
        url = URL.createObjectURL(blob);
        setState({ source: { uri: url }, error: null });
      },
      (e: unknown) => live && setState({ source: null, error: e instanceof Error ? e.message : String(e) }),
    );
    return () => {
      live = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [api, briefId, n]);
  return state;
}

export function BriefImage({ sync, briefId, n, alt }: { sync: HomeSync | null; briefId: string; n: number; alt?: string | null }) {
  const { source, error } = useImageSource(sync, briefId, n);
  const [ratio, setRatio] = useState(16 / 10);
  const [full, setFull] = useState(false);
  const label = alt || `Image ${n + 1}`;
  if (error || !source) {
    return (
      <View testID={`brief-image-${n}`} style={[styles.frame, styles.placeholder]}>
        <Text variant="secondary" tone={color.faint}>{error ? `${label}: couldn't load (${error})` : `${label}…`}</Text>
      </View>
    );
  }
  return (
    <>
      <Pressable testID={`brief-image-${n}`} accessibilityRole="imagebutton" accessibilityLabel={label} onPress={() => setFull(true)} style={styles.frame}>
        <Image
          source={source}
          style={[styles.image, { aspectRatio: ratio }]}
          resizeMode="contain"
          onLoad={(e) => {
            const { width, height } = e.nativeEvent.source ?? {};
            if (width && height) setRatio(width / height);
          }}
          testID={`brief-image-loaded-${n}`}
        />
      </Pressable>
      {alt ? <Text variant="meta">{alt}</Text> : null}
      <Modal visible={full} transparent animationType="fade" onRequestClose={() => setFull(false)}>
        <ZoomView source={source} label={label} onClose={() => setFull(false)} />
      </Modal>
    </>
  );
}

/** Largest pinch zoom of a brief image. */
export const MAX_ZOOM = 5;
const DOUBLE_TAP_MS = 280;

/** The full-screen image: pinch to zoom (iOS scroll view zoom), double tap to fit, Close. */
export function ZoomView({ source, label, onClose }: { source: Source; label: string; onClose: () => void }) {
  const insets = useSafeAreaInsets();
  const scroll = useRef<ScrollViewInstance>(null);
  const zoom = useRef(1);
  const lastTap = useRef(0);
  const onTap = () => {
    const now = Date.now();
    if (now - lastTap.current < DOUBLE_TAP_MS) {
      lastTap.current = 0;
      // Back to fit.
      scroll.current?.scrollResponderZoomTo({ x: 0, y: 0, width: 10_000, height: 10_000, animated: true });
      zoom.current = 1;
      return;
    }
    lastTap.current = now;
    setTimeout(() => {
      // A single tap at fit closes; zoomed in, taps do nothing (the fingers are reading).
      if (lastTap.current === now && zoom.current <= 1.01) onClose();
    }, DOUBLE_TAP_MS);
  };
  return (
    <View style={styles.full} testID="brief-image-full">
      <ScrollView
        ref={scroll}
        style={styles.fill}
        contentContainerStyle={styles.zoomContent}
        maximumZoomScale={MAX_ZOOM}
        minimumZoomScale={1}
        bouncesZoom
        centerContent
        showsHorizontalScrollIndicator={false}
        showsVerticalScrollIndicator={false}
        onScroll={(e) => {
          zoom.current = e.nativeEvent.zoomScale ?? 1;
        }}
        scrollEventThrottle={64}
        testID="brief-image-zoom"
      >
        <Pressable style={styles.fill} onPress={onTap} accessibilityLabel={label} accessibilityHint="Pinch to zoom, double tap to fit">
          <Image source={source} style={styles.fullImage} resizeMode="contain" />
        </Pressable>
      </ScrollView>
      <Pressable style={[styles.close, { top: insets.top + space.s }]} onPress={onClose} accessibilityRole="button" accessibilityLabel="Close image" testID="brief-image-close" hitSlop={8}>
        <Text tone={color.text}>Close</Text>
      </Pressable>
    </View>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1 },
  zoomContent: { flexGrow: 1 },
  close: { position: 'absolute', right: space.l, paddingHorizontal: space.m, paddingVertical: space.xs, borderRadius: radius.pill, backgroundColor: 'rgba(0,0,0,0.6)' },
  frame: { borderRadius: radius.row, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line2, overflow: 'hidden', backgroundColor: color.bg },
  placeholder: { padding: space.l, minHeight: 80, justifyContent: 'center' },
  image: { width: '100%' },
  full: { flex: 1, backgroundColor: '#000', justifyContent: 'center' },
  fullImage: { width: '100%', height: '100%' },
});
