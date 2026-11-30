// The options of the agent's question edited in place, measured in a real browser, Chromium and
// WebKit (the macOS app is a WKWebView, the iPhone Safari), with the real styles: the fields span
// the row as the text does, their height follows their text when the card narrows, and a mouse
// selection made in a field and released beside it does not unchoose the option or move the focus
// (`npm run test:browser`; happy-dom has no layout and clicks a label's control from inside it).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { parseEvent } from '../src/proto';
import { Timeline } from '../src/timeline';
import { applyTheme } from '../src/theme';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import '../src/styles.css';

let host: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500'].map((w) => document.fonts.load(`${w} 14px Inter`, 'Aя')));
});

afterEach(() => {
  if (host) render(null, host);
  host?.remove();
  host = undefined;
});

const DESC = 'axum and Postgres hub work, the API, the migrations and every route the web client calls, so a long description wraps in a narrow card';

/** The agent's question: a single one and a multi one, each option with a description but "Worker". */
async function open(width: number) {
  await page.viewport(width, 800);
  const t = new Timeline();
  t.apply(
    parseEvent({
      session_id: 's1',
      event_id: '0199f3a2-7c10-7000-8000-000000000001',
      seq: 1,
      ts: '2026-11-30T10:00:00Z',
      author: { kind: 'agent', id: 's1' },
      type: 'clarify.request',
      payload: {
        request_id: 'req-1',
        questions: [
          { id: 'q1', text: 'Which area first?', options: ['Hub', 'Worker'], option_descriptions: [DESC, ''] },
          { id: 'q2', text: 'Which checks?', options: ['fmt', 'clippy'], option_descriptions: ['format the code', ''], multi: true },
        ],
      },
    }),
  );
  const actions: ChatActions = {
    timeline: t,
    thinking: 'separate',
    approve: async () => {},
    answer: async () => {},
    resend: () => {},
    discard: () => {},
    openArtifact: () => {},
    now: () => Date.parse('2026-11-30T10:00:05Z'),
  };
  const el = (host = document.createElement('div'));
  document.body.appendChild(el);
  await act(async () => render(<ChatItems items={t.items()} actions={actions} />, el));
  return el;
}

const input = (value: string) => host!.querySelector<HTMLInputElement>(`input[value="${value}"]`)!;
const field = (label: string, what = '') =>
  host!.querySelector<HTMLTextAreaElement>(`textarea[aria-label="Edit ${what}“${label}”"]`)!;
const body = (value: string) => input(value).closest('.choice')!.querySelector<HTMLElement>('.choice-body')!;
const frames = () => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
const choose = (value: string) => act(() => void input(value).click());

describe('an option edited in place, in a real browser', () => {
  it('has fields as wide as the text of an option without them', async () => {
    await open(600);
    // Measured before any option is chosen: no row has fields yet.
    const plain = body('Worker').getBoundingClientRect().width;
    await choose('Hub');
    const row = body('Hub').getBoundingClientRect().width;
    expect(Math.abs(row - plain)).toBeLessThan(1);
    expect(plain).toBeGreaterThan(300);
    for (const el of [field('Hub'), field('Hub', 'the description of ')]) {
      expect(Math.abs(el.getBoundingClientRect().width - row)).toBeLessThan(1);
    }
  });

  it('keeps the height of a field at its text after the card narrows', async () => {
    await open(600);
    await choose('Hub');
    const desc = field('Hub', 'the description of ');
    await frames();
    const wide = desc.getBoundingClientRect().height;
    await page.viewport(220, 800);
    // The refit follows the resize by a frame or two.
    await expect.poll(() => desc.scrollHeight - desc.clientHeight).toBeLessThanOrEqual(1);
    expect(desc.getBoundingClientRect().height).toBeGreaterThan(wide + 10);
  });

  // Where a selection started in the label's field ends: the box, the padding under the fields,
  // and the gap between the box and the text (the label itself).
  const row = (value: string) => input(value).closest<HTMLElement>('.choice')!;
  for (const [name, drop, at] of [
    ['the box', () => input('fmt'), (b: DOMRect) => ({ x: b.width / 2, y: b.height / 2 })],
    ['the padding of the row', () => body('fmt'), (b: DOMRect) => ({ x: b.width / 2, y: b.height - 1 })],
    [
      'the gap between the box and the text',
      () => row('fmt'),
      (b: DOMRect) => ({ x: input('fmt').getBoundingClientRect().right - b.left + 4, y: b.height / 2 }),
    ],
  ] as const) {
    it(`does not unchoose a multi option by a selection released on ${name}`, async () => {
      await open(600);
      await choose('fmt');
      const label = field('fmt');
      await userEvent.dragAndDrop(label, drop(), { targetPosition: at(drop().getBoundingClientRect()) });
      await frames();
      expect(input('fmt').checked).toBe(true);
      // A plain click in the field does not either.
      await userEvent.click(label);
      expect(input('fmt').checked).toBe(true);
    });
  }

  it('keeps the focus in the field of a single option when a selection is released on its box', async () => {
    await open(600);
    await choose('Hub');
    const label = field('Hub');
    await userEvent.dragAndDrop(label, input('Hub'));
    await frames();
    expect(input('Hub').checked).toBe(true);
    expect(document.activeElement).toBe(label);
  });
});
