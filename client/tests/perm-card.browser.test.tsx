// A request's card in the feed: in the Compact look its icon stands once, in the gutter, not
// again in the card's head; a card that ends on its buttons (no "Reply with text instead" under
// them: the hub's and a worker's requests) keeps an inset under them as its head has above, and
// so does a line under them (an answer that failed, "Declining…").
// Measured in a real browser, Chromium and WebKit, with the real styles (`npm run test:browser`;
// happy-dom has no layout).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { parseEvent, type HqcEvent } from '../src/proto';
import { Timeline } from '../src/timeline';
import { applyLook, applyTheme } from '../src/theme';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import '../src/styles.css';

/** The agent's Bash request, patched into the card under test. */
const ev = (patch: (e: any) => void): HqcEvent => {
  const e: any = {
    session_id: '0199f3a2-7c10-7000-8000-000000000001',
    event_id: '0199f3a2-7c10-7000-8000-000000000107',
    seq: 42,
    ts: '2026-10-22T10:00:00Z',
    author: { kind: 'agent', id: '0199f3a2-7c10-7000-8000-000000000001' },
    type: 'approval.request',
    payload: {
      request_id: 'req-1',
      tool: 'Bash',
      description: 'cargo test',
      options: [
        { id: 'allow', label: 'Allow once', canonical: 'once' },
        { id: 'allow_session', label: 'Allow for this session', canonical: 'session' },
        { id: 'allow_always', label: 'Always allow', canonical: 'always' },
        { id: 'deny', label: 'Deny', canonical: 'deny' },
        { id: 'deny_always', label: 'Always deny', canonical: 'deny_always' },
      ],
      policy_hint: 'allow',
      rule_suggestions: [{ part: 'cargo test', rule: 'Bash(cargo test *)' }],
    },
  };
  patch(e);
  return parseEvent(e);
};

/** The hub's card of an agent's `hqc_api` change: Run and Deny, nothing under them. */
const apiCall = () =>
  ev((e) => {
    e.author = { kind: 'system' };
    e.payload.tool = 'hqc_api';
    e.payload.description = 'POST /api/sessions/s2/move';
    e.payload.api = { method: 'POST', path: '/api/sessions/s2/move' };
    e.payload.args_preview = '{"path":"/srv/work","project":"airzone"}';
    e.payload.options = [
      { id: 'once', label: 'Run', canonical: 'once' },
      { id: 'deny', label: 'Deny', canonical: 'deny' },
    ];
    delete e.payload.rule_suggestions;
  });

/** The agent's own Bash request: "Reply with text instead" under its buttons. */
const bash = () => ev(() => {});

/** The hub's card of an agent's `hqc_secret`, where it cannot be given: Decline only. */
const secret = () =>
  ev((e) => {
    e.author = { kind: 'system' };
    e.payload.tool = 'hqc_secret';
    e.payload.description = 'WIFI_PASS';
    e.payload.secret = { name: 'WIFI_PASS', kind: 'secret' };
    e.payload.options = [{ id: 'deny', label: 'Decline', canonical: 'deny' }];
    delete e.payload.rule_suggestions;
  });

let root: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
});

