// Voice input (SPEC 0.318): the microphone's audio goes to the hub on `/api/voice` as PCM16
// little-endian mono at the hub's rate (binary messages, ~100 ms each), and the words come back
// as text frames: `delta {item, text}`, `completed {item, text}` (the whole text of that item,
// replacing its deltas), `alive` (every few seconds, so a quiet recognizer is told from a lost
// connection), `error {message}`, `done`. `{"type":"stop"}` tells the hub the speech has ended.
//
// A dictation outlives its connections: the client keeps the audio of the whole dictation, and a
// socket that closes, errors, or goes quiet is replaced by a new one that is given all of that
// audio from the start (then the stop, if the speech has ended), so the recognizer transcribes
// it again and the text is replaced by the new socket's once that is as long as what was shown.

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

/** The words of `s` (runs of letters and digits of any script), lower-cased, each with where it
 *  starts in `s`. */
function wordsOf(s: string): { word: string; at: number }[] {
  return [...s.matchAll(/[\p{L}\p{N}]+/gu)].map((m) => ({ word: m[0].toLowerCase(), at: m.index }));
}

/** The first occurrence of `phrase` in `said`: the phrase's words, one after another, whole,
 *  whatever their case, the punctuation and the spaces between them; `at` where it starts,
 *  `end` where its last word ends. An empty phrase is never found. */
function matchStopPhrase(said: string, phrase: string): { at: number; end: number } | null {
  const want = wordsOf(phrase).map((w) => w.word);
  if (want.length === 0) return null;
  const heard = wordsOf(said);
  for (let i = 0; i + want.length <= heard.length; i++) {
    if (want.every((w, j) => heard[i + j].word === w)) {
      const last = heard[i + want.length - 1];
      return { at: heard[i].at, end: last.at + last.word.length };
    }
  }
  return null;
}

/** Where in `said` the first occurrence of `phrase` starts, or -1. */
export function findStopPhrase(said: string, phrase: string): number {
  return matchStopPhrase(said, phrase)?.at ?? -1;
}

/** Whether `phrase` is in `said` and something that is not a letter or a digit follows its last
 *  word: the word is over. A phrase at the very end of `said` may be the start of a longer word
 *  still being said. */
export function stopPhraseClosed(said: string, phrase: string): boolean {
  const m = matchStopPhrase(said, phrase);
  return m !== null && m.end < said.length;
}

/** How long the dictated words stay the same, with the phrase at their very end, before the
 *  phrase counts as said. */
export const STOP_PHRASE_SETTLE_MS = 1000;

/** `said` up to the first occurrence of `phrase`: the phrase and all after it go, and so do the
 *  spaces, the `, ; : - – —` and the opening quotes and brackets that lead into it (a recognizer
 *  may quote the phrase: `…: "Stop now".`); a `.`, `?`, `!` and a closing quote stay. `said` as
 *  it is when the phrase is not in it. */
