// WebSocket /api/ws (SPEC §6): `subscribe {session_id, after_seq}` per open chat,
// `subscribe_summary` for the session list, the open requests and the live cards. Frames are flat JSON (crates/hqc-proto
// client_frame). On every (re)connect the client repeats each subscription from the last
// `seq` it has seen. Where the browser can inflate, the connection asks for `?deflate=raw`: the
// hub then sends binary messages, one raw DEFLATE stream with a sync flush after each frame, each
// frame's JSON followed by "\n" (`Inflater`); a text message is a frame as it is.

import {
  parseServerFrame,
  type CardValues,
  type ClientFrame,
  type DeliveryChange,
  type HqcEvent,
  type LiveCard,
  type OpenRequest,
  type PrepareSession,
  type SessionSummary,
} from './proto';

export type ConnState = 'connecting' | 'open' | 'closed';

export interface SessionSubscriber {
  /** The `seq` to resume after; read at each (re)subscribe. */
  afterSeq(): number;
  /** `raw` is the event object of the frame as the hub sent it, which the device keeps. */
  onEvent(ev: HqcEvent, raw?: unknown): void;
  /** `delivery` of a stored input changed (the event itself is not sent again). */
  onDelivery(d: DeliveryChange): void;
  onInvalid(raw: unknown, error: string): void;
  /** The socket dropped: transport-only state (agent.delta, subagents.live, schedules.live)
   *  is gone. */
  onReset(): void;
  /** The hub has answered the `subscribe`: the history after `afterSeq` is sent (frame
   *  `subscribed`, after the backfill, the live text, `subagents.live`, `schedules.live` and
   *  `tasks`) and the live stream follows, or the subscription was refused (an `error` naming the
   *  session). */
  onSubscribed?(): void;
}

type WsCtor = new (url: string) => WebSocket;

export interface HubSocketOptions {
  url: string;
  WebSocketImpl?: WsCtor;
  minDelayMs?: number;
  maxDelayMs?: number;
}

/** Whether this browser inflates raw DEFLATE (`DecompressionStream`). */
function canInflate(): boolean {
  try {
    new DecompressionStream('deflate-raw');
    return true;
  } catch {
    return false;
  }
}

/** One connection's compressed stream: the binary messages go in in order, each complete line
 *  of the inflated text comes out through `onLine`. A broken stream calls `onError`; after
 *  `close` nothing comes out. */
class Inflater {
  private readonly writer: WritableStreamDefaultWriter<BufferSource>;
  private readonly reader: ReadableStreamDefaultReader<string>;
  private closed = false;

  constructor(
    private readonly onLine: (line: string) => void,
    private readonly onError: () => void,
  ) {
    const inflate = new DecompressionStream('deflate-raw');
    this.writer = inflate.writable.getWriter();
    this.reader = inflate.readable.pipeThrough(new TextDecoderStream()).getReader();
    void this.read().catch(() => this.fail());
  }

  write(data: ArrayBuffer): void {
    this.writer.write(new Uint8Array(data)).catch(() => this.fail());
  }

  close(): void {
    this.closed = true;
    this.writer.abort().catch(() => {});
    this.reader.cancel().catch(() => {});
  }

  private fail(): void {
    if (!this.closed) this.onError();
  }

  private async read(): Promise<void> {
    let rest = '';
    for (;;) {
      const { done, value } = await this.reader.read();
      if (done) return;
      rest += value;
      for (let i = rest.indexOf('\n'); i >= 0; i = rest.indexOf('\n')) {
        const line = rest.slice(0, i);
        rest = rest.slice(i + 1);
        if (this.closed) return;
        // A listener that throws loses its frame, as on a text socket; the stream goes on.
        try {
          this.onLine(line);
        } catch (e) {
          console.error(e);
        }
      }
    }
  }
}

