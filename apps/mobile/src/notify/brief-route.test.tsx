// The deep link `sambl://brief/<id>?origin=<address>&web_device=<id>` (the web app's "Open in the
// app"): Expo Router opens app/brief/[id].tsx with those params; the address picks the paired home
// and the web device id links that home's web app on this phone.
import { render, screen, waitFor } from '@testing-library/react-native';

import { homes } from '@/homes';
import BriefRoute from '../../app/brief/[id]';

let mockParams: Record<string, string> = {};
jest.mock('expo-router', () => ({
  useLocalSearchParams: () => mockParams,
  Stack: { Screen: () => null },
}));
jest.mock('@/inbox/BriefScreen', () => ({
  BriefScreen: ({ id }: { id: string }) => {
    const { useConnection } = jest.requireActual('@/homes/connection');
    const { Text: MockText } = jest.requireActual('react-native');
    const home = useConnection().home;
    return <MockText testID="brief-screen">{`${id} on ${home?.name}`}</MockText>;
  },
}));
jest.mock('@/components/TabScreen', () => ({ ConnectionBanner: () => null }));

it('opens the brief on the home the web app\'s address names and links its web app', async () => {
  await homes.add({ name: 'Windows PC', baseUrl: 'https://desk.example.ts.net', deviceId: 'device-2', token: 't1' });
  const mac = await homes.add({ name: 'Mac mini', baseUrl: 'https://mac.example.ts.net', deviceId: 'device-4', token: 't2' });
  const desk = homes.getState().homes.find((h) => h.name === 'Windows PC')!;
  expect(homes.getState().activeId).toBe(mac.id);

  mockParams = { id: 'brief-9', origin: 'https://desk.example.ts.net', web_device: 'device-1' };
  await render(<BriefRoute />);
  expect(screen.getByTestId('brief-screen').props.children).toBe('brief-9 on Windows PC');
  await waitFor(() => expect(homes.getState().homes.find((h) => h.id === desk.id)?.webDeviceId).toBe('device-1'));
  expect(homes.getState().homes.find((h) => h.id === mac.id)?.webDeviceId).toBeUndefined();

  // A computer this app is not paired with: no brief from another home, no link.
  mockParams = { id: 'brief-3', origin: 'https://other.example.com', web_device: 'device-8' };
  await render(<BriefRoute />);
  expect(screen.getByText('Unknown computer')).toBeTruthy();
  expect(homes.getState().homes.every((h) => h.webDeviceId !== 'device-8')).toBe(true);
});
