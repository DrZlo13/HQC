/** A drawing over a picture, as data, and how it is painted. Coordinates are CSS px of the
 *  picture's box as it was first measured. */

export type Point = [number, number];
/** The left, top, right and bottom edge. */
export type Box = [number, number, number, number];
export type ShapeKind = 'line' | 'rect' | 'oval';
export type Tool = 'pen' | ShapeKind | 'text' | 'crop';

/** `scale` is how many of the drawing's px were one of the screen's when the item was made. Its
 *  line, rim and font are so many times larger: as thick on the screen at any zoom, since one zooms
 *  in to circle a small detail, and a line that grew with it would cover it. A text's may be larger,
 *  to be readable in the file (`textScale` in DrawView). */
export type Item = { ink: string; scale: number } & (
  | { kind: 'pen'; points: Point[] }
  | { kind: ShapeKind; from: Point; to: Point }
  | { kind: 'text'; at: Point; lines: string[] }
);

interface Step {
  items: Item[];
  /** The part of the picture that is left; null is the whole of it. */
  crop: Box | null;
}

/** `past` holds the drawing as it stood before each change. */
export interface Drawing extends Step {
  past: Step[];
}

export const LINE_WIDTH = 4;
/** The rim round every stroke, on each side of it, which keeps it readable on its own colour. */
export const RIM_WIDTH = 1.5;
export const RIM = '#ffffff';
export const TEXT_SIZE = 18;
/** From the top of one line of a text to the top of the next. */
export const LINE_HEIGHT = 22;
export const FONT = `bold ${TEXT_SIZE}px system-ui, sans-serif`;
/** The inks are the drawing's content, not the interface: the same in every theme. The first is
 *  the one a drawing starts with. */
export const INKS = [
  { name: 'Red', color: '#e5322d' },
  { name: 'Green', color: '#1f9d3f' },
  { name: 'Blue', color: '#1f6fe0' },
  { name: 'Black', color: '#111111' },
];
/** iOS draws a canvas of at most this many pixels; a larger picture is scaled down to it. */
export const CANVAS_MAX = 16_000_000;

export const EMPTY: Drawing = { items: [], crop: null, past: [] };

const change = ({ items, crop, past }: Drawing, to: Partial<Step>): Drawing => ({ items, crop, ...to, past: [...past, { items, crop }] });

export const add = (d: Drawing, item: Item): Drawing => change(d, { items: [...d.items, item] });

export const undo = (d: Drawing): Drawing => (d.past.length ? { ...d.past[d.past.length - 1], past: d.past.slice(0, -1) } : d);

export const clear = (d: Drawing): Drawing => (d.items.length ? change(d, { items: [] }) : d);

export const cropTo = (d: Drawing, crop: Box | null): Drawing => (String(crop) === String(d.crop) ? d : change(d, { crop }));

export const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** The edges of `frame`, as their places in it, that a press at `at` takes hold of: those within
 *  `reach` of it; all four, which moves the frame, inside one smaller than `whole`; none elsewhere. */
export function edgesAt(at: Point, frame: Box, whole: Box, reach: number): number[] {
  if ([0, 1].some((i) => at[i] < frame[i] - reach || at[i] > frame[i + 2] + reach)) return [];
  const edges = [0, 1].map((i) => (at[i] - frame[i] < frame[i + 2] - at[i] ? i : i + 2)).filter((edge) => Math.abs(at[edge % 2] - frame[edge]) <= reach);
  if (edges.length) return edges;
  return String(frame) === String(whole) ? [] : [0, 1, 2, 3];
}

/** `frame` after a pointer that holds `edges` of it went from `from` to `to`: they move by its shift
 *  within `whole`, and make no side shorter than `least`, or than it was. With no edges held it is
 *  the frame drawn between the two points, or `frame` while a side of that is shorter than `least`. */
export function dragFrame(frame: Box, edges: number[], from: Point, to: Point, whole: Box, least: number): Box {
  const next: Box = [...frame];
  if (!edges.length) {
    for (const i of [0, 1]) {
      const ends = [from[i], to[i]].map((v) => clamp(v, whole[i], whole[i + 2]));
      next[i] = Math.min(...ends);
      next[i + 2] = Math.max(...ends);
    }
    return Math.min(next[2] - next[0], next[3] - next[1]) < least ? frame : next;
  }
  for (const i of [0, 1]) {
    const shift = to[i] - from[i];
    const side = frame[i + 2] - frame[i];
    const short = Math.min(least, side);
    const far = edges.includes(i + 2);
    if (edges.includes(i)) next[i] = clamp(frame[i] + shift, whole[i], far ? whole[i + 2] - side : frame[i + 2] - short);
    if (far) next[i + 2] = edges.includes(i) ? next[i] + side : clamp(frame[i + 2] + shift, frame[i] + short, whole[i + 2]);
  }
  return next;
}

/** How wide `text` is painted, the caret of its field after it included. */
export function textWidth(context: CanvasRenderingContext2D, text: string): number {
  context.font = FONT;
  return context.measureText(text).width + 3;
}

