// @vitest-environment happy-dom
// Voice input (SPEC 0.318): the resampler and the PCM16 bytes, the words assembled into the
// field, the microphone button only where the hub has a recognizer and the browser a microphone,
// and one dictation from the press to `done` with a fake microphone and a fake hub, also over
// connections that break, go quiet or never open.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render, type VNode } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseMe } from '../src/proto';
import { Composer } from '../src/ui/Chat';
import { Resampler, pcm16le } from '../src/voice-dsp';
import { AUDIO_START_BOUND_MS, FIRST_SOUND_BOUND_MS, GIVE_UP_MS, QUIET_MS, RECONNECT_FIRST_MS, RECONNECT_LONGEST_MS, Transcript, STOP_PHRASE_SETTLE_MS, cutStopPhrase, findStopPhrase, insertSaid, stopPhraseClosed, voiceSocketUrl } from '../src/voice';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');

describe('the audio', () => {
  it('halves 48 kHz to 24 kHz by the mean of each pair, across chunks of any size', () => {
    const r = new Resampler(48000, 24000);
    expect(r.push([1, 0, 0.5])).toEqual([0.5]);
    // The odd sample of the first chunk is the first half of the next output.
    expect(r.push([0.5, 1, 1])).toEqual([0.5, 1]);
  });

  it('upsamples 8 kHz to 16 kHz by holding each sample', () => {
    expect(new Resampler(8000, 16000).push([0.25, -0.5])).toEqual([0.25, 0.25, -0.5, -0.5]);
  });

  it('keeps the count for a rate that does not divide: 44.1 kHz to 16 kHz', () => {
    const out = new Resampler(44100, 16000).push(new Float32Array(44100).fill(0.5));
    expect(out.length).toBeGreaterThanOrEqual(15999);
    expect(out.length).toBeLessThanOrEqual(16000);
    expect(out.every((x) => Math.abs(x - 0.5) < 1e-6)).toBe(true);
  });

  it('writes PCM16 little-endian, clamped', () => {
    const b = new Uint8Array(pcm16le([0, 1, -1, 2, -2, 0.5]));
    expect([...b]).toEqual([0, 0, 0xff, 0x7f, 0x00, 0x80, 0xff, 0x7f, 0x00, 0x80, 0x00, 0x40]);
  });
});

describe('the text', () => {
  it('shows the completed items and the deltas of the current one, a completed text replacing its deltas', () => {
    const t = new Transcript();
    t.delta('a', 'hel');
    t.delta('a', 'lo');
    expect(t.text()).toBe('hello');
    t.completed('a', 'Hello.');
    t.delta('b', 'wor');
    expect(t.text()).toBe('Hello. wor');
    t.completed('b', 'World.');
    expect(t.text()).toBe('Hello. World.');
  });

  it('puts it in at the caret, with a space where it would run into a word', () => {
    expect(insertSaid('', 0, 'hi')).toEqual({ text: 'hi', caret: 2 });
    expect(insertSaid('abc def', 3, 'hi')).toEqual({ text: 'abc hi def', caret: 6 });
    expect(insertSaid('abc ', 4, 'hi')).toEqual({ text: 'abc hi', caret: 6 });
    expect(insertSaid('abc\ndef', 3, 'hi')).toEqual({ text: 'abc hi\ndef', caret: 6 });
    expect(insertSaid('abc', 3, '')).toEqual({ text: 'abc', caret: 3 });
  });

  it('finds the stop phrase as whole words, whatever the case, the punctuation and the spaces', () => {
    expect(findStopPhrase('Привет, Говорить закончил.', 'говорить закончил')).toBe(8);
    expect(findStopPhrase('привет, говорить   закончил', 'ГОВОРИТЬ ЗАКОНЧИЛ')).toBe(8);
    expect(findStopPhrase('Stop, now! Please', 'stop now')).toBe(0);
    expect(findStopPhrase('well - STOP... NOW', 'stop. now')).toBe(7);
    expect(findStopPhrase('room 101 and 102', '101 and')).toBe(5);
    // The first occurrence.
    expect(findStopPhrase('end it, end it', 'end it')).toBe(0);
    // Whole words only, both ways.
    expect(findStopPhrase('заговорить закончили', 'говорить закончил')).toBe(-1);
    expect(findStopPhrase('Говорить закончили', 'говорить закончил')).toBe(-1);
    expect(findStopPhrase('overstop now', 'stop now')).toBe(-1);
    // The words in their order, next to each other.
    expect(findStopPhrase('now stop', 'stop now')).toBe(-1);
    expect(findStopPhrase('stop it now', 'stop now')).toBe(-1);
    // No phrase, no words, no match.
    expect(findStopPhrase('anything', '')).toBe(-1);
    expect(findStopPhrase('anything', ' ,. ')).toBe(-1);
    expect(findStopPhrase('', 'stop')).toBe(-1);
  });

  it('takes the stop phrase as over only when something that is not a letter or a digit follows it', () => {
    expect(stopPhraseClosed('Привет, говорить закончил', 'говорить закончил')).toBe(false);
    expect(stopPhraseClosed('Привет, говорить закончил.', 'говорить закончил')).toBe(true);
    expect(stopPhraseClosed('Привет, говорить закончил ', 'говорить закончил')).toBe(true);
    expect(stopPhraseClosed('Привет, говорить закончил и дальше', 'говорить закончил')).toBe(true);
    expect(stopPhraseClosed('Привет, говорить закончили', 'говорить закончил')).toBe(false);
    expect(stopPhraseClosed('Привет', 'говорить закончил')).toBe(false);
    expect(stopPhraseClosed('Привет', '')).toBe(false);
  });

  it('cuts the words at the stop phrase, with the spaces and the , ; : - — before it', () => {
    expect(cutStopPhrase('Привет, мир, говорить закончил. И ещё', 'говорить закончил')).toBe('Привет, мир');
    expect(cutStopPhrase('Hello; world: - — stop now', 'stop now')).toBe('Hello; world');
    expect(cutStopPhrase('Hello , ;  stop now', 'stop now')).toBe('Hello');
    // A full stop, a question mark and an exclamation mark stay.
    expect(cutStopPhrase('Done. Stop now', 'stop now')).toBe('Done.');
    expect(cutStopPhrase('Really? Yes! Stop now and more', 'stop now')).toBe('Really? Yes!');
    // The phrase was the first thing said; and the first of two.
    expect(cutStopPhrase('Stop now please', 'stop now')).toBe('');
    expect(cutStopPhrase('one stop now two stop now', 'stop now')).toBe('one');
    // No phrase in it: as it is.
    expect(cutStopPhrase('Hello, world', 'stop now')).toBe('Hello, world');
    expect(cutStopPhrase('Hello, world', '')).toBe('Hello, world');
    expect(cutStopPhrase('заговорить закончили, ', 'говорить закончил')).toBe('заговорить закончили, ');
  });

  it('cuts the opening quote or bracket the recognizer put around the phrase, and keeps a closing one', () => {
    // A recognizer that quotes the phrase said at the end of the speech.
    expect(cutStopPhrase('Проверка тишины после фразы: "Говорить закончил".', 'говорить закончил')).toBe('Проверка тишины после фразы');
    expect(cutStopPhrase('Итог «говорить закончил»', 'говорить закончил')).toBe('Итог');
    expect(cutStopPhrase('Итог – (говорить закончил)', 'говорить закончил')).toBe('Итог');
    expect(cutStopPhrase('Он сказал "да", говорить закончил', 'говорить закончил')).toBe('Он сказал "да"');
    expect(cutStopPhrase('"Говорить закончил"', 'говорить закончил')).toBe('');
  });

  it('opens the hub socket by the page scheme', () => {
    expect(voiceSocketUrl({ protocol: 'https:', host: 'hqc.example' } as Location)).toBe('wss://hqc.example/api/voice');
    expect(voiceSocketUrl({ protocol: 'http:', host: '127.0.0.1:8080' } as Location)).toBe('ws://127.0.0.1:8080/api/voice');
  });

  it('reads voice_input of /api/me, absent from a hub without a recognizer', () => {
    const me = JSON.parse(readFileSync(join(WIRE, 'api.me.json'), 'utf8'));
    expect(parseMe(me).voice_input).toEqual({ sample_rate: 24000 });
    delete me.voice_input;
    expect(parseMe(me).voice_input).toBeUndefined();
    expect(() => parseMe({ ...me, voice_input: { sample_rate: 'x' } })).toThrow();
  });
});

