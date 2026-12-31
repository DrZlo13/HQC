/** A drawing over a picture, as data, and how it is painted. Coordinates are CSS px of the
 *  picture's box as it was first measured. */

export type Point = [number, number];
export type ShapeKind = 'line' | 'rect' | 'oval';
export type Tool = 'pen' | ShapeKind | 'text';

export type Item = { ink: string } & (
  | { kind: 'pen'; points: Point[] }
  | { kind: ShapeKind; from: Point; to: Point }
  | { kind: 'text'; at: Point; lines: string[] }
);

/** `past` holds the items as they stood before each change. */
export interface Drawing {
  items: Item[];
  past: Item[][];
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

export const EMPTY: Drawing = { items: [], past: [] };

export const add = (d: Drawing, item: Item): Drawing => ({ items: [...d.items, item], past: [...d.past, d.items] });

export const undo = (d: Drawing): Drawing => (d.past.length ? { items: d.past[d.past.length - 1], past: d.past.slice(0, -1) } : d);

export const clear = (d: Drawing): Drawing => (d.items.length ? { items: [], past: [...d.past, d.items] } : d);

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

/** The strokes, each over its rim, painted into `context` at `scale` canvas px to one of the
 *  drawing's: for the screen and for the file. */
export function paintStrokes(context: CanvasRenderingContext2D, items: Item[], scale: number): void {
  context.setTransform(scale, 0, 0, scale, 0, 0);
  context.lineCap = 'round';
  context.lineJoin = 'round';
  context.font = FONT;
  context.textBaseline = 'top';
  for (const item of items) {
    context.strokeStyle = RIM;
    if (item.kind === 'text') {
      const [x, y] = item.at;
      context.lineWidth = 2 * RIM_WIDTH;
      // The rims first: one of a line would lie over the line above it.
      item.lines.forEach((line, i) => context.strokeText(line, x, y + i * LINE_HEIGHT));
      context.fillStyle = item.ink;
      item.lines.forEach((line, i) => context.fillText(line, x, y + i * LINE_HEIGHT));
      continue;
    }
    trace(context, item);
    context.lineWidth = LINE_WIDTH + 2 * RIM_WIDTH;
    context.stroke();
    context.strokeStyle = item.ink;
    context.lineWidth = LINE_WIDTH;
    context.stroke();
  }
}
