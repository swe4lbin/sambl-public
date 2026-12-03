// Native modules without a JS implementation get in-memory fakes here.
jest.mock('@react-native-async-storage/async-storage', () =>
  require('@react-native-async-storage/async-storage/jest/async-storage-mock'),
);
jest.mock('expo-secure-store', () => {
  const store = new Map();
  return {
    AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY: 4,
    getItemAsync: jest.fn(async (key) => (store.has(key) ? store.get(key) : null)),
    setItemAsync: jest.fn(async (key, value) => void store.set(key, value)),
    deleteItemAsync: jest.fn(async (key) => void store.delete(key)),
    __store: store,
  };
});
// expo/fetch is a native module: the tests' global fetch stands in (the stream tests pass their own transport).
jest.mock('expo/fetch', () => ({ fetch: (...args) => globalThis.fetch(...args) }));
jest.mock('expo-network', () => ({
  getNetworkStateAsync: jest.fn(async () => ({ isConnected: true, isInternetReachable: true })),
  addNetworkStateListener: jest.fn(() => ({ remove: () => {} })),
}));
// The terminal page is generated (scripts/gen-terminal-page.mjs) and its WebView is native: a tiny
// page and a View stand in. The view's postMessage calls are kept on `__posted` for tests.
jest.mock('./src/terminal/page-html.generated', () => ({ XTERM_VERSION: 'test', TERMINAL_PAGE_HTML: '<!doctype html><title>terminal</title>' }), { virtual: true });
jest.mock('react-native-webview', () => {
  const React = require('react');
  const { View } = require('react-native');
  const posted = [];
  const WebView = React.forwardRef(function WebView(props, ref) {
    React.useImperativeHandle(ref, () => ({ postMessage: (message) => posted.push(message), reload: () => {} }));
    return React.createElement(View, { testID: props.testID, style: props.style });
  });
  return { WebView, default: WebView, __posted: posted };
});
// Haptics and the clipboard are native: recorded calls stand in (tests read `__calls` / `__text`).
jest.mock('expo-haptics', () => {
  const calls = [];
  return {
    ImpactFeedbackStyle: { Light: 'light', Medium: 'medium', Heavy: 'heavy' },
    NotificationFeedbackType: { Success: 'success', Warning: 'warning', Error: 'error' },
    impactAsync: jest.fn(async (style) => void calls.push(`impact:${style}`)),
    notificationAsync: jest.fn(async (type) => void calls.push(`notification:${type}`)),
    __calls: calls,
  };
});
jest.mock('expo-clipboard', () => {
  const state = { text: '' };
  return {
    setStringAsync: jest.fn(async (text) => {
      state.text = text;
      return true;
    }),
    getStringAsync: jest.fn(async () => state.text),
    __state: state,
  };
});