// ---- the composer with a fake microphone and a fake hub --------------------------------

// What the fakes were asked to do, in order.
let log: string[] = [];

class FakeSocket {
  static last: FakeSocket;
  /** Every socket made, in order. */
  static all: FakeSocket[] = [];
  static readonly OPEN = 1;
  /** Whether a new socket opens on its own, a microtask later. */
  static autoOpen = true;
  readyState = 0;
  binaryType = '';
  sent: unknown[] = [];
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  url: string;
  constructor(url: string) {
    this.url = url;
    FakeSocket.last = this;
    FakeSocket.all.push(this);
    log.push('socket');
    if (FakeSocket.autoOpen) queueMicrotask(() => this.open());
  }
  open() {
    this.readyState = 1;
    this.onopen?.();
  }
  fault() {
    this.readyState = 3;
    this.onerror?.();
    this.onclose?.();
  }
  send(d: unknown) {
    if (this.readyState !== 1) throw new Error('not open');
    this.sent.push(d);
  }
  close() {
    this.readyState = 3;
  }
  tell(frame: object) {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
}

class FakeNode {
  static last: FakeNode;
  /** Whether the microphone gives only zeros once the graph is connected, as a Mac's while it
   *  wakes: no `live` comes until the test sends it. */
  static silent = false;
  port: { onmessage: ((e: { data: unknown }) => void) | null; postMessage: (m: unknown) => void } = {
    onmessage: null,
    // The worklet answers `flush` with what is left, then `flushed`.
    postMessage: (m) => {
      if (m === 'flush') {
        this.port.onmessage?.({ data: new Uint8Array([7, 7]).buffer });
        this.port.onmessage?.({ data: 'flushed' });
      }
    },
  };
  constructor() {
    FakeNode.last = this;
  }
  connect(n: unknown) {
    // The worklet says `live` at the first sound of a microphone that is awake.
    if (!FakeNode.silent) queueMicrotask(() => this.port.onmessage?.({ data: 'live' }));
    return n;
  }
  disconnect() {}
}

class FakeContext {
  destination = {};
  audioWorklet = { addModule: vi.fn(async () => {}) };
  constructor() {
    log.push('context');
  }
  suspend = async () => void log.push('suspend');
  /** Whether `resume` never settles, as out of a press in some browsers. */
  static hangResume = false;
  resume = () => (FakeContext.hangResume ? new Promise<void>(() => {}) : Promise.resolve(void log.push('resume')));
  close = async () => void log.push('close');
  createGain = () => ({ gain: { value: 1 }, connect: (n: unknown) => n });
  createMediaStreamSource = () => ({ connect: (n: unknown) => n, disconnect() {} });
}

let root: HTMLElement;
let tracksStopped = 0;
/** The microphone permission the page sees; `'throws'` as where the browser has no `microphone`
 *  in the Permissions API. */
let micPermission: PermissionState | 'throws' = 'granted';
const permissions = {
  query: async () => {
    if (micPermission === 'throws') throw new TypeError('microphone is not a permission name');
    return { state: micPermission };
  },
};
const fakeStream = () => ({ getTracks: () => [{ stop: () => void tracksStopped++ }] });
beforeEach(() => {
  tracksStopped = 0;
  log = [];
  micPermission = 'granted';
  FakeContext.hangResume = false;
  FakeNode.silent = false;
  FakeSocket.autoOpen = true;
  FakeSocket.all = [];
  vi.stubGlobal('WebSocket', FakeSocket);
  vi.stubGlobal('AudioWorkletNode', FakeNode);
  vi.stubGlobal('navigator', {
    permissions,
    mediaDevices: {
      getUserMedia: vi.fn(async () => {
        log.push('microphone');
        return fakeStream();
      }),
    },
  });
  (window as unknown as Record<string, unknown>).AudioContext = FakeContext;
});
afterEach(() => {
  if (root) act(() => render(null, root));
  vi.useRealTimers();
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
});

const mount = (el: VNode) => {
  root = document.createElement('div');
  document.body.appendChild(root);
  act(() => render(el, root));
};
const settle = () => act(async () => void (await new Promise((r) => setTimeout(r, 0))));
const mic = () => root.querySelector<HTMLButtonElement>('.btn-mic');
const field = () => root.querySelector<HTMLTextAreaElement>('.composer-input')!;
/** Moves the fake clock (see `useFakeTimers`) and lets what it starts run. */
const tick = (ms = 0) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const useFakeTimers = () => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
const pcm = (n: number) => new Uint8Array([n, n]).buffer;
const say = (n: number) => FakeNode.last.port.onmessage!({ data: pcm(n) });
const bytes = (sent: unknown[]) => sent.map((m) => (m instanceof ArrayBuffer ? [...new Uint8Array(m)] : m));
/** The press on the microphone button, on the fake clock. */
const pressFake = async (extra: Partial<Parameters<typeof Composer>[0]> = {}) => {
  const notices: string[] = [];
  mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} {...extra} />);
  await act(async () => mic()!.click());
  await tick();
  return notices;
};