afterEach(() => {
  if (root) render(null, root);
  root?.remove();
  root = undefined;
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

async function show(event: HqcEvent, look: 'spacious' | 'compact', approve: ChatActions['approve'] = vi.fn(async () => {})): Promise<HTMLElement> {
  await page.viewport(1280, 800);
  applyLook(document.documentElement, look, {});
  const t = new Timeline();
  t.apply(event);
  const actions: ChatActions = {
    timeline: t,
    thinking: 'separate',
    approve,
    answer: vi.fn(async () => {}),
    resend: vi.fn(),
    discard: vi.fn(),
    openArtifact: vi.fn(),
  };
  root = document.createElement('div');
  root.innerHTML = '<div class="chat"><div class="timeline"><div class="feed"></div></div></div>';
  document.body.appendChild(root);
  render(<ChatItems items={t.items()} actions={actions} />, root.querySelector('.feed')!);
  await frames();
  return root.querySelector<HTMLElement>('.feed-block')!;
}

const shown = (el: Element | null) => !!el && getComputedStyle(el).display !== 'none' && (el as HTMLElement).getBoundingClientRect().width > 0;
const iconOf = (el: Element) => el.querySelector('svg')!.innerHTML;

describe("a request card's icon", () => {
  for (const [name, make] of [
    ['hqc_api', apiCall],
    ['Bash', bash],
    ['hqc_secret', secret],
  ] as const) {
    it(`${name}: in the Compact look once, in the gutter, the card's own icon`, async () => {
      const block = await show(make(), 'compact');
      const head = block.querySelector('.perm-head > .perm-icon')!;
      const mark = block.querySelector('.feed-mark')!;
      expect(shown(mark)).toBe(true);
      expect(shown(head)).toBe(false);
      // The gutter shows what the head would: a key for a secret, a shield for the others.
      expect(iconOf(mark)).toBe(iconOf(head));
    });

    it(`${name}: in the Spacious look in the card's head, no gutter`, async () => {
      const block = await show(make(), 'spacious');
      expect(shown(block.querySelector('.perm-head > .perm-icon'))).toBe(true);
      expect(shown(block.querySelector('.feed-mark'))).toBe(false);
    });
  }
});

describe("the inset under a request card's buttons", () => {
  for (const look of ['spacious', 'compact'] as const) {
    for (const [name, make] of [
      ['hqc_api', apiCall],
      ['hqc_secret', secret],
    ] as const) {
      it(`${name} (${look}): ends on its buttons, 14 px from the border as its head is`, async () => {
        const block = await show(make(), look);
        const card = block.querySelector<HTMLElement>('.perm')!;
        const actions = card.querySelector<HTMLElement>('.perm-actions')!;
        expect(card.lastElementChild).toBe(actions);
        const buttons = [...actions.querySelectorAll<HTMLElement>('.btn')];
        expect(buttons.length).toBeGreaterThan(0);
        const bottom = Math.max(...buttons.map((b) => b.getBoundingClientRect().bottom));
        const inner = card.getBoundingClientRect().bottom - parseFloat(getComputedStyle(card).borderBottomWidth);
        expect(inner - bottom).toBeCloseTo(14, 0);
        // As far as the head's title is from the top border.
        const head = parseFloat(getComputedStyle(card.querySelector('.perm-head')!).paddingTop);
        expect(inner - bottom).toBeCloseTo(head, 0);
      });
    }

    it(`Bash (${look}): "Reply with text instead" under the buttons keeps its own inset`, async () => {
      const block = await show(bash(), look);
      const card = block.querySelector<HTMLElement>('.perm')!;
      const link = card.querySelector<HTMLElement>('.perm-reply-open')!;
      expect(card.lastElementChild).toBe(link);
      const actions = card.querySelector<HTMLElement>('.perm-actions')!;
      expect(parseFloat(getComputedStyle(actions).paddingBottom)).toBe(4);
      const inner = card.getBoundingClientRect().bottom - parseFloat(getComputedStyle(card).borderBottomWidth);
      expect(inner - link.getBoundingClientRect().bottom).toBeCloseTo(12, 0);
    });
  }
});

describe('a line under the buttons of a card that has no "Reply with text instead"', () => {
  /** The line's inset from the card's inner left and bottom edges. */
  const inset = (card: HTMLElement, line: HTMLElement) => {
    const c = card.getBoundingClientRect();
    const l = line.getBoundingClientRect();
    const border = parseFloat(getComputedStyle(card).borderBottomWidth);
    return { left: l.left - c.left - border, bottom: c.bottom - border - l.bottom };
  };

  for (const look of ['spacious', 'compact'] as const) {
    it(`hqc_api (${look}): an answer that failed is inset, 14 px from the bottom`, async () => {
      const block = await show(apiCall(), look, vi.fn(async () => Promise.reject(new Error('Load failed'))));
      const card = block.querySelector<HTMLElement>('.perm')!;
      card.querySelector<HTMLElement>('.btn-allow')!.click();
      await frames();
      const line = card.querySelector<HTMLElement>('.error-text')!;
      expect(line.textContent).toContain('Load failed');
      expect(card.lastElementChild).toBe(line);
      const { left, bottom } = inset(card, line);
      expect(left).toBeCloseTo(16, 0);
      expect(bottom).toBeCloseTo(14, 0);
    });

    it(`hqc_secret (${look}): "Declining…" is inset, 14 px from the bottom`, async () => {
      const block = await show(secret(), look, vi.fn(() => new Promise<void>(() => {})));
      const card = block.querySelector<HTMLElement>('.perm')!;
      card.querySelector<HTMLElement>('.btn-deny')!.click();
      await frames();
      const line = [...card.children].find((c) => c.textContent === 'Declining…') as HTMLElement;
      expect(card.lastElementChild).toBe(line);
      const { left, bottom } = inset(card, line);
      expect(left).toBeCloseTo(16, 0);
      expect(bottom).toBeCloseTo(14, 0);
    });
  }
});
