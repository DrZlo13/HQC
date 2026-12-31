// Drawing over a picture: the strokes land in the new file at the picture's own size, where they
// were made on screen. Measured in a real browser, Chromium and WebKit, with the real styles and a
// real pointer (`npm run test:browser`; happy-dom has no layout and no canvas).

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { commands, page, userEvent } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { noArtifactCache } from '../src/artifactcache';
import { parseEvent, type SessionInfo } from '../src/proto';
import { applyTheme } from '../src/theme';
import { toOutgoing } from '../src/ui/Chat';
import { DrawView } from '../src/ui/DrawView';
import { NewChatWindow } from '../src/ui/NewSession';
import { renderChat, setupChat } from './chat-harness';
import '../src/styles.css';

let host: HTMLElement | undefined;

beforeAll(() => applyTheme(document.documentElement, 'teal', 'warm'));
afterEach(() => {
  if (host) render(null, host);
  host?.remove();
  host = undefined;
  vi.unstubAllGlobals();
});

/** A white picture. */
const picture = (width: number, height: number, type = 'image/png') =>
  new Promise<Blob>((ok) => {
    const canvas = Object.assign(document.createElement('canvas'), { width, height });
    const context = canvas.getContext('2d')!;
    context.fillStyle = '#fff';
    context.fillRect(0, 0, width, height);
    canvas.toBlob((b) => ok(b!), type);
  });

const dataUrl = (b: Blob) =>
  new Promise<string>((ok) => {
    const reader = new FileReader();
    reader.onload = () => ok(reader.result as string);
    reader.readAsDataURL(b);
  });

const $ = <T extends HTMLElement = HTMLElement>(selector: string) => host!.querySelector<T>(selector)!;
const button = (name: string) =>
  [...host!.querySelectorAll('button')].find((b) => (b.getAttribute('aria-label') ?? b.textContent?.trim()) === name)!;
const press = (name: string) => userEvent.click(button(name));

/** A wait for a picture to be decoded or encoded, which a loaded machine takes seconds over. */
const until = (check: () => void) => vi.waitFor(check, { timeout: 15_000 });

/** The canvas lies over the picture and takes a pointer. */
async function laid() {
  await until(() => {
    const image = $('.viewer-body img').getBoundingClientRect();
    const sheet = $('.draw-sheet').getBoundingClientRect();
    expect(image.width).toBeGreaterThan(0);
    for (const side of ['left', 'top', 'width', 'height'] as const) expect(Math.abs(sheet[side] - image[side])).toBeLessThan(1);
  });
}

/** The point of the client that is at (`x`, `y`) of the picture, both as parts of its size. */
const at = (x: number, y: number) => {
  const r = $('.draw-sheet').getBoundingClientRect();
  return { x: r.left + r.width * x, y: r.top + r.height * y };
};

/** Drags from one part of the picture to another; with one point, a press. */
const stroke = (...points: [number, number][]) => commands.drag(points.map(([x, y]) => at(x, y)));

/** Whether the file is red at (`x`, `y`) of its own pixels, or within `near` of it. */
async function reader(file: File) {
  const bitmap = await createImageBitmap(file);
  const canvas = Object.assign(document.createElement('canvas'), { width: bitmap.width, height: bitmap.height });
  const context = canvas.getContext('2d')!;
  context.drawImage(bitmap, 0, 0);
  return {
    width: bitmap.width,
    height: bitmap.height,
    red(x: number, y: number, near = 2) {
      const { data } = context.getImageData(x - near, y - near, 2 * near + 1, 2 * near + 1);
      for (let i = 0; i < data.length; i += 4) if (data[i] > 180 && data[i + 1] < 100 && data[i + 2] < 100) return true;
      return false;
    },
  };
}

