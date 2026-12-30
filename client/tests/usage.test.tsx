// @vitest-environment happy-dom
// The usage page (SPEC §6 "Usage"): its arithmetic (the sums, the pace and the accounts of the
// weekly limits, the address), and the page over a report of two projects and a model without a
// price — the map's order, a cell's sessions, a phone's nearest cell, the empty and the failed
// state.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { Api, type WorkerInfo } from '../src/api';
import { AppState } from '../src/app';
import type { UsageReport } from '../src/proto';
import type { HubSocket } from '../src/ws';
import { parseRoute } from '../src/ui/App';
import { UsagePage } from '../src/ui/Usage';
import { FORMAT, buildMap, kindShares, modelColors, modelColumns, modelShares, nearestColumn, pace, readUsage, strength, usageHash, weeklyLimits } from '../src/usage';

const cell = (session: number, column: number, cost_usd: number, tokens: number, work_ms: number) => ({ session, column, cost_usd, tokens, work_ms });

const report: UsageReport = {
  step: 'day',
  columns: [21, 22, 23, 24].map((d) => new Date(2026, 11, d).toISOString()),
  projects: [
    { id: 'p1', name: 'kiln' },
    { id: 'p2', name: 'router' },
  ],
  sessions: [
    { id: 's-vent', project: 0, title: 'Vent controller' },
    { id: 's-14', project: 0, title: 'session-14' },
    { id: 's-route', project: 1, title: 'Autorouter' },
  ],
  cells: [
    cell(0, 0, 100, 1_000_000, 60_000),
    cell(0, 3, 20, 2_000_000, 3_600_000),
    cell(1, 3, 5, 500_000, 120_000),
    cell(2, 1, 50, 9_000_000, 40_000_000),
    cell(2, 3, 25, 3_000_000, 0),
  ],
  models: [
    { model: 'local-model', tokens: { input: 900, output: 100, cache_read: 0, cache_write: 0 } },
    {
      model: 'claude-opus-5-6',
      tokens: { input: 1000, output: 2000, cache_read: 6000, cache_write: 1000 },
      cost_usd: 150,
      cost_parts: { input: 10, output: 90, cache_read: 30, cache_write: 20 },
    },
    { model: 'claude-sonnet-5-6', tokens: { input: 0, output: 500, cache_read: 0, cache_write: 0 }, cost_usd: 50 },
  ],
  model_cells: [
    { model: 1, column: 0, cost_usd: 100, tokens: 1000 },
    { model: 1, column: 3, cost_usd: 30, tokens: 100 },
    { model: 2, column: 3, cost_usd: 10, tokens: 300 },
    { model: 0, column: 3, cost_usd: 0, tokens: 600 },
  ],
  hours: Array.from({ length: 24 }, (_, h) => ({ cost_usd: h === 3 ? 90 : h === 18 ? 110 : 0, tokens: h === 3 ? 500 : 0, work_ms: h === 2 ? 7_200_000 : 0 })),
};

const DAY = 86_400_000;

