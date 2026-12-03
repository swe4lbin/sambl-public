// The web build's terminal (ADR-010 section 6): the same page as the WebView, in a sandboxed iframe
// (scripts only: no same origin, so it reaches neither the app's storage nor the network), so the
// e2e screenshots exercise the same renderer.
import { useEffect, useRef } from 'react';

import { color } from '@/theme/tokens';
import type { TermBridge } from './bridge';
import { TERMINAL_PAGE_HTML } from './page-html.generated';

export function TerminalView({ bridge, testID }: { bridge: TermBridge; testID?: string }) {
  const frame = useRef<HTMLIFrameElement>(null);
  useEffect(() => {
    const post = (message: string) => frame.current?.contentWindow?.postMessage(message, '*');
    const detach = bridge.connect(post);
    const onMessage = (event: MessageEvent) => {
      if (event.source && event.source === frame.current?.contentWindow) bridge.receive(event.data);
    };
    window.addEventListener('message', onMessage);
    return () => {
      window.removeEventListener('message', onMessage);
      detach();
    };
  }, [bridge]);
  return (
    <iframe
      ref={frame}
      data-testid={testID}
      title="Terminal"
      srcDoc={TERMINAL_PAGE_HTML}
      sandbox="allow-scripts"
      style={{ flex: 1, width: '100%', height: '100%', border: 0, display: 'block', background: color.bg }}
    />
  );
}