/** `text` in lines no wider than `width`: broken at spaces, a word wider than that anywhere. */
export function wrapText(context: CanvasRenderingContext2D, text: string, width: number): string[] {
  const fits = (line: string) => textWidth(context, line.trimEnd()) <= width;
  const lines: string[] = [];
  for (const paragraph of text.split('\n')) {
    let line = '';
    for (const word of paragraph.match(/\S+\s*|\s+/g) ?? []) {
      if (fits(line + word)) {
        line += word;
        continue;
      }
      if (line) lines.push(line.trimEnd());
      line = word;
      while (line && !fits(line)) {
        const signs = [...line];
        let n = 1;
        while (n < signs.length && fits(signs.slice(0, n + 1).join(''))) n++;
        lines.push(signs.slice(0, n).join(''));
        line = signs.slice(n).join('');
      }
    }
    lines.push(line);
  }
  return lines;
}

/** The path of a stroke that is not a text. */
function trace(context: CanvasRenderingContext2D, item: Exclude<Item, { kind: 'text' }>) {
  context.beginPath();
  if (item.kind === 'pen') {
    // A press without movement is a dot: a line of no length draws nothing.
    if (item.points.length === 1) context.arc(...item.points[0], 0.1, 0, 2 * Math.PI);
    else for (const point of item.points) context.lineTo(...point);
    return;
  }
  const [x0, y0] = item.from;
  const [x1, y1] = item.to;
  if (item.kind === 'line') {
    context.moveTo(x0, y0);
    context.lineTo(x1, y1);
  } else if (item.kind === 'rect') {
    context.rect(x0, y0, x1 - x0, y1 - y0);
  } else {
    context.ellipse((x0 + x1) / 2, (y0 + y1) / 2, Math.abs(x1 - x0) / 2, Math.abs(y1 - y0) / 2, 0, 0, 2 * Math.PI);
  }
}

/** How many px of `to`, the part `box` of the picture as it is shown or painted, are one of the
 *  drawing's. By its longer side: a canvas's are whole px, and the shorter is rounded by more. */
export const scaleOf = (to: { width: number; height: number }, [left, top, right, bottom]: Box) =>
  right - left > bottom - top ? to.width / (right - left) : to.height / (bottom - top);

/** The strokes, each over its rim, painted into `context` at `scale` canvas px to one of the
 *  drawing's, the drawing's point (`left`, `top`) in its corner: for the screen and for the file. */
export function paintStrokes(context: CanvasRenderingContext2D, items: Item[], scale: number, [left, top]: Point): void {
  context.lineCap = 'round';
  context.lineJoin = 'round';
  context.font = FONT;
  context.textBaseline = 'top';
  for (const item of items) {
    context.strokeStyle = RIM;
    if (item.kind === 'text') {
      const [x, y] = item.at;
      context.setTransform(scale * item.scale, 0, 0, scale * item.scale, (x - left) * scale, (y - top) * scale);
      context.lineWidth = 2 * RIM_WIDTH;
      // The rims first: one of a line would lie over the line above it.
      item.lines.forEach((line, i) => context.strokeText(line, 0, i * LINE_HEIGHT));
      context.fillStyle = item.ink;
      item.lines.forEach((line, i) => context.fillText(line, 0, i * LINE_HEIGHT));
      continue;
    }
    context.setTransform(scale, 0, 0, scale, -left * scale, -top * scale);
    trace(context, item);
    context.lineWidth = (LINE_WIDTH + 2 * RIM_WIDTH) * item.scale;
    context.stroke();
    context.strokeStyle = item.ink;
    context.lineWidth = LINE_WIDTH * item.scale;
    context.stroke();
  }
}

/** The crop's frame over the whole picture, which is dimmed outside it, painted into `context` at
 *  `scale` canvas px to one of the drawing's and `zoom` of the screen's: a thin line with a bracket
 *  in each corner and a bar in the middle of each side, white with a dark rim, all inside the frame. */
export function paintFrame(context: CanvasRenderingContext2D, frame: Box, whole: Box, scale: number, zoom: number): void {
  context.setTransform(scale / zoom, 0, 0, scale / zoom, 0, 0);
  const edges = (box: Box, inset: number) => box.map((edge, i) => edge * zoom + (i < 2 ? inset : -inset));
  const rect = (box: Box, inset: number) => {
    const [left, top, right, bottom] = edges(box, inset);
    context.rect(left, top, right - left, bottom - top);
  };
  context.beginPath();
  rect(whole, 0);
  rect(frame, 0);
  context.fillStyle = 'rgba(0, 0, 0, 0.55)';
  context.fill('evenodd');
  context.lineCap = 'square';
  context.lineJoin = 'miter';
  context.beginPath();
  rect(frame, 1.5);
  const pens: [string, number][] = [['rgba(0, 0, 0, 0.6)', 2], ['#ffffff', 0]];
  for (const [color, rim] of pens) {
    context.strokeStyle = color;
    context.lineWidth = 1 + rim;
    context.stroke();
  }
  const [left, top, right, bottom] = edges(frame, 2.5);
  for (const [color, rim] of pens) {
    context.strokeStyle = color;
    context.lineWidth = 3 + rim;
    for (const [x0, y0, x1, y1] of [[left, top, right, top], [left, bottom, right, bottom], [left, top, left, bottom], [right, top, right, bottom]]) {
      const side = x1 - x0 + y1 - y0;
      const mark = Math.min(18, side / 4);
      context.setLineDash([mark, (side - 3 * mark) / 2]);
      context.beginPath();
      context.moveTo(x0, y0);
      context.lineTo(x1, y1);
      context.stroke();
    }
  }
  context.setLineDash([]);
}
