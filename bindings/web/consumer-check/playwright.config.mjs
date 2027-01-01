// The packed SDK in a game project of its own (web plan M38).
// From bindings/web: npx playwright test -c consumer-check
import { defineConfig } from '@playwright/test';
import base from '../playwright.config.mjs';

export default defineConfig({ ...base, testDir: '.', globalSetup: './setup.mjs' });
