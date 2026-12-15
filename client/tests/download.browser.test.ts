// A Download in a browser tab (src/download.ts `saveLink`), in a real browser, Chromium and WebKit
// (`npm run test:browser`): the link is on the artifact domain, another origin, so `download` does
// not hold and the link is navigated to. Its response is an attachment, as the hub sends for
// `dl=1`: the page is neither left nor reloaded, and no window opens.

import { describe, expect, it, vi } from 'vitest';
import { commands } from 'vitest/browser';
import { saveLink } from '../src/download';

describe('saveLink', () => {
  it('saves an attachment of another origin without leaving the page or opening a window', async () => {
    // A document, so that a page that did leave would show it.
    const port = await commands.serveDocument('/save.html', '<!doctype html><p>left the page</p>', true, 3, true);
    const open = vi.spyOn(window, 'open');
    const here = location.href;
    const mark = Symbol('this page');
    (window as unknown as Record<symbol, boolean>)[mark] = true;
    let left = false;
    const leave = () => (left = true);
    addEventListener('pagehide', leave);
    try {
      saveLink(`http://localhost:${port}/save.html?dl=1`);
      // Time for the navigation to answer and turn into a download.
      await new Promise((r) => setTimeout(r, 1500));
      expect(left).toBe(false);
      expect(location.href).toBe(here);
      expect((window as unknown as Record<symbol, boolean>)[mark]).toBe(true);
      expect(document.body.textContent).not.toContain('left the page');
      expect(open).not.toHaveBeenCalled();
    } finally {
      removeEventListener('pagehide', leave);
      open.mockRestore();
    }
  });
});
