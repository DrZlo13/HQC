// Live cards in the chat (SPEC 0.313). While its script runs, a card stands first in the block
// above the input: a head with its title, "Live", the time since it started and ■, its page in a
// frame under it; all the cards together are at most 45 % of the chat's height and scroll inside.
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
//   above the chat), `press {id}`, `ack` (after each message of the client; the first one ends the
//   frame's wait for its page's scheme).

import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { ApiError } from '../api';
import type { ArtifactStore } from '../artifacts';
import type { HangMarks, LiveCards } from '../livecards';
import type { CardEnded, CardStarted, CardValues, LiveCard } from '../proto';
import { useArtifactUrl, useNearViewport } from './attachments';
import { useNow } from './hooks';
import { IconStop } from './icons';
import { formatTimer } from './labels';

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

/** The height of the chat around `ref` (its `.chat`), followed as it changes; 0 until known. */
function useChatHeight(ref: { current: Element | null }): number {
  const [h, setH] = useState(0);
  useLayoutEffect(() => {
    const chat = ref.current?.closest('.chat');
    if (!chat) return;
    const measure = () => setH(chat.clientHeight);
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const watch = new ResizeObserver(measure);
    watch.observe(chat);
    return () => watch.disconnect();
  }, []);
  return h;
}

/** Presses of a frame that wait while one is on its way to the hub. */
const PRESS_QUEUE = 8;

/** A card's page in its frame, or, where a page of this card has hung the client before (WebKit
 *  runs it on the client's own thread), "Show page" in its place. `maxHeight`: the chat's. */
function CardFrame({ page, host, maxHeight }: { page: CardPage; host: CardHost; maxHeight: number }) {
  const { artifacts, marks } = host;
  const url = useArtifactUrl(artifacts, page.artifact);
  const [hung, setHung] = useState(() => marks.hung(page.card));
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

/** What a live card needs from the chat besides its frame's host. */
export interface LiveCardActions extends CardHost {
  cards: Pick<LiveCards, 'values' | 'watch'>;
  press(cardId: string, id: string): Promise<void>;
  stop(cardId: string): Promise<void>;
  /** The session's worker is not connected. */
  offline: boolean;
  now?: () => number;
}

function LiveCardView({ card, actions, maxHeight }: { card: LiveCard; actions: LiveCardActions; maxHeight: number }) {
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
  return (
    <section class="livecard" aria-label={`Live card ${card.title}`} data-card={card.card_id}>
      <div class="livecard-head">
        <span class="livecard-title">{card.title}</span>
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
  const chat = useChatHeight(box);
  return (
    <div class="livecards" ref={box} style={chat ? { maxHeight: `${Math.floor(chat * 0.45)}px` } : undefined}>
      {cards.map((c) => (
        <LiveCardView key={c.card_id} card={c} actions={actions} maxHeight={chat} />
      ))}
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
  const chat = useChatHeight(box);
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
