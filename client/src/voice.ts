// Voice input (SPEC 0.318): the microphone's audio goes to the hub on `/api/voice` as PCM16
// little-endian mono at the hub's rate (binary messages, ~100 ms each), and the words come back
// as text frames: `delta {item, text}`, `completed {item, text}` (the whole text of that item,
// replacing its deltas), `error {message}`, `done`. `{"type":"stop"}` tells the hub the speech
// has ended.

import workletUrl from './voice.worklet.ts?worker&url';

export type VoiceState = 'idle' | 'starting' | 'recording' | 'finishing';

/** The words heard so far: the completed items and the deltas of the ones still being said, in
 *  the order the items came. */
export class Transcript {
  private readonly items = new Map<string, string>();

  delta(item: string, text: string): void {
    this.items.set(item, (this.items.get(item) ?? '') + text);
  }

  completed(item: string, text: string): void {
    this.items.set(item, text);
  }

  /** The text of the items, one space between the ones that do not part with their own. */
  text(): string {
    let out = '';
    for (const t of this.items.values()) {
      if (t === '') continue;
      out += out === '' || /\s$/.test(out) || /^\s/.test(t) ? t : ` ${t}`;
    }
    return out;
  }
}

/** `base` with `said` put in at `caret`, a space before it and after it where it would
 *  otherwise run into a word; and the caret after it. */
export function insertSaid(base: string, caret: number, said: string): { text: string; caret: number } {
  if (said === '') return { text: base, caret };
  const before = base.slice(0, caret);
  const after = base.slice(caret);
  const lead = before !== '' && !/\s$/.test(before) ? ' ' : '';
  const trail = after !== '' && !/^\s/.test(after) ? ' ' : '';
  const put = lead + said + trail;
  return { text: before + put + after, caret: before.length + lead.length + said.length };
}

export function voiceSocketUrl(loc: Location = location): string {
  return `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${loc.host}/api/voice`;
}

/** How long after `stop` the client waits for the hub's `done`: the hub's own wait for the last
 *  words (10 s, SPEC 0.318) and a margin. */
export const FINISH_BOUND_MS = 12_000;

/** How much audio waits for the hub's socket to open; a socket slower than that fails the
 *  dictation rather than lose the words. */
export const PENDING_MAX_SECONDS = 5;

/** How long the audio context may take to resume and load the worklet once the microphone is
 *  open. */
export const AUDIO_START_BOUND_MS = 5_000;

/** Whether the microphone is already allowed to this page; `false` where the browser would ask,
 *  or cannot tell (no Permissions API, or no `microphone` in it). */
async function micAllowed(): Promise<boolean> {
  try {
    return (await navigator.permissions.query({ name: 'microphone' as PermissionName })).state === 'granted';
  } catch {
    return false;
  }
}

/** `p`, or an error named `reason` after `ms`. */
function bounded<T>(p: Promise<T>, ms: number, reason: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => (timer = setTimeout(() => reject(new Error(reason)), ms)));
  return Promise.race([p, late]).finally(() => clearTimeout(timer));
}

/** Whether this browser can capture the microphone and run an audio worklet. */
export function canDictate(): boolean {
  return (
    typeof navigator !== 'undefined' &&
    !!navigator.mediaDevices?.getUserMedia &&
    typeof AudioContext !== 'undefined' &&
    typeof AudioWorkletNode !== 'undefined'
  );
}

export interface DictationOptions {
  /** The PCM rate the hub takes (`Me.voice_input`). */
  sampleRate: number;
  /** What was said so far, whole, each time it changes. */
  onText: (said: string) => void;
  onState: (state: VoiceState) => void;
  /** Why the dictation failed; it has ended by then. */
  onError: (reason: string) => void;
}

/** One dictation: the microphone and the hub's socket, from the press to `done`. */
export class Dictation {
  private readonly transcript = new Transcript();
  private ctx?: AudioContext;
  private stream?: MediaStream;
  private source?: MediaStreamAudioSourceNode;
  private node?: AudioWorkletNode;
  private socket?: WebSocket;
  /** What the worklet gave before the socket opened, in order; `null` once it is open. */
  private pending: (ArrayBuffer | string)[] | null = [];
  private pendingBytes = 0;
  private state: VoiceState = 'idle';
  private over = false;
  private finishTimer?: ReturnType<typeof setTimeout>;

  constructor(private readonly opts: DictationOptions) {}

