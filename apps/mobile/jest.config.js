// jest-expo mocks the native SDK, so the unit and component tests run on
// Windows (ADR-010 section 2). Logic modules are plain TS in the same run.
/** @type {import('jest').Config} */
module.exports = {
  preset: 'jest-expo',
  testMatch: ['<rootDir>/src/**/*.test.ts', '<rootDir>/src/**/*.test.tsx'],
  setupFiles: ['<rootDir>/jest.setup.js'],
  // The first render of the router transforms a lot; later runs hit the cache.
  testTimeout: 60_000,
  moduleNameMapper: { '^@/(.*)$': '<rootDir>/src/$1' },
};
