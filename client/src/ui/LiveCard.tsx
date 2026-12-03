// Live cards (SPEC 0.313). While its script runs, a card stands first in the block above the
// chat's input: a head with its title, "Live", the time since it started and ■, its page in a
// frame under it; all the cards together are at most 45 % of the chat's height and scroll inside.
// The same card stands on the home screen too (`HomeCards`), first on a phone's first screen
// (both views) and at the top of a desktop's session column, with its project and session in the
// head, scrolling with the list.
// Once the script ended, the card stands in the feed where it started, with its last values, its
// end in the head, and its buttons off.
//
// The page is an `html` artifact of the session on the hub's artifact domain, in
// `iframe sandbox="allow-scripts"` with the hub's CSP: an opaque origin, no network. It talks to
// the client by `postMessage` only, a message taken from the frame's own window alone:
// - to the page: `init {values, theme, live}` on each `load` of the frame, `set {values, full}`
//   (the keys that changed, a `null` deletes one; `full`: all of them), `theme {vars}`,
//   `pressed {id, ok}` (whether the hub took a press);
// - from the page: `height {h}` (set on the frame at most once a frame of the page and never
//   above the chat's height, on the home screen the list's), `press {id}`, `ack` (after each
//   message of the client; the first one ends the frame's wait for its page's scheme).
// A card stands in two places at once on a desktop (the column and the chat): each has a frame
// of its own, and "Show page" in one shows the frame in both (`HangMarks.onClear`).

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError } from '../api';
import type { AppState } from '../app';
import { ArtifactStore, sharedLinks } from '../artifacts';
import type { HangMarks, LiveCards } from '../livecards';
import type { CardEnded, CardStarted, CardValues, LiveCard, Project, SessionInfo } from '../proto';
import { cardTheme, colorHex, themeVars } from '../theme';
import { useArtifactUrl, useNearViewport } from './attachments';
import { useNow } from './hooks';
import { IconStop } from './icons';
import { formatTimer } from './labels';
import { PhoneTile } from './Appearance';
import { titleOf } from './sessions';

/** What a card's frame needs from the page around it. */
export interface CardHost {
  artifacts: ArtifactStore;
  /** The variables of hqc's set in the page (`cardTheme`). */
  theme: Record<string, string>;
  marks: HangMarks;
}

/** A card's page as one frame shows it. */
interface CardPage {
  card: string;
  /** The page, an `html` artifact of the session. */
  artifact: string;
  title: string;
  live: boolean;
  /** The values when the page loads. */
  values(): CardValues;
  /** The changes of the values while the card is live. */
  watch?(fn: (values: CardValues, full: boolean) => void): () => void;
  /** A button of the page pressed; true once the hub took it. */
  press?(id: string): Promise<boolean>;
  /** A press of the page was not sent: too many waited. */
  dropped?(): void;
}

/** The height of the element around `ref` that `selector` names (the chat's `.chat`, the list's
 *  `.session-scroll`), followed as it changes; 0 until known. */
function useHostHeight(ref: { current: Element | null }, selector: string): number {
  const [h, setH] = useState(0);
  useLayoutEffect(() => {
    const host = ref.current?.closest(selector);
    if (!host) return;
    const measure = () => setH(host.clientHeight);
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const watch = new ResizeObserver(measure);
    watch.observe(host);
    return () => watch.disconnect();
  }, []);
  return h;
}

/** Presses of a frame that wait while one is on its way to the hub. */
const PRESS_QUEUE = 8;

/** A card's page in its frame, or, where a page of this card has hung the client before (WebKit
 *  runs it on the client's own thread), "Show page" in its place. `maxHeight`: the chat's, on the
 *  home screen the list's. */
