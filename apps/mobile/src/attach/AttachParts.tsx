/*
 * Attachments on screen (app-design, "Attachments"): the paperclip button, the sheet that offers
 * Photo library, Camera and Files, the pending files above the field (thumbnails with remove),
 * and a message's attachments in its bubble (images inline, other files as a name row, with
 * upload progress while they go).
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { Image, Platform, Pressable, ScrollView, StyleSheet, View, type ImageStyle, type StyleProp, type ViewStyle } from 'react-native';
import Svg, { Path } from 'react-native-svg';

import { Button } from '@/components/Button';
import { Sheet } from '@/components/Sheet';
import { Text } from '@/components/Text';
import type { HomeSync } from '@/sync/home-sync';
import { color, radius, size, space } from '@/theme/tokens';
import { isImage, sizeText, type LineAttachment, type PickedFile } from './model';
import type { PickSource } from './pick';

export function ClipIcon({ tone = color.sec }: { tone?: string }) {
  return (
    <Svg width={20} height={20} viewBox="0 0 24 24" fill="none">
      <Path
        d="M20.5 11.5l-8.3 8.3a5 5 0 0 1-7.1-7.1l8.6-8.6a3.4 3.4 0 0 1 4.8 4.8l-8.6 8.6a1.7 1.7 0 0 1-2.4-2.4l7.9-7.9"
        stroke={tone}
        strokeWidth={1.6}
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </Svg>
  );
}

export function AttachButton({ onPress, disabled, testID }: { onPress: () => void; disabled?: boolean; testID: string }) {
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      disabled={disabled}
      accessibilityRole="button"
      accessibilityLabel="Attach a photo or file"
      hitSlop={6}
      style={({ pressed }) => [styles.round, pressed && styles.pressed, disabled && styles.off]}
    >
      <ClipIcon />
    </Pressable>
  );
}

const SOURCES: { source: PickSource; label: string }[] = [
  { source: 'library', label: 'Photo library' },
  { source: 'camera', label: 'Camera' },
  { source: 'files', label: 'Files' },
];

/**
 * How long a closed sheet may take to slide away before the picker opens anyway: iOS reports the end
 * with the Modal's onDismiss, Android never does, and a lost onDismiss must not lose the pick.
 */
export const SHEET_GONE_MS = 800;

/**
 * Photo library, Camera, Files. The web build has no camera of its own: the browser's file picker offers it.
 *
 * A pick closes the sheet and calls `onPick` only once the sheet is gone: iOS refuses to present the
 * system picker while the sheet's Modal is still on screen or sliding away (nothing shows and the
 * picker's promise never settles). The web picks at once: a browser opens its file chooser only
 * within the tap.
 */
export function AttachSheet({ visible, onClose, onPick, testID }: { visible: boolean; onClose: () => void; onPick: (source: PickSource) => void; testID: string }) {
  const chosen = useRef<PickSource | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const latest = useRef(onPick);
  latest.current = onPick;
  const gone = useCallback(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    const source = chosen.current;
    chosen.current = null;
    if (source) latest.current(source);
  }, []);
  useEffect(() => () => {
    if (timer.current) clearTimeout(timer.current);
  }, []);
  const choose = (source: PickSource) => {
    if (Platform.OS === 'web') {
      onClose();
      onPick(source);
      return;
    }
    chosen.current = source;
    onClose();
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(gone, SHEET_GONE_MS);
  };
  return (
    <Sheet visible={visible} title="Attach" onClose={onClose} onDismissed={gone} doneLabel="Cancel" testID={testID}>
      <View style={styles.menu}>
        {SOURCES.filter((s) => Platform.OS !== 'web' || s.source !== 'camera').map((s) => (
          <Button key={s.source} label={s.label} testID={`${testID}-${s.source}`} onPress={() => choose(s.source)} />
        ))}
      </View>
    </Sheet>
  );
}

function Thumb({ file, style }: { file: PickedFile; style: ImageStyle & ViewStyle }) {
  if (isImage(file)) return <Image source={{ uri: file.uri }} style={style} resizeMode="cover" accessibilityIgnoresInvertColors />;
  return (
    <View style={[style as StyleProp<ViewStyle>, styles.fileThumb]}>
      <Text variant="meta" tone={color.text2} numberOfLines={1}>{(file.name.split('.').pop() ?? 'file').slice(0, 4).toUpperCase()}</Text>
    </View>
  );
}