  /** Starts listening. The audio context is made in the press, as Safari wants it, but held
   *  suspended until the microphone is open: a context running while the microphone wakes makes
   *  the start slower. Where the microphone is already allowed the hub's socket opens alongside
   *  it, and the audio heard before it is open waits in `pending`; where the browser asks first,
   *  the socket opens after the answer, so the hub's idle bound does not run out while the
   *  owner reads the prompt. */
  async start(): Promise<void> {
    this.set('starting');
    try {
      const ctx = (this.ctx = new AudioContext());
      void ctx.suspend().catch(() => {});
      const asked = navigator.mediaDevices.getUserMedia({
        audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      });
      void micAllowed().then((yes) => {
        if (yes && !this.over && !this.socket) this.connect();
      });
      const stream = (this.stream = await asked);
      if (this.over) return this.release();
      if (!this.socket) this.connect();
      // Out of the press a browser may leave `resume` pending for good: bounded, so a start
      // that hangs does not hold the microphone.
      await bounded(Promise.all([ctx.resume(), ctx.audioWorklet.addModule(workletUrl)]), AUDIO_START_BOUND_MS, 'the audio did not start');
      if (this.over) return this.release();
      const node = (this.node = new AudioWorkletNode(ctx, 'voice-capture', {
        channelCount: 1,
        channelCountMode: 'explicit',
        processorOptions: { rate: this.opts.sampleRate },
      }));
      node.port.onmessage = (e) => this.frame(e.data);
      // The worklet is pulled only while it leads to the destination: through a muted gain, so
      // the microphone is not played back.
      const mute = ctx.createGain();
      mute.gain.value = 0;
      (this.source = ctx.createMediaStreamSource(stream)).connect(node).connect(mute).connect(ctx.destination);
      this.set('recording');
    } catch (e) {
      this.fail(e instanceof DOMException && e.name === 'NotAllowedError' ? 'microphone access was denied' : e instanceof Error ? e.message : String(e));
    }
  }

  private connect(): void {
    const socket = (this.socket = new WebSocket(voiceSocketUrl()));
    socket.binaryType = 'arraybuffer';
    socket.onopen = () => this.opened();
    socket.onmessage = (e) => this.heard(e.data);
    socket.onerror = () => this.fail(this.pending ? 'the hub did not open the voice connection' : 'the voice connection broke');
    socket.onclose = () => this.end();
  }

  /** The speech has ended: what the worklet holds goes to the hub, then the stop; the dictation
   *  ends with the hub's `done`. */
  stop(): void {
    // Before the microphone is open a stop is a cancel: nothing was heard yet.
    if (this.state === 'starting') {
      this.release();
      return this.set('idle');
    }
    if (this.state !== 'recording') return;
    this.set('finishing');
    // The hub answers `done` within its own wait; a hub that does not is given up on.
    this.finishTimer = setTimeout(() => this.fail('the speech recognizer did not finish'), FINISH_BOUND_MS);
    // Nothing more reaches the worklet: what it holds is the last of the speech.
    this.stream?.getTracks().forEach((t) => t.stop());
    this.source?.disconnect();
    this.node?.port.postMessage('flush');
  }

  /** The dictation is dropped, e.g. the field is gone: nothing more is sent or told. */
  abort(): void {
    this.over = true;
    this.release();
  }

  private frame(data: unknown): void {
    const out = data === 'flushed' ? '{"type":"stop"}' : data instanceof ArrayBuffer ? data : null;
    if (out === null || this.over) return;
    if (!this.pending) return this.socket?.send(out);
    this.pending.push(out);
    if (out instanceof ArrayBuffer) this.pendingBytes += out.byteLength;
    // PCM16: two bytes a sample.
    if (this.pendingBytes > PENDING_MAX_SECONDS * this.opts.sampleRate * 2) this.fail('the hub did not open the voice connection');
  }

  /** The socket is open: what was heard meanwhile goes first, in order. */
  private opened(): void {
    const held = this.pending ?? [];
    this.pending = null;
    this.pendingBytes = 0;
    for (const m of held) this.socket?.send(m);
  }

  private heard(data: unknown): void {
    if (typeof data !== 'string') return;
    let f: { type?: unknown; item?: unknown; text?: unknown; message?: unknown };
    try {
      f = JSON.parse(data);
    } catch {
      return;
    }
    if ((f.type === 'delta' || f.type === 'completed') && typeof f.item === 'string' && typeof f.text === 'string') {
      if (f.type === 'delta') this.transcript.delta(f.item, f.text);
      else this.transcript.completed(f.item, f.text);
      this.opts.onText(this.transcript.text());
    } else if (f.type === 'error') {
      this.fail(typeof f.message === 'string' ? f.message : 'the speech recognizer failed');
    } else if (f.type === 'done') {
      this.end();
    }
  }

  private fail(reason: string): void {
    if (this.over) return;
    this.release();
    this.opts.onError(reason);
    this.set('idle');
  }

  private end(): void {
    if (this.over) return;
    // The hub closed the socket before the stop: the dictation broke off.
    if (this.state !== 'finishing') return this.fail('the voice connection closed');
    this.release();
    this.set('idle');
  }

  private set(state: VoiceState): void {
    this.state = state;
    this.opts.onState(state);
  }

  private release(): void {
    this.over = true;
    this.pending = null;
    clearTimeout(this.finishTimer);
    this.stream?.getTracks().forEach((t) => t.stop());
    this.node?.disconnect();
    if (this.socket) {
      this.socket.onopen = this.socket.onmessage = this.socket.onerror = this.socket.onclose = null;
      this.socket.close();
    }
    void this.ctx?.close().catch(() => {});
  }
}
