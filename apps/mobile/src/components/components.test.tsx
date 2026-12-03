import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fireEvent, render, screen } from '@testing-library/react-native';

import { Banner } from './Banner';
import { Button } from './Button';
import { ChatBubble } from './ChatBubble';
import { Chip } from './Chip';
import { EmptyState } from './EmptyState';
import { ListRow } from './ListRow';
import { Brand, LOGO_DONE_PATH, LOGO_PENDING_PATH } from './Logo';
import { Sheet } from './Sheet';
import { StatusMark } from './StatusMark';

jest.mock('react-native-safe-area-context', () => ({ useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }) }));

it('draws the same mark as the desktop logo', async () => {
  const desktop = readFileSync(path.resolve(__dirname, '../../../../packages/ui/src/Logo.tsx'), 'utf8');
  const paths = (src: string, name: string) => {
    const m = src.match(new RegExp(`export const ${name} =([\\s\\S]*?);`));
    return m ? [...m[1]!.matchAll(/'([^']*)'/g)].map((x) => x[1]).join('') : null;
  };
  expect(paths(desktop, 'LOGO_DONE_PATH')).toBe(LOGO_DONE_PATH);
  expect(paths(desktop, 'LOGO_PENDING_PATH')).toBe(LOGO_PENDING_PATH);
  await render(<Brand />);
  expect(screen.getByText('sambl')).toBeTruthy();
});

it('labels status marks for VoiceOver', async () => {
  await render(<><StatusMark status="blocking" /><StatusMark status="failed" /></>);
  expect(screen.getByLabelText('Blocking')).toBeTruthy();
  expect(screen.getByLabelText('Failed')).toBeTruthy();
});

it('renders a list row and presses it', async () => {
  const onPress = jest.fn();
  await render(<ListRow title="Keep the v1 retry cap?" subtitle="implementor" trailing="9m" chevron onPress={onPress} />);
  await fireEvent.press(screen.getByRole('button', { name: 'Keep the v1 retry cap?, implementor' }));
  expect(onPress).toHaveBeenCalled();
  expect(screen.getByText('9m')).toBeTruthy();
});

it('shows a chip\'s count and selection', async () => {
  await render(<Chip label="Needs you" count={3} tone="want" selected />);
  expect(screen.getByRole('button', { name: 'Needs you, 3' }).props.accessibilityState).toMatchObject({ selected: true });
  expect(screen.getByText('● 3')).toBeTruthy();
});

it('disables a busy button', async () => {
  const onPress = jest.fn();
  await render(<Button label="Pair" busy onPress={onPress} />);
  await fireEvent.press(screen.getByRole('button', { name: 'Pair' }));
  expect(onPress).not.toHaveBeenCalled();
});

it('shows delivery on the user\'s bubbles only', async () => {
  await render(<><ChatBubble mine text="Hi" time="14:01" delivery="queued" /><ChatBubble text="Hello" time="14:02" delivery="queued" /></>);
  expect(screen.getByText('14:01  queued ◷')).toBeTruthy();
  expect(screen.getByText('14:02')).toBeTruthy();
});

it('renders a banner with its action', async () => {
  const onPress = jest.fn();
  await render(<Banner text="Mac mini isn't answering" action={{ label: 'Retry', onPress }} />);
  await fireEvent.press(screen.getByRole('button', { name: 'Retry' }));
  expect(onPress).toHaveBeenCalled();
});

it('opens a sheet and closes it with Done', async () => {
  const onClose = jest.fn();
  await render(<Sheet visible title="Rename" onClose={onClose}><EmptyState title="Inside" /></Sheet>);
  expect(screen.getByText('Inside')).toBeTruthy();
  await fireEvent.press(screen.getByRole('button', { name: 'Done' }));
  expect(onClose).toHaveBeenCalled();
});
