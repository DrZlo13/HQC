// The arithmetic of the Usage page (ui/Usage.tsx): the sums of the hub's report by project,
// column and session, the order of the rows, the models' shares by week and their colors, the
// pace of the weekly limits, and how figures and columns are written. Pure functions, but for
// `modelColors`, which remembers the colors it gave.

import type { LimitWindow, WorkerInfo } from './api';
import type { CostTokens, UsageModel, UsageReport, UsageStep } from './proto';

export const PERIODS = [
  { id: 'day', label: 'Today' },
  { id: 'week', label: '7 days' },
  { id: 'month', label: 'This month' },
  { id: 'all', label: 'All time' },
] as const;
export type Period = (typeof PERIODS)[number]['id'];

export const METRICS = [
  { id: 'cost', label: 'Cost' },
  { id: 'tokens', label: 'Tokens' },
  { id: 'time', label: 'Working time' },
] as const;
/** What the chart, the colors of the map and the order of the rows follow. */
export type Metric = (typeof METRICS)[number]['id'];

/** What the page shows, kept in its address (`#/usage?period=…&by=…`). */
export interface UsageState {
  period: Period;
  by: Metric;
}

export function readUsage(hash: string): UsageState {
  const p = new URLSearchParams(hash.split('?')[1] ?? '');
  return {
    period: PERIODS.find((x) => x.id === p.get('period'))?.id ?? 'month',
    by: METRICS.find((x) => x.id === p.get('by'))?.id ?? 'cost',
  };
}

export function usageHash(s: UsageState): string {
  const p = new URLSearchParams();
  if (s.period !== 'month') p.set('period', s.period);
  if (s.by !== 'cost') p.set('by', s.by);
  const q = p.toString();
  return `#/usage${q ? `?${q}` : ''}`;
}

/** Dollars, tokens and milliseconds of work. */
export type Figures = Record<Metric, number>;

const none = (): Figures => ({ cost: 0, tokens: 0, time: 0 });

function add(to: Figures, from: Figures): void {
  to.cost += from.cost;
  to.tokens += from.tokens;
  to.time += from.time;
}

/** What one project spent in one column, in all and by session (an index of the report's). */
export interface MapCell {
  total: Figures;
  sessions: Map<number, Figures>;
}

export interface ProjectRow {
  id: string;
  name: string;
  total: Figures;
  /** By index of the report's columns; a column with nothing is absent. */
  cells: Map<number, MapCell>;
}

export interface UsageMap {
  total: Figures;
  /** The sums of the columns, one per column of the report. */
  columns: Figures[];
  projects: ProjectRow[];
}

export function buildMap(report: UsageReport): UsageMap {
  const total = none();
  const columns = report.columns.map(none);
  const projects = new Map<number, ProjectRow>();
  for (const c of report.cells) {
    const index = report.sessions[c.session].project;
    let row = projects.get(index);
    if (!row) projects.set(index, (row = { ...report.projects[index], total: none(), cells: new Map() }));
    let cell = row.cells.get(c.column);
    if (!cell) row.cells.set(c.column, (cell = { total: none(), sessions: new Map() }));
    let session = cell.sessions.get(c.session);
    if (!session) cell.sessions.set(c.session, (session = none()));
    const figures = { cost: c.cost_usd, tokens: c.tokens, time: c.work_ms };
    for (const to of [total, columns[c.column], row.total, cell.total, session]) add(to, figures);
  }
  return { total, columns, projects: [...projects.values()] };
}

/** The biggest first by `by`; equals by cost. */
export const biggestFirst = (by: Metric) => (a: Figures, b: Figures) => b[by] - a[by] || b.cost - a.cost;

/** The accent's share in a filled cell's color, 14 to 100 %, by the square root of the cell's
 *  share of the biggest one. */
export const strength = (value: number, max: number) => Math.round(14 + 86 * Math.sqrt(value / max));

const usd = (x: number) =>
  x >= 10 ? `$${Math.round(x).toLocaleString('en-US')}` : x >= 0.005 ? `$${x.toFixed(2)}` : x > 0 ? '<$0.01' : '—';

