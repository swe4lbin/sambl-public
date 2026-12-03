import { defineConfig, transformWithEsbuild, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

// Tests import plain-TS mirrors from apps/mobile (src/mobile-plan-order.test.ts). Vite's esbuild
// step would read apps/mobile/tsconfig.json, which extends expo/tsconfig.base and so needs
// apps/mobile/node_modules; compile those files with a fixed tsconfig instead.
const MOBILE_FILE = /[\\/]apps[\\/]mobile[\\/].*\.tsx?$/;

const mobileTs = (): Plugin => ({
  name: 'sambl-mobile-ts',
  transform(code, id) {
    const file = id.split('?')[0];
    if (!MOBILE_FILE.test(file)) return null;
    return transformWithEsbuild(code, file, { loader: file.endsWith('x') ? 'tsx' : 'ts', tsconfigRaw: '{}' });
  },
});

export default defineConfig({
  plugins: [react(), mobileTs()],
  esbuild: { exclude: [/\.js$/, MOBILE_FILE] },
  server: { port: 5199, strictPort: true },
});
