// The usage page (`#/usage`, SPEC §6 "Usage"): what the owner's sessions spent and how long
// their agents worked over a period, in the place of the session column and the chat as the
// search page (a phone's whole screen). The weekly limits, the period's three sums, a map with a
// row per project and a column per hour, day, week or month (a cell opens its sessions), the
// cost by model beside the models' shares column by column, and the cost by kind of tokens beside
// the chosen metric by hour of the day.

import type { ComponentChildren, RefObject } from 'preact';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { WorkerInfo } from '../api';
import type { AppState } from '../app';
import type { UsageReport } from '../proto';
import {
  FORMAT,
  METRICS,
  PERIODS,
  axisLabel,
  biggestFirst,
  buildMap,
  columnName,
  columnTitle,
  kindShares,
  modelColors,
  modelColumns,
  modelShares,
  nearestColumn,
  pace,
  percent,
  readUsage,
  strength,
  usageHash,
  weeklyLimits,
  type Figures,
  type Metric,
  type ModelShare,
  type ProjectRow,
  type Share,
  type UsageMap,
  type UsageState,
  type WeeklyLimit,
} from '../usage';
import { projectName } from './Appearance';
import { useSubscription } from './hooks';
import { modelName } from './labels';
import { Loading } from './Loading';
import { PageBack, usePageEsc } from './pageback';

/** "Sun 00:00". */
const weekdayTime = (ms: number) => {
  const d = new Date(ms);
  return `${d.toLocaleDateString('en-US', { weekday: 'short' })} ${d.toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })}`;
};

function WeeklyRow({ limit, alone }: { limit: WeeklyLimit; alone: boolean }) {
  const used = limit.window.utilization;
  const rate = pace(limit.window, limit.reportedAt, Date.now());
  const label = `Weekly limit${alone ? '' : `, ${limit.machines.join(', ')}`}${limit.codex ? ' (Codex)' : ''}`;
  return (
    <div class="usage-limit">
      <span>{label}</span>
      <span class="usage-limit-used">
        <span class="usage-limit-bar" aria-hidden="true">
          <span style={{ width: `${Math.min(1, used) * 100}%` }} />
        </span>
        {Math.round(used * 100)}%
      </span>
      <span class="usage-limit-rest">
        {rate && 'runsOut' in rate && <span class="usage-limit-warn">runs out {weekdayTime(rate.runsOut)} at this pace</span>}
        <span>resets {weekdayTime(limit.window.resets_at * 1000)}</span>
        {rate && 'byReset' in rate && <span>about {Math.round(rate.byReset * 100)}% by then at this pace</span>}
      </span>
    </div>
  );
}

/** The width of an element, followed; 0 before it is laid out. */
function useWidth(ref: RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const el = ref.current!;
    setWidth(el.clientWidth);
    if (typeof ResizeObserver !== 'function') return;
    const observer = new ResizeObserver(() => setWidth(el.clientWidth));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  return width;
}

/** The room a column's label needs, with a space after it. */
const LABEL_WIDTH = { hour: 18, day: 42, week: 42, month: 54 } as const;

/** Which columns are labeled: none of the labels overlaps the next one. A phone has room for
 *  every label of a few columns, else for the first, the middle and the last; hours go by six. */
function labeled(step: UsageReport['step'], count: number, width: number, phone: boolean): (i: number) => boolean {
  const fits = width ? Math.ceil((LABEL_WIDTH[step] * count) / width) : 1;
  if (phone && step !== 'hour') {
    return fits <= 1 ? () => true : (i) => i === 0 || i === count - 1 || i === Math.floor((count - 1) / 2);
  }
  const every = Math.max(fits, phone ? 6 : count > 31 ? 7 : count > 10 ? 3 : 1);
  return (i) => i % every === 0;
}

