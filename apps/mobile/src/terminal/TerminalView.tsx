// The terminal page in a WebView (ADR-010 section 6): the local page only, no network, nothing
// injected. The web build has its own TerminalView.web.tsx (an iframe with the same page).
import { useEffect, useRef, type ComponentType, type RefAttributes } from 'react';
import { StyleSheet } from 'react-native';
import { WebView as NativeWebView, type WebViewMessageEvent, type WebViewProps } from 'react-native-webview';

import { color } from '@/theme/tokens';
import type { TermBridge } from './bridge';
import { TERMINAL_PAGE_HTML } from './page-html.generated';

interface WebViewHandle {
  postMessage(message: string): void;
  reload(): void;
}
// Its class type intersects the props with `undefined` (never) under TS 6: the props and handle used here.
const WebView = NativeWebView as unknown as ComponentType<WebViewProps & RefAttributes<WebViewHandle>>;

/** The page is a string: its document is about:blank, and nothing else may load. */
const onlyThePage = (request: { url: string }) => request.url.startsWith('about:');

export function TerminalView({ bridge, testID }: { bridge: TermBridge; testID?: string }) {
  const web = useRef<WebViewHandle>(null);
  useEffect(() => bridge.connect((message) => web.current?.postMessage(message)), [bridge]);
  return (
    <WebView
      ref={web}
      testID={testID}
      style={styles.web}
      containerStyle={styles.web}
      source={{ html: TERMINAL_PAGE_HTML }}
      originWhitelist={['about:*']}
      onShouldStartLoadWithRequest={onlyThePage}
      onMessage={(event: WebViewMessageEvent) => bridge.receive(event.nativeEvent.data)}
      // iOS killed the page's process (memory): reload it; its `ready` replays the terminal.
      onContentProcessDidTerminate={() => web.current?.reload()}
      javaScriptEnabled
      scrollEnabled={false}
      bounces={false}
      overScrollMode="never"
      allowsLinkPreview={false}
      dataDetectorTypes="none"
      setSupportMultipleWindows={false}
      allowFileAccess={false}
      cacheEnabled={false}
      incognito
      hideKeyboardAccessoryView
      keyboardDisplayRequiresUserAction
      automaticallyAdjustContentInsets={false}
      contentInsetAdjustmentBehavior="never"
    />
  );
}

const styles = StyleSheet.create({
  web: { flex: 1, backgroundColor: color.bg },
});