describe('usage arithmetic', () => {
  it('sums the cells by project, column and session', () => {
    const map = buildMap(report);
    expect(map.total).toEqual({ cost: 200, tokens: 15_500_000, time: 43_780_000 });
    expect(map.columns.map((c) => c.cost)).toEqual([100, 50, 0, 50]);
    expect(map.projects.map((p) => [p.name, p.total.cost])).toEqual([
      ['kiln', 125],
      ['router', 75],
    ]);
    const last = map.projects[0].cells.get(3)!;
    expect(last.total.cost).toBe(25);
    expect([...last.sessions]).toEqual([
      [0, { cost: 20, tokens: 2_000_000, time: 3_600_000 }],
      [1, { cost: 5, tokens: 500_000, time: 120_000 }],
    ]);
  });

  it('writes the figures', () => {
    expect([32315.4, 10, 8.129, 0.004, 0].map(FORMAT.cost)).toEqual(['$32,315', '$10', '$8.13', '<$0.01', '—']);
    expect([73.1e9, 259e6, 5400, 12, 0].map(FORMAT.tokens)).toEqual(['73.1B', '259M', '5K', '12', '—']);
    expect([4_410_000_000, 23_760_000, 60_000, 5, 0].map(FORMAT.time)).toEqual(['1,225 h', '6.6 h', '1 min', '<1 min', '—']);
    expect([strength(100, 100), strength(25, 100), strength(0.0001, 100)]).toEqual([100, 57, 14]);
  });

  it('keeps the period and the metric in the address, without the defaults', () => {
    expect(usageHash({ period: 'month', by: 'cost' })).toBe('#/usage');
    expect(usageHash({ period: 'all', by: 'tokens' })).toBe('#/usage?period=all&by=tokens');
    expect(readUsage('#/usage?period=day&by=time')).toEqual({ period: 'day', by: 'time' });
    expect(readUsage('#/usage?period=year&by=x')).toEqual({ period: 'month', by: 'cost' });
    expect(parseRoute('#/usage?period=all')).toEqual({ name: 'usage' });
  });

  it('says when the week runs out, or what is used by the reset', () => {
    const reported = Date.parse('2026-12-20T00:00:00Z');
    const window = (utilization: number, left: number) => ({ utilization, resets_at: (reported + left) / 1000 });
    const at = new Date(reported).toISOString();
    // A quarter of the week gone, half the limit used: the other half takes as long.
    expect(pace(window(0.5, 5.25 * DAY), at, reported)).toEqual({ runsOut: reported + 1.75 * DAY });
    expect(pace(window(0.2, 3.5 * DAY), at, reported)).toEqual({ byReset: 0.4 });
    expect(pace(window(0.2, 7 * DAY - 11 * 3_600_000), at, reported)).toBeUndefined();
    expect(pace(window(1, 3 * DAY), at, reported)).toBeUndefined();
    expect(pace(window(0.5, 5.25 * DAY), at, reported + 2 * DAY)).toBeUndefined();
  });

  it('takes the machines that report one reset for one account', () => {
    const now = Date.parse('2026-12-20T00:00:00Z');
    const reset = now / 1000 + 3600;
    const limits = (utilization: number, resets_at: number, reported_at: string) => ({ seven_day: { utilization, resets_at }, reported_at });
    const worker = (name: string, l?: WorkerInfo['limits'], codex?: WorkerInfo['limits']) => ({ id: name, name, limits: l, codex_limits: codex }) as WorkerInfo;
    const out = weeklyLimits(
      [
        worker('laptop', limits(0.3, reset, '2026-12-19T10:00:00Z')),
        worker('node', limits(0.4, reset + 40, '2026-12-19T12:00:00Z'), limits(0.1, reset, '2026-12-19T12:00:00Z')),
        worker('other', limits(0.9, reset + 3600, '2026-12-19T12:00:00Z')),
        worker('past', limits(0.9, now / 1000 - 1, '2026-12-19T12:00:00Z')),
        worker('quiet'),
      ],
      now,
    );
    expect(out.map((a) => [a.codex, a.machines, a.window.utilization, a.reportedAt])).toEqual([
      [false, ['laptop', 'node'], 0.4, '2026-12-19T12:00:00Z'],
      [true, ['node'], 0.1, '2026-12-19T12:00:00Z'],
      [false, ['other'], 0.9, '2026-12-19T12:00:00Z'],
    ]);
  });

  it('puts a model with no price last, and the cost not split under Other', () => {
    const name = (m?: string) => m ?? '?';
    expect(modelShares(report.models, 'cost', name).map((s) => [s.name, s.value, s.index])).toEqual([
      ['claude-opus-5-6', 150, 1],
      ['claude-sonnet-5-6', 50, 2],
      ['local-model', undefined, 0],
    ]);
    expect(modelShares(report.models, 'tokens', name).map((s) => s.value)).toEqual([10_000, 1000, 500]);
    expect(kindShares(report.models, 'cost').map((s) => [s.name, s.value])).toEqual([
      ['Output', 90],
      ['Cache read', 30],
      ['Cache write', 20],
      ['Input', 10],
      ['Other', 50],
    ]);
    expect(kindShares(report.models, 'tokens').map((s) => s.name)).toEqual(['Cache read', 'Output', 'Input', 'Cache write']);
  });

  it('puts only what a model has left over its parts under Other', () => {
    const model = (cost_usd: number, input: number, output: number) => ({
      tokens: { input: 1, output: 1, cache_read: 0, cache_write: 0 },
      cost_usd,
      cost_parts: { input, output, cache_read: 0, cache_write: 0 },
    });
    expect(kindShares([model(100, 30, 62.5), model(10, 4, 6)], 'cost').map((s) => [s.name, s.value])).toEqual([
      ['Output', 68.5],
      ['Input', 34],
      ['Other', 7.5],
    ]);
    // 0.1 + 0.7 is less than 0.8 in floating point.
    expect(kindShares([model(0.8, 0.1, 0.7)], 'cost').map((s) => s.name)).toEqual(['Output', 'Input']);
  });

  it('sums more than seven days by calendar week, Monday first', () => {
    // Saturday Nov 28 to Monday Dec 7.
    const columns = Array.from({ length: 10 }, (_, i) => new Date(2026, 10, 28 + i).toISOString());
    const model_cells = [0, 1, 2, 8, 9].map((column) => ({ model: 0, column, cost_usd: column + 1, tokens: 100 }));
    const weeks = modelColumns({ ...report, columns, model_cells }, 'cost');
    expect(weeks.step).toBe('week');
    // The first week starts in the period with Saturday; Monday Nov 30 opens the next.
    expect(weeks.starts).toEqual([columns[0], columns[2], columns[9]]);
    expect(weeks.values.map((v) => v.get(0))).toEqual([3, 12, 10]);
    expect(modelColumns({ ...report, columns, model_cells }, 'tokens').values.map((v) => v.get(0))).toEqual([200, 200, 100]);
    const week = modelColumns({ ...report, columns: columns.slice(0, 7), model_cells: [] }, 'cost');
    expect([week.step, week.starts.length]).toEqual(['day', 7]);
  });

  it('gives each model the next color once, and grey after the eighth', () => {
    const color = modelColors();
    expect(['a', 'b', 'a'].map(color)).toEqual(['var(--model-1)', 'var(--model-2)', 'var(--model-1)']);
    expect(['c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'h'].map(color).slice(-4)).toEqual(['var(--model-8)', 'var(--muted)', 'var(--muted)', 'var(--model-8)']);
  });

  it('picks the filled column nearest to a finger', () => {
    expect(nearestColumn([0, 3], 4, 0.45)).toBe(0);
    expect(nearestColumn([0, 3], 4, 0.55)).toBe(3);
    expect(nearestColumn([], 4, 0.5)).toBeUndefined();
  });
});

let root: HTMLElement;
beforeEach(() => {
  root = document.createElement('div');
  document.body.appendChild(root);
  history.replaceState(null, '', '#/usage');
});
afterEach(() => {
  render(null, root);
  document.body.innerHTML = '';
  location.hash = '';
});

function makeApp(usage: (period: string) => Promise<UsageReport> = async () => report, workers: WorkerInfo[] = []) {
  const api = { usage: vi.fn(usage), workers: vi.fn(async () => workers) };
  const socket = { onState: () => () => {}, subscribe: () => () => {} } as unknown as HubSocket;
  return { app: new AppState(api as unknown as Api, socket), api };
}

/** The effects run at the end of an `act`, and the answer they ask for comes after it. */
const settle = () => act(async () => void (await new Promise((r) => setTimeout(r, 0))));
const mount = async (app: AppState, phone = false) => {
  await act(async () => render(<UsagePage app={app} phone={phone} back="#/" />, root));
  await settle();
};
const click = async (el: Element | null | undefined, event?: MouseEvent) => {
  await act(async () => void el!.dispatchEvent(event ?? new MouseEvent('click', { bubbles: true })));
  await settle();
};
const button = (label: string) => [...root.querySelectorAll('button')].find((b) => b.textContent?.startsWith(label));
const byLabel = (label: string) => root.querySelector(`[aria-label="${label}"]`);
const text = (selector: string) => root.querySelector(selector)?.textContent;
const texts = (selector: string) => [...root.querySelectorAll(selector)].map((e) => e.textContent);
const names = () => texts('.usage-row .usage-name');
const sessions = () => [...root.querySelectorAll('.usage-session')].map((a) => [a.getAttribute('href'), ...[...a.children].map((c) => c.textContent)]);

describe('usage page', () => {
  it('asks for this month and shows the sums, the map and the shares', async () => {
    const { app, api } = makeApp();
    await mount(app);
    expect(api.usage).toHaveBeenCalledWith('month');
    expect(texts('.usage-figure b')).toEqual(['$200', '16M', '12 h']);
    expect(names()).toEqual(['kiln', 'router']);
    expect(texts('.usage-row > .usage-value')).toEqual(['$125', '4M', '1.1 h', '$75', '12M', '11 h']);
    expect(text('.usage-peak')).toBe('$100');
    expect(texts('.usage-map .usage-axis span span')).toEqual(['Dec 21', 'Dec 22', 'Dec 23', 'Dec 24']);
    expect(root.querySelectorAll('button.usage-cell')).toHaveLength(4);
    expect(byLabel('kiln, Dec 24, $25')!.getAttribute('aria-expanded')).toBe('false');
    expect(texts('.usage-shares h2')).toEqual(['Cost by model', 'Cost by kind of tokens']);
    expect(texts('.usage-shares:first-child li')).toEqual(['Opus 5.6$15075%', 'Sonnet 5.6$5025%', 'local-modelNo price']);
  });

  it('follows the chosen metric in the order, the peak and the address', async () => {
    const { app } = makeApp();
    await mount(app);
    const length = history.length;
    await click(button('Tokens'));
    expect(names()).toEqual(['router', 'kiln']);
    expect(text('.usage-peak')).toBe('9M');
    expect(texts('.usage-shares h2')).toEqual(['Tokens by model', 'Tokens by kind of tokens']);
    expect(location.hash).toBe('#/usage?by=tokens');
    await click(button('Working time'));
    expect(names()).toEqual(['router', 'kiln']);
    expect(texts('.usage-shares h2')).toEqual(['Cost by model', 'Cost by kind of tokens']);
    expect(location.hash).toBe('#/usage?by=time');
    expect(history.length).toBe(length);
  });

  it('opens the sessions of a cell and closes them', async () => {
    const { app } = makeApp();
    await mount(app);
    await click(byLabel('kiln, Dec 24, $25'));
    expect(text('.usage-pick h3')).toBe('kiln, Dec 24');
    expect(byLabel('kiln, Dec 24, $25')!.getAttribute('aria-expanded')).toBe('true');
    expect(sessions()).toEqual([
      ['#/s/s-vent', 'Vent controller', '$20', '2M', '1.0 h', '›'],
      ['#/s/s-14', 'session-14', '$5.00', '500K', '2 min', '›'],
    ]);
    await click(byLabel('kiln, Dec 24, $25'));
    expect(root.querySelector('.usage-pick')).toBeNull();
  });

  it('closes an open cell that has nothing of the metric chosen since', async () => {
    const { app } = makeApp();
    await mount(app);
    await click(byLabel('router, Dec 24, $25'));
    await click(button('Working time'));
    expect(text('.usage-pick h3')).toBe('router, Dec 24');
    await click(byLabel('router, Dec 24, —'));
    expect(root.querySelector('.usage-pick')).toBeNull();
    expect(byLabel('router, Dec 24, —')).toBeNull();
  });

  it('shows the first twelve sessions of many', async () => {
    const many: UsageReport = {
      ...report,
      sessions: Array.from({ length: 14 }, (_, i) => ({ id: `s${i}`, project: 0, title: `n${i}` })),
      cells: Array.from({ length: 14 }, (_, i) => cell(i, 0, i + 1, 1, 0)),
    };
    const { app } = makeApp(async () => many);
    await mount(app);
    await click(root.querySelector('button.usage-cell'));
    expect(texts('.usage-session-title')).toHaveLength(12);
    expect(texts('.usage-session-title')[0]).toBe('n13');
    await click(button('Show all 14 sessions'));
    expect(texts('.usage-session-title')).toHaveLength(14);
    await click(button('Show fewer sessions'));
    expect(texts('.usage-session-title')).toHaveLength(12);
  });

  it('closes the sessions for another period, whose numbers it waits for dimmed', async () => {
    let calls = 0;
    const { app, api } = makeApp(() => (calls++ ? new Promise<UsageReport>(() => {}) : Promise.resolve(report)));
    await mount(app);
    await click(byLabel('kiln, Dec 24, $25'));
    await click(button('All time'));
    expect(api.usage).toHaveBeenLastCalledWith('all');
    expect(location.hash).toBe('#/usage?period=all');
    expect(root.querySelector('.usage-pick')).toBeNull();
    expect(root.querySelector('.usage-report.is-loading .usage-figure b')!.textContent).toBe('$200');
  });

  it('picks on a phone the filled cell nearest to a tap on the strip', async () => {
    const { app } = makeApp();
    await mount(app, true);
    expect(texts('.usage-row-head')).toEqual(['kiln$125', 'router$75']);
    const strip = root.querySelector<HTMLElement>('.usage-strip')!;
    strip.getBoundingClientRect = () => ({ left: 10, width: 400 }) as DOMRect;
    // kiln has Dec 21 and Dec 24; the tap is on the empty Dec 23.
    const tap = () => new MouseEvent('click', { bubbles: true, clientX: 250, detail: 1 });
    await click(strip, tap());
    expect(text('.usage-pick h3')).toBe('kiln, Dec 24');
    expect(sessions()[0]).toEqual(['#/s/s-vent', 'Vent controller2M tokens · 1.0 h', '$20', '›']);
    await click(strip, tap());
    expect(root.querySelector('.usage-pick')).toBeNull();
    // A key pressed on a cell's button opens that cell.
    await click(byLabel('kiln, Dec 21, $100'));
    expect(text('.usage-pick h3')).toBe('kiln, Dec 21');
  });

  const parts = () => [...root.querySelectorAll<HTMLElement>('.usage-stack i')].map((e) => e.dataset.tip);
  const colors = () =>
    [...root.querySelectorAll<HTMLElement>('.usage-share-name')]
      .filter((e) => e.querySelector('.usage-dot'))
      .map((e) => [e.textContent, e.querySelector<HTMLElement>('.usage-dot')!.style.background]);

  it("divides each column by the models' shares of the cost, or of the tokens", async () => {
    const { app } = makeApp();
    await mount(app);
    expect(text('.usage-weeks h2')).toBe('By day');
    expect(parts()).toEqual(['Dec 21 · Opus 5.6 · 100%', 'Dec 24 · Opus 5.6 · 75%', 'Dec 24 · Sonnet 5.6 · 25%']);
    await click(button('Working time'));
    expect(parts()[1]).toBe('Dec 24 · Opus 5.6 · 75%');
    await click(button('Tokens'));
    expect(parts()).toEqual(['Dec 21 · Opus 5.6 · 100%', 'Dec 24 · Opus 5.6 · 10%', 'Dec 24 · local-model · 60%', 'Dec 24 · Sonnet 5.6 · 30%']);
  });

  it('keeps the color of a model when another period orders them otherwise', async () => {
    const other: UsageReport = { ...report, models: [report.models[2], { ...report.models[1], cost_usd: 1 }] };
    const { app } = makeApp(async (period) => (period === 'all' ? other : report));
    await mount(app);
    expect(colors()).toEqual([
      ['Opus 5.6', 'var(--model-1)'],
      ['Sonnet 5.6', 'var(--model-2)'],
      ['local-model', 'var(--model-3)'],
    ]);
    await click(button('All time'));
    expect(colors()).toEqual([
      ['Sonnet 5.6', 'var(--model-2)'],
      ['Opus 5.6', 'var(--model-1)'],
    ]);
  });

  it('names the busiest hour of the chosen metric', async () => {
    const { app } = makeApp();
    await mount(app);
    expect(text('.usage-hours h2')).toBe('Cost by hour of day');
    expect(text('.usage-hours .usage-peak')).toBe('18:00 · $110');
    expect(root.querySelectorAll('.usage-hours .usage-bar-col')).toHaveLength(24);
    expect(texts('.usage-hours .usage-axis span span')).toEqual(['00', '06', '12', '18']);
    await click(button('Working time'));
    expect(text('.usage-hours h2')).toBe('Working time by hour of day');
    expect(text('.usage-hours .usage-peak')).toBe('02:00 · 2.0 h');
  });

  it('has no hours of the day for Today', async () => {
    const { app } = makeApp(async () => ({ ...report, step: 'hour' }));
    await mount(app);
    expect(root.querySelector('.usage-hours')).toBeNull();
    expect(text('.usage-weeks h2')).toBe('By hour');
  });

  it('shows the weekly limit of each account', async () => {
    const seven_day = { utilization: 0.26, resets_at: Math.floor(Date.now() / 1000) + 4 * 86_400 };
    const reported_at = new Date().toISOString();
    const { app } = makeApp(undefined, [{ id: 'w1', name: 'laptop', limits: { seven_day, reported_at } } as WorkerInfo]);
    await mount(app);
    expect(text('.usage-limit')).toMatch(/^Weekly limit26%resets \w{3} \d\d:\d\dabout 61% by then at this pace$/);
  });

  it('says when nothing was spent', async () => {
    const { app } = makeApp(async () => ({ ...report, projects: [], sessions: [], cells: [], models: [], model_cells: [] }));
    await mount(app);
    expect(text('.usage-state')).toBe('Nothing in this period.');
    expect(root.querySelector('.usage-limit')).toBeNull();
  });

  it('shows a failure and tries again', async () => {
    let fail = true;
    const { app, api } = makeApp(async () => {
      if (fail) throw new Error('the hub is away');
      return report;
    });
    await mount(app);
    expect(text('[role="alert"]')).toBe('the hub is away');
    fail = false;
    await click(button('Try again'));
    expect(api.usage).toHaveBeenCalledTimes(2);
    expect(texts('.usage-figure b')[0]).toBe('$200');
  });
});

describe('usage api', () => {
  it("asks in the browser's time zone", async () => {
    const fetch = vi.fn(async () => new Response(JSON.stringify(report), { headers: { 'content-type': 'application/json' } }));
    vi.stubGlobal('fetch', fetch);
    try {
      await expect(new Api().usage('week')).resolves.toMatchObject({ step: 'day' });
      const url = String((fetch.mock.calls[0] as unknown[])[0]);
      expect(url).toContain(`/api/usage?period=week&tz=${encodeURIComponent(Intl.DateTimeFormat().resolvedOptions().timeZone)}`);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