describe('the microphone button', () => {
  it('shows only where the hub has voice input and the browser a microphone', () => {
    mount(<Composer onSend={() => {}} />);
    expect(mic()).toBeNull();
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} />);
    expect(mic()).not.toBeNull();
    vi.stubGlobal('navigator', {});
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} />);
    expect(mic()).toBeNull();
  });

  it('dictates: read-only while recording, the words at the caret, the caret after them when done', async () => {
    const notices: string[] = [];
    const sent: unknown[] = [];
    mount(<Composer initial="before after" onSend={(...a) => void sent.push(a)} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} />);
    const send = () => root.querySelector<HTMLButtonElement>('.btn-send')!;
    const enter = () => act(() => void field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })));
    expect(send().disabled).toBe(false);
    field().setSelectionRange(6, 6);
    await act(async () => mic()!.click());
    await settle();
    expect(FakeSocket.last.url).toMatch(/\/api\/voice$/);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    expect(field().readOnly).toBe(true);
    // Enter does not send while the words come.
    await enter();
    expect(sent).toEqual([]);
    // Audio frames go to the hub as they are.
    FakeNode.last.port.onmessage!({ data: new Uint8Array([1, 2, 3, 4]).buffer });
    expect(FakeSocket.last.sent).toHaveLength(1);

    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'hel' }));
    expect(field().value).toBe('before hel after');
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'lo' }));
    await act(async () => FakeSocket.last.tell({ type: 'completed', item: 'a', text: 'Hello.' }));
    expect(field().value).toBe('before Hello. after');

    // Stop: the microphone is released, the last audio and the stop go to the hub, and the
    // button shows it is finishing until the hub says done.
    await act(async () => mic()!.click());
    expect(tracksStopped).toBe(1);
    expect(FakeSocket.last.sent.at(-1)).toBe('{"type":"stop"}');
    expect(FakeSocket.last.sent).toHaveLength(3);
    expect(mic()!.disabled).toBe(true);
    expect(mic()!.classList.contains('is-finishing')).toBe(true);
    expect(field().readOnly).toBe(true);
    await enter();
    expect(sent).toEqual([]);

    await act(async () => FakeSocket.last.tell({ type: 'done' }));
    await settle();
    expect(field().readOnly).toBe(false);
    expect(send().disabled).toBe(false);
    expect(field().selectionStart).toBe('before Hello.'.length);
    await enter();
    expect(sent).toHaveLength(1);
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(notices).toEqual([]);
  });

  it('lets no key change the field while dictating: no recalled message, no command from the list', async () => {
    const key = (k: string) =>
      act(() => void field().dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })));
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} recall={['an old message']} />);
    await act(async () => mic()!.click());
    await settle();
    await key('ArrowUp');
    expect(field().value).toBe('');
    await act(async () => FakeSocket.last.tell({ type: 'completed', item: 'a', text: 'Hello.' }));
    expect(field().value).toBe('Hello.');
    await act(async () => FakeSocket.last.tell({ type: 'done' }));
    await settle();
    // Once the dictation is over the keys are the field's again.
    await act(async () => void (field().value = '', field().dispatchEvent(new Event('input', { bubbles: true }))));
    await key('ArrowUp');
    expect(field().value).toBe('an old message');

    mount(<Composer initial="/co" onSend={() => {}} voice={{ sample_rate: 16000 }} commands={['compact']} />);
    expect(root.querySelector('#composer-commands')).not.toBeNull();
    await act(async () => mic()!.click());
    await settle();
    await key('Tab');
    expect(field().value).toBe('/co');
  });

  it('tells the chat why a dictation failed, and leaves the field editable', async () => {
    const notices: string[] = [];
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} />);
    await act(async () => mic()!.click());
    await settle();
    await act(async () => FakeSocket.last.tell({ type: 'error', message: 'model crashed' }));
    expect(notices).toEqual(['Voice input failed: model crashed']);
    expect(field().readOnly).toBe(false);

    vi.stubGlobal('navigator', {
      mediaDevices: { getUserMedia: async () => Promise.reject(new DOMException('no', 'NotAllowedError')) },
    });
    await act(async () => mic()!.click());
    await settle();
    expect(notices[1]).toBe('Voice input failed: microphone access was denied');
    expect(mic()!.disabled).toBe(false);
  });
});