function CardFrame({ page, host, maxHeight }: { page: CardPage; host: CardHost; maxHeight: number }) {
  const { artifacts, marks } = host;
  const url = useArtifactUrl(artifacts, page.artifact);
  const [hung, setHung] = useState(() => marks.hung(page.card));
  // "Show page" in another place of the same card shows this frame too.
  useEffect(() => marks.onClear(page.card, () => setHung(false)), [marks, page.card]);
  const box = useRef<HTMLDivElement>(null);
  // What the frame's handlers read at the time they run.
  const current = useRef({ page, theme: host.theme, maxHeight });
  current.current = { page, theme: host.theme, maxHeight };
  const link = useRef<{ post(m: object): void; loaded(): boolean; fit(): void } | null>(null);
  const shown = !!url && artifacts.isSeparateOrigin(url) && !hung;

  useLayoutEffect(() => {
    if (!shown) return;
    const card = page.card;
    const f = document.createElement('iframe');
    f.className = 'livecard-frame';
    f.title = page.title;
    f.setAttribute('sandbox', 'allow-scripts');
    f.setAttribute('referrerpolicy', 'no-referrer');
    // Until its page acks `init`, the frame wears the scheme of the page before it (`normal`): an
    // engine paints a frame whose scheme is not its document's on an opaque canvas, in WebKit a
    // white one over a dark chat while the page loads. Acked, the page wears the chat's scheme,
    // and the frame inherits it again.
    f.style.colorScheme = 'normal';
    // Messages the page has not acked; the frame being made is the first, acked with `init`.
    let waiting = 1;
    let loads = 0;
    let height = -1;
    let raf = 0;
    let gone = false;
    // The presses go to the hub one at a time, in the order the page sent them.
    const queue: string[] = [];
    let pressing = false;
    marks.open(card);
    const send = (m: object) => f.contentWindow?.postMessage({ hqc: 1, ...m }, '*');
    const post = (m: object) => {
      if (gone || !f.contentWindow) return;
      waiting++;
      send(m);
    };
    const pressNext = () => {
      const id = queue.shift();
      const press = current.current.page.press;
      if (id === undefined || gone || !press) {
        pressing = false;
        return;
      }
      pressing = true;
      void press(id).then((ok) => {
        post({ type: 'pressed', id, ok });
        pressNext();
      });
    };
    const fit = () => {
      if (height >= 0) f.style.height = `${Math.min(height, current.current.maxHeight || height)}px`;
    };
    const onLoad = () => {
      const { page: p, theme } = current.current;
      const init = { type: 'init', values: p.values(), theme: { vars: theme }, live: p.live };
      if (loads++ === 0) send(init);
      else post(init);
    };
    const onMessage = (e: MessageEvent) => {
      if (gone || e.source !== f.contentWindow || !e.source) return;
      const m = e.data as { type?: unknown; h?: unknown; id?: unknown } | null;
      if (!m || typeof m !== 'object') return;
      if (m.type === 'height' && typeof m.h === 'number' && Number.isFinite(m.h) && m.h >= 0) {
        height = Math.ceil(m.h);
        // At most once a frame, whatever the page sends.
        if (!raf)
          raf = requestAnimationFrame(() => {
            raf = 0;
            fit();
          });
      } else if (m.type === 'press' && typeof m.id === 'string') {
        const { page: p } = current.current;
        if (!p.live || !p.press) return;
        // A page can send presses from a timer, past the kit's disabled button: past
        // `PRESS_QUEUE` waiting, a press is answered not taken and the head says so.
        if (queue.length >= PRESS_QUEUE) {
          p.dropped?.();
          return post({ type: 'pressed', id: m.id, ok: false });
        }
        queue.push(m.id);
        if (!pressing) pressNext();
      } else if (m.type === 'ack' && waiting > 0) {
        waiting--;
        f.style.colorScheme = '';
      }
    };
    f.addEventListener('load', onLoad);
    addEventListener('message', onMessage);
    f.src = url!;
    box.current!.append(f);
    const unwatch = page.watch?.((values, full) => {
      if (loads) post({ type: 'set', values, full });
    });
    link.current = { post, loaded: () => loads > 0, fit };
    return () => {
      gone = true;
      link.current = null;
      unwatch?.();
      removeEventListener('message', onMessage);
      cancelAnimationFrame(raf);
      f.remove();
      marks.close(card);
    };
  }, [shown, url, page.card]);

  // The user's theme changed: the page takes it without a reload.
  const themeKey = JSON.stringify(host.theme);
  const themed = useRef(themeKey);
  useEffect(() => {
    if (themed.current === themeKey) return;
    themed.current = themeKey;
    if (link.current?.loaded()) link.current.post({ type: 'theme', vars: host.theme });
  }, [themeKey]);
  useEffect(() => link.current?.fit(), [maxHeight]);

  if (hung) {
    return (
      <div class="livecard-hung">
        <button
          type="button"
          class="btn btn-small"
          onClick={() => {
            marks.clear(page.card);
            setHung(false);
          }}
        >
          Show page
        </button>
      </div>
    );
  }
  return <div class="livecard-body" ref={box} />;
}

