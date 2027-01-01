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

/** The canvas lies over the picture, or over the part it is cropped to, and takes a pointer. */
async function laid() {
  await until(() => {
    const image = ($('.draw-cut') ?? $('.viewer-body img')).getBoundingClientRect();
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

/** Zooms by a trackpad around the point at (`x`, `y`) of the picture, both as parts of its size. */
async function zoom(by: number, x: number, y: number) {
  const width = $('.draw-sheet').getBoundingClientRect().width;
  const { x: clientX, y: clientY } = at(x, y);
  const e = new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -100 * Math.log(by), clientX, clientY });
  act(() => void $('.draw-sheet').dispatchEvent(e));
  await until(() => expect($('.draw-sheet').getBoundingClientRect().width / width).toBeCloseTo(by, 1));
  await laid();
}

/** The fingers of a hand on `on`, at points of the client. A browser tells of a finger that
 *  goes down, moves or lifts by a pointer event of its own and then by a touch event with all that
 *  are on the screen. The events are the page's own: neither browser's driver has two fingers. */
function hand(on = $('.draw-sheet')) {
  const fingers = new Map<number, { x: number; y: number }>();
  // A pointer that is the page's own cannot be captured.
  $('.draw-sheet').setPointerCapture = () => {};
  const send = (id: number, pointer: string, touch: string, { x, y }: { x: number; y: number }) =>
    act(() => {
      on.dispatchEvent(new PointerEvent(pointer, { bubbles: true, cancelable: true, pointerId: id, pointerType: 'touch', clientX: x, clientY: y }));
      const touches = [...fingers.values()].map((p) => ({ clientX: p.x, clientY: p.y }));
      on.dispatchEvent(Object.assign(new Event(touch, { bubbles: true }), { touches }));
    });
  return {
    /** The fingers are off the screen, and no event tells of it. */
    forget: () => fingers.clear(),
    down(id: number, p: { x: number; y: number }) {
      fingers.set(id, p);
      send(id, 'pointerdown', 'touchstart', p);
    },
    move(id: number, p: { x: number; y: number }) {
      fingers.set(id, p);
      send(id, 'pointermove', 'touchmove', p);
    },
    lift(id: number) {
      const p = fingers.get(id)!;
      fingers.delete(id);
      send(id, 'pointerup', 'touchend', p);
    },
  };
}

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
      return colours(context, x - near, y - near, 2 * near + 1, 2 * near + 1).red > 0;
    },
    colours: (x: number, y: number, width: number, height: number) => colours(context, x, y, width, height),
  };
}