const tokens = (n: number) =>
  n >= 1e9 ? `${(n / 1e9).toFixed(1)}B` : n >= 1e6 ? `${Math.round(n / 1e6)}M` : n >= 1e3 ? `${Math.round(n / 1e3)}K` : n ? String(n) : '—';

const workTime = (ms: number) => {
  const s = ms / 1000;
  if (s >= 36_000) return `${Math.round(s / 3600).toLocaleString('en-US')} h`;
  if (s >= 3600) return `${(s / 3600).toFixed(1)} h`;
  if (s >= 60) return `${Math.round(s / 60)} min`;
  return s > 0 ? '<1 min' : '—';
};

export const FORMAT: Record<Metric, (value: number) => string> = { cost: usd, tokens, time: workTime };

const day = (d: Date) => d.toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
const month = (d: Date) => d.toLocaleDateString('en-US', { month: 'short', year: 'numeric' });
const clock = (d: Date) => d.toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });

/** The label under a column: "05", "Dec 24", a week's first day, "Dec 2026". */
export function axisLabel(step: UsageStep, start: string): string {
  const d = new Date(start);
  return step === 'hour' ? clock(d).slice(0, 2) : step === 'month' ? month(d) : day(d);
}

/** A column as a tooltip and a cell's name say it. */
export function columnName(step: UsageStep, start: string): string {
  const d = new Date(start);
  return step === 'hour' ? clock(d) : step === 'week' ? `week of ${day(d)}` : step === 'month' ? month(d) : day(d);
}

/** A column as the heading of its sessions says it. */
export function columnTitle(step: UsageStep, start: string): string {
  if (step !== 'hour') return columnName(step, start);
  return `${clock(new Date(start))} to ${clock(new Date(Date.parse(start) + 3_600_000))}`;
}

/** Of the `filled` columns out of `count`, the one whose middle is nearest to `at`, a share of
 *  the strip's width. */
export function nearestColumn(filled: number[], count: number, at: number): number | undefined {
  const distance = (i: number) => Math.abs((i + 0.5) / count - at);
  return filled.reduce<number | undefined>((best, i) => (best === undefined || distance(i) < distance(best) ? i : best), undefined);
}

const WEEK_MS = 7 * 86_400_000;

/** How the week goes at the rate seen when the limit was reported: when it runs out, or what
 *  share of it is used by the reset. Nothing in a window's first 12 hours, once it is used up,
 *  and when an old report's end has passed. */
export function pace(w: LimitWindow, reportedAt: string, now: number): { runsOut: number } | { byReset: number } | undefined {
  const start = w.resets_at * 1000 - WEEK_MS;
  const gone = Date.parse(reportedAt) - start;
  if (gone < 12 * 3_600_000 || w.utilization >= 1) return undefined;
  const byReset = w.utilization / (gone / WEEK_MS);
  if (byReset <= 1) return { byReset };
  const runsOut = start + gone / w.utilization;
  return runsOut > now ? { runsOut } : undefined;
}

export interface WeeklyLimit {
  codex: boolean;
  /** The machines signed in to the account. */
  machines: string[];
  window: LimitWindow;
  reportedAt: string;
}

/** The weekly limit of each account the workers reported one of. Machines on one account say
 *  the same reset, at different times: resets under a minute apart are one account, and the
 *  latest report counts. A window that has reset says nothing and is left out. */
export function weeklyLimits(workers: WorkerInfo[], now: number): WeeklyLimit[] {
  const out: WeeklyLimit[] = [];
  for (const w of workers) {
    for (const [codex, limits] of [
      [false, w.limits],
      [true, w.codex_limits],
    ] as const) {
      const window = limits?.seven_day;
      if (!limits || !window || window.resets_at * 1000 <= now) continue;
      const account = out.find((a) => a.codex === codex && Math.abs(a.window.resets_at - window.resets_at) < 60);
      if (!account) out.push({ codex, machines: [w.name], window, reportedAt: limits.reported_at });
      else {
        account.machines.push(w.name);
        if (Date.parse(limits.reported_at) > Date.parse(account.reportedAt)) {
          account.window = window;
          account.reportedAt = limits.reported_at;
        }
      }
    }
  }
  return out;
}