describe('a dictation that goes wrong or is dropped', () => {
  const start = async (extra: Partial<Parameters<typeof Composer>[0]> = {}) => {
    const notices: string[] = [];
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} {...extra} />);
    await act(async () => mic()!.click());
    await settle();
    return notices;
  };

  it('releases the microphone when the field goes away mid-dictation, and says nothing', async () => {
    const notices = await start();
    expect(tracksStopped).toBe(0);
    act(() => render(null, root));
    expect(tracksStopped).toBe(1);
    expect(FakeSocket.last.readyState).toBe(3);
    expect(notices).toEqual([]);
  });

  it('keeps text that reached the field during the dictation, and replaces only its words', async () => {
    const insertText = { current: null as ((t: string) => void) | null };
    await start({ initial: 'before after', insertText });
    // `start` pressed with the caret at the end: end it, put the caret in the middle for the next.
    await act(async () => mic()!.click());
    await act(async () => FakeSocket.last.tell({ type: 'done' }));
    await settle();
    field().setSelectionRange(6, 6);
    await act(async () => mic()!.click());
    await settle();
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'hel' }));
    expect(field().value).toBe('before hel after');
    await act(async () => insertText.current!('NOTE'));
    expect(field().value).toContain('NOTE');
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'lo' }));
    expect(field().value).toContain('NOTE');
    expect(field().value).toContain('before hello after');
    expect(field().value).not.toContain('hel hello');
  });
});

