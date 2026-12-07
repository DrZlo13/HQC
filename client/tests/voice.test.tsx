// @vitest-environment happy-dom
// Voice input (SPEC 0.318): the resampler and the PCM16 bytes, the words assembled into the
// field, the microphone button only where the hub has a recognizer and the browser a microphone,
// and one dictation from the press to `done` with a fake microphone and a fake hub.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render, type VNode } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseMe } from '../src/proto';
import { Composer } from '../src/ui/Chat';
import { Resampler, pcm16le } from '../src/voice-dsp';
import { AUDIO_START_BOUND_MS, FINISH_BOUND_MS, PENDING_MAX_SECONDS, Transcript, insertSaid, voiceSocketUrl } from '../src/voice';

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
  FakeSocket.autoOpen = true;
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
    // Nothing is sent while the words come: Send is off and Enter does not send.
    expect(send().disabled).toBe(true);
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
    expect(send().disabled).toBe(true);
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

  it('fails when the socket closes while recording', async () => {
    const notices = await start();
    expect(mic()!.getAttribute('aria-pressed')).toBe('true');
    await act(async () => FakeSocket.last.onclose?.());
    expect(notices).toEqual(['Voice input failed: the voice connection closed']);
    expect(field().readOnly).toBe(false);
    expect(tracksStopped).toBe(1);
  });

  it('tells the chat when the hub never answers the stop', async () => {
    const notices: string[] = [];
    mount(<Composer onSend={() => {}} voice={{ sample_rate: 16000 }} onNotice={(m) => notices.push(m)} />);
    await act(async () => mic()!.click());
    await settle();
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      await act(async () => mic()!.click());
      await act(async () => void vi.advanceTimersByTime(FINISH_BOUND_MS - 1));
      expect(notices).toEqual([]);
      await act(async () => void vi.advanceTimersByTime(2));
    } finally {
      vi.useRealTimers();
    }
    expect(notices).toEqual(['Voice input failed: the speech recognizer did not finish']);
    expect(field().readOnly).toBe(false);
    expect(FakeSocket.last.readyState).toBe(3);
  });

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
    // `start` pressed with the caret at the end: put it in the middle for the next dictation.
    await act(async () => FakeSocket.last.onclose?.());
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
  const pcm = (n: number) => new Uint8Array([n, n]).buffer;
  const say = (n: number) => FakeNode.last.port.onmessage!({ data: pcm(n) });
  const bytes = (sent: unknown[]) => sent.map((m) => (m instanceof ArrayBuffer ? [...new Uint8Array(m)] : m));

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

  it('fails when the hub closes the socket before the microphone is open, and releases the microphone after', async () => {
    const m = holdMic();
    const notices = await press();
    expect(FakeSocket.last.readyState).toBe(1);
    await act(async () => FakeSocket.last.onclose?.());
    expect(notices).toEqual(['Voice input failed: the voice connection closed']);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.disabled).toBe(false);
    expect(mic()!.getAttribute('aria-busy')).toBe('false');
    await act(async () => m.open());
    await settle();
    expect(tracksStopped).toBe(1);
    expect(log).not.toContain('resume');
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

  it('fails rather than hold more than a few seconds of audio for a socket that does not open', async () => {
    FakeSocket.autoOpen = false;
    const notices = await press();
    // 100 ms frames at 16 kHz: 3200 bytes each.
    const frames = PENDING_MAX_SECONDS * 10;
    for (let i = 0; i < frames; i++) FakeNode.last.port.onmessage!({ data: new ArrayBuffer(3200) });
    expect(notices).toEqual([]);
    await act(async () => FakeNode.last.port.onmessage!({ data: new ArrayBuffer(3200) }));
    expect(notices).toEqual(['Voice input failed: the hub did not open the voice connection']);
    expect(tracksStopped).toBe(1);
    expect(FakeSocket.last.readyState).toBe(3);
    expect(field().readOnly).toBe(false);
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

  it('releases the microphone that opens after the socket failed', async () => {
    FakeSocket.autoOpen = false;
    const m = holdMic();
    const notices = await press();
    await act(async () => FakeSocket.last.fault());
    expect(notices).toEqual(['Voice input failed: the hub did not open the voice connection']);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.disabled).toBe(false);
    await act(async () => m.open());
    await settle();
    expect(tracksStopped).toBe(1);
    expect(log).not.toContain('resume');
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(notices).toHaveLength(1);
  });

  it('stops the microphone when the socket fails while recording, before it opened', async () => {
    FakeSocket.autoOpen = false;
    const notices = await press();
    say(1);
    await act(async () => FakeSocket.last.fault());
    expect(notices).toEqual(['Voice input failed: the hub did not open the voice connection']);
    expect(tracksStopped).toBe(1);
    expect(log.at(-1)).toBe('close');
    expect(mic()!.getAttribute('aria-pressed')).toBe('false');
    expect(field().readOnly).toBe(false);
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
    expect(posts.map(bytes)).toEqual([20, 20]);
    expect(posts[0][1]).toHaveLength(1);
    node.port.onmessage!();
    expect(posts.map(bytes)).toEqual([20, 20, 10, 'flushed']);
  });

  it('posts only flushed when nothing is left', async () => {
    const { node, posts } = await load(100, 200);
    node.process([[new Float32Array(20).fill(0.5)]]);
    expect(posts.map(bytes)).toEqual([20]);
    node.port.onmessage!();
    expect(posts.map(bytes)).toEqual([20, 'flushed']);
  });
});
