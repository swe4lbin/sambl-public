// Expo config (ADR-010): native settings come from here and config plugins
// through `expo prebuild`; there is no hand-written native code.
import type { ExpoConfig } from 'expo/config';

const BG = '#0a0a0b';
// NSCameraUsageDescription: expo-camera (pairing) and expo-image-picker (attachments) both set it.
const CAMERA_USE = 'Sambl uses the camera to scan the pairing code your computer shows, and to take photos you send to an agent.';

const config: ExpoConfig = {
  name: 'Sambl',
  slug: 'sambl',
  version: '0.1.0',
  orientation: 'default',
  icon: './assets/icon.png',
  scheme: 'sambl',
  userInterfaceStyle: 'dark',
  backgroundColor: BG,
  ios: {
    // scripts/mac-ios-build.mjs sets these for a device build: the signed-in Personal Team, and
    // another bundle id when this one is taken. Never commit a team id.
    bundleIdentifier: process.env.SAMBL_IOS_BUNDLE_ID || 'dev.sambl.app',
    ...(process.env.SAMBL_IOS_TEAM_ID ? { appleTeamId: process.env.SAMBL_IOS_TEAM_ID } : {}),
    supportsTablet: false,
    config: { usesNonExemptEncryption: false },
  },
  web: {
    output: 'single',
    favicon: './assets/favicon.png',
    backgroundColor: BG,
  },
  plugins: [
    'expo-router',
    'expo-secure-store',
    [
      'expo-camera',
      {
        cameraPermission: CAMERA_USE,
        microphonePermission: false,
        recordAudioAndroid: false,
      },
    ],
    [
      'expo-image-picker',
      {
        photosPermission: 'Sambl opens your photos so you can send one to an agent on your computer.',
        cameraPermission: CAMERA_USE,
        microphonePermission: false,
      },
    ],
    [
      'expo-splash-screen',
      {
        backgroundColor: BG,
        image: './assets/splash-icon.png',
        imageWidth: 120,
      },
    ],
  ],
  experiments: {
    typedRoutes: true,
  },
};

export default config;