describe('Send during a dictation, and the stop phrase', () => {
  const sendBtn = () => root.querySelector<HTMLButtonElement>('.btn-send')!;
  const pressSend = () => act(async () => void sendBtn().click());
  const stopsSent = () => FakeSocket.last.sent.filter((m) => m === '{"type":"stop"}').length;
  /** A dictation in a field that holds `initial`, with the caret at `caret`. */
  const dictate = async (initial: string, caret: number, extra: Partial<Parameters<typeof Composer>[0]> = {}) => {
    const sent: string[] = [];
    const notices: string[] = [];
    mount(
      <Composer initial={initial} onSend={(t) => void sent.push(t)} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} {...extra} />,
    );
    field().setSelectionRange(caret, caret);
    await act(async () => mic()!.click());
    await settle();
    return { sent, notices };
  };
  const tell = (frame: object) => act(async () => FakeSocket.last.tell(frame));

  it('stops the dictation on Send, shows it busy, and sends the field with the final words when done comes', async () => {
    const { sent, notices } = await dictate('before after', 6);
    await tell({ type: 'delta', item: 'a', text: 'hello' });
    expect(field().value).toBe('before hello after');
    expect(sendBtn().disabled).toBe(false);
    await pressSend();
    expect(stopsSent()).toBe(1);
    expect(tracksStopped).toBe(1);
    expect(mic()!.classList.contains('is-finishing')).toBe(true);
    expect(sent).toEqual([]);
    expect(sendBtn().disabled).toBe(true);
    expect(sendBtn().getAttribute('aria-busy')).toBe('true');
    expect(sendBtn().title).toBe('Sending when dictation ends…');
    // A second press does nothing.
    await act(async () => void root.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
    expect(stopsSent()).toBe(1);
    expect(sent).toEqual([]);

    await tell({ type: 'completed', item: 'a', text: 'Hello there.' });
    await tell({ type: 'done' });
    await settle();
    expect(sent).toEqual(['before Hello there. after']);
    expect(field().value).toBe('');
    expect(field().readOnly).toBe(false);
    expect(sendBtn().getAttribute('aria-busy')).toBe('false');
    expect(notices).toEqual([]);
  });

  it('is on before the first word comes, and sends what the dictation made', async () => {
    const { sent } = await dictate('', 0);
    expect(sendBtn().disabled).toBe(false);
    await pressSend();
    expect(stopsSent()).toBe(1);
    expect(sendBtn().getAttribute('aria-busy')).toBe('true');
    await tell({ type: 'completed', item: 'a', text: 'Hello.' });
    await tell({ type: 'done' });
    await settle();
    expect(sent).toEqual(['Hello.']);
  });

  it('sends nothing when the dictation made no words and the field is empty', async () => {
    const { sent } = await dictate('', 0);
    await pressSend();
    await tell({ type: 'done' });
    await settle();
    expect(sent).toEqual([]);
    expect(field().value).toBe('');
    expect(sendBtn().disabled).toBe(true);
  });

  it('only marks the send when the dictation is already finishing', async () => {
    const { sent } = await dictate('', 0);
    await tell({ type: 'delta', item: 'a', text: 'hi' });
    await act(async () => mic()!.click());
    expect(stopsSent()).toBe(1);
    await pressSend();
    expect(stopsSent()).toBe(1);
    expect(sendBtn().getAttribute('aria-busy')).toBe('true');
    await tell({ type: 'done' });
    await settle();
    expect(sent).toEqual(['hi']);
  });

  it('sends nothing and keeps the text when the dictation fails after Send', async () => {
    const { sent, notices } = await dictate('before', 6);
    await tell({ type: 'delta', item: 'a', text: 'hello' });
    await pressSend();
    await tell({ type: 'error', message: 'model crashed' });
    await settle();
    expect(sent).toEqual([]);
    expect(notices).toEqual(['Voice input failed: model crashed']);
    expect(field().value).toBe('before hello');
    expect(field().readOnly).toBe(false);
    expect(sendBtn().getAttribute('aria-busy')).toBe('false');
    expect(sendBtn().disabled).toBe(false);
  });

  it('cancels the dictation and sends the field at once when Send is pressed before the microphone is open', async () => {
    vi.stubGlobal('navigator', {
      permissions,
      mediaDevices: { getUserMedia: () => new Promise(() => {}) },
    });
    const { sent, notices } = await dictate('as it is', 8);
    expect(mic()!.getAttribute('aria-label')).toBe('Cancel dictation');
    const socket = FakeSocket.last;
    await pressSend();
    expect(sent).toEqual(['as it is']);
    expect(field().value).toBe('');
    expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
    expect(socket.readyState).toBe(3);
    expect(notices).toEqual([]);
  });

  it('sends what came before the stop phrase at once, with the rest of the field around it, and drops the recognition', async () => {
    const { sent, notices } = await dictate('before after', 6, { dictationStopPhrase: 'that is all' });
    const socket = FakeSocket.last;
    await tell({ type: 'delta', item: 'a', text: 'Hello, that ' });
    expect(sent).toEqual([]);
    await tell({ type: 'delta', item: 'a', text: 'is all. And more' });
    // Sent at once: no stop goes to the hub and its done is not waited for.
    expect(sent).toEqual(['before Hello after']);
    expect(stopsSent()).toBe(0);
    expect(socket.readyState).toBe(3);
    expect(tracksStopped).toBe(1);
    expect(field().value).toBe('');
    expect(field().readOnly).toBe(false);
    expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
    expect(sendBtn().getAttribute('aria-busy')).toBe('false');
    // What the recognizer says after it reaches nothing.
    await tell({ type: 'completed', item: 'a', text: 'Hello, That is all. And more.' });
    await tell({ type: 'done' });
    await settle();
    expect(sent).toEqual(['before Hello after']);
    expect(field().value).toBe('');
    expect(FakeSocket.all).toHaveLength(1);
    expect(notices).toEqual([]);
  });

  it('looks for the stop phrase in the dictated words only, not in the text that was in the field', async () => {
    const { sent } = await dictate('say that is all', 15, { dictationStopPhrase: 'that is all' });
    await tell({ type: 'delta', item: 'a', text: 'hello' });
    expect(stopsSent()).toBe(0);
    expect(sendBtn().getAttribute('aria-busy')).toBe('false');
    await act(async () => mic()!.click());
    await tell({ type: 'done' });
    await settle();
    expect(sent).toEqual([]);
    expect(field().value).toBe('say that is all hello');
  });

  it('sends at once when the phrase comes while the dictation finishes after Send', async () => {
    const { sent } = await dictate('', 0, { dictationStopPhrase: 'that is all' });
    const socket = FakeSocket.last;
    await tell({ type: 'delta', item: 'a', text: 'ok' });
    await pressSend();
    expect(stopsSent()).toBe(1);
    expect(sent).toEqual([]);
    await tell({ type: 'delta', item: 'a', text: ' that is all.' });
    expect(sent).toEqual(['ok']);
    expect(socket.readyState).toBe(3);
    expect(sendBtn().getAttribute('aria-busy')).toBe('false');
  });

  describe('with the phrase at the end of the words', () => {
    beforeEach(useFakeTimers);
    const dictateFake = async () => {
      const sent: string[] = [];
      mount(<Composer initial="before" onSend={(t) => void sent.push(t)} voice={{ sample_rate: 16000 }} dictationStopPhrase="говорить закончил" />);
      field().setSelectionRange(6, 6);
      await act(async () => mic()!.click());
      await tick();
      return sent;
    };

    it('does not stop on a word still being said: "закончил" and then "и" within a second', async () => {
      const sent = await dictateFake();
      const socket = FakeSocket.last;
      await tell({ type: 'delta', item: 'a', text: 'Привет, говорить закончил' });
      await tick(STOP_PHRASE_SETTLE_MS - 1);
      await tell({ type: 'delta', item: 'a', text: 'и' });
      await tick(10 * STOP_PHRASE_SETTLE_MS);
      expect(sent).toEqual([]);
      expect(socket.readyState).toBe(1);
      expect(mic()!.getAttribute('aria-label')).toBe('Stop dictation');
    });

    it('stops when the words have stayed as they are for a second, and sends what came before the phrase', async () => {
      const sent = await dictateFake();
      const socket = FakeSocket.last;
      await tell({ type: 'delta', item: 'a', text: 'Привет. Говорить закончил' });
      await tick(STOP_PHRASE_SETTLE_MS - 1);
      expect(sent).toEqual([]);
      expect(socket.readyState).toBe(1);
      await tick(1);
      expect(sent).toEqual(['before Привет.']);
      expect(stopsSent()).toBe(0);
      expect(socket.readyState).toBe(3);
      expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
    });

    it('stops at once when a character follows the phrase', async () => {
      const sent = await dictateFake();
      await tell({ type: 'delta', item: 'a', text: 'Привет. Говорить закончил.' });
      expect(sent).toEqual(['before Привет.']);
    });

    it('sends what came before the phrase when the dictation is stopped by hand before the second is over', async () => {
      const sent = await dictateFake();
      await tell({ type: 'delta', item: 'a', text: 'Привет, говорить закончил' });
      await act(async () => mic()!.click());
      await tell({ type: 'done' });
      await tick(10 * STOP_PHRASE_SETTLE_MS);
      expect(stopsSent()).toBe(1);
      expect(sent).toEqual(['before Привет']);
    });

    it('sends nothing when the dictation fails, also with the phrase in its words', async () => {
      const sent = await dictateFake();
      await tell({ type: 'delta', item: 'a', text: 'Привет, говорить закончил' });
      await tell({ type: 'error', message: 'boom' });
      await tick(10 * STOP_PHRASE_SETTLE_MS);
      expect(sent).toEqual([]);
      expect(field().value).toBe('before Привет, говорить закончил');
      expect(field().readOnly).toBe(false);
    });
  });

  it('keeps what is left in the field when the phrase was the first thing said', async () => {
    const { sent } = await dictate('', 0, { dictationStopPhrase: 'that is all' });
    await tell({ type: 'delta', item: 'a', text: 'that is all.' });
    expect(sent).toEqual([]);
    expect(field().value).toBe('');
    expect(field().readOnly).toBe(false);
    expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
  });
});

