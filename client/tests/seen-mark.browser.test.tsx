// The mark of a message that joined the running turn, an emoji by the bubble's time, stands as
// high as the time's digits: the middles of what the engine painted of each are within 1 px. No
// computed style tells where an emoji's picture sits in its line, so the test reads the pixels of
// the bubble, in Chromium and WebKit, with the real styles (`npm run test:browser`).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { commands, page } from 'vitest/browser';
import { render } from 'preact';
import { parseEvent, type LookName } from '../src/proto';
import { applyLook, applyTheme } from '../src/theme';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

const JOINED = parseEvent({
  session_id: 's1',
  event_id: '0199f3a2-7c10-7000-8000-000000000001',
  seq: 1,
  ts: '2026-12-06T15:16:00Z',
  author: { kind: 'user', id: '0199f3a2-7c10-7000-8000-0000000000aa' },
  type: 'user.message',
  payload: { text: 'Look at the second board too', artifact_ids: [], joined: true },
  delivery: 'delivered',
  delivered_at: '2026-12-06T15:16:01Z',
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

let layout: HTMLElement | undefined;
let main: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await document.fonts.load('400 16px Inter', '0123456789:');
});

afterEach(() => {
  if (main) render(null, main);
  layout?.remove();
  layout = main = undefined;
  localStorage.clear();
});

async function open(width: number, look: LookName): Promise<HTMLElement> {
  await page.viewport(width, 800);
  applyLook(document.documentElement, look, {});
  const phone = width < 900;
  layout = document.createElement('div');
  layout.id = 'app';
  layout.innerHTML = phone
    ? '<div class="layout layout-phone route-session"><main class="main"></main></div>'
    : '<div class="layout route-session"><nav class="rail"></nav><aside class="sidebar"></aside><main class="main"></main></div>';
  document.body.appendChild(layout);
  main = layout.querySelector<HTMLElement>('main')!;
  const { app } = setupChat('idle', { history: [JOINED] });
  app.sessions.set('s1', { ...app.sessions.get('s1')!, command_info: [] });
  await renderChat(app, main, { phone });
  await frames();
  return main.querySelector<HTMLElement>('.msg-user .msg-bubble')!;
}

/** The middle, in CSS px from the bubble's top, of the rows where something is painted over the
 *  bubble's background between the left and right of `part`, within the rows of `line` and 4 px
 *  above and below them (an emoji's picture may reach out of its line). */
function inkMiddle(px: ImageData, k: number, bubble: DOMRect, part: DOMRect, line: DOMRect): number | undefined {
  // The background: the colour most of the bubble is.
  const count = new Map<number, number>();
  for (let i = 0; i < px.data.length; i += 4) {
    const c = (px.data[i] << 16) | (px.data[i + 1] << 8) | px.data[i + 2];
    count.set(c, (count.get(c) ?? 0) + 1);
  }
  const bg = [...count].sort((a, b) => b[1] - a[1])[0][0];
  const x0 = Math.ceil((part.left - bubble.left) * k) + 1;
  const x1 = Math.floor((part.right - bubble.left) * k) - 1;
  const y0 = Math.max(0, Math.floor((line.top - bubble.top - 4) * k));
  const y1 = Math.min(px.height, Math.ceil((line.bottom - bubble.top + 4) * k));
  const rows: number[] = [];
  for (let y = y0; y < y1; y++)
    for (let x = x0; x < x1; x++) {
      const i = (y * px.width + x) * 4;
      const d = Math.abs(px.data[i] - (bg >> 16)) + Math.abs(px.data[i + 1] - ((bg >> 8) & 255)) + Math.abs(px.data[i + 2] - (bg & 255));
      if (d > 60) {
        rows.push(y);
        break;
      }
    }
  return rows.length ? (rows[0] + rows.at(-1)! + 1) / 2 / k : undefined;
}

for (const look of ['spacious', 'compact'] as const)
  for (const width of [1280, 390])
    describe(`${look}, ${width} px`, () => {
      it("the joined mark's emoji stands as high as the time's digits", async () => {
        const bubble = await open(width, look);
        const time = bubble.querySelector<HTMLElement>(':scope > .msg-time')!;
        const emoji = time.querySelector<HTMLElement>('.msg-seen')!;
        expect(emoji.textContent).toBe('👀');
        const png = await (await fetch(`data:image/png;base64,${await commands.elementShot('.msg-user .msg-bubble')}`)).blob();
        const img = await createImageBitmap(png);
        const canvas = new OffscreenCanvas(img.width, img.height);
        const g = canvas.getContext('2d')!;
        g.drawImage(img, 0, 0);
        const box = bubble.getBoundingClientRect();
        const k = img.width / box.width;
        const px = g.getImageData(0, 0, img.width, img.height);
        const line = time.getBoundingClientRect();
        const mark = inkMiddle(px, k, box, emoji.getBoundingClientRect(), line);
        const digits = inkMiddle(px, k, box, time.querySelector('time')!.getBoundingClientRect(), line);
        expect(mark, 'the emoji is painted').toBeDefined();
        expect(digits, 'the digits are painted').toBeDefined();
        expect(Math.abs(mark! - digits!), `the emoji's middle at ${mark}, the digits' at ${digits}`).toBeLessThanOrEqual(1);
      });
    });