/** The files waiting to go with the next message, each with a remove button. */
export function PendingStrip({ files, onRemove, testID }: { files: readonly (PickedFile & { id: string })[]; onRemove: (id: string) => void; testID: string }) {
  if (!files.length) return null;
  return (
    <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.strip} testID={testID} keyboardShouldPersistTaps="always">
      {files.map((file) => (
        <View key={file.id} style={styles.pending} testID={`${testID}-${file.name}`}>
          <Thumb file={file} style={styles.thumb} />
          <Text variant="meta" tone={color.text2} numberOfLines={1} style={styles.pendingName}>
            {file.size !== null ? `${file.name} · ${sizeText(file.size)}` : file.name}
          </Text>
          <Pressable
            testID={`${testID}-remove-${file.name}`}
            onPress={() => onRemove(file.id)}
            accessibilityRole="button"
            accessibilityLabel={`Remove ${file.name}`}
            hitSlop={8}
            style={styles.remove}
          >
            <Text variant="meta" tone={color.text}>×</Text>
          </Pressable>
        </View>
      ))}
    </ScrollView>
  );
}

type Source = { uri: string; headers?: Record<string, string> };

/** An image the home serves (`/app/attachments/...`): native sends the token itself; web fetches the bytes. */
function useHomeImage(sync: HomeSync | null, path: string | null): Source | null {
  const [source, setSource] = useState<Source | null>(null);
  const api = sync?.api ?? null;
  useEffect(() => {
    if (!api || !path) return;
    if (Platform.OS !== 'web') {
      setSource(api.imageSource(path));
      return;
    }
    let live = true;
    let url: string | null = null;
    api.image(path).then(
      (blob) => {
        if (!live) return;
        url = URL.createObjectURL(blob);
        setSource({ uri: url });
      },
      () => {},
    );
    return () => {
      live = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [api, path]);
  return source;
}

function LineImage({ sync, item, testID }: { sync: HomeSync | null; item: LineAttachment; testID: string }) {
  const remote = useHomeImage(sync, item.localUri ? null : item.remotePath);
  const source = item.localUri ? { uri: item.localUri } : remote;
  if (!source) {
    return (
      <View style={[styles.image, styles.fileThumb]} testID={testID}>
        <Text variant="meta" tone={color.faint} numberOfLines={1}>{item.name}</Text>
      </View>
    );
  }
  return <Image testID={testID} source={source} style={styles.image} resizeMode="cover" accessibilityLabel={item.name} accessibilityIgnoresInvertColors />;
}

/** A message's attachments, above its text in the bubble. */
export function LineAttachments({ sync, items, testID }: { sync: HomeSync | null; items: readonly LineAttachment[]; testID: string }) {
  if (!items.length) return null;
  return (
    <View style={styles.lineFiles} testID={testID}>
      {items.map((item) => (
        <View key={item.key} style={styles.lineFile}>
          {item.image ? (
            <LineImage sync={sync} item={item} testID={`${testID}-image-${item.name}`} />
          ) : (
            <View style={styles.fileRow} testID={`${testID}-file-${item.name}`}>
              <ClipIcon tone={color.text2} />
              <Text variant="secondary" tone={color.text} numberOfLines={1} style={styles.fileName}>{item.name}</Text>
            </View>
          )}
          {item.progress !== null && !item.uploaded ? (
            <Text variant="meta" tone={color.faint} testID={`${testID}-progress-${item.name}`}>
              Uploading {Math.round(item.progress * 100)} %
            </Text>
          ) : null}
        </View>
      ))}
    </View>
  );
}

const styles = StyleSheet.create({
  round: { width: size.target - 4, height: size.target - 4, borderRadius: radius.pill, alignItems: 'center', justifyContent: 'center' },
  pressed: { opacity: 0.7 },
  off: { opacity: 0.45 },
  menu: { gap: space.s },
  strip: { gap: space.s, paddingHorizontal: space.xs },
  pending: { width: 96, gap: 2 },
  thumb: { width: 96, height: 72, borderRadius: radius.row, backgroundColor: color.bg3 },
  fileThumb: { alignItems: 'center', justifyContent: 'center', borderWidth: 1, borderColor: color.line3, backgroundColor: color.bg2 },
  pendingName: { fontSize: 11 },
  remove: {
    position: 'absolute',
    top: 4,
    right: 4,
    width: 22,
    height: 22,
    borderRadius: radius.pill,
    alignItems: 'center',
    justifyContent: 'center',
    backgroundColor: color.bg,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: color.line3,
  },
  lineFiles: { gap: space.xs, paddingBottom: space.xs },
  lineFile: { gap: 2 },
  image: { width: 220, height: 165, borderRadius: radius.row, backgroundColor: color.bg2 },
  fileRow: { flexDirection: 'row', alignItems: 'center', gap: space.xs, maxWidth: 240 },
  fileName: { flexShrink: 1 },
});
