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
  use: { trace: 'off' },
  projects: [
    // The Chrome that is installed; no browser is downloaded.
    { name: 'chrome', use: { channel: 'chrome' } },
    // Playwright's own build: `npx playwright install firefox`.
    // It cannot hide or freeze a tab, so hidden.spec.mjs drives Chrome only.
    { name: 'firefox', use: { browserName: 'firefox' }, testIgnore: 'hidden.spec.mjs' },
  ],
});