/** How long ■ stays off after the hub took the stop: a card still live after it can be stopped
 *  again (the worker may have missed the frame). */
const STOP_RETRY_MS = 10_000;

/** The ■ of a card and what came of the presses and the stop: the head shows it. */
function useCardControls(cardId: string, api: Pick<LiveCardActions, 'press' | 'stop'>) {
  const [note, setNote] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const retry = useRef(0);
  useEffect(() => () => clearTimeout(retry.current), []);
  const failed = (e: unknown) => e instanceof ApiError && e.status === 409;
  return {
    note,
    stopping,
    press: async (id: string) => {
      try {
        await api.press(cardId, id);
        setNote(null);
        return true;
      } catch {
        // Until the next press.
        setNote('Press not delivered');
        return false;
      }
    },
    dropped: () => setNote('Press not delivered'),
    stop: async () => {
      setStopping(true);
      try {
        await api.stop(cardId);
        // It stays until the hub's list says it ended; if it is still live after a while, ■ is
        // pressable again.
        clearTimeout(retry.current);
        retry.current = window.setTimeout(() => setStopping(false), STOP_RETRY_MS);
      } catch (e) {
        // `409`: the card is no longer live (the hub ends it itself while the worker is
        // offline); the hub's list takes it away.
        if (failed(e)) return setNote(null);
        setNote(`Not stopped: ${(e as Error).message}`);
        setStopping(false);
      }
    },
  };
}

/** What a live card needs from the page around it (the chat, the home screen) besides its frame's
 *  host. */
export interface LiveCardActions extends CardHost {
  cards: Pick<LiveCards, 'values' | 'watch'>;
  press(cardId: string, id: string): Promise<void>;
  stop(cardId: string): Promise<void>;
  /** The session's worker is not connected. */
  offline: boolean;
  now?: () => number;
}

/** What the cards of one session need from the page around them: the project's theme, the app's
 *  hang marks and API, whether the session's worker is connected. Built the same in the chat and
 *  on the home screen. */
export function cardActions(app: AppState, artifacts: ArtifactStore, project: Project | undefined, session: SessionInfo | undefined): LiveCardActions {
  return {
    artifacts,
    theme: cardTheme(colorHex(project?.color ?? 'teal'), app.theme()),
    marks: app.hangMarks,
    cards: app.cards,
    press: (card, id) => app.api.pressCard(card, id),
    stop: (card) => app.api.stopCard(card),
    offline: session?.state === 'worker_offline',
  };
}

/** A card on the home screen: its session and project name it, its project's colors dress it. */
interface CardHome {
  session?: SessionInfo;
  project?: Project;
  /** The project's `--accent` set, the page around the card wears another project's. */
  style: Record<string, string>;
}

function LiveCardView({ card, actions, maxHeight, home }: { card: LiveCard; actions: LiveCardActions; maxHeight: number; home?: CardHome }) {
  const now = useNow(1000, true, actions.now);
  const c = useCardControls(card.card_id, actions);
  const page: CardPage = {
    card: card.card_id,
    artifact: card.artifact_id,
    title: card.title,
    live: true,
    values: () => actions.cards.values(card.card_id),
    watch: (fn) => actions.cards.watch(card.card_id, fn),
    press: c.press,
    dropped: c.dropped,
  };
  const session = home && (home.session ? titleOf(home.session) : card.session_id.slice(-8));
  return (
    <section
      class="livecard"
      aria-label={home ? `Live card ${card.title}, session ${session}` : `Live card ${card.title}`}
      data-card={card.card_id}
      style={home?.style}
    >
      <div class="livecard-head">
        {home ? (
          <>
            {home.project && <PhoneTile p={home.project} />}
            <a class="livecard-title livecard-session" href={`#/s/${card.session_id}`}>
              {session}
            </a>
          </>
        ) : (
          <span class="livecard-title">{card.title}</span>
        )}
        <span class="livecard-state livecard-live">Live</span>
        <span class="livecard-time">{formatTimer(now - Date.parse(card.started_at))}</span>
        {actions.offline && <span class="livecard-note">worker offline</span>}
        {c.note && <span class="livecard-note livecard-note-error">{c.note}</span>}
        <button
          type="button"
          class="icon-btn livecard-stop"
          aria-label="Stop the card's script"
          title="Stop the card's script"
          disabled={c.stopping}
          onClick={() => void c.stop()}
        >
          <IconStop size={10} />
        </button>
      </div>
      <CardFrame page={page} host={actions} maxHeight={maxHeight} />
    </section>
  );
}

