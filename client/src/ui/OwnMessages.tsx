// The map of the owner's messages (SPEC §6, 0.388): a column at the right of a chat on a computer
// with every message the owner wrote in the session, as text in a very small font, to find one by
// eye. The hub gives them in one request (`own_messages`), whatever part of the history the feed
// has. The messages the feed stands at are marked; a hover shows a message whole beside the
// column, a click takes the feed to it.

import type { RefObject } from 'preact';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Api } from '../api';
import type { OwnMessage } from '../proto';
import type { ChatSession } from '../session';
import { leadQuote } from './cards';
import { formatDay } from './labels';
import { Loading } from './Loading';

/** How long the pointer rests on a message before it shows whole, ms: a path to the text shown,
 *  over the messages between, does not change it. */
const HOVER_MS = 120;
/** Kept between the marked messages and the column's edge while it follows the feed, px. */
const EDGE = 40;

/** `feed`: the chat's scrolling element. `target`: the message a click is taking the feed to,
 *  while the history down to it loads. */
export function OwnMessages({
  api,
  chat,
  feed,
  target,
  onJump,
}: {
  api: Api;
  chat: ChatSession;
  feed: RefObject<HTMLElement | null>;
  target?: number;
  onJump: (seq: number) => void;
}) {
  const t = chat.timeline;
  const list = useRef<HTMLDivElement>(null);

  // One request for all of them, then one for what came after the last at each new message in the
  // feed. The hub alone tells the owner's own from the rest (a schedule's run, its notes).
  const [messages, setMessages] = useState<OwnMessage[] | null>(null);
  const [failed, setFailed] = useState(false);
  const got = useRef<OwnMessage[]>([]);
  const loading = useRef<Promise<void>>(Promise.resolve());
  const closed = useRef(false);
  const newest = lastWhere(t.events(), (e) => e.type === 'user.message')?.seq;
  const resting = useRef<ReturnType<typeof setTimeout>>(undefined);
  /** `upTo`: nothing to ask for once the request before it brought a message this new. */
  const load = (upTo = Infinity) => {
    loading.current = loading.current.then(async () => {
      if (closed.current || upTo <= (got.current.at(-1)?.seq ?? 0)) return;
      try {
        const more = await api.ownMessages(chat.id, got.current.at(-1)?.seq ?? 0);
        if (closed.current) return;
        got.current = [...got.current, ...more];
        setMessages(got.current);
        setFailed(false);
      } catch (e) {
        console.warn('own messages load failed', e);
        if (!closed.current) setFailed(true);
      }
    });
  };
  useEffect(() => load(newest), [newest]);
  useEffect(
    () => () => {
      closed.current = true;
      clearTimeout(resting.current);
    },
    [],
  );
  const kept = (messages ?? []).filter((m) => !t.isWithdrawn(m.seq));
  const shown = useMemo(() => kept, [messages, kept.length]);

  // Where the feed is: from the owner's message whose turn stands at the top of its window to the
  // last one at or above its bottom.
  const [here, setHere] = useState<{ from: number; to: number }>({ from: 0, to: 0 });
  const place = useRef(() => {});
  place.current = () => {
    const seqs = feed.current && seqsInView(feed.current);
    if (!seqs) return;
    const upTo = (seq: number) => lastWhere(shown, (m) => m.seq <= seq)?.seq ?? 0;
    const from = upTo(seqs[0]);
    const to = upTo(seqs[1]);
    if (from !== here.from || to !== here.to) setHere({ from, to });
  };
  const frame = useRef(0);
  const placeSoon = () => {
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(() => place.current());
  };
  // The feed changes with the chat's renders, this one's too.
  useEffect(placeSoon);
  useEffect(() => {
    const el = feed.current;
    el?.addEventListener('scroll', placeSoon, { passive: true });
    return () => {
      el?.removeEventListener('scroll', placeSoon);
      cancelAnimationFrame(frame.current);
    };
  }, []);

  // The column follows the feed, but not from under a pointer that reads it.
  const reading = useRef(false);
  useLayoutEffect(() => {
    const el = list.current;
    const marked = el?.querySelectorAll<HTMLElement>('.is-here');
    if (!el || !marked?.length || reading.current) return;
    const box = el.getBoundingClientRect();
    const above = marked[0].getBoundingClientRect().top - box.top - EDGE;
    const below = marked[marked.length - 1].getBoundingClientRect().bottom - box.bottom + EDGE;
    if (below > 0) el.scrollTop += below;
    else if (above < 0) el.scrollTop += above;
  }, [shown, here]);

  const [open, setOpen] = useState<{ message: OwnMessage; top: number } | null>(null);
  const rowOf = (e: Event) => (e.target as Element).closest<HTMLElement>('.own-map-row');
  const hover = (e: PointerEvent) => {
    clearTimeout(resting.current);
    const row = rowOf(e);
    const message = row && shown.find((m) => m.seq === Number(row.dataset.seq));
    if (!message) return;
    resting.current = setTimeout(() => {
      if (list.current) setOpen({ message, top: row.getBoundingClientRect().top - list.current.getBoundingClientRect().top });
    }, HOVER_MS);
  };

  const rows = useMemo(
    () =>
      shown.map((m) => (
        // Not in the Tab order: a thousand stops would stand between the feed and the input.
        <button
          key={m.seq}
          type="button"
          tabIndex={-1}
          class={`own-map-row${m.seq >= here.from && m.seq <= here.to ? ' is-here' : ''}`}
          data-seq={m.seq}
          aria-busy={m.seq === target}
        >
          {m.seq === target && <span class="spinner" role="status" aria-label="Loading the history down to this message" />}
          {/* What the owner says of a quote tells the message, not the quote. */}
          <span class="own-map-text">{leadQuote(m.text).rest || m.text}</span>
        </button>
      )),
    [shown, here, target],
  );
  return (
    <aside
      class="own-map"
      aria-label="My messages"
      onPointerEnter={() => (reading.current = true)}
      onPointerLeave={() => {
        reading.current = false;
        clearTimeout(resting.current);
        setOpen(null);
      }}
    >
      <div
        class="own-map-list"
        ref={list}
        onPointerOver={hover}
        onClick={(e) => {
          const row = rowOf(e);
          if (row) onJump(Number(row.dataset.seq));
        }}
      >
        {rows}
        {messages?.length === 0 && <div class="own-map-note">No messages of yours yet</div>}
        {failed ? (
          <div class="own-map-note">
            Not loaded{' '}
            <button type="button" class="btn-link" onClick={() => load()}>
              Retry
            </button>
          </div>
        ) : (
          !messages && <Loading center />
        )}
      </div>
      {open && (
        <WholeMessage key={open.message.seq} api={api} sessionId={chat.id} {...open} onPointerOver={() => clearTimeout(resting.current)} />
      )}
    </aside>
  );
}