describe('a dictation over a connection that breaks', () => {
  beforeEach(useFakeTimers);

  it('opens a new socket when one closes while recording, gives it all the audio from the start, then the live frames', async () => {
    const notices = await pressFake();
    const first = FakeSocket.last;
    say(1);
    say(2);
    await act(async () => first.onclose?.());
    expect(first.readyState).toBe(3);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    await tick(RECONNECT_FIRST_MS - 1);
    expect(FakeSocket.all).toHaveLength(1);
    await tick(1);
    expect(FakeSocket.all).toHaveLength(2);
    const second = FakeSocket.last;
    expect(bytes(second.sent)).toEqual([[1, 1], [2, 2]]);
    say(3);
    expect(bytes(second.sent)).toEqual([[1, 1], [2, 2], [3, 3]]);
    expect(bytes(first.sent)).toEqual([[1, 1], [2, 2]]);
    // An error of the socket is a loss too.
    await act(async () => second.fault());
    await tick(RECONNECT_FIRST_MS * 2);
    expect(bytes(FakeSocket.last.sent)).toEqual([[1, 1], [2, 2], [3, 3]]);
    expect(notices).toEqual([]);
    expect(field().readOnly).toBe(true);
  });

  it('waits twice as long after each loss, up to the longest, and the shortest again once a frame comes', async () => {
    await pressFake();
    const lose = async (wait: number) => {
      const n = FakeSocket.all.length;
      await act(async () => FakeSocket.last.onclose?.());
      await tick(wait - 1);
      expect(FakeSocket.all).toHaveLength(n);
      await tick(1);
      expect(FakeSocket.all).toHaveLength(n + 1);
    };
    for (const wait of [500, 1000, 2000, 4000, RECONNECT_LONGEST_MS, RECONNECT_LONGEST_MS]) await lose(wait);
    await act(async () => FakeSocket.last.tell({ type: 'alive' }));
    await lose(RECONNECT_FIRST_MS);
  });

  it('keeps showing what was shown until the new socket has caught up with it', async () => {
    await pressFake();
    await act(async () => FakeSocket.last.tell({ type: 'completed', item: 'a', text: 'Hello world' }));
    expect(field().value).toBe('Hello world');
    await act(async () => FakeSocket.last.onclose?.());
    await tick(RECONNECT_FIRST_MS);
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'Hel' }));
    expect(field().value).toBe('Hello world');
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'lo' }));
    expect(field().value).toBe('Hello world');
    // As long as the floor: the new socket's text replaces it.
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: ' wor' }));
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'ld!' }));
    expect(field().value).toBe('Hello world!');
  });

  it('keeps a socket that is told alive, and replaces one that is quiet', async () => {
    const notices = await pressFake();
    for (let i = 0; i < 4; i++) {
      await tick(QUIET_MS - 1);
      await act(async () => FakeSocket.last.tell({ type: 'alive' }));
    }
    expect(FakeSocket.all).toHaveLength(1);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    await tick(QUIET_MS - 1);
    expect(FakeSocket.all).toHaveLength(1);
    await tick(1);
    expect(FakeSocket.all[0].readyState).toBe(3);
    await tick(RECONNECT_FIRST_MS);
    expect(FakeSocket.all).toHaveLength(2);
    expect(notices).toEqual([]);
  });

  it('replaces a socket that is quiet after the stop: the new one gets the audio and the stop, its done ends the dictation with the text', async () => {
    const notices = await pressFake();
    say(1);
    await act(async () => FakeSocket.last.tell({ type: 'delta', item: 'a', text: 'Hi' }));
    await act(async () => mic()!.click());
    expect(bytes(FakeSocket.last.sent)).toEqual([[1, 1], [7, 7], '{"type":"stop"}']);
    await tick(QUIET_MS);
    expect(FakeSocket.all[0].readyState).toBe(3);
    expect(mic()!.classList.contains('is-finishing')).toBe(true);
    await tick(RECONNECT_FIRST_MS);
    const second = FakeSocket.last;
    expect(second).not.toBe(FakeSocket.all[0]);
    expect(bytes(second.sent)).toEqual([[1, 1], [7, 7], '{"type":"stop"}']);
    await act(async () => second.tell({ type: 'completed', item: 'a', text: 'Hi there.' }));
    await act(async () => second.tell({ type: 'done' }));
    expect(field().value).toBe('Hi there.');
    expect(field().readOnly).toBe(false);
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(notices).toEqual([]);
    expect(second.readyState).toBe(3);
  });

  it('fails when a socket is lost and nothing came from the hub for a minute, and releases everything', async () => {
    FakeSocket.autoOpen = false;
    const notices = await pressFake();
    say(1);
    await tick(GIVE_UP_MS - 1);
    expect(notices).toEqual([]);
    await tick(1);
    expect(notices).toEqual(['Voice input failed: the hub could not be reached']);
    expect(tracksStopped).toBe(1);
    expect(log.at(-1)).toBe('close');
    expect(FakeSocket.all.length).toBeGreaterThan(2);
    expect(FakeSocket.all.every((x) => x.readyState === 3)).toBe(true);
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(field().readOnly).toBe(false);
    // Nothing is left to start a socket or to tell the chat again.
    const made = FakeSocket.all.length;
    await tick(10 * GIVE_UP_MS);
    expect(FakeSocket.all).toHaveLength(made);
    expect(notices).toHaveLength(1);
  });

  it('counts the minute from the last frame of the hub, not from the first connect', async () => {
    const notices = await pressFake();
    await tick(GIVE_UP_MS - 1000);
    await act(async () => FakeSocket.last.tell({ type: 'alive' }));
    await act(async () => FakeSocket.last.onclose?.());
    FakeSocket.autoOpen = false;
    await tick(GIVE_UP_MS - 1);
    expect(notices).toEqual([]);
    await tick(1);
    expect(notices).toEqual(['Voice input failed: the hub could not be reached']);
  });

  it('still fails at once on an error of the recognizer, and on a done before the stop', async () => {
    const notices = await pressFake();
    await act(async () => FakeSocket.last.tell({ type: 'error', message: 'model crashed' }));
    expect(notices).toEqual(['Voice input failed: model crashed']);
    await act(async () => mic()!.click());
    await tick();
    await act(async () => FakeSocket.last.tell({ type: 'done' }));
    expect(notices[1]).toBe('Voice input failed: the hub ended the dictation before the stop');
    expect(FakeSocket.all).toHaveLength(2);
  });
});