/** Columns side by side: what stands in each, the labels under them and a value above one. */
function Columns({
  count,
  column,
  label,
  peak,
  class: extra = '',
  style,
}: {
  count: number;
  column: (i: number) => { children: ComponentChildren; tip?: string; class?: string };
  /** For the width the columns have, what stands under each; `class` aligns it. */
  label: (width: number) => (i: number) => { text: string | false; class?: string };
  peak?: { at: number; text: string };
  class?: string;
  style?: { gridColumn: string };
}) {
  const ref = useRef<HTMLDivElement>(null);
  const labels = label(useWidth(ref));
  const indexes = Array.from({ length: count }, (_, i) => i);
  // Over its column, the value grows away from the nearer edge of the chart and stays inside it.
  const at = peak && `${((peak.at + 0.5) / count) * 100}%`;
  return (
    <div ref={ref} class={`usage-chart ${extra}`} style={style}>
      <div class="usage-bars">
        {indexes.map((i) => {
          const { children, tip, class: own = '' } = column(i);
          return (
            <span key={i} class={`usage-bar-col ${own}`} data-tip={tip}>
              {children}
            </span>
          );
        })}
        {peak && (
          <span class="usage-peak" style={{ left: at, transform: `translateX(-${at})` }}>
            {peak.text}
          </span>
        )}
      </div>
      <div class="usage-axis" aria-hidden="true">
        {indexes.map((i) => {
          const { text, class: own } = labels(i);
          return (
            <span key={i} class={own}>
              {text !== false && <span>{text}</span>}
            </span>
          );
        })}
      </div>
    </div>
  );
}

/** A bar as high as its share of the biggest one; nothing has no height. */
const bar = (value: number, max: number) => <span style={{ height: value ? `${Math.max((value / max) * 100, 1.5)}%` : 0 }} />;

/** The sums of the map's columns as bars, the biggest one's value above it. */
function Chart({ report, map, by, phone }: { report: UsageReport; map: UsageMap; by: Metric; phone: boolean }) {
  const count = report.columns.length;
  const values = map.columns.map((c) => c[by]);
  const max = Math.max(0, ...values);
  // A label at an edge of a phone's screen grows inward.
  const edge = (i: number) => (!phone || count <= 8 ? '' : i === 0 ? 'is-first' : i === count - 1 && report.step !== 'hour' ? 'is-last' : '');
  return (
    <Columns
      count={count}
      style={phone ? undefined : { gridColumn: `2 / span ${count}` }}
      column={(i) => ({ children: bar(values[i], max), tip: `${columnName(report.step, report.columns[i])} · ${FORMAT[by](values[i])}` })}
      label={(width) => {
        const show = labeled(report.step, count, width, phone);
        return (i) => ({ text: show(i) && axisLabel(report.step, report.columns[i]), class: edge(i) });
      }}
      peak={max > 0 ? { at: values.indexOf(max), text: FORMAT[by](max) } : undefined}
    />
  );
}

/** A column per week (or per column of a short period), divided by the models' shares in it, the
 *  list's first model at the bottom. */
function ModelShares({ report, by, models }: { report: UsageReport; by: 'cost' | 'tokens'; models: ModelShare[] }) {
  const { step, starts, values } = modelColumns(report, by);
  if (!models.length) return <div />;
  const title = `By ${step}`;
  return (
    <section class="usage-weeks" aria-label={title}>
      <h2>{title}</h2>
      <Columns
        count={starts.length}
        column={(i) => {
          const sum = [...values[i].values()].reduce((n, v) => n + v, 0);
          return {
            class: 'usage-stack',
            children: models.map((m) => {
              const share = (values[i].get(m.index) ?? 0) / sum;
              // Thinner than the gap to the next part.
              if (!(share >= 0.01)) return null;
              const tip = `${columnName(step, starts[i])} · ${m.name} · ${percent(share)}`;
              return <i key={m.index} style={{ flexGrow: share * 100, background: m.color }} data-tip={tip} />;
            }),
          };
        }}
        label={(width) => {
          const pitch = Math.min(width / starts.length, 90);
          const every = pitch ? Math.ceil(LABEL_WIDTH[step] / pitch) : 1;
          return (i) => ({ text: i % every === 0 && axisLabel(step, starts[i]) });
        }}
      />
    </section>
  );
}

