import type { ReactNode } from 'react';
import { KeyboardAvoidingView, Modal, Platform, Pressable, StyleSheet, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { color, radius, space } from '@/theme/tokens';
import { Button } from './Button';
import { Text } from './Text';

export interface SheetProps {
  visible: boolean;
  title: string;
  onClose: () => void;
  children: ReactNode;
  /** The header's right action; "Done" closes by default. */
  doneLabel?: string;
  /** A fixed tall sheet whose content fills it edge to edge (a search with a long list). */
  tall?: boolean;
  /** iOS: the sheet has finished sliding away (Modal onDismiss); another view controller can show now. */
  onDismissed?: () => void;
  testID?: string;
}

/**
 * A bottom sheet over a scrim: grabber, title row with Done, content. Tapping
 * the scrim closes it. Screens that are sheets in the navigation (Homes) use
 * the router's modal presentation instead; this is for sheets inside a screen
 * (rename, a brief's details).
 */
export function Sheet({ visible, title, onClose, children, doneLabel = 'Done', tall, onDismissed, testID }: SheetProps) {
  const insets = useSafeAreaInsets();
  return (
    <Modal visible={visible} transparent animationType="slide" onRequestClose={onClose} onDismiss={onDismissed}>
      <KeyboardAvoidingView behavior={Platform.OS === 'ios' ? 'padding' : undefined} style={styles.fill}>
        <Pressable style={styles.scrim} onPress={onClose} accessibilityLabel="Close" accessibilityRole="button" />
        <View testID={testID} style={[styles.sheet, tall && styles.tall, { paddingBottom: tall ? insets.bottom : insets.bottom + space.l }]} accessibilityViewIsModal>
          <View style={styles.grabber} />
          <View style={styles.head}>
            <Text variant="title" accessibilityRole="header">{title}</Text>
            <Button kind="plain" label={doneLabel} onPress={onClose} />
          </View>
          <View style={tall ? styles.fullBody : styles.body}>{children}</View>
        </View>
      </KeyboardAvoidingView>
    </Modal>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, justifyContent: 'flex-end' },
  scrim: { ...StyleSheet.absoluteFill, backgroundColor: color.scrim },
  sheet: {
    backgroundColor: color.bg3,
    borderTopLeftRadius: radius.sheet,
    borderTopRightRadius: radius.sheet,
    borderTopWidth: StyleSheet.hairlineWidth,
    borderColor: color.line3,
  },
  grabber: { alignSelf: 'center', width: 36, height: 5, borderRadius: 3, backgroundColor: color.ghost, marginTop: space.s },
  head: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: space.l, paddingRight: space.xs },
  body: { paddingHorizontal: space.l, gap: space.m },
  // The same height while a search narrows the list; the keyboard shrinks it.
  tall: { height: '85%' },
  fullBody: { flex: 1, minHeight: 0 },
});
