// @vitest-environment happy-dom
// T16: attachments (SPEC §4, §6, §12) — picking files in the composer, upload before the
// input, signed links renewed on 403/410, rendering of images, diffs, files and HTML, and
// paths of the working copy in markdown that copy themselves (t11 #1).

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { memoryArtifactCache } from '../src/artifactcache';
import { appArtifacts, ArtifactStore, formatSize, MAX_INLINE_TEXT } from '../src/artifacts';
import { parseEvent, type Artifact, type ArtifactUrl, type HqcEvent } from '../src/proto';
import { ChatSession, type OutgoingFile } from '../src/session';
import { Timeline } from '../src/timeline';
import { ArtifactViewer } from '../src/ui/attachments';
import { ChatItems, FeedBlocks, type ChatActions } from '../src/ui/cards';
import { buildFeed } from '../src/ui/feed';
import { Composer, toOutgoing } from '../src/ui/Chat';
import { Markdown, diffClass, filePath } from '../src/ui/Markdown';
import type { Api } from '../src/api';
import type { ConnState, HubSocket } from '../src/ws';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (name: string, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, `${name}.json`), 'utf8'));
  patch(e);
  return parseEvent(e);
};

let root: HTMLElement | undefined;
// happy-dom's observer never fires: unless a test installs its own, images load at once.
beforeEach(() => vi.stubGlobal('IntersectionObserver', undefined));
afterEach(() => {
  if (root) render(null, root);
  root = undefined;
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function mount(node: preact.ComponentChild): HTMLElement {
  root = document.createElement('div');
  document.body.appendChild(root);
  act(() => render(node, root!));
  return root;
}

const DIFF = '--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n same';

const flush = () => act(async () => new Promise((r) => setTimeout(r, 0)));
/** Until an image's bytes are in: the download, then happy-dom's FileReader, which takes ticks. */
const settle = async () => {
  for (let i = 0; i < 6; i++) await flush();
};

const meta = (id: string, kind: Artifact['kind'], name: string, size = 10): Artifact => ({
  id,
  kind,
  name,
  mime: '',
  size,
  sha256: '',
  created_at: '',
});

/** An `Api` half for the store: metadata from `metas`, links `/artifacts/<id>?n=<count>`. */
function fakeSource(metas: Artifact[], base = '') {
  let n = 0;
  return {
    links: 0,
    artifact: vi.fn(async (id: string) => {
      const m = metas.find((x) => x.id === id);
      if (!m) throw new Error('404');
      return m;
    }),
    artifactLink: vi.fn(async (id: string): Promise<ArtifactUrl> => {
      n++;
      return { url: `${base}/artifacts/${id}?exp=1&sig=s${n}`, expires_at: new Date(Date.now() + 600_000).toISOString() };
    }),
  };
}

/** Four bytes of a PNG, and the `data:` URL an image of them is shown from. */
const PNG_BYTES = Uint8Array.from([137, 80, 78, 71]);
const PNG_URL = 'data:image/png;base64,iVBORw==';
/** A response whose `blob()` is happy-dom's own Blob, the only kind its FileReader reads. */
const bytesResponse = (bytes: Uint8Array<ArrayBuffer>, type: string) =>
  Object.assign(new Response(bytes, { headers: { 'content-type': type } }), {
    blob: async () => new Blob([bytes], { type }),
  });
const png = () => bytesResponse(PNG_BYTES, 'image/png');
/** A host that gives the diff to any link but an image's. */
const diffOrPng = () => vi.fn(async (url: string) => (url.includes('/artifacts/img') ? png() : new Response(DIFF)));

/** The attachments of an app whose hub is away: until `back()`, and again after `away()`, every
 *  request fails, as the proxy before a hub that restarts answers; on `back()` the hub's socket
 *  opens. */
function awayHub(metas: Artifact[]) {
  const src = fakeSource(metas, 'https://artifacts.example.com');
  const fetchImpl = diffOrPng();
  const [link, record, host] = [src.artifactLink, src.artifact, fetchImpl].map((f) => f.getMockImplementation() as never);
  const away = () => {
    for (const f of [src.artifactLink, src.artifact]) f.mockRejectedValue(new Error('HTTP 404'));
    fetchImpl.mockResolvedValue(new Response('404 page not found', { status: 404 }));
  };
  away();
  vi.stubGlobal('fetch', fetchImpl);
  const listeners = new Set<(s: ConnState) => void>();
  const socket = { onState: (fn: (s: ConnState) => void) => (listeners.add(fn), () => listeners.delete(fn)) };
  const cache = memoryArtifactCache();
  const store = appArtifacts({ api: src, socket, artifactCache: cache } as never);
  const state = async (s: ConnState) => {
    act(() => [...listeners].forEach((fn) => fn(s)));
    await settle();
    await settle();
  };
  const back = () => {
    src.artifactLink.mockImplementation(link);
    src.artifact.mockImplementation(record);
    fetchImpl.mockImplementation(host);
    return state('open');
  };
  return { store, cache, src, fetchImpl, state, away, back };
}

/** The start of a HEIC file (`ftyp`). */
const HEIC_BYTES = Uint8Array.from([0, 0, 0, 24, 102, 116, 121, 112]);

/** A global `Worker` that answers each message with `answer`, as the HEIC worker does; the
 *  list has what each one was sent and whether it was ended. */
function workerAnswering(answer: Blob | null) {
  const workers: { sent: Uint8Array; terminated: boolean }[] = [];
  vi.stubGlobal(
    'Worker',
    class {
      onmessage: ((e: { data: Blob | null }) => void) | null = null;
      onerror: (() => void) | null = null;
      private readonly seen = { sent: new Uint8Array(), terminated: false };
      constructor() {
        workers.push(this.seen);
      }
      postMessage(buf: ArrayBuffer) {
        this.seen.sent = new Uint8Array(buf);
        setTimeout(() => this.onmessage?.({ data: answer }));
      }
      terminate() {
        this.seen.terminated = true;
      }
    },
  );
  return workers;
}

describe('ArtifactStore', () => {
  it('caches links until close to expiry and renews them on 403/410', async () => {
    let now = 1_000_000;
    const src = {
      artifact: vi.fn(),
      artifactLink: vi.fn(async (id: string) => ({
        url: `/artifacts/${id}?sig=${src.artifactLink.mock.calls.length}`,
        expires_at: new Date(now + 600_000).toISOString(),
      })),
    };
    const statuses = [410, 200];
    const fetchImpl = vi.fn(async (url: string) => {
      const status = statuses.shift()!;
      return new Response(status === 200 ? `body of ${url}` : 'gone', { status });
    });
    const store = new ArtifactStore(src as never, fetchImpl as never, () => now, 'https://hqc.example.com');
    expect(await store.url('a')).toBe('/artifacts/a?sig=1');
    expect(await store.url('a')).toBe('/artifacts/a?sig=1');
    now += 590_000; // 10 s left: renewed
    expect(await store.url('a')).toBe('/artifacts/a?sig=2');
    expect(await store.downloadUrl('a')).toBe('/artifacts/a?sig=2&dl=1');
    // The host says the link expired: one renewal, then the content.
    expect(await store.text('a')).toBe('body of /artifacts/a?sig=3');
    expect(fetchImpl).toHaveBeenCalledTimes(2);
    // Another error is not retried.
    fetchImpl.mockResolvedValueOnce(new Response('x', { status: 500 }));
    await expect(store.text('a')).rejects.toThrow('HTTP 500');

    expect(store.isSeparateOrigin('/artifacts/a')).toBe(false);
    expect(store.isSeparateOrigin('https://hqc.example.com/artifacts/a')).toBe(false);
    expect(store.isSeparateOrigin('https://artifacts.example.com/artifacts/a')).toBe(true);
  });

  it('metadata is fetched once; a failure is not cached', async () => {
    const src = fakeSource([meta('a', 'text', 'a.txt')]);
    const store = new ArtifactStore(src as never);
    await Promise.all([store.meta('a'), store.meta('a')]);
    expect(src.artifact).toHaveBeenCalledTimes(1);
    await expect(store.meta('b')).rejects.toThrow();
    await expect(store.meta('b')).rejects.toThrow();
    expect(src.artifact).toHaveBeenCalledTimes(3);
  });

  it('the record comes from the device without a request; a site is not kept', async () => {
    const cache = memoryArtifactCache();
    const metas = [meta('a', 'text', 'a.txt'), { ...meta('s', 'site', 'page'), public_url: 'https://pages.example.com/x' }];
    const src = fakeSource(metas);
    const store = () => new ArtifactStore(src as never, undefined, undefined, undefined, undefined, cache);
    expect((await store().meta('a')).name).toBe('a.txt');
    await store().meta('s');
    expect(src.artifact).toHaveBeenCalledTimes(2);
    // A new page load: the first from the device, the site from the hub again.
    expect((await store().meta('a')).name).toBe('a.txt');
    expect((await store().meta('s')).public_url).toBe('https://pages.example.com/x');
    expect(src.artifact.mock.calls.map((c) => c[0])).toEqual(['a', 's', 's']);
    expect(await cache.getMeta('s')).toBeUndefined();
    // `fresh` asks the hub whatever the device has, and keeps the answer.
    metas[0] = meta('a', 'file', 'a.txt');
    expect((await store().meta('a', true)).kind).toBe('file');
    expect((await store().meta('a')).kind).toBe('file');
  });

  it('the bytes come from the device; a body over the cap is refused before it is read and not kept', async () => {
    const cache = memoryArtifactCache();
    const fetchImpl = vi.fn(async () => new Response('hello'));
    const store = () => new ArtifactStore(fakeSource([]) as never, fetchImpl as never, undefined, undefined, undefined, cache);
    expect(await store().text('t')).toBe('hello');
    expect(await store().text('t')).toBe('hello');
    expect(await (await store().blob('t')).text()).toBe('hello');
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    // Kept bytes over a smaller cap are refused as well.
    await expect(store().text('t', 3)).rejects.toThrow('too large');

    const read = vi.fn(async () => 'big');
    const big = { ok: true, status: 200, headers: new Headers({ 'content-length': String(MAX_INLINE_TEXT + 1) }), body: { cancel: vi.fn() }, text: read, blob: read };
    fetchImpl.mockResolvedValueOnce(big as never);
    await expect(store().text('big')).rejects.toThrow('too large');
    expect(read).not.toHaveBeenCalled();
    expect(await cache.getBlob('big')).toBeUndefined();
  });

  it('sizes', () => {
    expect([formatSize(12), formatSize(48213), formatSize(5 * 1024 * 1024)]).toEqual(['12 B', '47 KB', '5.0 MB']);
  });
});

describe('sending files', () => {
  function session(api: Partial<Api>) {
    const socket = { subscribe: () => () => {} } as unknown as HubSocket;
    return new ChatSession(api as Api, socket, 's1');
  }

  it('uploads first, then sends the input with the artifact ids; a resend does not upload again', async () => {
    const uploads: string[] = [];
    let failInput = true;
    const api = {
      uploadArtifact: vi.fn(async (_: Blob, name: string) => {
        uploads.push(name);
        return meta(`id-${name}`, 'file', name);
      }),
      input: vi.fn(async (_s: string, text: string, op: string, ids: string[]) => {
        if (failInput) throw new Error('offline');
        return ev('event.user.message', (e) => {
          e.client_op_id = op;
          e.payload = { text, artifact_ids: ids };
        });
      }),
    };
    const chat = session(api);
    const files: OutgoingFile[] = [
      { file: new Blob(['png']), name: 'shot.png', preview: 'data:image/png;base64,eA==' },
      { file: new Blob(['abc']), name: 'notes.txt' },
    ];
    const op = chat.send('', files);
    const pending = chat.timeline.items().find((i) => i.kind === 'pending')!;
    expect(pending.kind === 'pending' && pending.pending.attachments).toEqual([
      { name: 'shot.png', size: 3, preview: 'data:image/png;base64,eA==' },
      { name: 'notes.txt', size: 3, preview: undefined },
    ]);
    await flush();
    expect(api.input).toHaveBeenLastCalledWith('s1', '', op, ['id-shot.png', 'id-notes.txt']);
    expect(chat.timeline.items()[0]).toMatchObject({ kind: 'pending', pending: { status: 'failed' } });

    failInput = false;
    chat.resend(op);
    await flush();
    expect(uploads).toEqual(['shot.png', 'notes.txt']);
    expect(api.input).toHaveBeenCalledTimes(2);
    const stored = chat.timeline.items();
    expect(stored).toHaveLength(1);
    expect(stored[0].kind).toBe('event');
  });

  it('a failed upload fails the message with the file name and sends no input', async () => {
    const api = {
      uploadArtifact: vi.fn(async () => {
        throw new Error('an artifact is at most 100000000 bytes');
      }),
      input: vi.fn(),
    };
    const chat = session(api);
    chat.send('see', [{ file: new Blob(['x']), name: 'big.bin' }]);
    await flush();
    expect(api.input).not.toHaveBeenCalled();
    expect(chat.timeline.items()[0]).toMatchObject({
      kind: 'pending',
      pending: { status: 'failed', error: 'big.bin: an artifact is at most 100000000 bytes' },
    });
  });
});

describe('a picked file', () => {
  it('is read into memory when picked: the upload sends those bytes, not the picked file again', async () => {
    const txt = new File(['hello'], 'notes.txt', { type: 'text/plain' });
    const f = await toOutgoing(txt);
    expect(f.file).not.toBe(txt);
    expect([f.name, f.file.type, await f.file.text()]).toEqual(['notes.txt', 'text/plain', 'hello']);
  });

  it('a HEIC becomes a JPEG: drawn where the browser decodes it, decoded in a worker where it does not', async () => {
    const heic = new File([HEIC_BYTES], 'HQC.heic', { type: 'image/heic' });
    const jpeg = new Blob(['jpeg'], { type: 'image/jpeg' });
    // Chrome on a computer does not decode HEIC: libheif does, in a worker.
    const reject = vi.spyOn(HTMLImageElement.prototype, 'decode').mockRejectedValue(new DOMException('', 'EncodingError'));
    try {
      const workers = workerAnswering(jpeg);
      const f = await toOutgoing(heic);
      expect([f.name, f.file]).toEqual(['HQC.jpg', jpeg]);
      expect(f.preview).toMatch(/^data:image\/jpeg;base64,/);
      expect(workers).toEqual([{ sent: HEIC_BYTES, terminated: true }]);
      // Without workers the file is sent as it is.
      vi.stubGlobal('Worker', undefined);
      expect((await toOutgoing(heic)).name).toBe('HQC.heic');
    } finally {
      reject.mockRestore();
    }
    // Where the browser decodes it, no worker is started.
    const workers = workerAnswering(null);
    const draw = vi.fn();
    const spies = [
      vi.spyOn(HTMLImageElement.prototype, 'decode').mockResolvedValue(undefined),
      vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(8000),
      vi.spyOn(HTMLImageElement.prototype, 'naturalHeight', 'get').mockReturnValue(6000),
      vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({ drawImage: draw } as unknown as CanvasRenderingContext2D),
      vi.spyOn(HTMLCanvasElement.prototype, 'toBlob').mockImplementation((cb) => cb(jpeg)),
    ];
    try {
      const f = await toOutgoing(heic);
      expect([f.name, f.file]).toEqual(['HQC.jpg', jpeg]);
      expect(f.preview).toMatch(/^data:image\/jpeg;base64,/);
      // A 48-megapixel photo is drawn within the 16 million pixels iOS draws.
      const [, , , w, h] = draw.mock.calls[0] as number[];
      expect(w * h).toBeLessThanOrEqual(16_000_000);
      expect(w / h).toBeCloseTo(8000 / 6000, 2);
      expect(workers).toEqual([]);
    } finally {
      for (const s of spies) s.mockRestore();
    }
  });
});

describe('composer', () => {
  it('picks several files, previews images, removes one and sends files without text', async () => {
    const png = new File([new Uint8Array([137, 80, 78, 71])], 'shot.png', { type: 'image/png' });
    const txt = new File(['hello'], 'notes.txt', { type: 'text/plain' });
    const picked = await Promise.all([png, txt].map(toOutgoing));
    expect(picked[0].preview).toMatch(/^data:image\/png;base64,/);
    expect(picked[1].preview).toBeUndefined();

    const onSend = vi.fn();
    const onRemove = vi.fn();
    const onFiles = vi.fn();
    const el = mount(<Composer files={picked} onSend={onSend} onFiles={onFiles} onRemove={onRemove} />);
    expect(el.querySelector<HTMLImageElement>('.composer-files img')!.src).toMatch(/^data:image\/png/);
    expect(el.querySelector('.composer-files .attachment-chip')!.textContent).toContain('notes.txt');
    const send = el.querySelector<HTMLButtonElement>('button[type=submit]')!;
    expect(send.disabled).toBe(false);
    await act(async () => send.click());
    expect(onSend).toHaveBeenCalledWith('');
    await act(async () => el.querySelectorAll<HTMLButtonElement>('.composer-file-remove')[1].click());
    expect(onRemove).toHaveBeenCalledWith(1);

    // The paperclip opens the hidden picker; picked files go to onFiles.
    const input = el.querySelector<HTMLInputElement>('input[type=file]')!;
    expect(input.multiple).toBe(true);
    const click = vi.spyOn(input, 'click');
    await act(async () => el.querySelector<HTMLButtonElement>('.btn-attach')!.click());
    expect(click).toHaveBeenCalled();
    Object.defineProperty(input, 'files', { value: [txt], configurable: true });
    await act(async () => void input.dispatchEvent(new Event('change', { bubbles: true })));
    expect(onFiles).toHaveBeenCalledWith([txt]);
  });

  it('a long pasted text becomes a file, a short one and one pasted with Shift go into the field', async () => {
    const onFiles = vi.fn();
    const el = mount(<Composer files={[]} onSend={() => {}} onFiles={onFiles} />);
    const area = el.querySelector<HTMLTextAreaElement>('textarea')!;
    /** Pastes `text`; true when the composer took it from the field. */
    const paste = async (text: string) => {
      const e = new Event('paste', { bubbles: true, cancelable: true });
      Object.assign(e, { clipboardData: { files: [], getData: () => text } });
      await act(async () => void area.dispatchEvent(e));
      return e.defaultPrevented;
    };
    const key = (type: string, init: KeyboardEventInit) => act(async () => void area.dispatchEvent(new KeyboardEvent(type, { bubbles: true, ...init })));
    const log = `error: no such file\n${'x'.repeat(4000)}`;
    expect(await paste('x'.repeat(3999))).toBe(false);
    expect(await paste('a\n'.repeat(48) + 'a')).toBe(false);
    expect(onFiles).not.toHaveBeenCalled();

    expect(await paste('a\n'.repeat(49) + 'a')).toBe(true);
    expect(await paste(log)).toBe(true);
    expect(onFiles).toHaveBeenCalledTimes(2);
    const file: File = onFiles.mock.calls[1][0][0];
    expect([file.name, file.type, file.size]).toEqual(['pasted-text.txt', 'text/plain', log.length]);

    // Ctrl+Shift+V, and after the keys are up a paste from the menu is an ordinary one again.
    await key('keydown', { key: 'V', ctrlKey: true, shiftKey: true });
    expect(await paste(log)).toBe(false);
    await key('keyup', { key: 'Shift', ctrlKey: true });
    expect(await paste(log)).toBe(true);
    await key('keydown', { key: 'Insert', shiftKey: true });
    expect(await paste(log)).toBe(true);
    // An iPhone's keyboard after a new line, about to write a capital letter.
    await key('keyup', { key: 'Enter', shiftKey: true });
    expect(await paste(log)).toBe(true);
    // The keys came up in another tab.
    await key('keydown', { key: 'Tab', ctrlKey: true, shiftKey: true });
    await act(async () => void area.dispatchEvent(new FocusEvent('blur')));
    expect(await paste(log)).toBe(true);

    // The chip names the text by its first line.
    const shown = mount(<Composer files={[await toOutgoing(file)]} onSend={() => {}} />);
    expect(shown.querySelector('.composer-files .attachment-chip')!.textContent).toBe('error: no such file 3.9 KB');
  });

  it('without text and files nothing can be sent', () => {
    const el = mount(<Composer files={[]} onSend={() => {}} />);
    expect(el.querySelector<HTMLButtonElement>('button[type=submit]')!.disabled).toBe(true);
  });

  it('while a picked file is still being read it says so and does not send', async () => {
    const onSend = vi.fn();
    const el = mount(<Composer initial="look" files={[]} reading={2} onSend={onSend} />);
    expect(el.querySelector('.composer-files .attachment-chip')!.textContent).toBe('reading 2 files…');
    expect(el.querySelector<HTMLButtonElement>('button[type=submit]')!.disabled).toBe(true);
    const area = el.querySelector<HTMLTextAreaElement>('textarea')!;
    await act(async () => void area.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(onSend).not.toHaveBeenCalled();
    expect(area.value).toBe('look');
  });
});

describe('rendering attachments', () => {
  function chatWith(events: HqcEvent[], store?: ArtifactStore, over: Partial<ChatActions> = {}) {
    const t = new Timeline();
    t.applyAll(events);
    const actions: ChatActions = {
      timeline: t,
      thinking: 'separate',
      approve: vi.fn(async () => {}),
      answer: vi.fn(async () => {}),
      resend: vi.fn(),
      discard: vi.fn(),
      openArtifact: vi.fn(),
      artifacts: store,
      ...over,
    };
    return { el: mount(<ChatItems items={t.items()} actions={actions} />), actions };
  }


  it('an image inline, a diff as a diff, text and file as cards, from user.message and attachment', async () => {
    const metas = [
      meta('img', 'image', 'screen.png'),
      meta('dif', 'diff', 'fix.patch'),
      meta('txt', 'text', 'notes.txt', 2048),
      meta('bin', 'file', 'data.bin', 5),
    ];
    const src = fakeSource(metas);
    const fetchImpl = diffOrPng();
    const store = new ArtifactStore(src as never, fetchImpl as never);
    const { el, actions } = chatWith(
      [
        ev('event.user.message', (e) => {
          e.seq = 1;
          e.payload = { text: 'Look', artifact_ids: ['img', 'dif', 'txt'] };
        }),
        ev('event.attachment', (e) => {
          e.seq = 2;
          e.payload = { artifact_id: 'bin', kind: 'file', name: 'data.bin', caption: 'dump' };
        }),
      ],
      store,
    );
    await settle();
    await settle();
    const img = el.querySelector<HTMLImageElement>('.msg-user .attachment-image img')!;
    expect(img.getAttribute('src')).toBe(PNG_URL);
    expect(img.alt).toBe('screen.png');

    const diff = el.querySelector('.msg-user .md-code-diff')!;
    expect(diff.querySelector('.md-code-lang')!.textContent).toBe('fix.patch');
    expect(diff.querySelector('.diff-add')!.textContent).toBe('+new');
    expect(diff.querySelector('.diff-del')!.textContent).toBe('-old');
    expect(diff.querySelector('.diff-hunk')!.textContent).toContain('@@');
    expect(diff.querySelector('pre')!.textContent).toBe(DIFF);

    const cards = [...el.querySelectorAll('.card-attachment')];
    expect(cards.map((c) => c.querySelector('.card-title')!.textContent)).toEqual([
      'notes.txt text · 2.0 KB',
      'data.bin file · 5 B',
    ]);
    expect(el.querySelector('.attachment-caption')!.textContent).toBe('dump');
    // A file has only "download"; text can be opened too.
    const buttons = (c: Element) => [...c.querySelectorAll('button')].map((b) => b.textContent);
    expect(buttons(cards[0])).toEqual(['Open', 'Download']);
    expect(buttons(cards[1])).toEqual(['Download']);
    await act(async () => cards[1].querySelector('button')!.click());
    expect(actions.openArtifact).toHaveBeenLastCalledWith('bin', true);
    await act(async () => img.parentElement!.click());
    expect(actions.openArtifact).toHaveBeenLastCalledWith('img');
  });

  it('what did not load while the hub was away loads when its socket opens, and only that', async () => {
    const files: [string, Artifact['kind'], string][] = [
      ['img', 'image', 'screen.png'],
      ['dif', 'diff', 'fix.patch'],
      ['htm', 'html', 'report.html'],
      ['aud', 'file', 'take.wav'],
    ];
    const hub = awayHub(files.map(([id, kind, name]) => meta(id, kind, name, 2048)));
    const { el } = chatWith(
      files.map(([id, kind, name], i) =>
        ev('event.attachment', (e) => {
          e.seq = 10 + i;
          e.event_id = `ev-${i}`;
          e.payload = { artifact_id: id, kind, name };
        }),
      ),
      hub.store,
    );
    await settle();
    await hub.state('connecting');
    // The size in a card's title is the record's.
    const titles = () => [...el.querySelectorAll('.card-title')].map((c) => c.textContent);
    expect(titles()).toEqual(['screen.png image', 'fix.patch diff', 'report.html HTML', 'take.wav audio']);
    expect(el.querySelector('.attachment-audio-error')).not.toBeNull();
    const asked = hub.src.artifactLink.mock.calls.length;

    await hub.back();
    expect(el.querySelector('.attachment-image img')!.getAttribute('src')).toBe(PNG_URL);
    expect(el.querySelector('.md-code-diff pre')!.textContent).toBe(DIFF);
    expect(el.querySelector('iframe')!.getAttribute('src')).toMatch(/\/artifacts\/htm\?/);
    expect(el.querySelector('audio')!.getAttribute('src')).toMatch(/\/artifacts\/aud\?/);
    expect(titles()).toContain('take.wav audio · 2.0 KB');
    expect(hub.src.artifactLink.mock.calls.length).toBeGreaterThan(asked);

    // The next reconnection asks for nothing: all of it is there.
    const [links, records, bodies] = [hub.src.artifactLink, hub.src.artifact, hub.fetchImpl].map((f) => f.mock.calls.length);
    await hub.state('open');
    expect([hub.src.artifactLink, hub.src.artifact, hub.fetchImpl].map((f) => f.mock.calls.length)).toEqual([links, records, bodies]);
  });

  it('a HEIC whose decoder did not load while the hub was away is decoded when it is back', async () => {
    const hub = awayHub([meta('heic', 'image', 'IMG_1161.HEIC')]);
    await hub.back();
    hub.fetchImpl.mockImplementation(async () => bytesResponse(HEIC_BYTES, 'image/heic'));
    workerAnswering(null);
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'heic', kind: 'image', name: 'IMG_1161.HEIC' }))], hub.store);
    const img = () => el.querySelector<HTMLImageElement>('.attachment-image img');
    await settle();
    await act(async () => void img()!.dispatchEvent(new Event('error')));
    await settle();
    expect(img()).toBeNull();
    workerAnswering(new Blob(['jpeg'], { type: 'image/jpeg' }));
    await hub.state('open');
    await act(async () => void img()!.dispatchEvent(new Event('error')));
    await settle();
    expect(img()!.getAttribute('src')).toMatch(/^data:image\/jpeg;base64,/);
  });

  it('a stale record of a file attached again is asked for again when the hub is back', async () => {
    const hub = awayHub([meta('htm', 'html', 'report.html')]);
    void hub.cache.putMeta(meta('htm', 'file', 'report.html'));
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'htm', kind: 'html', name: 'report.html' }))], hub.store);
    await settle();
    expect(el.querySelector('.card-title')!.textContent).toBe('report.html file · 10 B');
    await hub.back();
    expect(el.querySelector('iframe')).not.toBeNull();
  });

  describe('audio (SPEC 0.322)', () => {
    /** Three agent attachments one after another, and a file that is not audio. */
    function audioChat(metas: Artifact[], over: Partial<ChatActions> = {}) {
      const src = fakeSource(metas);
      const store = new ArtifactStore(src as never, vi.fn() as never, undefined, undefined, undefined, memoryArtifactCache());
      const events = metas.map((m, i) =>
        ev('event.attachment', (e) => {
          e.seq = 10 + i;
          e.event_id = `ev-${i}`;
          e.payload = { artifact_id: m.id, kind: m.kind, name: m.name };
        }),
      );
      const { el, actions } = chatWith(events, store, over);
      const players = () => [...el.querySelectorAll<HTMLAudioElement>('audio.attachment-audio')];
      return { el, actions, src, players };
    }
    /** happy-dom plays nothing: `play()` and `pause()` are counted. */
    function stubMedia() {
      const played: HTMLMediaElement[] = [];
      const paused: HTMLMediaElement[] = [];
      vi.spyOn(HTMLMediaElement.prototype, 'play').mockImplementation(async function (this: HTMLMediaElement) {
        played.push(this);
        this.dispatchEvent(new Event('play'));
      });
      vi.spyOn(HTMLMediaElement.prototype, 'pause').mockImplementation(function (this: HTMLMediaElement) {
        paused.push(this);
      });
      return { played, paused };
    }
    const tracks = () => [
      { ...meta('a1', 'file', '01_groove.wav', 225 * 1024), mime: 'audio/wav' },
      meta('a2', 'file', '02_bass.MP3', 5),
      { ...meta('a3', 'file', 'take', 5), mime: 'audio/ogg' },
      meta('bin', 'file', 'data.bin', 5),
    ];

    it('an audio file has a native player from its signed link beside "Download"; other files do not', async () => {
      const { el, actions, players } = audioChat(tracks());
      await settle();
      const cards = [...el.querySelectorAll('.card-attachment')];
      expect(cards.map((c) => c.querySelector('.card-title')!.textContent)).toEqual([
        '01_groove.wav audio · 225 KB',
        '02_bass.MP3 audio · 5 B',
        'take audio · 5 B',
        'data.bin file · 5 B',
      ]);
      const p = players();
      expect(p).toHaveLength(3);
      expect(p.map((a) => a.getAttribute('src'))).toEqual([
        expect.stringMatching(/^\/artifacts\/a1\?/),
        expect.stringMatching(/^\/artifacts\/a2\?/),
        expect.stringMatching(/^\/artifacts\/a3\?/),
      ]);
      expect(p.every((a) => a.hasAttribute('controls') && a.getAttribute('preload') === 'metadata')).toBe(true);
      expect(cards[3].querySelector('audio')).toBeNull();
      const download = cards[0].querySelector('button')!;
      expect(download.textContent).toBe('Download');
      await act(async () => download.click());
      expect(actions.openArtifact).toHaveBeenLastCalledWith('a1', true);
    });

    it('starting one pauses the others; one that ends starts the next of its run', async () => {
      const { played, paused } = stubMedia();
      const { players } = audioChat(tracks());
      await settle();
      const [a, b, c] = players();
      await act(async () => void b.dispatchEvent(new Event('play')));
      expect(paused).toEqual(expect.arrayContaining([a, c]));
      expect(paused).not.toContain(b);
      await act(async () => void b.dispatchEvent(new Event('ended')));
      expect(played).toEqual([c]);
      // The last of the run starts nothing.
      await act(async () => void c.dispatchEvent(new Event('ended')));
      expect(played).toEqual([c]);
    });

    it('the line "New" between two players does not end their run', async () => {
      const { played } = stubMedia();
      const { el, actions, players } = audioChat(tracks());
      await settle();
      const blocks = buildFeed(actions.timeline.items(), actions.timeline, actions.thinking);
      await act(async () => render(<FeedBlocks blocks={blocks} actions={actions} newFrom={blocks[1]} />, el));
      const [a, b] = players();
      expect(a.compareDocumentPosition(el.querySelector('[role="separator"]')!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
      await act(async () => void a.dispatchEvent(new Event('ended')));
      expect(played).toEqual([b]);
    });

    it('a link that fails is renewed once, at the same position; a second failure says so', async () => {
      stubMedia();
      const { el, src, players } = audioChat([tracks()[0]]);
      await settle();
      const first = players()[0].getAttribute('src');
      expect(src.artifactLink).toHaveBeenCalledTimes(1);
      Object.defineProperty(players()[0], 'currentTime', { value: 42, writable: true });
      await act(async () => void players()[0].dispatchEvent(new Event('error')));
      await settle();
      expect(src.artifactLink).toHaveBeenCalledTimes(2);
      const second = players()[0].getAttribute('src');
      expect(second).not.toBe(first);
      await act(async () => void players()[0].dispatchEvent(new Event('error')));
      await settle();
      expect(src.artifactLink).toHaveBeenCalledTimes(2);
      expect(el.querySelector('.attachment-audio-error')!.textContent).toBe('The audio failed to load');
      // "Download" stays.
      expect(el.querySelector('.card-audio button')!.textContent).toBe('Download');
    });

    it('a player that failed while the hub was away comes back at its position, not playing', async () => {
      const { played } = stubMedia();
      const hub = awayHub([tracks()[0]]);
      await hub.back();
      const { el } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'a1', kind: 'file', name: '01_groove.wav' }))], hub.store);
      await settle();
      const player = () => el.querySelector<HTMLAudioElement>('audio.attachment-audio')!;
      const first = player().getAttribute('src');
      Object.defineProperty(player(), 'currentTime', { value: 42, writable: true });
      await act(async () => void player().dispatchEvent(new Event('play')));
      hub.away();
      await act(async () => void player().dispatchEvent(new Event('error')));
      await settle();
      expect(el.querySelector('.attachment-audio-error')).not.toBeNull();
      await hub.back();
      expect(player().getAttribute('src')).toMatch(/\/artifacts\/a1\?/);
      expect(player().getAttribute('src')).not.toBe(first);
      Object.defineProperty(player(), 'currentTime', { value: 0, writable: true });
      await act(async () => void player().dispatchEvent(new Event('loadedmetadata')));
      expect(player().currentTime).toBe(42);
      expect(played).toEqual([]);
      // Away and back once more: it has its one renewal, an error before its metadata does not end it.
      hub.away();
      await act(async () => void player().dispatchEvent(new Event('error')));
      await settle();
      await hub.back();
      await act(async () => void player().dispatchEvent(new Event('error')));
      await settle();
      expect(player()).not.toBeNull();
    });

    it('a play after the link expired asks for a new one first', async () => {
      const { played } = stubMedia();
      let now = Date.now();
      const src = fakeSource([tracks()[0]]);
      const store = new ArtifactStore(src as never, vi.fn() as never, () => now, undefined, undefined, memoryArtifactCache());
      const { el } = chatWith(
        [ev('event.attachment', (e) => (e.payload = { artifact_id: 'a1', kind: 'file', name: '01_groove.wav' }))],
        store,
      );
      await settle();
      const player = () => el.querySelector<HTMLAudioElement>('audio.attachment-audio')!;
      expect(src.artifactLink).toHaveBeenCalledTimes(1);
      now += 11 * 60_000;
      await act(async () => void player().dispatchEvent(new Event('play')));
      await settle();
      expect(src.artifactLink).toHaveBeenCalledTimes(2);
      expect(player().getAttribute('src')).toContain('sig=s2');
      // Once its metadata is in, it plays on.
      await act(async () => void player().dispatchEvent(new Event('loadedmetadata')));
      expect(played).toEqual([player()]);
    });
  });

  it('a diff body waits for its size; large text and diffs only download (T22)', async () => {
    const MB = 1024 * 1024;
    let release!: (m: Artifact) => void;
    const slow = new Promise<Artifact>((r) => (release = r));
    const metas = [meta('big', 'diff', 'huge.patch', 3 * MB), meta('mid', 'diff', 'mid.patch', MB), meta('txt', 'text', 'log.txt', 3 * MB)];
    const src = fakeSource(metas);
    const plain = src.artifact.getMockImplementation()!;
    src.artifact.mockImplementation((id: string) => (id === 'slow' ? slow : plain(id)));
    const fetchImpl = vi.fn(async () => new Response(DIFF));
    const store = new ArtifactStore(src as never, fetchImpl as never);
    const { el } = chatWith(
      [
        ev('event.user.message', (e) => {
          e.seq = 1;
          e.payload = { text: 'Look', artifact_ids: ['slow', 'big', 'mid', 'txt'] };
        }),
      ],
      store,
    );
    await flush();
    await flush();
    // Nothing is fetched: one size is unknown, the others are too large to show.
    expect(fetchImpl).not.toHaveBeenCalled();
    expect(el.querySelector('.md-code-diff')).toBeNull();
    const buttons = (name: string) => {
      const card = [...el.querySelectorAll('.card-attachment')].find((c) => c.textContent!.includes(name))!;
      return [...card.querySelectorAll('button')].map((b) => b.textContent);
    };
    expect(buttons('huge.patch')).toEqual(['Download']);
    expect(buttons('log.txt')).toEqual(['Download']);
    // Over the inline limit but under 2 MB: a card that still opens.
    expect(buttons('mid.patch')).toEqual(['Open', 'Download']);

    await act(async () => release(meta('slow', 'diff', 'small.patch', 40)));
    await flush();
    await flush();
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect(el.querySelector('.md-code-diff .md-code-lang')!.textContent).toBe('small.patch');
  });

  it('a diff whose size is not known yet is a card with its name and "Loading…"', async () => {
    const src = fakeSource([]);
    src.artifact.mockImplementation(() => new Promise<Artifact>(() => {}));
    const store = new ArtifactStore(src as never, vi.fn() as never);
    const { el } = chatWith(
      [
        ev('event.attachment', (e) => {
          e.seq = 1;
          e.payload = { artifact_id: 'slow', kind: 'diff', name: 'fix.patch' };
        }),
      ],
      store,
    );
    await flush();
    const card = el.querySelector('.attachment-kind-diff > .card-attachment')!;
    expect(card.querySelector('.card-title')!.textContent).toBe('fix.patch');
    expect(card.querySelector('.loading')!.textContent).toBe('Loading…');
    expect(card.querySelector('.loading .spinner')).not.toBeNull();
  });

  it('a body announced over the limit is not read', async () => {
    const src = fakeSource([meta('d', 'diff', 'd.patch')]);
    const fetchImpl = vi.fn(async () => new Response('x', { headers: { 'content-length': String(600 * 1024) } }));
    const store = new ArtifactStore(src as never, fetchImpl as never);
    await expect(store.text('d')).rejects.toThrow('too large');
  });

  it('an image downloaded once is not downloaded again: shown again at once, by another store from the device', async () => {
    const cache = memoryArtifactCache();
    const src = fakeSource([meta('img', 'image', 'screen.png')]);
    const fetchImpl = vi.fn(async () => png());
    const store = new ArtifactStore(src as never, fetchImpl as never, undefined, undefined, undefined, cache);
    const event = () => ev('event.attachment', (e) => (e.payload.artifact_id = 'img'));
    const first = chatWith([event()], store);
    await settle();
    expect(first.el.querySelector('.attachment-image img')!.getAttribute('src')).toBe(PNG_URL);
    // The chat opened again: the image is in the first render.
    const again = chatWith([event()], store);
    expect(again.el.querySelector('.attachment-image img')!.getAttribute('src')).toBe(PNG_URL);
    // Another page load: a new store over the same device cache, no request for the bytes,
    // the record or a link.
    const reloaded = new ArtifactStore(src as never, fetchImpl as never, undefined, undefined, undefined, cache);
    const third = chatWith([event()], reloaded);
    await settle();
    await settle();
    expect(third.el.querySelector('.attachment-image img')!.getAttribute('src')).toBe(PNG_URL);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect(src.artifactLink).toHaveBeenCalledTimes(1);
    expect(src.artifact).toHaveBeenCalledTimes(1);
  });

  it('a file read for the input (a message taken back) is not kept on the device; one kept is read from it', async () => {
    const cache = memoryArtifactCache();
    const src = fakeSource([meta('f', 'file', 'notes.txt')]);
    const fetchImpl = vi.fn(async () => new Response('hi'));
    const store = new ArtifactStore(src as never, fetchImpl as never, undefined, undefined, undefined, cache);
    expect(await (await store.blob('f', false)).text()).toBe('hi');
    expect(await cache.getBlob('f')).toBeUndefined();
    // Shown, it is kept; read for the input again, it comes from the device.
    await store.blob('f');
    expect(await cache.getBlob('f')).toBeDefined();
    expect(await (await store.blob('f', false)).text()).toBe('hi');
    expect(fetchImpl).toHaveBeenCalledTimes(2);
  });

  it('a feed image is downloaded once it is near the viewport, not before', async () => {
    const observers: { cb: (e: { isIntersecting: boolean }[]) => void; opts: IntersectionObserverInit; el?: Element }[] = [];
    vi.stubGlobal(
      'IntersectionObserver',
      class {
        constructor(
          readonly cb: (e: { isIntersecting: boolean }[]) => void,
          readonly opts: IntersectionObserverInit,
        ) {
          observers.push(this);
        }
        el?: Element;
        observe(el: Element) {
          this.el = el;
        }
        disconnect() {}
      },
    );
    const fetchImpl = vi.fn(async () => png());
    const store = new ArtifactStore(fakeSource([meta('img', 'image', 'screen.png')]) as never, fetchImpl as never, undefined, undefined, undefined, memoryArtifactCache());
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload.artifact_id = 'img'))], store);
    await settle();
    await settle();
    expect(observers).toHaveLength(1);
    expect(observers[0].el).toBe(el.querySelector('.attachment-image'));
    // About one screen around the viewport.
    expect(observers[0].opts.rootMargin).toBe('100% 0px');
    expect(fetchImpl).not.toHaveBeenCalled();
    expect(el.querySelector('.attachment-image img')).toBeNull();
    // Far away still: nothing yet.
    await act(async () => observers[0].cb([{ isIntersecting: false }]));
    await settle();
    expect(fetchImpl).not.toHaveBeenCalled();
    await act(async () => observers[0].cb([{ isIntersecting: true }]));
    await settle();
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect(el.querySelector('.attachment-image img')!.getAttribute('src')).toBe(PNG_URL);
  });

  it('a file attached again with another kind is shown with it in an open chat', async () => {
    const metas = [meta('rep', 'file', 'report.txt')];
    const store = new ArtifactStore(fakeSource(metas) as never);
    const attached = (kind: Artifact['kind']) =>
      ev('event.attachment', (e) => (e.payload = { artifact_id: 'rep', kind, name: 'report.txt' }));
    const first = chatWith([attached('file')], store);
    await flush();
    expect(first.el.querySelector('.card-title')!.textContent).toBe('report.txt file · 10 B');
    // The agent attaches the same file as text: the hub gives the record that kind.
    metas[0] = meta('rep', 'text', 'report.txt');
    const again = chatWith([attached('text')], store);
    await flush();
    await flush();
    expect(again.el.querySelector('.card-title')!.textContent).toBe('report.txt text · 10 B');
    expect([...again.el.querySelectorAll('.card-attachment button')].map((b) => b.textContent)).toEqual(['Open', 'Download']);
  });

  it('an image the browser cannot draw becomes a card', async () => {
    const src = fakeSource([meta('img', 'image', 'screen.png')]);
    const store = new ArtifactStore(src as never, vi.fn(async () => png()) as never);
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload.artifact_id = 'img'))], store);
    await settle();
    const img = el.querySelector<HTMLImageElement>('.attachment-image img')!;
    await act(async () => void img.dispatchEvent(new Event('error')));
    await settle();
    expect(el.querySelector('.attachment-image')).toBeNull();
    expect(el.querySelector('.card-attachment')!.textContent).toContain('screen.png');
  });

  it('a HEIC the browser does not show is decoded in a worker from the stored bytes and shown as a JPEG, once for the feed and the viewer', async () => {
    const src = fakeSource([meta('heic', 'image', 'IMG_1161.HEIC')]);
    const fetchImpl = vi.fn(async () => bytesResponse(HEIC_BYTES, 'image/heic'));
    const store = new ArtifactStore(src as never, fetchImpl as never, undefined, undefined, undefined, memoryArtifactCache());
    const workers = workerAnswering(new Blob(['jpeg'], { type: 'image/jpeg' }));
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'heic', kind: 'image', name: 'IMG_1161.HEIC' }))], store);
    await settle();
    const img = el.querySelector<HTMLImageElement>('.attachment-image img')!;
    // The browser is given the bytes first: Safari shows HEIC itself.
    expect(img.getAttribute('src')).toMatch(/^data:image\/heic;base64,/);
    expect(workers).toEqual([]);
    await act(async () => void img.dispatchEvent(new Event('error')));
    await vi.waitFor(() => expect(el.querySelector('.attachment-image img')!.getAttribute('src')).toMatch(/^data:image\/jpeg;base64,/));
    expect(workers).toEqual([{ sent: HEIC_BYTES, terminated: true }]);
    // The worker was given the bytes kept from the first download, not a second one.
    expect(fetchImpl).toHaveBeenCalledTimes(1);

    render(null, root!);
    const viewer = mount(<ArtifactViewer id="heic" name="IMG_1161.HEIC" kind="image" store={store} onClose={vi.fn()} onDownload={vi.fn()} />);
    await settle();
    // Decoded already: the viewer starts from the JPEG.
    expect(viewer.querySelector('.viewer-body img')!.getAttribute('src')).toMatch(/^data:image\/jpeg;base64,/);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect(workers).toHaveLength(1);
  });

  it('a HEIC libheif does not read becomes a card; the failure is not kept', async () => {
    const src = fakeSource([meta('heic', 'image', 'IMG_1161.HEIC')]);
    const fetchImpl = vi.fn(async () => bytesResponse(HEIC_BYTES, 'image/heic'));
    const store = new ArtifactStore(src as never, fetchImpl as never);
    const workers = workerAnswering(null);
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'heic', kind: 'image', name: 'IMG_1161.HEIC' }))], store);
    await settle();
    const img = el.querySelector<HTMLImageElement>('.attachment-image img')!;
    await act(async () => void img.dispatchEvent(new Event('error')));
    await vi.waitFor(() => expect(el.querySelector('.attachment-image')).toBeNull());
    expect(workers).toHaveLength(1);
    expect(el.querySelector('.card-attachment')!.textContent).toContain('IMG_1161.HEIC');

    // A later try decodes again: a failed one (a network error, say) is not remembered.
    workerAnswering(new Blob(['jpeg'], { type: 'image/jpeg' }));
    expect(await store.heicImage('heic')).toMatch(/^data:image\/jpeg;base64,/);
  });

  it('HTML is a link on the hub domain and a sandboxed iframe on the artifact domain', async () => {
    const html = meta('h', 'html', 'report.html');
    const onHub = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'h', kind: 'html', name: 'report.html' }))], new ArtifactStore(fakeSource([html]) as never));
    await flush();
    expect(onHub.el.querySelector('iframe')).toBeNull();
    expect(onHub.el.querySelector('.card-attachment button')!.textContent).toBe('Open');
    // The hub serves it as an attachment there: "Open" downloads it (SPEC 0.275).
    await act(async () => onHub.el.querySelector<HTMLButtonElement>('.card-attachment button')!.click());
    expect(onHub.actions.openArtifact).toHaveBeenLastCalledWith('h', true);
    render(null, root!);

    const separate = new ArtifactStore(fakeSource([html], 'https://artifacts.example.com') as never, undefined, undefined, 'https://hqc.example.com');
    const { el } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'h', kind: 'html', name: 'report.html' }))], separate);
    await flush();
    const frame = el.querySelector('iframe')!;
    expect(frame.getAttribute('src')).toBe('https://artifacts.example.com/artifacts/h?exp=1&sig=s1');
    expect(frame.getAttribute('sandbox')).toBe('allow-scripts');
  });

  it('"Open" of an attachment of an unknown kind downloads it: the hub serves it as one', async () => {
    const store = new ArtifactStore(fakeSource([meta('u', 'unknown', 'thing.dat')]) as never);
    const { el, actions } = chatWith([ev('event.attachment', (e) => (e.payload = { artifact_id: 'u', kind: 'unknown', name: 'thing.dat' }))], store);
    await flush();
    const open = [...el.querySelectorAll<HTMLButtonElement>('.card-attachment button')].find((b) => b.textContent === 'Open')!;
    await act(async () => open.click());
    expect(actions.openArtifact).toHaveBeenLastCalledWith('u', true);
  });

  it("the agent's hqc_attach (T31): the files render as a user's do, after the tool call", async () => {
    const src = fakeSource([meta('img', 'image', 'shot.png'), meta('dif', 'diff', 'fix.patch')]);
    const fetchImpl = diffOrPng();
    const store = new ArtifactStore(src as never, fetchImpl as never);
    const call = (seq: number, id: string) =>
      ev('event.tool.call', (e) => {
        e.seq = seq;
        e.payload = { call_id: id, tool: 'mcp__hqc__hqc_attach', args_preview: '{"path":"shot.png"}' };
      });
    const result = (seq: number, id: string) =>
      ev('event.tool.result', (e) => {
        e.seq = seq;
        e.payload = { call_id: id, result_preview: '{"event_id": "x"}', error: false };
      });
    // The hub writes the attachment while the call is open: between the call and its result.
    const { el } = chatWith(
      [
        call(1, 't1'),
        ev('event.attachment', (e) => {
          e.seq = 2;
          e.payload = { artifact_id: 'img', kind: 'image', name: 'shot.png', caption: 'The layout' };
        }),
        result(3, 't1'),
        call(4, 't2'),
        ev('event.attachment', (e) => {
          e.seq = 5;
          e.payload = { artifact_id: 'dif', kind: 'diff', name: 'fix.patch' };
        }),
        result(6, 't2'),
      ],
      store,
    );
    await settle();
    await settle();
    expect(el.querySelectorAll('.tool-group').length).toBe(2);
    expect(el.querySelectorAll('.tool-group.tool-running').length).toBe(0);
    const img = el.querySelector<HTMLImageElement>('.attachment-image img')!;
    expect(img.getAttribute('src')).toBe(PNG_URL);
    expect(el.querySelector('.attachment-caption')!.textContent).toBe('The layout');
    expect(el.querySelector('.md-code-diff .diff-add')!.textContent).toBe('+new');
    // The order of the feed: the call, the image, the call, the diff.
    const order = [...el.querySelectorAll('.tool-group, .attachment')].map((n) =>
      n.classList.contains('tool-group') ? 'call' : n.className.replace('attachment attachment-kind-', ''),
    );
    expect(order).toEqual(['call', 'image', 'call', 'diff']);
  });

  it('a message from another session shows the files it handed over (T41)', async () => {
    const src = fakeSource([meta('img', 'image', 'board.png'), meta('txt', 'text', 'notes.txt')]);
    const store = new ArtifactStore(src as never, diffOrPng() as never);
    const { el } = chatWith(
      [
        ev('event.peer.message', (e) => {
          e.payload.text = 'Here is the board';
          e.payload.artifact_ids = ['img', 'txt'];
        }),
        ev('event.peer.message', (e) => {
          e.event_id = 'no-files';
          e.seq = 43;
        }),
      ],
      store,
    );
    await settle();
    await settle();
    const cards = [...el.querySelectorAll('.relay')];
    expect(cards.length).toBe(2);
    expect(cards[0].querySelector<HTMLImageElement>('.attachment-image img')!.alt).toBe('board.png');
    expect(cards[0].querySelector('.card-attachment .card-title')!.textContent).toContain('notes.txt');
    expect(cards[1].querySelector('.relay-files')).toBeNull();
  });

  it('a publication opens its public link in a new tab, and its owner unpublishes it (SPEC 0.209)', async () => {
    const site = { ...meta('s', 'site', 'report'), public_url: 'https://view.example.net/5f1c/' };
    const src = { ...fakeSource([site]), unpublishArtifact: vi.fn(async () => {}) };
    const store = new ArtifactStore(src as never);
    const { el, actions } = chatWith([ev('event.attachment.site', (e) => (e.payload.artifact_id = 's'))], store);
    await flush();
    const card = el.querySelector('.attachment-kind-site .card-attachment')!;
    expect(card.querySelector('.card-title')!.textContent).toBe('report publication');
    expect(el.querySelector('.attachment-caption')!.textContent).toBe('The weekly report');
    const open = card.querySelector<HTMLAnchorElement>('a')!;
    expect([open.textContent, open.getAttribute('href'), open.target, open.rel]).toEqual([
      'Open',
      'https://view.example.net/5f1c/',
      '_blank',
      'noopener noreferrer',
    ]);
    expect(src.artifactLink).not.toHaveBeenCalled();

    // Unpublished: the hub answers without the link now.
    src.artifact.mockImplementation(async () => meta('s', 'site', 'report'));
    await act(async () => [...card.querySelectorAll('button')].find((b) => b.textContent === 'Unpublish')!.click());
    await flush();
    expect(src.unpublishArtifact).toHaveBeenCalledWith('s');
    expect(src.artifact).toHaveBeenCalledTimes(2);
    expect(card.querySelector('.card-title')!.textContent).toBe('report publication · not published');
    expect(card.querySelector('a')).toBeNull();
    expect(card.querySelector('button')).toBeNull();
    expect(actions.openArtifact).not.toHaveBeenCalled();
  });

  it("someone else's publication shows its name alone", async () => {
    const { el } = chatWith([ev('event.attachment.site')], new ArtifactStore(fakeSource([]) as never));
    await flush();
    const card = el.querySelector('.attachment-kind-site .card-attachment')!;
    expect(card.querySelector('.card-title')!.textContent).toBe('report publication');
    expect(card.querySelector('a, button')).toBeNull();
  });

  it('with the viewer an image and a Markdown text open in it, other text in a tab', async () => {
    const metas = [
      meta('img', 'image', 'screen.png'),
      meta('md', 'text', 'report.md'),
      meta('plan', 'text', 'PLAN.Markdown'),
      { ...meta('typed', 'text', 'summary'), mime: 'text/markdown; charset=utf-8' },
      meta('txt', 'text', 'notes.txt'),
    ];
    // The image's bytes are downloaded to show it: from this host, not the network.
    const store = new ArtifactStore(fakeSource(metas) as never, vi.fn(async () => png()) as never);
    const viewArtifact = vi.fn();
    const { el, actions } = chatWith(
      [
        ev('event.user.message', (e) => {
          e.seq = 1;
          e.payload = { text: 'Look', artifact_ids: metas.map((m) => m.id) };
        }),
      ],
      store,
      { viewArtifact },
    );
    await flush();
    await flush();
    await act(async () => el.querySelector<HTMLButtonElement>('.attachment-image')!.click());
    expect(viewArtifact).toHaveBeenLastCalledWith({ id: 'img', name: 'screen.png', kind: 'image' });
    const open = (name: string) =>
      [...el.querySelectorAll('.card-attachment')].find((c) => c.textContent!.includes(name))!.querySelector<HTMLButtonElement>('.actions button')!;
    for (const m of metas.slice(1, 4)) {
      await act(async () => open(m.name).click());
      expect(viewArtifact).toHaveBeenLastCalledWith({ id: m.id, name: m.name, kind: 'markdown' });
    }
    expect(actions.openArtifact).not.toHaveBeenCalled();
    await act(async () => open('notes.txt').click());
    expect(actions.openArtifact).toHaveBeenLastCalledWith('txt', false);
    expect(viewArtifact).toHaveBeenCalledTimes(4);
  });

  it('a Markdown file attached as a file opens in the viewer, and only there', async () => {
    const metas = [
      meta('pitch', 'file', 'pitch.md'),
      { ...meta('typed', 'file', 'summary'), mime: 'text/markdown' },
      meta('big', 'file', 'big.md', 3 * 1024 * 1024),
      meta('bin', 'file', 'data.bin'),
    ];
    const events = [
      ev('event.user.message', (e) => {
        e.seq = 1;
        e.payload = { text: 'Files', artifact_ids: metas.map((m) => m.id) };
      }),
    ];
    const buttons = (el: HTMLElement, name: string) =>
      [...[...el.querySelectorAll('.card-attachment')].find((c) => c.textContent!.includes(name))!.querySelectorAll('.actions button')].map(
        (b) => b.textContent,
      );
    const viewArtifact = vi.fn();
    const { el } = chatWith(events, new ArtifactStore(fakeSource(metas) as never), { viewArtifact });
    await flush();
    await flush();
    expect(buttons(el, 'pitch.md')).toEqual(['Open', 'Download']);
    expect(buttons(el, 'summary')).toEqual(['Open', 'Download']);
    // Over 2 MB a Markdown file is only downloaded, as a text is.
    expect(buttons(el, 'big.md')).toEqual(['Download']);
    expect(buttons(el, 'data.bin')).toEqual(['Download']);
    await act(async () => el.querySelector<HTMLButtonElement>('.card-attachment .actions button')!.click());
    expect(viewArtifact).toHaveBeenLastCalledWith({ id: 'pitch', name: 'pitch.md', kind: 'markdown' });
    // Without the viewer a new tab would only download it.
    const plain = chatWith(events, new ArtifactStore(fakeSource(metas) as never));
    await flush();
    await flush();
    expect(buttons(plain.el, 'pitch.md')).toEqual(['Download']);
  });

  it('a Markdown file\'s card unfolds to its text and folds; nothing is downloaded while it is folded', async () => {
    const metas = [meta('plan', 'file', 'plan.md'), meta('txt', 'file', 'notes.txt'), meta('big', 'file', 'big.md', MAX_INLINE_TEXT + 1)];
    const fetchImpl = vi.fn(async () => new Response('# Plan\n\nFire it\ntwice.'));
    const store = new ArtifactStore(fakeSource(metas) as never, fetchImpl as never);
    const { el } = chatWith(
      [
        ev('event.user.message', (e) => {
          e.seq = 1;
          e.payload = { text: 'Files', artifact_ids: metas.map((m) => m.id) };
        }),
      ],
      store,
    );
    await settle();
    const card = (id: string) => el.querySelector<HTMLElement>(`[data-file="${id}"]`)!;
    const head = card('plan').querySelector<HTMLButtonElement>('button.attachment-head')!;
    expect(head.getAttribute('aria-expanded')).toBe('false');
    expect(head.textContent).toBe('plan.md file · 10 B');
    expect(head.querySelector('.chevron svg')).not.toBeNull();
    // A text that is not Markdown, and a Markdown file too large for the feed, do not unfold.
    for (const id of ['txt', 'big']) {
      expect(card(id).querySelector('.card-title'), id).not.toBeNull();
      expect(card(id).querySelector('[aria-expanded]'), id).toBeNull();
    }
    expect(card('plan').querySelector('.md')).toBeNull();
    expect(fetchImpl).not.toHaveBeenCalled();
    await act(async () => head.click());
    expect(head.getAttribute('aria-expanded')).toBe('true');
    expect(card('plan').getAttribute('aria-busy')).toBe('true');
    expect(card('plan').querySelector('.loading')!.textContent).toBe('Loading…');
    await settle();
    expect(card('plan').getAttribute('aria-busy')).toBeNull();
    expect(card('plan').querySelector('.attachment-text h1')!.textContent).toBe('Plan');
    // Lines wrapped by the file's author flow; in a message they would stay lines.
    expect(card('plan').querySelector('.attachment-text p')!.innerHTML).toBe('Fire it twice.');
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    await act(async () => head.click());
    expect(head.getAttribute('aria-expanded')).toBe('false');
    expect(card('plan').querySelector('.md')).toBeNull();
  });

  it('an unfolded text that fails to load says why, and loads anew when unfolded again', async () => {
    const fetchImpl = vi.fn(async () => new Response('x', { status: 500 }));
    const store = new ArtifactStore(fakeSource([meta('plan', 'file', 'plan.md')]) as never, fetchImpl as never);
    const { el } = chatWith(
      [
        ev('event.user.message', (e) => {
          e.seq = 1;
          e.payload = { text: '', artifact_ids: ['plan'] };
        }),
      ],
      store,
    );
    await settle();
    const head = el.querySelector<HTMLButtonElement>('.attachment-head')!;
    await act(async () => head.click());
    await settle();
    expect(el.querySelector('.card-attachment .error-text')!.textContent).toBe('The document failed to load: HTTP 500');
    expect(el.querySelector('[data-file]')!.getAttribute('aria-busy')).toBeNull();
    await act(async () => head.click());
    fetchImpl.mockImplementation(async () => new Response('Fire it twice.'));
    await act(async () => head.click());
    expect(el.querySelector('.card-attachment .error-text')).toBeNull();
    await settle();
    expect(el.querySelector('.attachment-text')!.textContent).toBe('Fire it twice.');
  });

  it('without a store an attachment is a card from the event alone', () => {
    const { el } = chatWith([ev('event.attachment')]);
    expect(el.querySelector('.card-attachment .card-title')!.textContent).toContain('screen.png');
  });

  it('a pending message shows its files', () => {
    const t = new Timeline();
    t.addPending('op', '', [
      { name: 'a.png', size: 3, preview: 'data:image/png;base64,eA==' },
      { name: 'b.txt', size: 2048 },
    ]);
    const el = mount(
      <ChatItems
        items={t.items()}
        actions={{ timeline: t, thinking: 'separate', approve: vi.fn(), answer: vi.fn(), resend: vi.fn(), discard: vi.fn(), openArtifact: vi.fn() }}
      />,
    );
    expect(el.querySelector<HTMLImageElement>('.msg-pending img')!.alt).toBe('a.png');
    expect(el.querySelector('.msg-pending .attachment-chip')!.textContent).toBe('b.txt 2.0 KB');
  });

  it("a tool result's images are thumbnails in its row that open in the viewer (SPEC 0.180)", async () => {
    const store = new ArtifactStore(fakeSource([meta('shot', 'image', 'image.png')]) as never, vi.fn(async () => png()) as never);
    const viewArtifact = vi.fn();
    const { el } = chatWith(
      [
        ev('event.tool.call', (e) => (e.payload = { call_id: 'toolu_02', tool: 'mcp__curator__screenshot', args_preview: '{}' })),
        ev('event.tool.result.images', (e) => (e.payload.artifact_ids = ['shot'])),
      ],
      store,
      { viewArtifact },
    );
    await act(async () => el.querySelector<HTMLButtonElement>('.tool-group-head')!.click());
    await settle();
    const thumb = el.querySelector<HTMLButtonElement>('.tool-row .tool-images .attachment-image')!;
    expect(thumb.querySelector('img')!.getAttribute('src')).toBe(PNG_URL);
    await act(async () => thumb.click());
    expect(viewArtifact).toHaveBeenCalledWith({ id: 'shot', name: 'image.png', kind: 'image', gallery: ['shot'] });
  });

  describe("a tool result's images as line-high thumbnails", () => {
    const store = () =>
      new ArtifactStore(
        fakeSource([meta('one', 'image', 'one.png'), meta('two', 'image', 'two.png'), meta('three', 'image', 'three.png')]) as never,
        vi.fn(async () => png()) as never,
      );
    const read = (call: string, seq: number) =>
      ev('event.tool.call', (e) => {
        e.event_id = `call-${call}`;
        e.seq = seq;
        e.payload = { call_id: call, tool: 'Read', args_preview: `{"file_path":"/tmp/${call}.png"}` };
      });
    const shown = (call: string, seq: number, ids: string[]) =>
      ev('event.tool.result.images', (e) => {
        e.event_id = `result-${call}`;
        e.seq = seq;
        e.payload.call_id = call;
        e.payload.result_preview = ids.map(() => '[image]').join('\n');
        e.payload.artifact_ids = ids;
      });
    const events = () => [read('a', 1), shown('a', 2, ['one', 'two']), read('b', 3), shown('b', 4, ['three'])];
    const click = (el: Element | null) => act(async () => (el as HTMLButtonElement).click());

    it('are in the head of the folded run and in each row, in place of [image]', async () => {
      const viewArtifact = vi.fn();
      const { el } = chatWith(events(), store(), { viewArtifact });
      await settle();
      const head = [...el.querySelectorAll('.tool-group > .image-thumbs .image-thumb')];
      expect(head.map((b) => b.getAttribute('aria-label'))).toEqual(['Open image', 'Open image', 'Open image']);
      expect(head.map((b) => b.querySelector('img')?.getAttribute('src'))).toEqual([PNG_URL, PNG_URL, PNG_URL]);
      expect(el.querySelector('.tool-group-head button')).toBeNull();
      await click(head[1]);
      expect(viewArtifact).toHaveBeenLastCalledWith({ id: 'two', kind: 'image', gallery: ['one', 'two', 'three'] });
      // The run stays folded.
      expect(el.querySelector('.tool-group-body')).toBeNull();

      await click(el.querySelector('.tool-group-head'));
      await settle();
      expect(el.querySelectorAll('.tool-group > .image-thumbs .image-thumb')).toHaveLength(3);
      const rows = [...el.querySelectorAll<HTMLDetailsElement>('details.tool-row')];
      expect(rows.map((r) => r.querySelectorAll('summary .tool-text .image-thumb').length)).toEqual([2, 1]);
      expect(rows.map((r) => r.querySelector('summary .tool-result')!.textContent)).toEqual(['', '']);
      expect(rows[0].querySelector('summary')!.textContent).not.toContain('[image]');
      await click(rows[1].querySelector('summary .image-thumb'));
      expect(viewArtifact).toHaveBeenLastCalledWith({ id: 'three', kind: 'image', gallery: ['one', 'two', 'three'] });
      expect(rows[1].open).toBe(false);
      // A large thumbnail of an opened row turns through the run's images too.
      await click(rows[1].querySelector('.tool-images .attachment-image'));
      expect(viewArtifact).toHaveBeenLastCalledWith({ id: 'three', name: 'three.png', kind: 'image', gallery: ['one', 'two', 'three'] });
    });

    it('an image two calls returned is in the head and the gallery once', async () => {
      const viewArtifact = vi.fn();
      const { el } = chatWith([read('a', 1), shown('a', 2, ['one']), read('b', 3), shown('b', 4, ['two', 'one'])], store(), { viewArtifact });
      await settle();
      const head = [...el.querySelectorAll('.tool-group > .image-thumbs .image-thumb')];
      expect(head).toHaveLength(2);
      await click(head[0]);
      expect(viewArtifact).toHaveBeenLastCalledWith({ id: 'one', kind: 'image', gallery: ['one', 'two'] });
    });

    it('open as an artifact where there is no viewer', async () => {
      const { el, actions } = chatWith(events(), store());
      await settle();
      await click(el.querySelector('.image-thumb'));
      expect(actions.openArtifact).toHaveBeenCalledWith('one');
    });
  });

  it("a tool result's [image] line is not printed over the thumbnail that is that image", async () => {
    const store = new ArtifactStore(
      fakeSource([meta('shot', 'image', 'image.png'), meta('bed', 'image', 'image.jpeg')]) as never,
      vi.fn(async () => png()) as never,
    );
    const opened = async (preview: string, ids: string[]) => {
      const { el } = chatWith(
        [
          ev('event.tool.call', (e) => (e.payload = { call_id: 'toolu_02', tool: 'Read', args_preview: '{"file_path":"/tmp/bed.jpg"}' })),
          ev('event.tool.result.images', (e) => {
            e.payload.result_preview = preview;
            e.payload.artifact_ids = ids;
          }),
        ],
        store,
      );
      await act(async () => el.querySelector<HTMLButtonElement>('.tool-group-head')!.click());
      await settle();
      const body = el.querySelector('.tool-row .tool-row-body')!;
      const next = [...body.querySelectorAll('.label')].find((l) => l.textContent === 'Result')!.nextElementSibling;
      // The text of a result is in the holder of its reactions, the element after the label.
      const pre = next?.tagName === 'PRE' ? next : next?.querySelector(':scope > pre');
      return {
        text: pre ? pre.textContent : null,
        thumbs: body.querySelectorAll('.tool-images .attachment-image img').length,
      };
    };
    // A Read of a picture: the result is the picture alone, no text box over it.
    expect(await opened('[image]', ['bed'])).toEqual({ text: null, thumbs: 1 });
    // Text and a screenshot: the text without the line that stood for the screenshot.
    expect(await opened('Screenshot of the tab\n[image]', ['shot'])).toEqual({ text: 'Screenshot of the tab', thumbs: 1 });
    // Two images, one not uploaded: the line of the one missing stays.
    expect(await opened('Two\n[image]\n[image]', ['shot'])).toEqual({ text: 'Two\n[image]', thumbs: 1 });
    // No image uploaded at all (an old event, a failed upload): the text as it is.
    expect(await opened('[image]', [])).toEqual({ text: '[image]', thumbs: 0 });
  });
});