describe('a fast start', () => {
  /** A microphone that opens when the test says so. */
  const holdMic = () => {
    const mic = {} as { open: () => void; deny: () => void };
    vi.stubGlobal('navigator', {
      permissions,
      mediaDevices: {
        getUserMedia: () => {
          log.push('microphone asked');
          return new Promise((resolve, reject) => {
            mic.open = () => resolve(fakeStream());
            mic.deny = () => reject(new DOMException('no', 'NotAllowedError'));
          });
        },
      },
    });
    return mic;
  };
  const press = async () => {
    const notices: string[] = [];
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} />);
    await act(async () => mic()!.click());
    await settle();
    return notices;
  };

  it('makes the context suspended, and with the microphone allowed opens the socket while it wakes; resumes the context after it', async () => {
    FakeSocket.autoOpen = false;
    const m = holdMic();
    await press();
    expect(log).toEqual(['context', 'suspend', 'microphone asked', 'socket']);
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    await act(async () => m.open());
    await settle();
    expect(log.slice(4)).toEqual(['resume']);
    // Recording before the socket is open.
    expect(FakeSocket.last.readyState).toBe(0);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
  });

  for (const permission of ['prompt', 'throws'] as const) {
    it(`opens the socket only after the microphone where the browser asks first (${permission})`, async () => {
      micPermission = permission;
      const m = holdMic();
      const notices = await press();
      // However long the owner reads the prompt, no socket waits on the hub's idle bound.
      await settle();
      expect(log).toEqual(['context', 'suspend', 'microphone asked']);
      await act(async () => m.open());
      await settle();
      expect(log.slice(3)).toEqual(['socket', 'resume']);
      expect(mic()!.getAttribute('aria-pressed')).toBe('true');
      expect(notices).toEqual([]);
      say(1);
      expect(bytes(FakeSocket.last.sent)).toEqual([[1, 1]]);
    });
  }

  it('opens a new socket when the hub closes the socket before the microphone is open, which then goes on recording', async () => {
    useFakeTimers();
    const m = holdMic();
    const notices = await pressFake();
    const first = FakeSocket.last;
    expect(first.readyState).toBe(1);
    await act(async () => first.onclose?.());
    await tick(RECONNECT_FIRST_MS);
    expect(FakeSocket.all).toHaveLength(2);
    expect(notices).toEqual([]);
    await act(async () => m.open());
    await tick();
    expect(log).toContain('resume');
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    say(1);
    expect(bytes(FakeSocket.last.sent)).toEqual([[1, 1]]);
    expect(tracksStopped).toBe(0);
  });

  it('fails and releases the microphone when the context does not resume in time', async () => {
    FakeContext.hangResume = true;
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const notices: string[] = [];
    try {
      mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} />);
      await act(async () => mic()!.click());
      await act(async () => void (await vi.advanceTimersByTimeAsync(0)));
      expect(mic()!.getAttribute('aria-busy')).toBe('true');
      await act(async () => void (await vi.advanceTimersByTimeAsync(AUDIO_START_BOUND_MS - 1)));
      expect(notices).toEqual([]);
      await act(async () => void (await vi.advanceTimersByTimeAsync(2)));
    } finally {
      vi.useRealTimers();
    }
    expect(notices).toEqual(['Voice input failed: the audio did not start']);
    expect(tracksStopped).toBe(1);
    expect(FakeSocket.last.readyState).toBe(3);
    expect(mic()!.getAttribute('aria-busy')).toBe('false');
    expect(field().readOnly).toBe(false);
  });

  it('cancels on a press while the microphone opens: everything released, idle, nothing said', async () => {
    const m = holdMic();
    const notices = await press();
    expect(mic()!.getAttribute('aria-label')).toBe('Cancel dictation');
    expect(mic()!.disabled).toBe(false);
    await act(async () => mic()!.click());
    expect(FakeSocket.last.readyState).toBe(3);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
    expect(field().readOnly).toBe(false);
    await act(async () => m.open());
    await settle();
    expect(tracksStopped).toBe(1);
    expect(log).not.toContain('resume');
    expect(notices).toEqual([]);
  });

  it('holds the audio heard before the socket opens and sends it first, in order', async () => {
    FakeSocket.autoOpen = false;
    await press();
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    say(1);
    say(2);
    expect(FakeSocket.last.sent).toEqual([]);
    FakeSocket.last.open();
    say(3);
    expect(bytes(FakeSocket.last.sent)).toEqual([[1, 1], [2, 2], [3, 3]]);
  });

  it('holds the stop too when the speech ends before the socket opens', async () => {
    FakeSocket.autoOpen = false;
    const notices = await press();
    say(1);
    await act(async () => mic()!.click());
    expect(tracksStopped).toBe(1);
    expect(mic()!.classList.contains('is-finishing')).toBe(true);
    FakeSocket.last.open();
    expect(bytes(FakeSocket.last.sent)).toEqual([[1, 1], [7, 7], '{"type":"stop"}']);
    await act(async () => FakeSocket.last.tell({ type: 'done' }));
    await settle();
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(field().readOnly).toBe(false);
    expect(notices).toEqual([]);
  });

  it('holds all the audio for a socket that is slow to open, however much, and sends it all when it opens', async () => {
    FakeSocket.autoOpen = false;
    const notices = await press();
    // 100 ms frames at 16 kHz: 3200 bytes each.
    for (let i = 0; i < 100; i++) FakeNode.last.port.onmessage!({ data: new ArrayBuffer(3200) });
    expect(notices).toEqual([]);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    FakeSocket.last.open();
    expect(FakeSocket.last.sent).toHaveLength(100);
    expect(notices).toEqual([]);
  });

  it('closes the socket and the context when the microphone is denied', async () => {
    const m = holdMic();
    const notices = await press();
    expect(FakeSocket.last.readyState).toBe(1);
    await act(async () => m.deny());
    await settle();
    expect(notices).toEqual(['Voice input failed: microphone access was denied']);
    expect(FakeSocket.last.readyState).toBe(3);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.disabled).toBe(false);
  });

  it('releases the microphone that opens after the dictation gave up on the hub', async () => {
    useFakeTimers();
    FakeSocket.autoOpen = false;
    const m = holdMic();
    const notices = await pressFake();
    await act(async () => FakeSocket.last.fault());
    expect(notices).toEqual([]);
    await tick(GIVE_UP_MS);
    expect(notices).toEqual(['Voice input failed: the hub could not be reached']);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.disabled).toBe(false);
    await act(async () => m.open());
    await tick();
    expect(tracksStopped).toBe(1);
    expect(log).not.toContain('resume');
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(notices).toHaveLength(1);
  });

  it('stops the microphone when the dictation gives up on the hub while recording, before a socket opened', async () => {
    useFakeTimers();
    FakeSocket.autoOpen = false;
    const notices = await pressFake();
    say(1);
    await act(async () => FakeSocket.last.fault());
    await tick(GIVE_UP_MS);
    expect(notices).toEqual(['Voice input failed: the hub could not be reached']);
    expect(tracksStopped).toBe(1);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(field().readOnly).toBe(false);
  });

  it('shows starting, not recording, until the microphone gives its first sound; the silence before it still goes to the hub', async () => {
    FakeNode.silent = true;
    await press();
    // The graph is connected: the context resumed.
    expect(log).toContain('resume');
    expect(mic()!.classList.contains('is-starting')).toBe(true);
    expect(mic()!.classList.contains('is-recording')).toBe(false);
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(mic()!.getAttribute('aria-label')).toBe('Cancel dictation');
    say(0);
    expect(bytes(FakeSocket.last.sent)).toEqual([[0, 0]]);
    await act(async () => FakeNode.last.port.onmessage!({ data: 'live' }));
    expect(mic()!.classList.contains('is-starting')).toBe(false);
    expect(mic()!.classList.contains('is-recording')).toBe(true);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    say(1);
    expect(bytes(FakeSocket.last.sent)).toEqual([[0, 0], [1, 1]]);
  });

  it('cancels on a press before the microphone gives its first sound: everything released, idle, nothing said', async () => {
    FakeNode.silent = true;
    const notices = await press();
    expect(log).toContain('resume');
    await act(async () => mic()!.click());
    expect(tracksStopped).toBe(1);
    expect(FakeSocket.last.readyState).toBe(3);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
    expect(mic()!.classList.contains('is-starting')).toBe(false);
    expect(field().readOnly).toBe(false);
    expect(notices).toEqual([]);
  });

  it('fails with a notice and releases everything when the microphone gives no sound in time', async () => {
    FakeNode.silent = true;
    useFakeTimers();
    const notices = await pressFake();
    await tick(FIRST_SOUND_BOUND_MS - 1);
    expect(notices).toEqual([]);
    expect(mic()!.classList.contains('is-starting')).toBe(true);
    await tick(2);
    expect(notices).toEqual(['Voice input failed: the microphone gives no sound']);
    expect(tracksStopped).toBe(1);
    expect(FakeSocket.last.readyState).toBe(3);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.getAttribute('aria-label')).toBe('Dictate');
    expect(field().readOnly).toBe(false);
  });

  it('keeps recording past that bound once the microphone has given its first sound', async () => {
    FakeNode.silent = true;
    useFakeTimers();
    const notices = await pressFake();
    await tick(FIRST_SOUND_BOUND_MS - 1);
    await act(async () => FakeNode.last.port.onmessage!({ data: 'live' }));
    await tick(FIRST_SOUND_BOUND_MS);
    expect(notices).toEqual([]);
    expect(tracksStopped).toBe(0);
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
  });

  it('leaks nothing when the field goes away before the microphone or the socket is ready', async () => {
    FakeSocket.autoOpen = false;
    const m = holdMic();
    const notices = await press();
    act(() => render(null, root));
    expect(FakeSocket.last.readyState).toBe(3);
    expect(log.at(-1)).toBe('close');
    await act(async () => m.open());
    await settle();
    expect(tracksStopped).toBe(1);
    expect(log).not.toContain('resume');
    expect(notices).toEqual([]);
  });
});