/** The chosen metric by the hour of the day, the busiest one named. */
function Hours({ report, by }: { report: UsageReport; by: Metric }) {
  const values = report.hours.map((h) => (by === 'cost' ? h.cost_usd : by === 'tokens' ? h.tokens : h.work_ms));
  const max = Math.max(0, ...values);
  const busiest = values.indexOf(max);
  const hour = (i: number) => String(i).padStart(2, '0');
  const title = `${METRICS.find((m) => m.id === by)!.label} by hour of day`;
  return (
    <section class="usage-hours" aria-label={title}>
      <h2>{title}</h2>
      <Columns
        count={values.length}
        column={(i) => ({
          class: max > 0 && i === busiest ? 'is-peak' : '',
          children: bar(values[i], max),
          tip: `${hour(i)}:00 · ${FORMAT[by](values[i])}`,
        })}
        label={() => (i) => ({ text: i % 6 === 0 && hour(i) })}
        peak={max > 0 ? { at: busiest, text: `${hour(busiest)}:00 · ${FORMAT[by](max)}` } : undefined}
      />
    </section>
  );
}

/** A cell of the map: a button when something is in it, or when its sessions are open (they stay
 *  so while the metric changes to one it has nothing of). */
function Cell({
  project,
  report,
  row,
  column,
  by,
  max,
  open,
  onClick,
}: {
  project: string;
  report: UsageReport;
  row: ProjectRow;
  column: number;
  by: Metric;
  max: number;
  open: boolean;
  onClick?: () => void;
}) {
  const value = row.cells.get(column)?.total[by] ?? 0;
  if (!value && !open) return <span class="usage-cell is-empty" />;
  const name = columnName(report.step, report.columns[column]);
  return (
    <button
      type="button"
      class={`usage-cell ${value ? '' : 'is-empty'} ${open ? 'is-open' : ''}`}
      style={value ? { '--strength': `${strength(value, max)}%` } : undefined}
      aria-label={`${project}, ${name}, ${FORMAT[by](value)}`}
      aria-expanded={open}
      data-column={column}
      data-tip={`${project}, ${name} · ${FORMAT[by](value)}`}
      onClick={onClick}
    />
  );
}

/** The sessions of one cell, the biggest first. */
function CellSessions({
  report,
  row,
  project,
  column,
  by,
  phone,
}: {
  report: UsageReport;
  row: ProjectRow;
  project: string;
  column: number;
  by: Metric;
  phone: boolean;
}) {
  const [all, setAll] = useState(false);
  const order = biggestFirst(by);
  const sessions = [...row.cells.get(column)!.sessions].sort(([, a], [, b]) => order(a, b));
  const shown = all || sessions.length <= 13 ? sessions : sessions.slice(0, 12);
  const title = `${project}, ${columnTitle(report.step, report.columns[column])}`;
  /** A phone says under the title what the figure at the right does not. */
  const rest = (figures: Figures) =>
    METRICS.filter((m) => m.id !== by && figures[m.id] > 0)
      .map((m) => `${FORMAT[m.id](figures[m.id])}${m.id === 'tokens' ? ' tokens' : ''}`)
      .join(' · ');
  return (
    <section class="usage-pick" aria-label={title}>
      <h3>{title}</h3>
      {shown.map(([index, figures]) => {
        const { id, title } = report.sessions[index];
        return (
          <a key={id} class="usage-session" href={`#/s/${id}`}>
            <span class="usage-session-name">
              <span class="usage-session-title">{title}</span>
              {phone && <span class="usage-session-rest">{rest(figures)}</span>}
            </span>
            {METRICS.filter((m) => !phone || m.id === by).map((m) => (
              <span key={m.id} class={`usage-value ${m.id === by ? 'is-on' : ''}`}>
                {FORMAT[m.id](figures[m.id])}
              </span>
            ))}
            <span class="usage-go" aria-hidden="true">
              ›
            </span>
          </a>
        );
      })}
      {sessions.length > 13 && (
        <button type="button" class="usage-more" onClick={() => setAll(!all)}>
          {all ? 'Show fewer sessions' : `Show all ${sessions.length} sessions`}
        </button>
      )}
    </section>
  );
}