/** A message whole, beside the column at the height of its row (`top`), inside the column's
 *  height. The rest of a cut text is read from its event. */
function WholeMessage({
  api,
  sessionId,
  message,
  top,
  onPointerOver,
}: {
  api: Api;
  sessionId: string;
  message: OwnMessage;
  top: number;
  onPointerOver: () => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [whole, setWhole] = useState<string | null>(message.cut ? null : message.text);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!message.cut) return;
    let gone = false;
    api
      .events(sessionId, message.seq - 1, 1)
      .then(({ events: [e] }) => {
        if (e?.type !== 'user.message') throw new Error('no such message');
        if (!gone) setWhole(e.payload.text);
      })
      .catch(() => !gone && setFailed(true));
    return () => {
      gone = true;
    };
  }, []);
  useLayoutEffect(() => {
    const el = box.current;
    const column = el?.parentElement;
    if (el && column) el.style.top = `${Math.max(0, Math.min(top, column.clientHeight - el.offsetHeight))}px`;
  });
  return (
    <div class="own-map-whole" ref={box} onPointerOver={onPointerOver}>
      <div class="own-map-time">{formatDay(message.ts, Date.now())}</div>
      <div class="own-map-body">{whole ?? `${message.text}…`}</div>
      {whole === null && (failed ? <div class="own-map-time">The rest did not load</div> : <Loading />)}
    </div>
  );
}

/** `Array.findLast`, which the client's oldest browsers lack. */
function lastWhere<T>(list: readonly T[], is: (x: T) => boolean): T | undefined {
  for (let i = list.length - 1; i >= 0; i--) if (is(list[i])) return list[i];
  return undefined;
}

/** The `seq`s of the first and the last block in the window of feed `el`; undefined for an empty
 *  feed. The blocks stand one under another, thousands after a jump far back: found by halves. */
function seqsInView(el: HTMLElement): [number, number] | undefined {
  const blocks = el.querySelectorAll<HTMLElement>('.feed-block[data-seq]');
  if (!blocks.length) return undefined;
  const view = el.getBoundingClientRect();
  /** The first block `past` holds for; it holds for all after it. */
  const first = (past: (r: DOMRect) => boolean) => {
    let lo = 0;
    let hi = blocks.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (past(blocks[mid].getBoundingClientRect())) hi = mid;
      else lo = mid + 1;
    }
    return lo;
  };
  const top = Math.min(first((r) => r.bottom > view.top), blocks.length - 1);
  const bottom = Math.max(first((r) => r.top >= view.bottom) - 1, top);
  return [Number(blocks[top].dataset.seq), Number(blocks[bottom].dataset.seq)];
}