describe('the worklet', () => {
  const load = async (hubRate: number, contextRate: number) => {
    vi.resetModules();
    const posts: unknown[][] = [];
    let Ctor: new (o: { processorOptions: { rate: number } }) => { port: { onmessage: (() => void) | null; postMessage: (...a: unknown[]) => void }; process: (i: Float32Array[][]) => boolean };
    class Base {
      port = { onmessage: null as (() => void) | null, postMessage: (...a: unknown[]) => void posts.push(a) };
    }
    vi.stubGlobal('sampleRate', contextRate);
    vi.stubGlobal('AudioWorkletProcessor', Base);
    vi.stubGlobal('registerProcessor', (_n: string, c: typeof Ctor) => void (Ctor = c));
    await import('../src/voice.worklet');
    return { node: new Ctor!({ processorOptions: { rate: hubRate } }), posts };
  };
  const bytes = (m: unknown[] | undefined) => (m?.[0] instanceof ArrayBuffer ? m[0].byteLength : m?.[0]);

  it('posts a frame every 100 ms of the hub rate and the remainder on flush, then flushed', async () => {
    // 100 Hz to the hub from 200 Hz: a frame is 10 samples, 20 bytes.
    const { node, posts } = await load(100, 200);
    node.process([[new Float32Array(50).fill(0.5)]]);
    expect(posts.map(bytes)).toEqual(['live', 20, 20]);
    expect(posts[1][1]).toHaveLength(1);
    node.port.onmessage!();
    expect(posts.map(bytes)).toEqual(['live', 20, 20, 10, 'flushed']);
  });

  it('posts only flushed when nothing is left', async () => {
    const { node, posts } = await load(100, 200);
    node.process([[new Float32Array(20).fill(0.5)]]);
    expect(posts.map(bytes)).toEqual(['live', 20]);
    node.port.onmessage!();
    expect(posts.map(bytes)).toEqual(['live', 20, 'flushed']);
  });

  it('posts live once, at the first sample that is not zero, before the frame that holds it; zeros are framed all the same', async () => {
    const { node, posts } = await load(100, 200);
    node.process([[new Float32Array(20)]]);
    expect(posts.map(bytes)).toEqual([20]);
    const waking = new Float32Array(20);
    waking[15] = 1e-6;
    node.process([[waking]]);
    node.process([[new Float32Array(20).fill(0.5)]]);
    expect(posts.map(bytes)).toEqual([20, 'live', 20, 20]);
  });
});