async function open(done: 'Attach' | 'Done' = 'Done', { name = 'shot.png', type = 'image/png', width = 1000, src = '' } = {}) {
  await page.viewport(width, 800);
  host = document.body.appendChild(document.createElement('div'));
  const onDone = vi.fn<(file: File) => void>();
  const onClose = vi.fn();
  src ||= await dataUrl(await picture(1600, 1200, type));
  act(() => render(<DrawView src={src} name={name} phone={width < 900} done={done} onDone={onDone} onClose={onClose} />, host!));
  await laid();
  const file = async () => {
    await press(done);
    await until(() => expect(onDone).toHaveBeenCalled());
    return onDone.mock.calls[0][0];
  };
  return { onDone, onClose, file };
}

describe('the strokes in the file', () => {
  it('lie at the picture’s own size where they were drawn, also after a zoom', async () => {
    const view = await open();
    expect(button('Done').disabled).toBe(true);
    await stroke([0.1, 0.25], [0.4, 0.25]);
    const before = $('.draw-sheet').getBoundingClientRect().width;
    const e = new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -40, clientX: 500, clientY: 400 });
    act(() => void $('.draw-sheet').dispatchEvent(e));
    await until(() => expect($('.draw-sheet').getBoundingClientRect().width).toBeGreaterThan(before * 1.3));
    await laid();
    $('.viewer-body').scrollTo(0, 0);
    await stroke([0.2, 0.4], [0.3, 0.4]);
    const made = await view.file();
    expect([made.name, made.type]).toEqual(['shot-marked.png', 'image/png']);
    const file = await reader(made);
    expect([file.width, file.height]).toEqual([1600, 1200]);
    expect(file.red(400, 300)).toBe(true);
    expect(file.red(400, 480)).toBe(true);
    expect(file.red(400, 390)).toBe(false);
    expect(file.red(800, 300)).toBe(false);
  });

  it('are shapes of the chosen tool, and a press is a dot of the pencil only', async () => {
    const view = await open();
    await press('Rectangle');
    await stroke([0.5, 0.5]);
    expect(button('Done').disabled).toBe(true);
    await stroke([0.25, 0.25], [0.75, 0.75]);
    await press('Pencil');
    await stroke([0.5, 0.5]);
    const file = await reader(await view.file());
    // The left and the top edge, not the diagonal.
    expect(file.red(400, 600)).toBe(true);
    expect(file.red(800, 300)).toBe(true);
    expect(file.red(600, 450)).toBe(false);
    expect(file.red(800, 600, 8)).toBe(true);
  });

  it('keep a JPEG a JPEG, with one mark in the name', async () => {
    const view = await open('Done', { name: 'photo-marked.jpg', type: 'image/jpeg' });
    await stroke([0.1, 0.5], [0.9, 0.5]);
    const made = await view.file();
    expect([made.name, made.type]).toEqual(['photo-marked.jpg', 'image/jpeg']);
  });

  it('are taken back by Undo and Ctrl+Z, and all by Clear, which Undo takes back', async () => {
    const view = await open();
    await stroke([0.1, 0.2], [0.9, 0.2]);
    await stroke([0.1, 0.4], [0.9, 0.4]);
    await stroke([0.1, 0.6], [0.9, 0.6]);
    await press('Undo');
    await userEvent.keyboard('{Control>}z{/Control}');
    await press('Clear');
    expect(button('Done').disabled).toBe(true);
    await press('Undo');
    const file = await reader(await view.file());
    expect(file.red(800, 240)).toBe(true);
    expect(file.red(800, 480)).toBe(false);
    expect(file.red(800, 720)).toBe(false);
  });

  it('are dropped by Cancel and by Escape', async () => {
    const view = await open();
    await stroke([0.1, 0.2], [0.9, 0.2]);
    await press('Cancel');
    await userEvent.keyboard('{Escape}');
    expect(view.onClose).toHaveBeenCalledTimes(2);
    expect(view.onDone).not.toHaveBeenCalled();
  });
});

it('once the file is being made nothing takes it back: Escape and Cancel do nothing', async () => {
  const view = await open('Attach');
  await stroke([0.1, 0.5], [0.9, 0.5]);
  button('Attach').click();
  dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
  button('Cancel').click();
  await until(() => expect(view.onDone).toHaveBeenCalledTimes(1));
  expect(view.onClose).not.toHaveBeenCalled();
});

