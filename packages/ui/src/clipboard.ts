/*
 * Clipboard reads for Ctrl+V in pane terminals. The desktop app reads
 * through tauri-plugin-clipboard-manager (granted in apps/shell
 * capabilities), so WebView2 never asks for permission; the plugin (2.3)
 * reads only text and images, so files copied in Explorer come from the
 * shell's own `clipboard_files` command (CF_HDROP). The browser/dev UI
 * falls back to navigator.clipboard, which may prompt once.
 */
import type { ClipboardContent } from './term-bind';

const NOTHING: ClipboardContent = { text: '', image: false };

function inTauri(): boolean {
  return (globalThis as typeof globalThis & { isTauri?: boolean }).isTauri === true;
}

/** RGBA pixels as a PNG, through a canvas. */
async function rgbaToPng(rgba: Uint8Array, width: number, height: number): Promise<Blob | null> {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d');
  if (!context) return null;
  context.putImageData(new ImageData(new Uint8ClampedArray(rgba), width, height), 0, 0);
  return new Promise((resolve) => canvas.toBlob((blob) => resolve(blob), 'image/png'));
}

/**
 * Text first; with `more` (the pane can use them), files copied in
 * Explorer, then an image, when the clipboard holds no text.
 */
export async function readClipboard(more: boolean): Promise<ClipboardContent> {
  if (inTauri()) {
    const { readText, readImage } = await import('@tauri-apps/plugin-clipboard-manager');
    const text = await readText().catch(() => '');
    if (text || !more) return { text, image: false };
    const { invoke } = await import('@tauri-apps/api/core');
    const files = await invoke<string[]>('clipboard_files').catch(() => [] as string[]);
    if (files.length > 0) return { text: '', image: false, files };
    // readImage fails when the clipboard holds no image.
    const found = await readImage().then((img) => {
      void img.close().catch(() => {});
      return true;
    }, () => false);
    if (!found) return NOTHING;
    return {
      text: '',
      image: true,
      readImage: async () => {
        const img = await readImage().catch(() => null);
        if (!img) return null;
        try {
          const { width, height } = await img.size();
          return await rgbaToPng(await img.rgba(), width, height);
        } finally {
          void img.close().catch(() => {});
        }
      },
    };
  }
  const clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard;
  if (!clipboard) return NOTHING;
  if (typeof clipboard.read === 'function') {
    try {
      const items = await clipboard.read();
      const withText = items.find((item) => item.types.includes('text/plain'));
      if (withText) {
        const text = await (await withText.getType('text/plain')).text();
        if (text) return { text, image: false };
      }
      if (!more) return NOTHING;
      const withImage = items.find((item) => item.types.some((type) => type.startsWith('image/')));
      if (!withImage) return NOTHING;
      const type = withImage.types.includes('image/png') ? 'image/png' : withImage.types.find((t) => t.startsWith('image/'))!;
      return { text: '', image: true, readImage: () => withImage.getType(type).catch(() => null) };
    } catch {
      // read() may be refused where readText() is allowed.
    }
  }
  const text = await clipboard.readText().catch(() => '');
  return { text, image: false };
}