describe('the viewer over the chat (SPEC §12)', () => {
  const viewer = (kind: 'image' | 'markdown', store: ArtifactStore, onClose = vi.fn(), onDownload = vi.fn()) =>
    mount(<ArtifactViewer id="a" name={kind === 'image' ? 'screen.png' : 'report.md'} kind={kind} store={store} onClose={onClose} onDownload={onDownload} />);

  it('what did not open while the hub was away opens when its socket opens', async () => {
    const hub = awayHub([]);
    const el = viewer('markdown', hub.store);
    await settle();
    expect(el.querySelector('.error-text')!.textContent).toBe('The document failed to load: HTTP 404');
    await hub.back();
    expect(el.querySelector('.error-text')).toBeNull();
    expect(el.querySelector('.md')!.textContent).toContain('new');
  });

  it('an image opened by its thumbnail while the hub was away gets its name with its bytes', async () => {
    const hub = awayHub([meta('img', 'image', 'screen.png')]);
    const el = mount(<ArtifactViewer id="img" kind="image" store={hub.store} onClose={vi.fn()} onDownload={vi.fn()} />);
    await settle();
    expect(el.querySelector('.error-text')!.textContent).toBe('The image failed to load');
    await hub.back();
    expect(el.querySelector('img')!.alt).toBe('screen.png');
  });

  it('turns through a gallery by its buttons and the arrows, and stops at both ends', async () => {
    const source = fakeSource([meta('one', 'image', 'one.png'), meta('two', 'image', 'two.png'), meta('three', 'image', 'three.png')]);
    const store = new ArtifactStore(source as never, vi.fn(async () => png()) as never);
    const gallery = ['one', 'two', 'three'];
    const onClose = vi.fn();
    const turned = vi.fn();
    const el = document.createElement('div');
    document.body.appendChild(el);
    root = el;
    const show = (id: string) =>
      act(() =>
        render(
          <ArtifactViewer
            id={id}
            kind="image"
            gallery={gallery}
            store={store}
            onClose={onClose}
            onDownload={vi.fn()}
            onTurn={(to) => {
              turned(to);
              show(to);
            }}
          />,
          el,
        ),
      );
    const button = (name: string) => el.querySelector<HTMLButtonElement>(`button[aria-label="${name} image"]`)!;
    const press = (key: string, init: KeyboardEventInit = {}) => {
      const e = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
      act(() => void el.querySelector('.viewer-body')!.dispatchEvent(e));
      return e.defaultPrevented;
    };
    const state = async () => {
      await settle();
      return [el.querySelector('.viewer-name')!.textContent, button('Previous').disabled, button('Next').disabled];
    };

    show('one');
    expect(await state()).toEqual(['one.png', true, false]);
    expect(press('ArrowLeft')).toBe(true);
    expect(turned).not.toHaveBeenCalled();
    for (const held of ['metaKey', 'ctrlKey', 'altKey', 'shiftKey']) expect(press('ArrowRight', { [held]: true })).toBe(false);
    expect(turned).not.toHaveBeenCalled();
    expect(press('ArrowRight')).toBe(true);
    expect(await state()).toEqual(['two.png', false, false]);
    act(() => button('Next').click());
    expect(await state()).toEqual(['three.png', false, true]);
    press('ArrowRight');
    act(() => button('Next').click());
    expect(turned.mock.calls).toEqual([['two'], ['three']]);
    act(() => button('Previous').click());
    press('ArrowLeft');
    expect(await state()).toEqual(['one.png', true, false]);
    expect(el.querySelector('.viewer-body img')!.getAttribute('alt')).toBe('one.png');
    // Neither button is a click outside the panel, the disabled one included.
    for (const name of ['Previous', 'Next']) {
      act(() => void button(name).dispatchEvent(new Event('pointerdown', { bubbles: true })));
      act(() => button(name).click());
    }
    expect(onClose).not.toHaveBeenCalled();
    // A gallery of one image has nothing to turn to.
    act(() => render(<ArtifactViewer id="one" kind="image" gallery={['one']} store={store} onClose={onClose} onDownload={vi.fn()} />, el));
    expect(el.querySelector('.viewer-turn')).toBeNull();
    expect(press('ArrowRight')).toBe(false);
  });

  it('renders a Markdown text as the feed does; Escape closes it and no key reaches the page', async () => {
    const fetchImpl = vi.fn(async () => new Response('# Report\n\n| Step | Days |\n|---|---|\n| Design | 2 |\n'));
    const store = new ArtifactStore(fakeSource([]) as never, fetchImpl as never);
    const onClose = vi.fn();
    const onDownload = vi.fn();
    // The request card takes Enter and Escape on `document`.
    const heard = vi.fn();
    document.addEventListener('keydown', heard);
    try {
      const el = viewer('markdown', store, onClose, onDownload);
      const dialog = el.querySelector('[role=dialog]')!;
      expect(dialog.getAttribute('aria-modal')).toBe('true');
      // Until the text is in: a spinner over "Loading…" in the middle of the window.
      expect(dialog.querySelector('.viewer-body > .loading.loading-center')!.textContent).toBe('Loading…');
      await flush();
      expect(fetchImpl).toHaveBeenCalledWith('/artifacts/a?exp=1&sig=s1');
      expect(dialog.querySelector('.md h1')!.textContent).toBe('Report');
      expect([...dialog.querySelectorAll('.md-table th')].map((c) => c.textContent)).toEqual(['Step', 'Days']);
      expect([...dialog.querySelectorAll('.md-table td')].map((c) => c.textContent)).toEqual(['Design', '2']);
      // The text has the focus, so Space and the arrows scroll it instead of pressing "Close".
      const body = dialog.querySelector<HTMLElement>('.viewer-body')!;
      expect(document.activeElement).toBe(body);
      // A browser focuses a <div> only with a tabindex (happy-dom focuses any element).
      expect(body.getAttribute('tabindex')).toBe('-1');

      await act(async () => void body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
      expect(onClose).not.toHaveBeenCalled();
      await act(async () => void body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(heard).not.toHaveBeenCalled();
      await act(async () => [...dialog.querySelectorAll('button')].find((b) => b.textContent === 'Download')!.click());
      expect(onDownload).toHaveBeenCalledTimes(1);
    } finally {
      document.removeEventListener('keydown', heard);
    }
  });

  it('a text that fails to load says why', async () => {
    const fetchImpl = vi.fn(async () => new Response('x', { status: 500 }));
    const el = viewer('markdown', new ArtifactStore(fakeSource([]) as never, fetchImpl as never));
    await flush();
    expect(el.querySelector('.viewer-body .error-text')!.textContent).toContain('HTTP 500');
  });

  it('an image from its bytes, at once, not waiting to be near anything', async () => {
    const io = vi.fn();
    vi.stubGlobal('IntersectionObserver', io);
    const el = viewer('image', new ArtifactStore(fakeSource([]) as never, vi.fn(async () => png()) as never));
    await settle();
    const img = el.querySelector<HTMLImageElement>('.viewer-body img')!;
    expect(img.getAttribute('src')).toBe(PNG_URL);
    expect(img.alt).toBe('screen.png');
    expect(io).not.toHaveBeenCalled();
  });

  it('on a phone an image closes on a pull down of 150 px; a Markdown text and a desktop image do not', async () => {
    const pulled = async (el: HTMLElement) => {
      const body = el.querySelector<HTMLElement>('.viewer-body')!;
      const at = (type: string, y: number | null) => {
        const fingers = y === null ? [] : [{ clientX: 200, clientY: y }];
        body.dispatchEvent(Object.assign(new Event(type, { bubbles: true }), { touches: fingers, changedTouches: fingers }));
      };
      await act(async () => {
        at('touchstart', 100);
        at('touchmove', 150);
        at('touchmove', 250);
        at('touchend', null);
      });
    };
    const mountViewer = (kind: 'image' | 'markdown', phone: boolean, onClose: () => void) =>
      mount(
        <ArtifactViewer
          id="a"
          name="x"
          kind={kind}
          store={new ArtifactStore(fakeSource([]) as never, vi.fn(async () => (kind === 'image' ? png() : new Response('# T'))) as never)}
          phone={phone}
          onClose={onClose}
          onDownload={vi.fn()}
        />,
      );
    const closes = vi.fn();
    const el = mountViewer('image', true, closes);
    await settle();
    await pulled(el);
    expect(closes).toHaveBeenCalledTimes(1);
    for (const [kind, phone] of [
      ['markdown', true],
      ['image', false],
    ] as const) {
      const other = vi.fn();
      const view = mountViewer(kind, phone, other);
      await settle();
      await pulled(view);
      expect(other, `${kind} ${phone}`).not.toHaveBeenCalled();
    }
  });

  it('a click outside it or on its close button closes it, a click inside or a selection ending outside does not', async () => {
    const onClose = vi.fn();
    const el = viewer('image', new ArtifactStore(fakeSource([]) as never, vi.fn(async () => png()) as never), onClose);
    await settle();
    const img = el.querySelector<HTMLElement>('.viewer-body img')!;
    const scrim = el.querySelector<HTMLElement>('.modal-scrim')!;
    const down = (on: HTMLElement) => act(async () => void on.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    await down(img);
    await act(async () => img.click());
    expect(onClose).not.toHaveBeenCalled();
    // A selection started in the panel and let go on the scrim: the browser clicks the scrim.
    await down(img);
    await act(async () => scrim.click());
    expect(onClose).not.toHaveBeenCalled();
    await down(scrim);
    await act(async () => scrim.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    // Two text buttons of one kind, each with its icon before the word (a small icon alone was too
    // small to hit on a phone).
    expect([...el.querySelectorAll('.viewer-head button')].map((b) => [b.textContent, b.className, b.querySelectorAll('svg.icon').length])).toEqual([
      ['Download', 'btn btn-small btn-ghost', 1],
      ['Close', 'btn btn-small btn-ghost', 1],
    ]);
    await act(async () =>
      [...el.querySelectorAll<HTMLButtonElement>('.viewer-head button')].find((b) => b.textContent === 'Close')!.click(),
    );
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});

describe('paths of the working copy', () => {
  it('recognises paths', () => {
    for (const p of ['src/main.rs', 'src/main.rs:42', 'src/a.ts:3:7', './a/b/', '../x.ts', 'main.rs', 'docs/SPEC.md#L10', '/Users/x/y.txt', 'crates/hqc-hub']) {
      expect(filePath(p), p).toBe(p);
    }
    for (const p of ['https://x.io/a.rs', 'npm run build', 'foo.bar', 'self.method', '1/2', '//host/x', '', 'a//b', '.env', 'mailto:a@b.c']) {
      expect(filePath(p), p).toBeNull();
    }
    expect(filePath('/api/me', true)).toBeNull();
    expect(filePath('src/main.rs', true)).toBe('src/main.rs');
    expect(diffClass('+x')).toBe('diff-add');
    expect(diffClass(' x')).toBeUndefined();
  });

  it('a path in inline code or a relative link copies itself and says so', async () => {
    const writeText = vi.fn(async (_: string) => {});
    vi.stubGlobal('isSecureContext', true);
    Object.defineProperty(window.navigator, 'clipboard', { value: { writeText }, configurable: true });
    const el = mount(<Markdown text={'See `src/main.rs:42`, [the spec](docs/SPEC.md) and `cargo test`.'} />);
    const paths = [...el.querySelectorAll<HTMLButtonElement>('.md-path')];
    expect(paths.map((p) => p.textContent)).toEqual(['src/main.rs:42', 'the spec']);
    expect(el.querySelectorAll('code')).toHaveLength(2);
    await act(async () => paths[0].click());
    await flush();
    expect(writeText).toHaveBeenLastCalledWith('src/main.rs:42');
    expect(paths[0].querySelector('.md-path-note')!.textContent).toBe('Copied');
    await act(async () => paths[1].click());
    expect(writeText).toHaveBeenLastCalledWith('docs/SPEC.md');
    // No link to the hub is made of it.
    expect(el.querySelector('a')).toBeNull();
  });

  it('a diff code block in a message is coloured', () => {
    const el = mount(<Markdown text={'```diff\n-a\n+b\n```'} />);
    expect(el.querySelector('.md-code-diff .diff-del')!.textContent).toBe('-a');
    expect(el.querySelector('.md-code-diff .diff-add')!.textContent).toBe('+b');
  });

  it('only a pair of --- and +++ lines is a file header; one alone is a removed or added line', () => {
    const el = mount(<Markdown text={'```diff\n--- a/x.md\n+++ b/x.md\n@@ -1,2 +1,1 @@\n----\n-title\n+++ fast\n```'} />);
    expect([...el.querySelectorAll('.diff-file')].map((l) => l.textContent)).toEqual(['--- a/x.md', '+++ b/x.md']);
    expect([...el.querySelectorAll('.diff-del')].map((l) => l.textContent)).toEqual(['----', '-title']);
    expect([...el.querySelectorAll('.diff-add')].map((l) => l.textContent)).toEqual(['+++ fast']);
  });
});
