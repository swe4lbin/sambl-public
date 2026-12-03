/*
 * How a home's `/stream` is opened. The app's transport is `expo/fetch`
 * (streaming bodies on iOS; the browser's fetch on web); tests pass a fake
 * daemon stream instead.
 */
import { fetch as expoFetch } from 'expo/fetch';

export interface OpenedStream {
  status: number;
  /** The body's text as it arrives; ends when the server closes it. */
  chunks: AsyncIterable<string>;
}

export type StreamTransport = (url: string, headers: Record<string, string>, signal: AbortSignal) => Promise<OpenedStream>;

export const fetchTransport: StreamTransport = async (url, headers, signal) => {
  const res = await expoFetch(url, { headers, signal, credentials: 'omit' });
  const body = res.body;
  async function* read() {
    if (!body) return;
    const reader = body.getReader();
    const decoder = new TextDecoder();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        const text = decoder.decode(value, { stream: true });
        if (text) yield text;
      }
    } finally {
      reader.releaseLock?.();
    }
  }
  if (res.status !== 200) await body?.cancel().catch(() => {});
  return { status: res.status, chunks: read() };
};