/** The live cards of the open chat, first in the block above the input. */
export function LiveCardsBlock({ cards, actions }: { cards: LiveCard[]; actions: LiveCardActions }) {
  const box = useRef<HTMLDivElement>(null);
  const chat = useHostHeight(box, '.chat');
  return (
    <div class="livecards" ref={box} style={chat ? { maxHeight: `${Math.floor(chat * 0.45)}px` } : undefined}>
      {cards.map((c) => (
        <LiveCardView key={c.card_id} card={c} actions={actions} maxHeight={chat} />
      ))}
    </div>
  );
}

/** The user's live cards on the home screen, all sessions' together, oldest first: first on a
 *  phone's first screen (both views) and at the top of a desktop's session column. Nothing while
 *  there are none. */
export function HomeCards({ app }: { app: AppState }) {
  const cards = app.cards.list;
  return cards.length > 0 ? <HomeCardsBlock app={app} cards={cards} /> : null;
}

/** The block of `HomeCards`, mounted while a card lives so the list's height is measured when
 *  it appears. It scrolls with the list: no height of its own, a frame at most as high as the
 *  list. */
function HomeCardsBlock({ app, cards }: { app: AppState; cards: LiveCard[] }) {
  const box = useRef<HTMLDivElement>(null);
  const height = useHostHeight(box, '.session-scroll');
  const artifacts = useMemo(() => new ArtifactStore(app.api, undefined, undefined, undefined, sharedLinks(app), app.artifactCache), [app]);
  return (
    <div class="session-group group-livecards" ref={box}>
      <div class="group-head">
        <span class="group-label">Live cards</span>
        <span class="group-count">{cards.length}</span>
      </div>
      <div class="livecards-home">
        {cards.map((c) => {
          const session = app.sessions.get(c.session_id);
          const project = session && app.project(session.project_id);
          const vars = themeVars(colorHex(project?.color ?? 'teal'), app.theme());
          const style = { '--accent': vars['--accent'], '--accent-text': vars['--accent-text'], '--accent-line': vars['--accent-line'] };
          return <LiveCardView key={c.card_id} card={c} actions={cardActions(app, artifacts, project, session)} maxHeight={height} home={{ session, project, style }} />;
        })}
      </div>
    </div>
  );
}

/** How a card ended, as its head says it. */
export function endLabel(end: CardEnded): string {
  switch (end.state) {
    case 'done':
      return 'Done';
    case 'stopped':
      return 'Stopped';
    case 'failed':
      return `Failed · ${end.code !== undefined ? `exit ${end.code}` : (end.signal ?? 'exit')}`;
    case 'lost':
      return 'Lost: the worker restarted';
    default:
      return 'Ended';
  }
}

/** A card the feed shows where it started: while it is live, a line that it stands above the
 *  input; once it ended, the card with its last values, its frame made only near the screen. */
export function CardBlock({ start, end, host }: { start: CardStarted; end?: CardEnded; host?: CardHost }) {
  if (!end) {
    return (
      <div class="line line-card">
        <span class="line-text">
          Live card <span class="livecard-line-title">{start.title}</span> started · above the input
        </span>
      </div>
    );
  }
  return <EndedCard start={start} end={end} host={host} />;
}

function EndedCard({ start, end, host }: { start: CardStarted; end: CardEnded; host?: CardHost }) {
  const box = useRef<HTMLElement>(null);
  const near = useNearViewport(box, true, false);
  const chat = useHostHeight(box, '.chat');
  const failed = end.state === 'failed';
  const page: CardPage = {
    card: start.card_id,
    artifact: end.artifact_id,
    title: start.title,
    live: false,
    values: () => end.values,
  };
  return (
    <section ref={box} class={`livecard livecard-ended livecard-${end.state}`} aria-label={`Live card ${start.title}`} data-card={start.card_id}>
      <div class="livecard-head">
        <span class="livecard-title">{start.title}</span>
        <span class={`livecard-state ${failed ? 'livecard-state-error' : ''}`}>{endLabel(end)}</span>
      </div>
      {failed && end.error_tail.trim() && <pre class="livecard-tail">{end.error_tail}</pre>}
      {near && host && <CardFrame page={page} host={host} maxHeight={chat} />}
    </section>
  );
}