export interface Share {
  name: string;
  /** Absent for a model with no price. */
  value?: number;
  /** The color of its bar, where not the accent. */
  color?: string;
}

export interface ModelShare extends Share {
  /** Index in the report's `models`. */
  index: number;
  /** The model's id, empty when the runtime did not name it. */
  id: string;
}

/** A part of a whole in percent. */
export const percent = (part: number) => (part >= 0.01 ? `${Math.round(part * 100)}%` : '<1%');

/** The colors of the models: each one asked about the first time takes the next of the theme's
 *  eight (`theme.ts`) and keeps it; the ones after those are grey. */
export function modelColors(): (id: string) => string {
  const taken = new Map<string, string>();
  return (id) => {
    let color = taken.get(id);
    if (!color) taken.set(id, (color = taken.size < 8 ? `var(--model-${taken.size + 1})` : 'var(--muted)'));
    return color;
  };
}

const allTokens = (t: CostTokens) => t.input + t.output + t.cache_read + t.cache_write;

/** The models with something to show, the biggest first, those with no price last. */
export function modelShares(models: UsageModel[], by: 'cost' | 'tokens', name: (model: string | undefined) => string): ModelShare[] {
  return models
    .map((m, index) => ({ index, id: m.model ?? '', name: name(m.model), value: by === 'tokens' ? allTokens(m.tokens) : m.cost_usd }))
    .filter((s) => s.value !== 0)
    .sort((a, b) => (b.value ?? -1) - (a.value ?? -1));
}

const KINDS = [
  { id: 'cache_read', name: 'Cache read' },
  { id: 'cache_write', name: 'Cache write' },
  { id: 'output', name: 'Output' },
  { id: 'input', name: 'Input' },
] as const;

/** Cost or tokens by kind of tokens, the biggest first; the cost the report does not split is
 *  "Other". */
export function kindShares(models: UsageModel[], by: 'cost' | 'tokens'): Share[] {
  const sum = (value: (m: UsageModel) => number) => models.reduce((n, m) => n + value(m), 0);
  const out = KINDS.map((k) => ({ name: k.name, value: sum((m) => (by === 'tokens' ? m.tokens[k.id] : (m.cost_parts?.[k.id] ?? 0))) }))
    .filter((s) => s.value > 0)
    .sort((a, b) => b.value - a.value);
  const other = by === 'cost' ? sum((m) => m.cost_usd ?? 0) - out.reduce((n, s) => n + s.value, 0) : 0;
  // Parts that sum up to the cost still differ from it by a rounding error.
  return other > 1e-6 ? [...out, { name: 'Other', value: other }] : out;
}

export interface ModelColumns {
  step: UsageStep;
  /** The start of each column. */
  starts: string[];
  /** What each model (an index in the report's `models`) spent in the column. */
  values: Map<number, number>[];
}

/** The report's columns with what each model spent in them; more than 7 days are summed by
 *  calendar week, Monday first, a week starting with its first day in the period. */
export function modelColumns(report: UsageReport, by: 'cost' | 'tokens'): ModelColumns {
  const weekly = report.step === 'day' && report.columns.length > 7;
  const starts: string[] = [];
  let week = '';
  // The column of the chart each column of the report goes into.
  const into = report.columns.map((start) => {
    if (weekly) {
      const monday = new Date(start);
      monday.setDate(monday.getDate() - ((monday.getDay() + 6) % 7));
      if (monday.toDateString() === week) return starts.length - 1;
      week = monday.toDateString();
    }
    return starts.push(start) - 1;
  });
  const values = starts.map(() => new Map<number, number>());
  for (const c of report.model_cells) {
    const column = values[into[c.column]];
    column.set(c.model, (column.get(c.model) ?? 0) + (by === 'tokens' ? c.tokens : c.cost_usd));
  }
  return { step: weekly ? 'week' : report.step, starts, values };
}