it('an SVG without a size becomes a picture whose labels can be read', async () => {
  const view = await open('Attach', { src: 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 800"><rect width="1200" height="800" fill="#fff"/></svg>') });
  await stroke([0.1, 0.5], [0.9, 0.5]);
  const file = await reader(await view.file());
  expect([file.width, Math.round(file.height / 10)]).toEqual([2000, 133]);
  expect(file.red(1000, file.height / 2, 8)).toBe(true);
});

describe('a text on the picture', () => {
  const field = () => $<HTMLTextAreaElement>('.draw-text');

  it('is put by the press on the button that makes the file', async () => {
    const view = await open('Attach');
    await press('Text');
    await stroke([0.25, 0.25]);
    expect(document.activeElement).toBe(field());
    await userEvent.keyboard('MMMM');
    const file = await reader(await view.file());
    expect(file.red(425, 315, 20)).toBe(true);
    expect(file.red(425, 600, 20)).toBe(false);
  });

  it('is in the file when its blur and the press come in one task, as on a phone', async () => {
    const view = await open('Attach', { width: 390 });
    await press('Text');
    await stroke([0.25, 0.25]);
    await userEvent.keyboard('MMMM');
    field().blur();
    button('Attach').click();
    await until(() => expect(view.onDone).toHaveBeenCalled());
    const file = await reader(view.onDone.mock.calls[0][0]);
    expect(file.red(500, 340, 60)).toBe(true);
  });

  it('is put before what a button does, also when the press comes before its blur, as on an iPhone', async () => {
    const view = await open('Attach', { width: 390 });
    const write = async (y: number) => {
      await stroke([0.25, y]);
      await userEvent.keyboard('MMMM');
      expect(document.activeElement).toBe(field());
    };
    await press('Text');
    await write(0.2);
    // `click()` leaves the focus where it is.
    button('Pencil').click();
    await until(() => expect(field()).toBeNull());
    await stroke([0.1, 0.5], [0.9, 0.5]);
    await press('Text');
    await write(0.7);
    button('Undo').click();
    await until(() => expect(document.activeElement).not.toBe(field()));
    await write(0.8);
    button('Attach').click();
    await until(() => expect(view.onDone).toHaveBeenCalled());
    const file = await reader(view.onDone.mock.calls[0][0]);
    expect(file.red(500, 280, 60)).toBe(true);
    expect(file.red(800, 600)).toBe(true);
    expect(file.red(500, 1000, 60)).toBe(true);
  });

  it('is put by Enter and by a press on the picture, dropped by Escape', async () => {
    const view = await open();
    await press('Text');
    await stroke([0.1, 0.1]);
    await userEvent.keyboard('no{Escape}');
    expect(view.onClose).not.toHaveBeenCalled();
    expect(button('Done').disabled).toBe(true);
    await stroke([0.1, 0.1]);
    await userEvent.keyboard('one{Enter}');
    expect(document.activeElement).not.toBe(field());
    await stroke([0.1, 0.5]);
    await userEvent.keyboard('two');
    await stroke([0.6, 0.6]);
    expect(document.activeElement).not.toBe(field());
    await press('Undo');
    await press('Undo');
    expect(button('Done').disabled).toBe(true);
  });

  it('is put when the window loses the focus, and what is typed after that goes nowhere', async () => {
    const view = await open();
    await press('Text');
    await stroke([0.1, 0.1]);
    await userEvent.keyboard('one');
    // The field stays the active element of a window in the background.
    field().dispatchEvent(new FocusEvent('blur'));
    await userEvent.keyboard('lost');
    expect(field().value).toBe('');
    await press('Undo');
    expect(button('Done').disabled).toBe(true);
    expect(view.onClose).not.toHaveBeenCalled();
  });

  it('is broken into lines at the picture’s width, all of them in the file', async () => {
    const view = await open('Attach', { width: 390 });
    await press('Text');
    await stroke([0.5, 0.25]);
    await userEvent.keyboard('MMMM MMMM MMMM MMMM MMMM MMMM MMMM');
    const sheet = $('.draw-sheet').getBoundingClientRect();
    const box = field().getBoundingClientRect();
    expect(box.left).toBeGreaterThanOrEqual(sheet.left - 1);
    expect(box.right).toBeLessThanOrEqual(sheet.right + 1);
    expect(field().scrollHeight).toBeLessThanOrEqual(field().clientHeight + 1);
    expect($('.viewer-body').scrollLeft).toBe(0);
    const file = await reader(await view.file());
    const px = file.width / sheet.width;
    // The first letter of each of the two lines, and nothing of a third.
    const letter = (line: number) => file.red((box.left - sheet.left + 9) * px, 300 + (9 + 22 * line) * px, Math.round(8 * px));
    expect([0, 1, 2].map(letter)).toEqual([true, true, false]);
  });

  it('is moved back inside past the right and the bottom edge, while typed and when put', async () => {
    const view = await open();
    await press('Text');
    await stroke([0.99, 0.995]);
    await userEvent.keyboard('MMMMMM');
    const sheet = $('.draw-sheet').getBoundingClientRect();
    expect(field().getBoundingClientRect().right).toBeLessThan(sheet.right + 4);
    expect(field().getBoundingClientRect().bottom).toBeLessThan(sheet.bottom + 1);
    const file = await reader(await view.file());
    expect(file.red(1540, 1185, 40)).toBe(true);
  });
});

it('a phone has the strip under the picture, inside the window', async () => {
  await open('Attach', { width: 390 });
  const image = $('.viewer-body img').getBoundingClientRect();
  const bar = $('.draw-bar').getBoundingClientRect();
  expect(bar.top).toBeGreaterThanOrEqual(image.bottom);
  expect(bar.bottom).toBeLessThanOrEqual(800);
  for (const b of host!.querySelectorAll('.draw-btn')) {
    const r = b.getBoundingClientRect();
    expect(r.height).toBeGreaterThanOrEqual(36);
    expect(r.width).toBeGreaterThanOrEqual(36);
    expect(r.right).toBeLessThanOrEqual(390);
  }
  expect(new Set([...host!.querySelectorAll('.draw-group')].map((g) => g.getBoundingClientRect().top)).size).toBe(2);
});

it('a computer has the strip at the window’s bottom, under the panel', async () => {
  await open('Attach');
  const bar = $('.draw-bar').getBoundingClientRect();
  expect(bar.top).toBeGreaterThanOrEqual($('.viewer').getBoundingClientRect().bottom);
  expect(bar.bottom).toBeLessThanOrEqual(800);
  expect((bar.left + bar.right) / 2).toBeCloseTo(500, 0);
});

describe('in the chat', () => {
  async function chat() {
    await page.viewport(1000, 800);
    const event = parseEvent({
      session_id: 's1',
      event_id: '0199f3a2-7c10-7000-8000-000000000001',
      seq: 1,
      ts: '2026-11-28T10:00:00Z',
      author: { kind: 'agent', id: 's1' },
      type: 'attachment',
      payload: { artifact_id: 'drawn', kind: 'image', name: 'plan.png' },
    });
    const { app, api } = setupChat('idle', { history: [event] });
    const blob = await picture(800, 600);
    Object.assign(api, {
      artifact: async () => ({ id: 'drawn', session_id: 's1', kind: 'image', name: 'plan.png', size: blob.size, mime: 'image/png' }),
      artifactLink: async () => ({ url: '/artifacts/drawn', expires_at: new Date(Date.now() + 600_000).toISOString() }),
    });
    Object.assign(app, { artifactCache: noArtifactCache });
    vi.stubGlobal('fetch', async () => new Response(blob));
    host = document.body.appendChild(document.createElement('div'));
    host.style.height = '800px';
    return app;
  }
  const thumbs = () => [...host!.querySelectorAll('.composer-files img')].map((i) => i.getAttribute('title'));

  it('a picture of the feed, drawn over, is attached to the message', async () => {
    const app = await chat();
    await renderChat(app, host!);
    await until(() => expect($('.attachment-image img')).not.toBeNull());
    await userEvent.click($('.attachment-image'));
    await until(() => expect(button('Draw').disabled).toBe(false));
    await press('Draw');
    await laid();
    await stroke([0.1, 0.5], [0.9, 0.5]);
    await press('Attach');
    await until(() => expect(thumbs()).toEqual(['plan-marked.png']));
    expect($('.viewer-scrim')).toBeNull();
    expect(document.activeElement).toBe($('.composer-input'));
  });

  it('Cancel goes back to the viewer', async () => {
    const app = await chat();
    await renderChat(app, host!);
    await until(() => expect($('.attachment-image img')).not.toBeNull());
    await userEvent.click($('.attachment-image'));
    await until(() => expect(button('Draw').disabled).toBe(false));
    await press('Draw');
    await userEvent.keyboard('{Escape}');
    await until(() => expect(button('Draw')).toBeDefined());
    expect($('.draw-view')).toBeNull();
    expect(thumbs()).toEqual([]);
  });

  it('a key pressed before the next frame goes to what is on the screen: the drawing, then the viewer', async () => {
    const app = await chat();
    await renderChat(app, host!);
    await until(() => expect($('.attachment-image img')).not.toBeNull());
    await userEvent.click($('.attachment-image'));
    await until(() => expect(button('Draw').disabled).toBe(false));
    // The render of a press is a microtask: no frame comes between it and the key.
    const rendered = async () => {
      for (let i = 0; i < 10; i++) await null;
    };
    const escape = () => dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    button('Draw').click();
    await rendered();
    expect($('.draw-view')).not.toBeNull();
    escape();
    await rendered();
    expect($('.draw-view')).toBeNull();
    expect(button('Draw')).toBeDefined();
    escape();
    await rendered();
    expect($('.viewer-scrim')).toBeNull();
  });

  it('an attached picture, drawn over, is replaced by the new file', async () => {
    const app = await chat();
    const files = await Promise.all(['one.png', 'two.png'].map(async (name) => toOutgoing(new File([await picture(400, 300)], name, { type: 'image/png' }))));
    app.handOver('s1', '', files, false);
    await renderChat(app, host!);
    const send = () => $<HTMLButtonElement>('.btn-send');
    expect(send().disabled).toBe(false);
    await press('Draw on one.png');
    await laid();
    // Nothing is sent without the drawing: a dictation goes on behind it, with its stop phrase.
    expect(send().disabled).toBe(true);
    await stroke([0.1, 0.5], [0.9, 0.5]);
    await press('Done');
    await until(() => expect(thumbs()).toEqual(['one-marked.png', 'two.png']));
    expect($('.draw-view')).toBeNull();
    expect(send().disabled).toBe(false);
  });

  it('a picture drawn over while a new session is created goes to its chat with the drawing', async () => {
    const app = await chat();
    const handed = vi.spyOn(app, 'handOver');
    let create!: () => void;
    const created = new Promise<SessionInfo>((ok) => (create = () => ok(app.sessions.get('s1')!)));
    act(() =>
      render(
        <NewChatWindow app={app} projectId="p1" phone={false} kind="session" where={{}} hint="" create={() => created} chips={() => null} />,
        host!,
      ),
    );
    await userEvent.fill($('.composer-input'), 'Hello');
    await press('Send');
    const list = new DataTransfer();
    list.items.add(new File([await picture(400, 300)], 'one.png', { type: 'image/png' }));
    const picker = $<HTMLInputElement>('input[type=file]');
    picker.files = list.files;
    picker.dispatchEvent(new Event('change', { bubbles: true }));
    await until(() => expect(button('Draw on one.png')).toBeDefined());
    await press('Draw on one.png');
    await laid();
    create();
    await stroke([0.1, 0.5], [0.9, 0.5]);
    expect(handed).not.toHaveBeenCalled();
    await press('Done');
    await until(() => expect(handed).toHaveBeenCalledTimes(1));
    expect(handed.mock.calls[0][2].map((f) => f.name)).toEqual(['one-marked.png']);
  });
});
