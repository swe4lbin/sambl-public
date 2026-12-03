/*
 * Server-sent events, parsed by hand (ADR-010 section 7): the app reads
 * `/stream` with fetch because `EventSource` sends no Authorization header.
 * Chunks may split anywhere, lines end in LF, CRLF or CR, `data:` may span
 * lines, comments (`: keepalive`) carry nothing but are bytes all the same.
 */

export interface SseFrame {
  /** `event:`; `message` when the frame names none (the slim stream's hints). */
  event: string;
  /** `id:` of the frame, when it has one. */
  id: string | null;
  data: string;
}

export class SseParser {
  private buffer = '';
  /** The previous chunk ended in CR: a LF opening the next one belongs to it. */
  private pendingCr = false;
  private event = '';
  private id: string | null = null;
  private data: string[] = [];
  /** `retry:` the server announced (ms). */
  retry: number | null = null;

  /** The frames `chunk` completes. */
  push(chunk: string): SseFrame[] {
    let text = chunk;
    if (this.pendingCr && text.startsWith('\n')) text = text.slice(1);
    this.pendingCr = text.endsWith('\r');
    this.buffer += text;
    const frames: SseFrame[] = [];
    let start = 0;
    for (let i = 0; i < this.buffer.length; i += 1) {
      const c = this.buffer[i];
      if (c !== '\n' && c !== '\r') continue;
      const line = this.buffer.slice(start, i);
      if (c === '\r' && this.buffer[i + 1] === '\n') i += 1;
      start = i + 1;
      const frame = this.line(line);
      if (frame) frames.push(frame);
    }
    this.buffer = this.buffer.slice(start);
    return frames;
  }

  private line(line: string): SseFrame | null {
    if (line === '') {
      if (this.data.length === 0 && !this.event) return null;
      const frame = { event: this.event || 'message', id: this.id, data: this.data.join('\n') };
      this.event = '';
      this.id = null;
      this.data = [];
      return frame;
    }
    if (line.startsWith(':')) return null;
    const colon = line.indexOf(':');
    const field = colon < 0 ? line : line.slice(0, colon);
    let value = colon < 0 ? '' : line.slice(colon + 1);
    if (value.startsWith(' ')) value = value.slice(1);
    if (field === 'data') this.data.push(value);
    else if (field === 'event') this.event = value;
    else if (field === 'id') this.id = value;
    else if (field === 'retry' && /^\d+$/.test(value)) this.retry = Number(value);
    return null;
  }
}
