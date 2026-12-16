/*
 * The composer (app-design, "Composer"): a growing 16 px field (1 to 6
 * lines, then it scrolls), Return inserts a line, Send appears with text in
 * place of the mic. The mic focuses the field so the system keyboard's
 * dictation key is at hand (iOS has no API to start dictation itself; no
 * audio goes to the computer). Lines starting with `/` or `!` say that they
 * need "Allow terminal input". The paperclip offers Photo library, Camera and Files; picked
 * files wait above the field as thumbnails (× removes one) and go with the next Send, which shows
 * once there is text or a file.
 */
import { type ComponentRef, forwardRef, useImperativeHandle, useRef, useState } from 'react';
import { Platform, Pressable, StyleSheet, TextInput, View } from 'react-native';
import Svg, { Path, Rect } from 'react-native-svg';

import { AttachButton, AttachSheet, PendingStrip } from '@/attach/AttachParts';
import type { PickedFile } from '@/attach/model';
import type { PickSource } from '@/attach/pick';
import { Text } from '@/components/Text';
import { terminalInputHint } from '@/components/terminal-input';
import { color, font, radius, size, space } from '@/theme/tokens';
import { needsTerminalInput } from './model';

const LINE = 22;
const MAX_LINES = 6;

export interface ComposerProps {
  value: string;
  onChange: (text: string) => void;
  onSend: () => void;
  /** A Send is being taken: the button is disabled until the box shows it went. */
  sending?: boolean;
  placeholder: string;
  /** Nobody to write to (a session without a live agent). */
  disabled?: boolean;
  /** The device may type raw terminal input (whoami). */
  terminalInput: boolean;
  /** Files waiting to go with the next message. */
  pending?: readonly (PickedFile & { id: string })[];
  /** Shows the paperclip: the user picked a source. */
  onPick?: (source: PickSource) => void;
  onRemove?: (id: string) => void;
  /** Why a pick was not added (too big, HEIC from Files, permission), shown above the field. */
  notice?: string | null;
}

export interface ComposerHandle {
  focus(): void;
  /**
   * Ends the keyboard's composition (the word predictive text, autocorrect or dictation still
   * holds) so it is committed into the field now; the keyboard stays up.
   */
  endComposition(): void;
  /** Empties the native field (with the value): what Send took does not stay behind. */
  clear(): void;
}

function MicIcon() {
  return (
    <Svg width={20} height={20} viewBox="0 0 24 24" fill="none">
      <Rect x={9} y={3} width={6} height={11} rx={3} stroke={color.sec} strokeWidth={1.6} />
      <Path d="M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21" stroke={color.sec} strokeWidth={1.6} strokeLinecap="round" />
    </Svg>
  );
}

function SendIcon() {
  return (
    <Svg width={18} height={18} viewBox="0 0 24 24" fill="none">
      <Path d="M12 19V5M6 11l6-6 6 6" stroke={color.onLight} strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" />
    </Svg>
  );
}

export const Composer = forwardRef<ComposerHandle, ComposerProps>(function Composer({ value, onChange, onSend, sending, placeholder, disabled, terminalInput, pending = [], onPick, onRemove, notice }, ref) {
  const input = useRef<ComponentRef<typeof TextInput>>(null);
  const [choosing, setChoosing] = useState(false);
  useImperativeHandle(
    ref,
    () => ({
      focus: () => input.current?.focus(),
      endComposition: () => {
        const field = input.current;
        // Leaving the field commits it; focusing again in the same tick keeps the keyboard.
        if (!field?.isFocused?.()) return;
        field.blur();
        field.focus();
      },
      clear: () => input.current?.clear?.(),
    }),
    [],
  );
  const text = value.trim();
  const warn = !!text && needsTerminalInput(text) && !terminalInput;
  const sendable = !!text || pending.length > 0;
  return (
    <View style={styles.wrap}>
      {onPick ? (
        <AttachSheet
          visible={choosing}
          onClose={() => setChoosing(false)}
          onPick={onPick}
          testID="composer-attach-sheet"
        />
      ) : null}
      {notice ? (
        <Text variant="secondary" tone={color.want} style={styles.warn} testID="composer-attach-notice">{notice}</Text>
      ) : null}
      <PendingStrip files={pending} onRemove={(id) => onRemove?.(id)} testID="composer-pending" />
      {warn ? (
        <Text variant="secondary" tone={color.want} style={styles.warn} testID="composer-terminal-note">
          {terminalInputHint('A line starting with / or !')} The computer refuses it otherwise.
        </Text>
      ) : null}
      <View style={styles.row}>
        {onPick ? <AttachButton testID="composer-attach" disabled={disabled} onPress={() => setChoosing(true)} /> : null}
        <TextInput
          ref={input}
          testID="composer-input"
          value={value}
          onChangeText={onChange}
          placeholder={disabled ? 'Nobody to write to' : placeholder}
          placeholderTextColor={color.faint}
          editable={!disabled}
          multiline
          scrollEnabled
          textAlignVertical="top"
          autoCorrect
          autoCapitalize="sentences"
          accessibilityLabel={placeholder}
          style={styles.input}
        />
        {sendable ? (
          <Pressable testID="composer-send" onPress={onSend} disabled={disabled || sending} accessibilityRole="button" accessibilityLabel="Send" hitSlop={6} style={({ pressed }) => [styles.send, pressed && styles.pressed]}>
            <SendIcon />
          </Pressable>
        ) : (
          <Pressable
            testID="composer-mic"
            onPress={() => input.current?.focus()}
            disabled={disabled}
            accessibilityRole="button"
            accessibilityLabel="Dictate"
            accessibilityHint={Platform.OS === 'ios' ? "Opens the keyboard; tap its microphone to dictate" : undefined}
            hitSlop={6}
            style={({ pressed }) => [styles.mic, pressed && styles.pressed]}
          >
            <MicIcon />
          </Pressable>
        )}
      </View>
    </View>
  );
});

const styles = StyleSheet.create({
  wrap: { borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: color.line2, backgroundColor: color.bg, paddingHorizontal: space.m, paddingVertical: space.s, gap: space.xs },
  row: { flexDirection: 'row', alignItems: 'flex-end', gap: space.s },
  input: {
    flex: 1,
    minHeight: size.target - 4,
    maxHeight: LINE * MAX_LINES + space.s * 2,
    paddingHorizontal: space.m,
    paddingTop: space.s + 1,
    paddingBottom: space.s + 1,
    borderRadius: radius.bubble + 12,
    borderWidth: 1,
    borderColor: color.line3,
    backgroundColor: color.bg2,
    color: color.text,
    fontSize: 16,
    lineHeight: LINE,
    fontFamily: font.sans,
  },
  send: { width: size.target - 4, height: size.target - 4, borderRadius: radius.pill, backgroundColor: color.text, alignItems: 'center', justifyContent: 'center' },
  mic: { width: size.target - 4, height: size.target - 4, borderRadius: radius.pill, alignItems: 'center', justifyContent: 'center' },
  pressed: { opacity: 0.7 },
  warn: { fontSize: 13, paddingHorizontal: space.xs },
});