export class HubSocket {
  private ws: WebSocket | null = null;
  private inflater: Inflater | null = null;
  private readonly subs = new Map<string, SessionSubscriber>();
  private readonly summaryListeners = new Set<(s: SessionSummary[], whole: boolean) => void>();
  private readonly requestListeners = new Set<(r: OpenRequest[]) => void>();
  private readonly cardListeners = new Set<(c: LiveCard[]) => void>();
  private readonly cardStateListeners = new Set<(cardId: string, values: CardValues, full: boolean) => void>();
  private readonly stateListeners = new Set<(s: ConnState) => void>();
  /** Per session, the `subscribe` frames sent on this socket that the hub has not answered yet:
   *  it answers each, also one of a subscription that was left meanwhile, so an old answer must
   *  not end the catch-up of the new one. The answer is `subscribed`, or an `error` naming the
   *  session for a refused one (`not_found`, a failed lookup). */
  private readonly unanswered = new Map<string, number>();
  /** What waits for a `pong`, the oldest `ping` first. */
  private pings: (() => void)[] = [];
  /** The `prepare_session` that stands, repeated after each reconnect as the subscriptions are. */
  private prepared: PrepareSession | null = null;
  private attempt = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopped = true;
  state: ConnState = 'closed';

  constructor(private readonly opts: HubSocketOptions) {}

  start(): void {
    if (!this.stopped) return;
    this.stopped = false;
    this.open();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.ws?.close();
    this.ws = null;
    this.unanswered.clear();
    this.inflater?.close();
    this.inflater = null;
    this.setState('closed');
  }

  /** Reconnect now if the socket is down (tab became visible, network came back). */
  nudge(): void {
    if (this.stopped || this.state === 'open' || this.state === 'connecting') return;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.attempt = 0;
    this.open();
  }

  /** Calls `fn` once the hub answers, after all it had sent before; false when there is no
   *  connection. One that closes meanwhile never answers. */
  ping(fn: () => void): boolean {
    if (!this.send({ type: 'ping' })) return false;
    this.pings.push(fn);
    return true;
  }

  subscribe(sessionId: string, sub: SessionSubscriber): () => void {
    this.subs.set(sessionId, sub);
    this.sendSubscribe(sessionId, sub);
    return () => {
      if (this.subs.get(sessionId) !== sub) return;
      this.subs.delete(sessionId);
      this.send({ type: 'unsubscribe', session_id: sessionId });
    };
  }

  /** `prepare_session`, unless it is the one that stands already. */
  prepare(frame: PrepareSession): void {
    if (JSON.stringify(frame) === JSON.stringify(this.prepared)) return;
    this.prepared = frame;
    this.send(frame);
  }

  /** `unprepare_session`, if something was prepared. */
  unprepare(): void {
    if (!this.prepared) return;
    this.prepared = null;
    this.send({ type: 'unprepare_session' });
  }

  /** `summary` (every session, `whole`) and `session.summary` (one changed) both come as a list. */
  onSummary(fn: (s: SessionSummary[], whole: boolean) => void): () => void {
    this.summaryListeners.add(fn);
    if (this.summaryListeners.size === 1) this.send({ type: 'subscribe_summary' });
    return () => this.summaryListeners.delete(fn);
  }

  /** The user's open requests, whole each time (T37); they come with the summary
   *  subscription, so a listener also needs `onSummary`. */
  onRequests(fn: (r: OpenRequest[]) => void): () => void {
    this.requestListeners.add(fn);
    return () => this.requestListeners.delete(fn);
  }

  /** The user's live cards, whole each time (SPEC 0.313), and the values of one that changed
   *  (`cards`, `card.state`); they come with the summary subscription, so a listener also needs
   *  `onSummary`. */
  onCards(fn: (c: LiveCard[]) => void): () => void {
    this.cardListeners.add(fn);
    return () => this.cardListeners.delete(fn);
  }

  onCardState(fn: (cardId: string, values: CardValues, full: boolean) => void): () => void {
    this.cardStateListeners.add(fn);
    return () => this.cardStateListeners.delete(fn);
  }

  onState(fn: (s: ConnState) => void): () => void {
    this.stateListeners.add(fn);
    return () => this.stateListeners.delete(fn);
  }

  private send(frame: ClientFrame): boolean {
    if (this.ws?.readyState !== 1) return false;
    this.ws.send(JSON.stringify(frame));
    return true;
  }

  private sendSubscribe(id: string, sub: SessionSubscriber): void {
    if (this.send({ type: 'subscribe', session_id: id, after_seq: sub.afterSeq() }))
      this.unanswered.set(id, (this.unanswered.get(id) ?? 0) + 1);
  }

