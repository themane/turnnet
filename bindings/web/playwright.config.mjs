import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: 'tests',
  globalSetup: './tests/relay.setup.mjs',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  // A test that passes only on a second try is a fault to look at.
  retries: 0,
  workers: process.env.CI ? 2 : 6,
  timeout: 60_000,
  reporter: 'list',
  // The Chrome that is installed; no browser is downloaded.
  use: { channel: 'chrome', trace: 'off' },
});
