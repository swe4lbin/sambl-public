// Draws the app icons from the Sambl mark, "Segmented S" (src/Logo.tsx, docs/mockups/v4/logo.html):
// a near-black tile with the white mark, its last (pending) segment dimmed.
//   - public/icons: the PWA icons. "any" icons are rounded tiles with a hairline edge on
//     transparency; the maskable icon fills the square and keeps the mark well inside the
//     80% safe zone; apple-touch-icon fills the square (iOS rounds it itself).
//   - apps/shell/icons: the desktop app's icon.png (256) and icon.ico (16-256, PNG entries).
//   - apps/mobile/assets: the iPhone app's icon (1024, full bleed: iOS rounds it), its splash
//     image (the rounded tile, drawn on the splash's near-black) and the web build's favicon.
// The mark is rasterized analytically (rectangles and ring sectors, 4x4 supersampled), so no
// browser or image library is needed. Run: node scripts/make-icons.mjs
import { mkdirSync, writeFileSync } from 'node:fs';
import { deflateSync } from 'node:zlib';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const pwaOut = join(here, '..', 'public', 'icons');
const shellOut = join(here, '..', '..', '..', 'apps', 'shell', 'icons');
const mobileOut = join(here, '..', '..', '..', 'apps', 'mobile', 'assets');

// The tile: a vertical gradient between two near-blacks (the mockup's dark tile), white mark.
const TILE_TOP = [0x14, 0x15, 0x18];
const TILE_BOTTOM = [0x0b, 0x0c, 0x0e];
const MARK = [0xf7, 0xf8, 0xf8];
const PENDING = 0.35;
const EDGE = 0.14; // the hairline's white alpha on rounded tiles

// The mark as rectangles and ring sectors: the same outlines as the paths in src/Logo.tsx.
// Ring sectors: centre, inner and outer radius, and the angle range, measured from straight
// up towards the side the bend bulges to (-1 left, 1 right).
// FULL: LOGO_DONE_PATH / LOGO_PENDING_PATH on a 24-unit grid (the S stroke
// M20 4.7H8.6a3.65 3.65 0 0 0 0 7.3h6.8a3.65 3.65 0 0 1 0 7.3H4, 3.4 wide, cut into four segments).
const FULL = {
  grid: 24,
  done: [
    { rect: [9.4, 3, 20, 6.4] },
    { ring: [8.6, 8.35], r: [1.95, 5.35], side: -1, from: 0.7 / 3.65, to: Math.PI },
    { rect: [8.6, 10.3, 11.233, 13.7] },
    { rect: [12.733, 10.3, 15.4, 13.7] },
    { ring: [15.4, 15.65], r: [1.95, 5.35], side: 1, from: 0, to: 10.933 / 3.65 },
  ],
  pending: [{ rect: [4, 17.6, 14.434, 21] }],
};
// SMALL: LOGO_SMALL_DONE_PATH / LOGO_SMALL_PENDING_PATH, pixel-hinted on a 16-unit grid (the
// favicon), for the 16, 32 and 48 px desktop icons.
const SMALL = {
  grid: 16,
  done: [
    { rect: [8, 3, 13, 5] },
    { ring: [7, 6], r: [1, 3], side: -1, from: 0, to: Math.PI },
    { rect: [7, 7, 8, 9] },
    { rect: [9, 7, 10, 9] },
    { ring: [10, 10], r: [1, 3], side: 1, from: 0, to: Math.PI },
  ],
  pending: [{ rect: [4, 11, 9, 13] }],
};

const inShape = (x, y) => (s) => {
  if (s.rect) {
    const [x0, y0, x1, y1] = s.rect;
    return x >= x0 && x < x1 && y >= y0 && y < y1;
  }
  const dx = x - s.ring[0];
  const dy = y - s.ring[1];
  const r = Math.hypot(dx, dy);
  if (r < s.r[0] || r > s.r[1]) return false;
  const angle = Math.atan2(s.side * dx, -dy);
  return angle >= s.from && angle <= s.to;
};

const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc32 = (bytes) => {
  let c = 0xffffffff;
  for (const b of bytes) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, 'ascii');
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), data])), 0);
  return Buffer.concat([head, data, crc]);
};

/**
 * An RGBA PNG of `size` px. `radius` rounds the tile (a fraction of the size, 0 = full bleed,
 * with a hairline edge when rounded); `mark` is the glyph grid's width as a fraction of the size.
 */