export function cutStopPhrase(said: string, phrase: string): string {
  const at = findStopPhrase(said, phrase);
  if (at < 0) return said;
  let kept = said.slice(0, at);
  for (;;) {
    kept = kept.replace(/[\s,;:\-–—«„([{]+$/u, '');
    // A straight quote at the end opens the phrase when the quotes before it are unpaired.
    if (!kept.endsWith('"') || kept.split('"').length % 2 !== 0) return kept;
    kept = kept.slice(0, -1);
  }
}

export function voiceSocketUrl(loc: Location = location): string {
  return `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${loc.host}/api/voice`;
}

/** A socket from which nothing came for this long, since it was made or since its last frame
 *  (the hub sends `alive` every 5 s), is taken as lost. */
export const QUIET_MS = 15_000;

/** When a socket is lost and no frame came from the hub for this long, counted from the first
 *  connect or the last frame, the dictation fails. */
export const GIVE_UP_MS = 60_000;

/** The wait before a new socket after a lost one: the first, doubling up to the longest; the
 *  first again once a frame comes. */
export const RECONNECT_FIRST_MS = 500;
export const RECONNECT_LONGEST_MS = 5_000;

/** How long the audio context may take to resume and load the worklet once the microphone is
 *  open. */
export const AUDIO_START_BOUND_MS = 5_000;

/** How long the microphone may give only exact zeros once the audio runs: a Mac wakes its
 *  built-in one in about a second, and a muted or dead one never gives a sound. */
export const FIRST_SOUND_BOUND_MS = 5_000;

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

const STOP = '{"type":"stop"}';

export interface DictationOptions {
  /** The PCM rate the hub takes (`Me.voice_input`). */
  sampleRate: number;
  /** What was said so far, whole, each time it changes. */
  onText: (said: string) => void;
  onState: (state: VoiceState) => void;
  /** Why the dictation failed; it has ended by then. */
  onError: (reason: string) => void;
}

/** One dictation: the microphone and the hub's sockets, from the press to `done`. */
export class Dictation {
  /** The words of the current socket. */
  private transcript = new Transcript();
  /** What was shown when the last socket was lost: the words shown never get shorter than it. */
  private floor = '';
  private shown = '';
  private ctx?: AudioContext;
  private stream?: MediaStream;
  private source?: MediaStreamAudioSourceNode;
  private node?: AudioWorkletNode;
  /** Every frame the worklet gave, in order: a new socket gets them all. */
  private readonly audio: ArrayBuffer[] = [];
  /** The worklet has given its last frame: a socket gets the stop after the audio. */
  private flushed = false;
  private socket?: WebSocket;
  /** The current socket is open: frames go to it as they come. */
  private open = false;
  /** The first socket was asked for. */
  private began = false;
  private delay = RECONNECT_FIRST_MS;
  private quietTimer?: ReturnType<typeof setTimeout>;
  private retryTimer?: ReturnType<typeof setTimeout>;
  private giveUpTimer?: ReturnType<typeof setTimeout>;
  private silentTimer?: ReturnType<typeof setTimeout>;
  private state: VoiceState = 'idle';
  private over = false;

  constructor(private readonly opts: DictationOptions) {}

  /** Starts listening. The audio context is made in the press, as Safari wants it, but held
   *  suspended until the microphone is open: a context running while the microphone wakes makes
   *  the start slower. Where the microphone is already allowed the hub's socket opens alongside
   *  it, and the audio heard before it is open waits in `audio`; where the browser asks first,
   *  the socket opens after the answer, so the hub's idle bound does not run out while the
   *  owner reads the prompt. The dictation is `recording` only when the worklet says `live`:
   *  WebKit on a Mac gives the stream at once and then over a second of exact zeros while it
   *  wakes the device, and words said then never reach the recognizer, so the button must not
   *  show recording yet. A microphone that gives no sound for `FIRST_SOUND_BOUND_MS` once the
   *  audio runs fails the dictation. */
  async start(): Promise<void> {
    this.set('starting');
    try {
      const ctx = (this.ctx = new AudioContext());
      void ctx.suspend().catch(() => {});
      const asked = navigator.mediaDevices.getUserMedia({
        audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      });
      void micAllowed().then((yes) => {
        if (yes && !this.over) this.begin();
      });
      const stream = (this.stream = await asked);
      if (this.over) return this.release();
      this.begin();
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
      this.silentTimer = setTimeout(() => this.fail('the microphone gives no sound'), FIRST_SOUND_BOUND_MS);
    } catch (e) {
      this.fail(e instanceof DOMException && e.name === 'NotAllowedError' ? 'microphone access was denied' : e instanceof Error ? e.message : String(e));
    }
  }

  /** The first socket, once; the ones after it are made when a socket is lost. */
  private begin(): void {
    if (this.began) return;
    this.began = true;
    this.armGiveUp();
    this.connect();
  }

  private connect(): void {
    const socket = (this.socket = new WebSocket(voiceSocketUrl()));
    socket.binaryType = 'arraybuffer';
    socket.onopen = () => this.opened(socket);
    socket.onmessage = (e) => this.heard(e.data);
    socket.onerror = socket.onclose = () => this.lost();
    this.armQuiet();
  }

  /** The speech has ended: what the worklet holds goes to the hub, then the stop; the dictation
   *  ends with the hub's `done`. */
  stop(): void {
    // Before the microphone's first sound a stop is a cancel: nothing was heard yet.
    if (this.state === 'starting') {
      this.release();
      return this.set('idle');
    }
    if (this.state !== 'recording') return;
    this.set('finishing');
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
    if (this.over) return;
    if (data === 'live') {
      clearTimeout(this.silentTimer);
      if (this.state === 'starting') this.set('recording');
    } else if (data === 'flushed') {
      this.flushed = true;
      if (this.open) this.socket?.send(STOP);
    } else if (data instanceof ArrayBuffer) {
      this.audio.push(data);
      if (this.open) this.socket?.send(data);
    }
  }

  /** The socket is open: all the audio from the first frame goes first, then the stop if the
   *  speech has ended. */
  private opened(socket: WebSocket): void {
    this.open = true;
    for (const pcm of this.audio) socket.send(pcm);
    if (this.flushed) socket.send(STOP);
  }

  private heard(data: unknown): void {
    if (typeof data !== 'string') return;
    let f: { type?: unknown; item?: unknown; text?: unknown; message?: unknown };
    try {
      f = JSON.parse(data);
    } catch {
      return;
    }
    // Any frame shows the hub is there.
    this.delay = RECONNECT_FIRST_MS;
    this.armQuiet();
    this.armGiveUp();
    if ((f.type === 'delta' || f.type === 'completed') && typeof f.item === 'string' && typeof f.text === 'string') {
      if (f.type === 'delta') this.transcript.delta(f.item, f.text);
      else this.transcript.completed(f.item, f.text);
      this.show();
    } else if (f.type === 'error') {
      this.fail(typeof f.message === 'string' ? f.message : 'the speech recognizer failed');
    } else if (f.type === 'done') {
      this.end();
    }
  }

  /** The words of the current socket, unless they are shorter than what was shown when the last
   *  socket was lost: its recognizer has not caught up yet. */
  private show(): void {
    const text = this.transcript.text();
    const next = text.length >= this.floor.length ? text : this.floor;
    if (next === this.shown) return;
    this.shown = next;
    this.opts.onText(next);
  }

  /** The socket closed, broke, or went quiet: it is dropped and a new one is made after a
   *  delay. */
  private lost(): void {
    if (this.over) return;
    this.detach();
    this.floor = this.shown;
    this.transcript = new Transcript();
    this.retryTimer = setTimeout(() => this.connect(), this.delay);
    this.delay = Math.min(this.delay * 2, RECONNECT_LONGEST_MS);
  }

  private armQuiet(): void {
    clearTimeout(this.quietTimer);
    this.quietTimer = setTimeout(() => this.lost(), QUIET_MS);
  }

  private armGiveUp(): void {
    clearTimeout(this.giveUpTimer);
    this.giveUpTimer = setTimeout(() => this.fail('the hub could not be reached'), GIVE_UP_MS);
  }

  private fail(reason: string): void {
    if (this.over) return;
    this.release();
    this.opts.onError(reason);
    this.set('idle');
  }

  /** The hub's `done`. */
  private end(): void {
    // Before the stop it is a break-off.
    if (this.state !== 'finishing') return this.fail('the hub ended the dictation before the stop');
    this.release();
    this.set('idle');
  }

  private set(state: VoiceState): void {
    this.state = state;
    this.opts.onState(state);
  }

  /** The current socket is let go, its handlers first so that it tells nothing more. */
  private detach(): void {
    clearTimeout(this.quietTimer);
    this.open = false;
    const socket = this.socket;
    this.socket = undefined;
    if (socket) {
      socket.onopen = socket.onmessage = socket.onerror = socket.onclose = null;
      socket.close();
    }
  }

  private release(): void {
    this.over = true;
    clearTimeout(this.retryTimer);
    clearTimeout(this.giveUpTimer);
    clearTimeout(this.silentTimer);
    this.detach();
    this.stream?.getTracks().forEach((t) => t.stop());
    this.node?.disconnect();
    void this.ctx?.close().catch(() => {});
  }
}