/** The cell whose sessions are open: a project and the start of a column. */
interface Picked {
  project: string;
  start: string;
}

function ProjectMap({
  app,
  report,
  map,
  by,
  phone,
  picked,
  onPick,
  onBy,
}: {
  app: AppState;
  report: UsageReport;
  map: UsageMap;
  by: Metric;
  phone: boolean;
  picked: Picked | null;
  onPick: (picked: Picked | null) => void;
  onBy: (by: Metric) => void;
}) {
  const count = report.columns.length;
  const order = biggestFirst(by);
  const rows = [...map.projects].sort((a, b) => order(a.total, b.total));
  const max = Math.max(0, ...rows.flatMap((r) => [...r.cells.values()].map((c) => c.total[by])));
  const name = (row: ProjectRow) => {
    const known = app.project(row.id);
    return known ? projectName(known) : row.name;
  };
  const openColumn = (row: ProjectRow) => {
    const i = picked?.project === row.id ? report.columns.indexOf(picked.start) : -1;
    return row.cells.has(i) ? i : undefined;
  };
  const toggle = (row: ProjectRow, column: number) =>
    onPick(openColumn(row) === column ? null : { project: row.id, start: report.columns[column] });
  const cells = (row: ProjectRow, onClick?: (column: number) => void) =>
    report.columns.map((start, i) => (
      <Cell
        key={start}
        project={name(row)}
        report={report}
        row={row}
        column={i}
        by={by}
        max={max}
        open={openColumn(row) === i}
        onClick={onClick && (() => onClick(i))}
      />
    ));
  const sessions = (row: ProjectRow) => {
    const column = openColumn(row);
    return (
      column !== undefined && (
        <CellSessions key={`${row.id}/${column}`} report={report} row={row} project={name(row)} column={column} by={by} phone={phone} />
      )
    );
  };

  if (phone) {
    const tap = (row: ProjectRow, e: MouseEvent) => {
      const strip = e.currentTarget as HTMLElement;
      // A key pressed on a cell's button names its cell; a finger is nearer to some cell.
      let column = (e.target as HTMLElement).dataset.column;
      if (e.detail) {
        const box = strip.getBoundingClientRect();
        const filled = report.columns.map((_, i) => i).filter((i) => row.cells.get(i)?.total[by] || i === openColumn(row));
        column = nearestColumn(filled, count, (e.clientX - box.left) / box.width)?.toString();
      }
      if (column !== undefined) toggle(row, Number(column));
    };
    return (
      <>
        <Chart report={report} map={map} by={by} phone />
        <div>
          {rows.map((row) => (
            <div key={row.id} class="usage-row">
              <div class="usage-row-head">
                <span class="usage-name">{name(row)}</span>
                <b>{FORMAT[by](row.total[by])}</b>
              </div>
              <div class="usage-strip" onClick={(e) => tap(row, e)}>
                {cells(row)}
              </div>
              {sessions(row)}
            </div>
          ))}
        </div>
      </>
    );
  }

  const column = `minmax(0, ${count < 10 ? '90px' : '1fr'})`;
  return (
    <div
      class="usage-map"
      style={{
        gridTemplateColumns: `auto repeat(${count}, ${column}) var(--usage-figures)`,
        columnGap: count > 31 ? '1px' : '2px',
      }}
    >
      <span />
      <Chart report={report} map={map} by={by} phone={false} />
      {METRICS.map((m) => (
        <button type="button" key={m.id} class={`usage-th ${m.id === by ? 'is-on' : ''}`} aria-pressed={m.id === by} onClick={() => onBy(m.id)}>
          {m.label}
          {m.id === by && ' ↓'}
        </button>
      ))}
      <span />
      {rows.map((row) => (
        <div key={row.id} class="usage-row">
          <span class="usage-name" title={name(row)}>
            {name(row)}
          </span>
          {cells(row, (i) => toggle(row, i))}
          {METRICS.map((m) => (
            <span key={m.id} class={`usage-value ${m.id === by ? 'is-on' : ''}`}>
              {FORMAT[m.id](row.total[m.id])}
            </span>
          ))}
          <span />
          {sessions(row)}
        </div>
      ))}
    </div>
  );
}

