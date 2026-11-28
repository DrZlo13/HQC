import { defineConfig } from 'vitest/config';
import preact from '@preact/preset-vite';
import { playwright } from '@vitest/browser-playwright';
import { versionPlugin } from './version.config';

// What happy-dom cannot check, layout: in Chromium and in WebKit, the engine of the macOS app
// (a WKWebView) and of Safari on an iPhone. `npx playwright install chromium webkit` once.
export default defineConfig({
  plugins: [preact(), versionPlugin()],
  test: {
    include: ['tests/**/*.browser.test.{ts,tsx}'],
    // The tests measure the real styles.
    css: true,
    testTimeout: 20_000,
    browser: {
      enabled: true,
      provider: playwright(),
      headless: true,
      instances: [{ browser: 'chromium' }, { browser: 'webkit' }],
    },
  },
});
