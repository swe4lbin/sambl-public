// The Attach sheet's order on iOS: the sheet closes first and the picker opens only once its Modal
// has gone (onDismiss, or a fallback wait), since iOS shows no picker over a Modal that is still on
// screen or sliding away. The web picks within the tap.
import { act, fireEvent, render, screen } from '@testing-library/react-native';
import { useState } from 'react';
import { Platform } from 'react-native';

import { AttachSheet, SHEET_GONE_MS } from './AttachParts';
import type { PickSource } from './pick';

jest.mock('react-native-safe-area-context', () => ({ useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }) }));

// The Modal as iOS runs it, minus the native view: what the sheet hands it for onDismiss is kept.
const mockModal: { onDismiss?: () => void } = {};
jest.mock('react-native/Libraries/Modal/Modal', () => ({
  __esModule: true,
  default: function Modal(props: { visible?: boolean; onDismiss?: () => void; children?: unknown }) {
    mockModal.onDismiss = props.onDismiss;
    return props.visible === false ? null : props.children;
  },
}));

jest.useFakeTimers();

const events: string[] = [];
function Harness() {
  const [open, setOpen] = useState(true);
  return (
    <AttachSheet
      visible={open}
      onClose={() => {
        events.push('close');
        setOpen(false);
      }}
      onPick={(source: PickSource) => events.push(`pick:${source}:${open ? 'sheet open' : 'sheet closed'}`)}
      testID="sheet"
    />
  );
}
const dismissed = () => act(() => mockModal.onDismiss?.());

beforeEach(() => {
  events.length = 0;
});

it('closes the sheet and opens the picker only once the sheet has gone', async () => {
  await render(<Harness />);
  await fireEvent.press(screen.getByTestId('sheet-library'));
  expect(events).toEqual(['close']);
  await dismissed();
  expect(events).toEqual(['close', 'pick:library:sheet closed']);
  // The fallback wait does not pick a second time.
  await act(() => jest.advanceTimersByTimeAsync(SHEET_GONE_MS * 2));
  expect(events).toEqual(['close', 'pick:library:sheet closed']);
});

it('still opens the picker when the sheet never reports it has gone', async () => {
  await render(<Harness />);
  await fireEvent.press(screen.getByTestId('sheet-files'));
  await act(() => jest.advanceTimersByTimeAsync(SHEET_GONE_MS - 50));
  expect(events).toEqual(['close']);
  await act(() => jest.advanceTimersByTimeAsync(100));
  expect(events).toEqual(['close', 'pick:files:sheet closed']);
  await dismissed();
  expect(events).toEqual(['close', 'pick:files:sheet closed']);
});

it('opens no picker after Cancel', async () => {
  await render(<Harness />);
  await fireEvent.press(screen.getByText('Cancel'));
  await dismissed();
  await act(() => jest.advanceTimersByTimeAsync(SHEET_GONE_MS * 2));
  expect(events).toEqual(['close']);
});

it('picks within the tap on the web, where the browser needs the gesture', async () => {
  const os = jest.replaceProperty(Platform, 'OS', 'web');
  try {
    await render(<Harness />);
    expect(screen.queryByTestId('sheet-camera')).toBeNull();
    await fireEvent.press(screen.getByTestId('sheet-library'));
    expect(events).toEqual(['close', 'pick:library:sheet open']);
  } finally {
    os.restore();
  }
});