/** How many px of a part of the canvas are red, and how many white. */
function colours(context: CanvasRenderingContext2D, x: number, y: number, width: number, height: number) {
  const { data } = context.getImageData(x, y, width, height);
  const all = { red: 0, white: 0 };
  for (let i = 0; i < data.length; i += 4) {
    if (data[i] > 180 && data[i + 1] < 100 && data[i + 2] < 100) all.red++;
    else if (Math.min(data[i], data[i + 1], data[i + 2]) > 250) all.white++;
  }
  return all;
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
    await zoom(1.5, 0.5, 0.5);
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

describe('two fingers', () => {
  /** A picture that overflows a phone's screen on both sides once zoomed in. */
  const tall = async () => open('Done', { width: 390, src: await dataUrl(await picture(600, 1200)) });

  it('zoom the picture and move it, and the stroke the first of them began is none', async () => {
    const view = await tall();
    const rest = $('.draw-sheet').getBoundingClientRect();
    const canvas = $<HTMLCanvasElement>('.draw-sheet');
    const pixels = canvas.width;
    const fingers = hand();
    const middle = at(0.5, 0.5);
    fingers.down(1, { x: middle.x - 40, y: middle.y });
    fingers.move(1, { x: middle.x - 30, y: middle.y - 10 });
    fingers.down(2, { x: middle.x + 30, y: middle.y + 10 });
    // Apart to three times as far, the point between them 20 px to the left and 50 up.
    fingers.move(1, { x: middle.x - 110, y: middle.y - 80 });
    fingers.move(2, { x: middle.x + 70, y: middle.y - 20 });
    await laid();
    const zoomed = $('.draw-sheet').getBoundingClientRect();
    expect(zoomed.width / rest.width).toBeCloseTo(3, 1);
    expect(Math.abs(at(0.5, 0.5).x - (middle.x - 20))).toBeLessThan(2);
    expect(Math.abs(at(0.5, 0.5).y - (middle.y - 50))).toBeLessThan(2);
    // The canvas is stretched until the pinch ends.
    expect(canvas.width).toBe(pixels);
    fingers.lift(2);
    expect(canvas.width).toBeGreaterThan(pixels * 2);
    // The finger left draws nothing, nor does one that joins it.
    fingers.move(1, { x: middle.x, y: middle.y });
    fingers.down(3, { x: middle.x + 50, y: middle.y });
    fingers.move(3, { x: middle.x + 60, y: middle.y });
    fingers.lift(3);
    fingers.lift(1);
    expect(button('Undo').disabled).toBe(true);
    expect(button('Done').disabled).toBe(true);
    // One that goes down alone does.
    fingers.down(4, at(0.5, 0.5));
    fingers.move(4, at(0.55, 0.5));
    fingers.lift(4);
    const file = await reader(await view.file());
    expect(file.red(315, 600)).toBe(true);
    expect(file.red(300, 560, 20)).toBe(false);
  });

  it('leave the next finger to draw, also when their lifts come only after it goes down, as on an iPhone', async () => {
    await tall();
    const fingers = hand();
    fingers.down(1, at(0.3, 0.5));
    fingers.down(2, at(0.7, 0.5));
    fingers.forget();
    fingers.down(3, at(0.5, 0.6));
    fingers.lift(3);
    await until(() => expect(button('Undo').disabled).toBe(false));
  });

  it('zoom a narrow picture from the room beside it', async () => {
    await open('Done', { width: 390, src: await dataUrl(await picture(100, 1200)) });
    const rest = $('.draw-sheet').getBoundingClientRect();
    const y = rest.top + 200;
    const fingers = hand($('.viewer-body'));
    fingers.down(1, { x: rest.left - 50, y });
    fingers.down(2, { x: rest.right + 50, y });
    fingers.move(1, { x: rest.left - 100 - rest.width / 2, y });
    fingers.move(2, { x: rest.right + 100 + rest.width / 2, y });
    await laid();
    expect($('.draw-sheet').getBoundingClientRect().width / rest.width).toBeCloseTo(2, 1);
    expect(Math.abs(at(0, 200 / rest.height).y - y)).toBeLessThan(2);
  });

  it('zoom a small picture from beside its panel in a wide window', async () => {
    await open('Done', { src: await dataUrl(await picture(160, 120)) });
    const rest = $('.draw-sheet').getBoundingClientRect();
    const panel = $('.viewer').getBoundingClientRect();
    const y = rest.top + 60;
    const apart = panel.width + 80;
    const fingers = hand($('.draw-view'));
    fingers.down(1, { x: panel.left - 40, y });
    fingers.down(2, { x: panel.right + 40, y });
    fingers.move(1, { x: panel.left - 40 - apart / 4, y });
    fingers.move(2, { x: panel.right + 40 + apart / 4, y });
    await laid();
    expect($('.draw-sheet').getBoundingClientRect().width / rest.width).toBeCloseTo(1.5, 1);
    expect(getComputedStyle($('.draw-view')).touchAction).toBe('none');
  });

  it('ask for no text with the text tool', async () => {
    await tall();
    await press('Text');
    const fingers = hand();
    fingers.down(1, at(0.3, 0.5));
    fingers.down(2, at(0.7, 0.5));
    fingers.lift(1);
    fingers.lift(2);
    expect($('.draw-text').classList.contains('is-typing')).toBe(false);
  });

  it('on a tablet zoom by their touches alone, not by WebKit’s gesture events of them too', async () => {
    vi.stubGlobal('matchMedia', (media: string) => ({ matches: media === '(pointer: coarse)', media }));
    await open();
    const rest = $('.draw-sheet').getBoundingClientRect().width;
    const e = Object.assign(new MouseEvent('gesturechange', { bubbles: true, cancelable: true }), { scale: 3 });
    $('.draw-sheet').dispatchEvent(e);
    await laid();
    expect($('.draw-sheet').getBoundingClientRect().width).toBe(rest);
    const fingers = hand();
    const middle = at(0.5, 0.5);
    fingers.down(1, { x: middle.x - 50, y: middle.y });
    fingers.down(2, { x: middle.x + 50, y: middle.y });
    fingers.move(2, { x: middle.x + 150, y: middle.y });
    expect($('.viewer-body img').getBoundingClientRect().width / rest).toBeCloseTo(2, 1);
  });
});

describe('in a picture zoomed in', () => {
  it('a stroke is as thick on the screen, so thinner in the file', async () => {
    const view = await open();
    const canvas = $<HTMLCanvasElement>('.draw-sheet');
    /** The thickness of the line in the canvas's middle, in the screen's px. */
    const thickness = () => (colours(canvas.getContext('2d')!, canvas.width / 2, canvas.height / 2 - 20, 1, 40).red * canvas.getBoundingClientRect().width) / canvas.width;
    await stroke([0.1, 0.5], [0.9, 0.5]);
    const rest = thickness();
    expect(rest).toBeGreaterThan(2);
    await press('Undo');
    await stroke([0.1, 0.25], [0.9, 0.25]);
    await zoom(4, 0.5, 0.5);
    await stroke([0.48, 0.5], [0.52, 0.5]);
    expect(Math.abs(thickness() - rest)).toBeLessThan(1.5);
    const file = await reader(await view.file());
    // A line of 4 px on the screen, over a picture of 1600 px shown 944 px wide, then four times that.
    expect(Math.abs(file.colours(800, 280, 1, 40).red - (4 * 1600) / 944)).toBeLessThan(1.5);
    expect(Math.abs(file.colours(800, 580, 1, 40).red - 1600 / 944)).toBeLessThan(1.5);
  });

  it('a text is as large on the screen and stays in the part the window shows, also at another zoom', async () => {
    const view = await open();
    await zoom(1.5, 0.5, 0.5);
    await press('Text');
    const body = $('.viewer-body').getBoundingClientRect();
    const sheet = $('.draw-sheet').getBoundingClientRect();
    await commands.drag([{ x: body.right - 60, y: body.top + 200 }]);
    const field = $('.draw-text');
    await userEvent.fill(field, 'MMMM '.repeat(14));
    const typed = field.getBoundingClientRect();
    expect(parseFloat(getComputedStyle(field).fontSize)).toBeCloseTo(18, 1);
    expect(typed.left).toBeGreaterThanOrEqual(body.left - 1);
    expect(typed.right).toBeLessThanOrEqual(body.right + 1);
    expect(typed.height).toBeCloseTo(44, 0);
    const place = (typed.left - sheet.left) / sheet.width;
    await zoom(1 / 1.5, 0.5, 0.5);
    expect(parseFloat(getComputedStyle(field).fontSize)).toBeCloseTo(12, 1);
    const now = $('.draw-sheet').getBoundingClientRect();
    expect((field.getBoundingClientRect().left - now.left) / now.width).toBeCloseTo(place, 2);
    const file = await reader(await view.file());
    const [x, y] = [place * 1600, ((typed.top - sheet.top) / sheet.height) * 1200];
    expect(file.red(x + 5, y + 5, 4)).toBe(true);
    expect(file.red(x - 10, y + 5, 4)).toBe(false);
  });

  it.each([
    [1600, 16],
    [3200, 32],
  ])('a text on a picture %i px wide is at least %i px high in the file, however far it is zoomed in', async (width, least) => {
    await open('Done', { src: await dataUrl(await picture(width, (width * 3) / 4)) });
    await zoom(4, 0.5, 0.5);
    await press('Text');
    await stroke([0.5, 0.5]);
    await userEvent.keyboard('M');
    const shown = parseFloat(getComputedStyle($('.draw-text')).fontSize);
    expect((shown * width) / $('.draw-sheet').getBoundingClientRect().width).toBeCloseTo(least, 1);
  });
});

describe('the crop', () => {
  /** The size of the file, which the frame's edges on the screen give within a few pixels. */
  const sized = (file: { width: number; height: number }, width: number, height: number) => {
    expect(Math.abs(file.width - width)).toBeLessThanOrEqual(3);
    expect(Math.abs(file.height - height)).toBeLessThanOrEqual(3);
  };
  const cursor = (x: number, y: number) => {
    const { x: clientX, y: clientY } = at(x, y);
    act(() => void $('.draw-sheet').dispatchEvent(new PointerEvent('pointermove', { bubbles: true, pointerType: 'mouse', clientX, clientY })));
    return getComputedStyle($('.draw-sheet')).cursor;
  };

  it('by a corner leaves the part inside it, in the picture’s own pixels, with the strokes before and after', async () => {
    const view = await open();
    await stroke([0.1, 0.1], [0.9, 0.1]);
    await stroke([0.1, 0.75], [0.9, 0.75]);
    await press('Crop');
    expect(button('Red').disabled).toBe(true);
    await stroke([0, 0], [0.5, 0.5]);
    await press('Pencil');
    await laid();
    const part = $('.draw-cut').getBoundingClientRect();
    expect(part.width).toBeCloseTo(800, -1);
    expect(getComputedStyle($('.viewer-body img')).display).toBe('none');
    await stroke([0.25, 0.25], [0.5, 0.25]);
    const made = await view.file();
    expect([made.name, made.type]).toEqual(['shot-marked.png', 'image/png']);
    const file = await reader(made);
    sized(file, 800, 600);
    // The stroke made before the crop at 3/4 of the picture is at 1/2 of its lower half.
    expect(file.red(400, 300)).toBe(true);
    expect(file.red(300, 150)).toBe(true);
    expect(file.red(600, 150, 10)).toBe(false);
    expect(file.red(400, 20, 15)).toBe(false);
  });

  it('is drawn anew, moved by its inside, resized by a side, and within the picture', async () => {
    const view = await open();
    await press('Crop');
    await stroke([0.25, 0.25], [0.5, 0.5]);
    // Past the right edge: it stops there.
    await stroke([0.375, 0.375], [1.1, 0.625]);
    await stroke([0.75, 0.6], [0.5, 0.6]);
    await press('Line');
    await laid();
    await stroke([0, 0], [1, 1]);
    const file = await reader(await view.file());
    sized(file, 800, 300);
    expect(file.red(400, 150)).toBe(true);
    expect([cursor(0.5, 0.5)]).toEqual(['crosshair']);
  });

  it('is no change when what is drawn is too small, or nothing is', async () => {
    await open();
    await press('Crop');
    await stroke([0.3, 0.3], [0.31, 0.6]);
    await stroke([0.5, 0.5]);
    await stroke([0, 0]);
    expect(button('Undo').disabled).toBe(true);
    expect(button('Done').disabled).toBe(true);
  });

  it('is taken back by Undo, by a frame dragged back to the whole picture, and not by Clear', async () => {
    const view = await open();
    await stroke([0.1, 0.5], [0.9, 0.5]);
    await press('Crop');
    // Within the reach of the corner, which the panel's round one cuts off.
    await stroke([0.99, 0.99], [0.5, 0.75]);
    await press('Clear');
    expect(button('Clear').disabled).toBe(true);
    // Taken hold of outside the corner, which reaches the picture's own when the pointer is past it.
    await stroke([0.515, 0.765], [1.05, 1.05]);
    expect(button('Done').disabled).toBe(true);
    await press('Undo');
    await press('Undo');
    await press('Pencil');
    await laid();
    expect($('.draw-cut')).not.toBeNull();
    await press('Undo');
    await until(() => expect($('.draw-cut')).toBeNull());
    await laid();
    const file = await reader(await view.file());
    expect([file.width, file.height]).toEqual([1600, 1200]);
    expect(file.red(1200, 600)).toBe(true);
  });

  it('alone is something to hand over, and shows a part of a large picture no larger than its own pixels', async () => {
    const view = await open('Attach');
    await press('Crop');
    await stroke([0.5, 0.5], [0.6, 0.6]);
    await press('Oval');
    await laid();
    expect(button('Attach').disabled).toBe(false);
    const part = $('.draw-cut').getBoundingClientRect();
    expect(Math.abs(part.width - 160)).toBeLessThanOrEqual(3);
    sized(await reader(await view.file()), 160, 120);
  });

  it('starts from the whole picture fitted to the window, whatever was zoomed', async () => {
    await open();
    const rest = $('.draw-sheet').getBoundingClientRect().width;
    await zoom(3, 0.5, 0.5);
    await press('Crop');
    await laid();
    expect($('.draw-sheet').getBoundingClientRect().width).toBe(rest);
    await zoom(2, 0.5, 0.5);
    await stroke([0.4, 0.4], [0.6, 0.6]);
    expect($('.draw-sheet').getBoundingClientRect().width / rest).toBeCloseTo(2, 1);
    await press('Pencil');
    await laid();
    expect($('.draw-cut').style.width).toBe('');
    await zoom(2, 0.5, 0.5);
    expect($('.draw-cut').getBoundingClientRect().width).toBeCloseTo(640, -1);
  });

  it('says by the cursor what a press would do', async () => {
    await open();
    await press('Crop');
    expect([cursor(0.5, 0.5), cursor(0, 0), cursor(1, 0.5)]).toEqual(['crosshair', 'nwse-resize', 'ew-resize']);
    await stroke([0.25, 0.25], [0.75, 0.75]);
    expect([cursor(0.5, 0.5), cursor(0.75, 0.25), cursor(0.25, 0.25), cursor(0.5, 0.75), cursor(0.1, 0.1)]).toEqual(['move', 'nesw-resize', 'nwse-resize', 'ns-resize', 'crosshair']);
    await press('Pencil');
    await laid();
    expect(getComputedStyle($('.draw-sheet')).cursor).toBe('crosshair');
  });

  it('is taken hold of by a finger farther off its edge, which moves by the finger’s shift', async () => {
    const view = await open('Attach', { width: 390 });
    await press('Crop');
    const fingers = hand();
    const from = at(1, 0.5);
    const { width } = $('.draw-sheet').getBoundingClientRect();
    fingers.down(1, { x: from.x - 20, y: from.y });
    fingers.move(1, { x: from.x - 20 - width / 2, y: from.y + 30 });
    fingers.lift(1);
    sized(await reader(await view.file()), 800, 1200);
  });

  it('is taken hold of from beside the picture, where another tool draws nothing', async () => {
    const view = await open('Attach', { width: 390 });
    const { left, top, width, height } = $('.draw-sheet').getBoundingClientRect();
    const drag = () => commands.drag([{ x: left + width / 2, y: top - 6 }, { x: left + width / 2, y: top - 6 + height / 2 }]);
    await drag();
    expect(button('Undo').disabled).toBe(true);
    await press('Crop');
    await drag();
    sized(await reader(await view.file()), 1600, 600);
  });

  it('stays as it was when a second finger joins the one that drags it', async () => {
    await open('Attach', { width: 390 });
    await press('Crop');
    const fingers = hand();
    fingers.down(1, at(0, 0));
    fingers.move(1, at(0.5, 0.5));
    fingers.down(2, at(0.9, 0.9));
    fingers.lift(1);
    fingers.lift(2);
    expect(button('Undo').disabled).toBe(true);
  });

  it('of an SVG is as large as the whole of one would be, and as sharp', async () => {
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 800"><rect width="1200" height="800" fill="#fff"/><rect width="600" height="800" fill="#f00"/></svg>';
    const view = await open('Attach', { src: 'data:image/svg+xml,' + encodeURIComponent(svg) });
    await press('Crop');
    await stroke([0.3, 0.2], [0.7, 0.8]);
    await press('Pencil');
    await laid();
    const file = await reader(await view.file());
    expect(Math.max(file.width, file.height)).toBe(2000);
    const { red, white } = file.colours(0, 500, file.width, 1);
    expect(Math.abs(red - file.width / 2)).toBeLessThan(40);
    expect(red + white).toBeGreaterThanOrEqual(file.width - 2);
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