function draw(size, { radius, mark, glyph = FULL }) {
  const S = 4;
  const rad = radius * size;
  const edge = radius ? Math.max(1, size / 128) : 0;
  const unit = (mark * size) / glyph.grid;
  const origin = (size - mark * size) / 2;
  const rows = [];
  for (let y = 0; y < size; y++) {
    const row = Buffer.alloc(1 + size * 4);
    const t = y / Math.max(1, size - 1);
    const bg = TILE_TOP.map((c, i) => c + (TILE_BOTTOM[i] - c) * t);
    for (let x = 0; x < size; x++) {
      let inside = 0;
      let white = 0;
      for (let sy = 0; sy < S; sy++) {
        for (let sx = 0; sx < S; sx++) {
          const px = x + (sx + 0.5) / S;
          const py = y + (sy + 0.5) / S;
          // Distance to the rounded square's edge (negative inside).
          const cx = Math.min(Math.max(px, rad), size - rad);
          const cy = Math.min(Math.max(py, rad), size - rad);
          const out = rad ? Math.hypot(px - cx, py - cy) - rad : 0;
          const dist = rad && (px !== cx || py !== cy) ? out : -Math.min(px, py, size - px, size - py);
          if (dist > 0) continue;
          inside++;
          const hit = inShape((px - origin) / unit, (py - origin) / unit);
          if (glyph.done.some(hit)) white += 1;
          else if (glyph.pending.some(hit)) white += PENDING;
          else if (edge && dist > -edge) white += EDGE;
        }
      }
      const a = inside / (S * S);
      const w = inside ? white / inside : 0;
      const o = 1 + x * 4;
      for (let c = 0; c < 3; c++) row[o + c] = Math.round(bg[c] * (1 - w) + MARK[c] * w);
      row[o + 3] = Math.round(a * 255);
    }
    rows.push(row);
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header[8] = 8; // bit depth
  header[9] = 6; // RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', header),
    chunk('IDAT', deflateSync(Buffer.concat(rows), { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

/** A Windows .ico holding PNG entries (Vista and later read them at every size). */
function ico(images) {
  const head = Buffer.alloc(6 + 16 * images.length);
  head.writeUInt16LE(0, 0);
  head.writeUInt16LE(1, 2); // icon
  head.writeUInt16LE(images.length, 4);
  let offset = head.length;
  images.forEach(([size, png], i) => {
    const e = 6 + 16 * i;
    head[e] = size >= 256 ? 0 : size;
    head[e + 1] = size >= 256 ? 0 : size;
    head.writeUInt16LE(1, e + 4); // planes
    head.writeUInt16LE(32, e + 6); // bits per pixel
    head.writeUInt32LE(png.length, e + 8);
    head.writeUInt32LE(offset, e + 12);
    offset += png.length;
  });
  return Buffer.concat([head, ...images.map(([, png]) => png)]);
}

// The mockup's app tile: 60 px of mark on a 112 px tile with 24 px corners. 16, 32 and 48 px
// draw the hinted mark on whole pixels; 24 px has no whole-pixel scale of it and keeps the full one.
const TILE = { radius: 24 / 112, mark: 60 / 112 };
const tile = (size) => (size % 16 === 0 && size <= 48 ? { radius: 3.5 / 16, mark: 1, glyph: SMALL } : size < 64 ? { radius: 7 / 32, mark: 20 / 32 } : TILE);

mkdirSync(pwaOut, { recursive: true });
const pwa = {
  'icon-192.png': [192, TILE],
  'icon-512.png': [512, TILE],
  // The safe zone is a centred circle of 40% radius; the mark's corners reach about 30%.
  'maskable-512.png': [512, { radius: 0, mark: 60 / 112 }],
  // iOS rounds the corners itself and shows transparency as black.
  'apple-touch-icon.png': [180, { radius: 0, mark: 60 / 112 }],
};
for (const [name, [size, options]] of Object.entries(pwa)) {
  writeFileSync(join(pwaOut, name), draw(size, options));
  console.log(`wrote packages/ui/public/icons/${name}`);
}

mkdirSync(shellOut, { recursive: true });
writeFileSync(join(shellOut, 'icon.png'), draw(256, TILE));
console.log('wrote apps/shell/icons/icon.png');
writeFileSync(join(shellOut, 'icon.ico'), ico([16, 24, 32, 48, 64, 128, 256].map((size) => [size, draw(size, tile(size))])));
console.log('wrote apps/shell/icons/icon.ico');

mkdirSync(mobileOut, { recursive: true });
const mobile = {
  // App Store and home screen: one 1024 px square, no transparency (iOS masks the corners).
  'icon.png': [1024, { radius: 0, mark: 60 / 112 }],
  'splash-icon.png': [512, TILE],
  'favicon.png': [48, tile(48)],
};
for (const [name, [size, options]] of Object.entries(mobile)) {
  writeFileSync(join(mobileOut, name), draw(size, options));
  console.log(`wrote apps/mobile/assets/${name}`);
}
