/*
 * The answer controls of a brief (app-design, "Answer controls by brief
 * kind"), compact on an Inbox card and full in the brief screen. Every
 * answer goes through the home's outbox (optimistic; the daemon applies it
 * once by its request id) and only while the home is live.
 */
import { useState } from 'react';
import { Pressable, StyleSheet, TextInput, View } from 'react-native';

import { Button } from '@/components/Button';
import { terminalInputHint } from '@/components/terminal-input';
import { Text } from '@/components/Text';
import { color, font, radius, size, space } from '@/theme/tokens';
import type { Brief } from '@/wire/app';
import type { BriefAnswer } from '@/wire/command';
import {
  ackAnswer,
  actionAnswer,
  alwaysWithheld,
  blockOf,
  checklistAnswer,
  choiceAnswer,
  confirmQuestion,
  controlOf,
  isNegative,
  LAND,
  landPreview,
  landSummary,
  optionsOf,
  orderedActions,
  type Permit,
  PERMISSION,
  RELEASE,
  releasePreview,
  textAnswer,
} from './model';

export interface AnswerControlsProps {
  brief: Brief;
  permit: Permit;
  allowTerminalInput: boolean;
  /** On a card: fewer controls, Details opens the brief. */
  compact?: boolean;
  onAnswer: (answer: BriefAnswer) => void;
  /** Opens the full brief (Details, Review and land, Review push). */
  onOpen?: () => void;
  /** The brief screen's land or release confirm (shown in place of Review). */
  onReview?: () => void;
  /** "At my desk later" for a brief the phone cannot answer. */
  onNeedsDesk?: () => void;
}

const CHECKLIST_INLINE = 5;

function Radio({ on }: { on: boolean }) {
  return <View style={[styles.radio, on && styles.radioOn]}>{on ? <View style={styles.radioDot} /> : null}</View>;
}

function Field({ value, onChange, placeholder, multiline, testID, label }: { value: string; onChange: (t: string) => void; placeholder: string; multiline?: boolean; testID: string; label: string }) {
  return (
    <TextInput
      testID={testID}
      accessibilityLabel={label}
      value={value}
      onChangeText={onChange}
      placeholder={placeholder}
      placeholderTextColor={color.faint}
      multiline={multiline}
      style={[styles.field, multiline && styles.fieldMulti]}
    />
  );
}

