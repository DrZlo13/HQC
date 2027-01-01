import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { defineConfig } from 'vitest/config';
import type { BrowserCommand } from 'vitest/node';
import preact from '@preact/preset-vite';
import { playwright } from '@vitest/browser-playwright';
import { hoverPlugin } from './hover.config';
import { versionPlugin } from './version.config';

/** A point in the test page's own (its iframe's) client coordinates. */
interface Point {
  x: number;
  y: number;
}

/** A drag of the mouse's main button as a hand makes it: pressed at the first point, moved in
 *  steps through the others, released at the last. The points are the test page's; the mouse is
 *  the top page's, where the test page is an iframe, laid out at its offset and scale. What
 *  happy-dom and synthetic events cannot show: where the engine itself starts and ends a
 *  selection under a real pointer. */
const drag: BrowserCommand<[points: Point[]]> = async ({ page, frame }, points) => {
  const box = await (await (await frame()).frameElement()).evaluate((node) => {
    const f = node as HTMLIFrameElement;
    const r = f.getBoundingClientRect();
    const scale = r.width / f.offsetWidth;
    return { left: r.left + f.clientLeft * scale, top: r.top + f.clientTop * scale, scale };
  });
  const [first, ...rest] = points.map((p) => ({ x: box.left + p.x * box.scale, y: box.top + p.y * box.scale }));
  await page.mouse.move(first.x, first.y);
  await page.mouse.down();
  for (const p of rest) await page.mouse.move(p.x, p.y, { steps: 8 });
  await page.mouse.up();
};

/** What the clipboard gets from the page's selection: the copy key pressed, then the paste key
 *  in `field` (a text field of the test page, emptied first), whose value is returned. Then the
 *  clipboard is left holding a placeholder, so that a copy that does not happen in a later call
 *  pastes the placeholder and not this call's text. */
const copySelection: BrowserCommand<[field: string]> = async ({ page, frame }, field) => {
  const input = (await frame()).locator(field);
  await page.keyboard.press('ControlOrMeta+KeyC');
  await input.fill('');
  await input.click();
  await page.keyboard.press('ControlOrMeta+KeyV');
  const pasted = await input.inputValue();
  await input.fill('(nothing was copied)');
  await input.selectText();
  await page.keyboard.press('ControlOrMeta+KeyC');
  await input.fill('');
  return pasted;
};

/** What the engine painted of the element `selector` of the test page, a PNG in base64: what no
 *  computed style tells, such as the canvas an engine paints under a frame's document. */
const elementShot: BrowserCommand<[selector: string]> = async ({ frame }, selector) =>
  (await (await frame()).locator(selector).screenshot()).toString('base64');

/** The CSP of an HTML artifact on the artifact domain (`CSP_HTML`, crates/hqc-hub/src/artifacts.rs). */
const CSP_HTML =
  "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:";

/** Documents served on ports of their own, by path: a live card's page as the hub serves it from
 *  its artifact domain, another origin of the test page's site (the port is not part of a site). */
const served = new Map<string, { html: string; csp: boolean; attachment: boolean }>();
const servers: Server[] = [];

async function documentServer(): Promise<number> {
  const server = createServer((req, res) => {
    const doc = served.get((req.url ?? '').split('?')[0]);
    if (!doc) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, {
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-store',
      ...(doc.csp ? { 'content-security-policy': CSP_HTML } : {}),
      ...(doc.attachment ? { 'content-disposition': 'attachment; filename="notes.html"' } : {}),
    });
    res.end(doc.html);
  });
  await new Promise<void>((ok) => server.listen(0, ok));
  // It does not keep the run from ending.
  server.unref();
  servers.push(server);
  return (server.address() as AddressInfo).port;
}

/** Serves `html` at `path` on a port of its own (`index`: the first, second… such server, so that
 *  two documents can have two origins) with `CSP_HTML` when `csp`, as an attachment when
 *  `attachment` (a Download's link); returns the port. */
const serveDocument: BrowserCommand<[path: string, html: string, csp: boolean, index?: number, attachment?: boolean]> = async (
  _,
  path,
  html,
  csp,
  index = 0,
  attachment = false,
) => {
  served.set(path, { html, csp, attachment });
  while (servers.length <= index) await documentServer();
  return (servers[index].address() as AddressInfo).port;
};

declare module 'vitest/browser' {
  interface BrowserCommands {
    drag: (points: Point[]) => Promise<void>;
    copySelection: (field: string) => Promise<string>;
    serveDocument: (path: string, html: string, csp: boolean, index?: number, attachment?: boolean) => Promise<number>;
    elementShot: (selector: string) => Promise<string>;
  }
}

// What happy-dom cannot check, layout: in Chromium and in WebKit, the engine of the macOS app
// (a WKWebView) and of Safari on an iPhone. `npx playwright install chromium webkit` once.
export default defineConfig({
  plugins: [preact(), versionPlugin(), hoverPlugin()],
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
      commands: { drag, copySelection, serveDocument, elementShot },
    },
  },
});