  private setState(s: ConnState): void {
    if (this.state === s) return;
    this.state = s;
    for (const fn of this.stateListeners) fn(s);
  }

  private open(): void {
    const Ctor = this.opts.WebSocketImpl ?? WebSocket;
    this.setState('connecting');
    const inflate = canInflate();
    const url = inflate ? `${this.opts.url}${this.opts.url.includes('?') ? '&' : '?'}deflate=raw` : this.opts.url;
    const ws = new Ctor(url);
    this.ws = ws;
    this.pings = [];
    this.unanswered.clear();
    this.inflater?.close();
    this.inflater = null;
    if (inflate) ws.binaryType = 'arraybuffer';
    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.attempt = 0;
      this.setState('open');
      if (this.summaryListeners.size) this.send({ type: 'subscribe_summary' });
      for (const [id, sub] of this.subs) this.sendSubscribe(id, sub);
      if (this.prepared) this.send(this.prepared);
    };
    ws.onmessage = (m) => {
      if (this.ws !== ws) return;
      if (typeof m.data === 'string') {
        this.dispatch(m.data);
        return;
      }
      // A frame comes out of the stream a moment later; `close` of the inflater, on every path
      // that replaces the socket, stops the ones still on their way.
      this.inflater ??= new Inflater((line) => this.dispatch(line), () => ws.close());
      this.inflater.write(m.data as ArrayBuffer);
    };
    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.unanswered.clear();
      this.inflater?.close();
      this.inflater = null;
      for (const sub of this.subs.values()) sub.onReset();
      this.setState('closed');
      this.schedule();
    };
    ws.onerror = () => ws.close();
  }

  private schedule(): void {
    if (this.stopped) return;
    const min = this.opts.minDelayMs ?? 500;
    const max = this.opts.maxDelayMs ?? 15_000;
    const delay = Math.min(max, min * 2 ** this.attempt) * (0.75 + Math.random() * 0.5);
    this.attempt++;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.open();
    }, delay);
  }

  /** The hub answered a `subscribe` of the session; the last answer ends its catch-up. */
  private answered(id: string): void {
    const left = (this.unanswered.get(id) ?? 1) - 1;
    if (left > 0) this.unanswered.set(id, left);
    else {
      this.unanswered.delete(id);
      this.subs.get(id)?.onSubscribed?.();
    }
  }

  private dispatch(data: unknown): void {
    let json: unknown;
    try {
      json = JSON.parse(String(data));
    } catch {
      return;
    }
    let frame;
    try {
      frame = parseServerFrame(json);
    } catch {
      return;
    }
    switch (frame.type) {
      case 'event':
        this.subs.get(frame.event.session_id)?.onEvent(frame.event, (json as { event?: unknown }).event);
        break;
      case 'event.invalid': {
        const sid = (frame.raw as { session_id?: unknown })?.session_id;
        if (typeof sid === 'string') this.subs.get(sid)?.onInvalid(frame.raw, frame.error);
        break;
      }
      case 'delivery':
        this.subs.get(frame.session_id)?.onDelivery(frame);
        break;
      case 'summary':
        for (const fn of this.summaryListeners) fn(frame.sessions, true);
        break;
      case 'session.summary':
        for (const fn of this.summaryListeners) fn([frame.session], false);
        break;
      case 'requests':
        for (const fn of this.requestListeners) fn(frame.requests);
        break;
      case 'cards':
        for (const fn of this.cardListeners) fn(frame.cards);
        break;
      case 'card.state':
        for (const fn of this.cardStateListeners) fn(frame.card_id, frame.values, frame.full);
        break;
      case 'error':
        console.warn('hub ws error', frame.code, frame.message, frame.session_id ?? '');
        // Only a refused `subscribe` gets an error naming a session.
        if (frame.session_id) this.answered(frame.session_id);
        break;
      case 'subscribed':
        this.answered(frame.session_id);
        break;
      case 'pong':
        this.pings.shift()?.();
        break;
      // Unknown frames need no action.
    }
  }
}

export function hubSocketUrl(loc: Location = location): string {
  return `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${loc.host}/api/ws`;
}