function ShareList({ title, shares, format }: { title: string; shares: Share[]; format: (value: number) => string }) {
  if (!shares.length) return null;
  const max = Math.max(...shares.map((s) => s.value ?? 0));
  const sum = shares.reduce((n, s) => n + (s.value ?? 0), 0);
  return (
    <section class="usage-shares" aria-label={title}>
      <h2>{title}</h2>
      <ul>
        {shares.map((s) => (
          <li key={s.name}>
            <span class="usage-share-name">
              {s.color && <span class="usage-dot" style={{ background: s.color }} />}
              {s.name}
            </span>
            <span class="usage-share-track" aria-hidden="true">
              {s.value !== undefined && <span style={{ width: `${Math.max((s.value / max) * 100, 0.5)}%`, background: s.color }} />}
            </span>
            <span class="usage-share-value">{s.value === undefined ? 'No price' : format(s.value)}</span>
            <span class="usage-share-part">
              {s.value === undefined ? '' : percent(s.value / sum)}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** The value of what the pointer is over, by its `data-tip`. */
function Tooltip({ area }: { area: RefObject<HTMLElement | null> }) {
  const [tip, setTip] = useState<{ text: string; x: number; y: number } | null>(null);
  useEffect(() => {
    const el = area.current!;
    const move = (e: PointerEvent) => {
      const text = e.pointerType !== 'touch' && (e.target as Element).closest<HTMLElement>('[data-tip]')?.dataset.tip;
      setTip(text ? { text, x: e.clientX, y: e.clientY } : null);
    };
    const hide = () => setTip(null);
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerleave', hide);
    el.addEventListener('scroll', hide);
    return () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerleave', hide);
      el.removeEventListener('scroll', hide);
    };
  }, []);
  if (!tip) return null;
  return (
    <div class={`usage-tip ${tip.x > innerWidth / 2 ? 'is-left' : ''}`} role="tooltip" style={{ left: `${tip.x}px`, top: `${tip.y}px` }}>
      {tip.text}
    </div>
  );
}

/** A request's answer, the last one kept while the next is on its way. */
function useLoaded<T>(load: () => Promise<T>, deps: unknown[]) {
  const [data, setData] = useState<T | undefined>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let live = true;
    setBusy(true);
    setError(null);
    load()
      .then(
        (d) => live && setData(() => d),
        (e: Error) => live && setError(e.message),
      )
      .finally(() => live && setBusy(false));
    return () => {
      live = false;
    };
  }, [...deps, attempt]);
  return { data, busy, error, retry: () => setAttempt((n) => n + 1) };
}

/** The usage page. `back` is where "‹ <project>" and Esc go. */
export function UsagePage({ app, phone = false, back }: { app: AppState; phone?: boolean; back: string }) {
  useSubscription((fn) => app.onChange(fn), [app]);
  const [state, setState] = useState(() => readUsage(location.hash));
  const [picked, setPicked] = useState<Picked | null>(null);
  // A model keeps its color for as long as the page is open.
  const [color] = useState(modelColors);
  const root = useRef<HTMLElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const set = (patch: Partial<UsageState>) => setState((s) => ({ ...s, ...patch }));
  const { period, by } = state;

  // The address follows the page without a new history entry.
  useEffect(() => {
    history.replaceState(history.state, '', usageHash(state));
  }, [state]);
  // And the page follows an address opened while it is on screen (the bar's own button).
  useEffect(() => {
    const on = () => location.hash.startsWith('#/usage') && setState(readUsage(location.hash));
    addEventListener('hashchange', on);
    return () => removeEventListener('hashchange', on);
  }, []);
  useEffect(() => setPicked(null), [period]);
  usePageEsc(root, back);

  const usage = useLoaded(() => app.api.usage(period), [app, period]);
  const workers = useLoaded<WorkerInfo[]>(() => app.api.workers(), [app]);
  const report = usage.data;
  const map = useMemo(() => report && buildMap(report), [report]);
  const limits = weeklyLimits(workers.data ?? [], Date.now());
  const what = by === 'tokens' ? 'Tokens' : 'Cost';
  const money = by === 'tokens' ? 'tokens' : 'cost';

  let body;
  if (usage.error) {
    body = (
      <div class="usage-state">
        <div class="error-text" role="alert">
          {usage.error}
        </div>
        <button type="button" class="btn btn-outline" onClick={usage.retry}>
          Try again
        </button>
      </div>
    );
  } else if (!report || !map) {
    body = <Loading center />;
  } else if (!report.cells.length) {
    body = <div class="usage-state">Nothing in this period.</div>;
  } else {
    const models = modelShares(report.models, money, (m) => (m ? modelName(m) : 'Unknown model')).map((s) => ({ ...s, color: color(s.id) }));
    body = (
      <>
        <div class="usage-figures">
          {METRICS.map((m) => (
            <button type="button" key={m.id} class={`usage-figure ${m.id === by ? 'is-on' : ''}`} aria-pressed={m.id === by} onClick={() => set({ by: m.id })}>
              <span>{m.label}</span>
              <b>{FORMAT[m.id](map.total[m.id])}</b>
            </button>
          ))}
        </div>
        <p class="usage-note">Cost is at API prices. Working time is the sum over all sessions, without the time an agent waited for you.</p>
        <ProjectMap
          app={app}
          report={report}
          map={map}
          by={by}
          phone={phone}
          picked={picked}
          onPick={setPicked}
          onBy={(by) => set({ by })}
        />
        <div class="usage-split">
          <ShareList title={`${what} by model`} shares={models} format={FORMAT[money]} />
          <ModelShares report={report} by={money} models={models} />
          <ShareList title={`${what} by kind of tokens`} shares={kindShares(report.models, money)} format={FORMAT[money]} />
          {/* Today's map is by hours already. */}
          {report.step !== 'hour' && <Hours report={report} by={by} />}
        </div>
      </>
    );
  }

  return (
    <section ref={root} class="page usage-page" aria-label="Usage" aria-busy={usage.busy}>
      <header class="bar usage-head">
        <PageBack app={app} back={back} phone={phone} />
        <h1>Usage</h1>
        <div class="seg-group usage-periods" role="group" aria-label="Period">
          {PERIODS.map((p) => (
            <button type="button" key={p.id} class={`seg ${p.id === period ? 'is-on' : ''}`} aria-pressed={p.id === period} onClick={() => set({ period: p.id })}>
              {p.label}
            </button>
          ))}
        </div>
      </header>
      <div ref={scroll} class="usage-scroll">
        <div class="usage-body">
          {limits.length > 0 && (
            <div class="usage-limits">
              {limits.map((l) => (
                <WeeklyRow key={`${l.codex}/${l.window.resets_at}`} limit={l} alone={limits.length === 1} />
              ))}
            </div>
          )}
          <div class={`usage-report ${usage.busy && report ? 'is-loading' : ''}`}>{body}</div>
        </div>
      </div>
      <Tooltip area={scroll} />
    </section>
  );
}