export function AnswerControls({ brief, permit, allowTerminalInput, compact, onAnswer, onOpen, onReview, onNeedsDesk }: AnswerControlsProps) {
  const control = controlOf(brief);
  const id = brief.id;
  const [picked, setPicked] = useState<string | null>(null);
  const [note, setNote] = useState('');
  const [noting, setNoting] = useState(false);
  const [text, setText] = useState('');
  const [armed, setArmed] = useState<string | null>(null);
  const checklist = blockOf(brief, 'checklist');
  const [checked, setChecked] = useState<string[]>(() => checklist?.items.filter((i) => i.checked).map((i) => i.id) ?? []);
  const off = !permit.ok;

  const details = compact && onOpen ? <Button kind="plain" label="Details" onPress={onOpen} testID={`brief-details-${id}`} /> : null;
  const reason = permit.reason ? <Text variant="secondary" tone={control === 'desk' ? color.want : color.faint} testID={`brief-permit-${id}`}>{permit.reason}</Text> : null;

  switch (control) {
    case 'choice': {
      const options = optionsOf(brief, allowTerminalInput);
      const rec = blockOf(brief, 'choice')?.recommended;
      return (
        <View style={styles.wrap}>
          <View accessibilityRole="radiogroup" style={styles.options}>
            {options.map((o) => (
              <Pressable
                key={o.id}
                testID={`brief-option-${id}-${o.id}`}
                accessibilityRole="radio"
                accessibilityState={{ checked: picked === o.id, disabled: off }}
                accessibilityLabel={`${o.label}${o.id === rec ? ', recommended' : ''}`}
                disabled={off}
                onPress={() => setPicked(o.id)}
                style={({ pressed }) => [styles.option, picked === o.id && styles.optionOn, pressed && styles.pressed]}
              >
                <Radio on={picked === o.id} />
                <View style={styles.flex}>
                  <Text>{o.label}</Text>
                  {o.description ? <Text variant="secondary">{o.description}</Text> : null}
                </View>
                {o.id === rec ? <Text variant="meta" tone={color.sec}>rec</Text> : null}
              </Pressable>
            ))}
          </View>
          {noting || !compact ? (
            <Field testID={`brief-note-${id}`} label="Note" value={note} onChange={setNote} placeholder="Add a note (optional)" multiline />
          ) : (
            <Button kind="plain" label="Add a note…" onPress={() => setNoting(true)} disabled={off} testID={`brief-add-note-${id}`} />
          )}
          {reason}
          <View style={styles.row}>
            {details}
            <View style={styles.flex} />
            <Button kind="primary" label="Send" disabled={off || !picked} onPress={() => picked && onAnswer(choiceAnswer(picked, note))} testID={`brief-send-${id}`} />
          </View>
        </View>
      );
    }
    case 'text': {
      const block = blockOf(brief, 'text-input');
      return (
        <View style={styles.wrap}>
          <Field testID={`brief-text-${id}`} label={block?.label || 'Answer'} value={text} onChange={setText} placeholder={block?.placeholder || 'Answer…'} multiline={!compact || !!block?.multiline} />
          {reason}
          <View style={styles.row}>
            {details}
            <View style={styles.flex} />
            <Button kind="primary" label="Send" disabled={off || !text.trim()} onPress={() => onAnswer(textAnswer(text))} testID={`brief-send-${id}`} />
          </View>
        </View>
      );
    }
    case 'checklist': {
      const items = checklist?.items ?? [];
      if (compact && items.length > CHECKLIST_INLINE) {
        return (
          <View style={styles.row}>
            <View style={styles.flex} />
            <Button kind="quiet" label={`Review ${items.length} items`} onPress={onOpen} testID={`brief-review-${id}`} />
          </View>
        );
      }
      const toggle = (item: string) => setChecked((c) => (c.includes(item) ? c.filter((x) => x !== item) : [...c, item]));
      return (
        <View style={styles.wrap}>
          {items.map((item) => (
            <Pressable
              key={item.id}
              testID={`brief-check-${id}-${item.id}`}
              accessibilityRole="checkbox"
              accessibilityState={{ checked: checked.includes(item.id), disabled: off }}
              accessibilityLabel={item.label}
              disabled={off}
              onPress={() => toggle(item.id)}
              style={({ pressed }) => [styles.option, pressed && styles.pressed]}
            >
              <View style={[styles.box, checked.includes(item.id) && styles.boxOn]}>{checked.includes(item.id) ? <Text variant="meta" tone={color.onLight}>✓</Text> : null}</View>
              <Text style={styles.flex}>{item.label}</Text>
            </Pressable>
          ))}
          {reason}
          <View style={styles.row}>
            {details}
            <View style={styles.flex} />
            <Button kind="primary" label="Send" disabled={off} onPress={() => onAnswer(checklistAnswer(checked))} testID={`brief-send-${id}`} />
          </View>
        </View>
      );
    }
    case 'approval': {
      const options = optionsOf(brief, allowTerminalInput);
      return (
        <View style={styles.wrap}>
          {armed ? <Text variant="secondary" tone={color.want} testID={`brief-confirm-note-${id}`}>Tap again to confirm.</Text> : null}
          {reason}
          <View style={[styles.row, styles.wrapRow]}>
            {details}
            <View style={styles.flex} />
            {[...options].reverse().map((o) => {
              const negative = isNegative(o.id);
              const isArmed = armed === o.id;
              return (
                <Button
                  key={o.id}
                  kind={negative ? 'quiet' : 'primary'}
                  label={isArmed ? confirmQuestion(brief, o.label) : o.label}
                  disabled={off}
                  testID={`brief-option-${id}-${o.id}`}
                  onPress={() => {
                    if (negative || isArmed) onAnswer(choiceAnswer(o.id));
                    else setArmed(o.id);
                  }}
                />
              );
            })}
          </View>
        </View>
      );
    }
    case 'land':
    case 'release': {
      const land = control === 'land';
      const summary = land ? landSummary(landPreview(brief)) : releasePreview(brief).map((s) => `${s.repo === '.' ? '' : `${s.repo}: `}push ${s.branch} ${s.from ?? '…'}..${s.to ?? '…'}`).join(' · ');
      const go = land ? LAND.land : RELEASE.push;
      const hasGo = brief.actions?.some((a) => a.id === go);
      return (
        <View style={styles.wrap}>
          {summary ? <Text variant="secondary" testID={`brief-summary-${id}`}>{summary}</Text> : null}
          {reason}
          <View style={styles.row}>
            <View style={styles.flex} />
            <Button kind="quiet" label="Not yet" disabled={off} onPress={() => onAnswer(actionAnswer(land ? LAND.notYet : RELEASE.notYet))} testID={`brief-not-yet-${id}`} />
            {hasGo ? (
              <Button kind="primary" label={land ? 'Review and land' : 'Review push'} disabled={off} onPress={compact ? onOpen : onReview} testID={`brief-review-${id}`} />
            ) : null}
          </View>
        </View>
      );
    }
    case 'permission': {
      const options = optionsOf(brief, allowTerminalInput).filter((o) => !compact || o.id !== PERMISSION.always);
      const command = blockOf(brief, 'markdown')?.text;
      return (
        <View style={styles.wrap}>
          {compact && command ? <Text variant="meta" tone={color.text2} numberOfLines={3}>{command.replace(/```\w*\n?/g, '').trim()}</Text> : null}
          {!compact && alwaysWithheld(brief, allowTerminalInput) ? (
            <Text variant="secondary" tone={color.faint} testID={`brief-always-withheld-${id}`}>{terminalInputHint('Always allow')}</Text>
          ) : null}
          {reason}
          <View style={[styles.row, styles.wrapRow]}>
            {details}
            <View style={styles.flex} />
            {[...options].reverse().map((o) => (
              <Button key={o.id} kind={o.id === PERMISSION.allow ? 'primary' : 'quiet'} label={o.label} disabled={off} onPress={() => onAnswer(choiceAnswer(o.id))} testID={`brief-option-${id}-${o.id}`} />
            ))}
          </View>
        </View>
      );
    }
    case 'actions': {
      const actions = orderedActions(brief);
      return (
        <View style={styles.wrap}>
          {reason}
          <View style={[styles.row, styles.wrapRow]}>
            {details}
            <View style={styles.flex} />
            {[...actions].reverse().map((a) => (
              <Button key={a.id} kind={a.recommended ? 'primary' : 'quiet'} label={a.label} disabled={off} onPress={() => onAnswer(actionAnswer(a.id))} testID={`brief-action-${id}-${a.id}`} />
            ))}
          </View>
        </View>
      );
    }
    case 'ack':
      return (
        <View style={styles.wrap}>
          {reason}
          <View style={styles.row}>
            {details}
            <View style={styles.flex} />
            <Button kind="primary" label="OK" disabled={off} onPress={() => onAnswer(ackAnswer())} testID={`brief-ok-${id}`} />
          </View>
        </View>
      );
    case 'desk':
    default:
      return (
        <View style={styles.wrap}>
          {reason}
          <View style={styles.row}>
            {details}
            <View style={styles.flex} />
            {!compact && onNeedsDesk && !brief.needs_desk ? <Button kind="quiet" label="At my desk later" onPress={onNeedsDesk} testID={`brief-needs-desk-${id}`} /> : null}
            {brief.needs_desk ? <Text variant="meta">Marked for the desk</Text> : null}
          </View>
        </View>
      );
  }
}

const styles = StyleSheet.create({
  wrap: { gap: space.s },
  options: { gap: 2 },
  option: { minHeight: size.target, flexDirection: 'row', alignItems: 'center', gap: space.m, paddingVertical: space.s, paddingHorizontal: space.s, borderRadius: radius.row },
  optionOn: { backgroundColor: color.bg3 },
  pressed: { backgroundColor: color.bg3 },
  radio: { width: 18, height: 18, borderRadius: 9, borderWidth: 1.5, borderColor: color.faint, alignItems: 'center', justifyContent: 'center' },
  radioOn: { borderColor: color.text },
  radioDot: { width: 8, height: 8, borderRadius: 4, backgroundColor: color.text },
  box: { width: 18, height: 18, borderRadius: 4, borderWidth: 1.5, borderColor: color.faint, alignItems: 'center', justifyContent: 'center' },
  boxOn: { backgroundColor: color.text, borderColor: color.text },
  flex: { flex: 1, minWidth: 0 },
  row: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  wrapRow: { flexWrap: 'wrap' },
  field: {
    minHeight: size.target,
    paddingHorizontal: space.m,
    paddingVertical: space.s,
    borderRadius: radius.row,
    borderWidth: 1,
    borderColor: color.line3,
    backgroundColor: color.bg2,
    color: color.text,
    fontSize: 16,
    fontFamily: font.sans,
  },
  fieldMulti: { minHeight: 88, textAlignVertical: 'top' },
});
