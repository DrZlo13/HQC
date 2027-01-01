// Drawing over a picture: a full overlay with the image viewer's panel, the picture where the
// viewer had it, a canvas with the strokes over it and a strip of tools. What is made is a new
// image file: the picture, or the part it is cropped to, at its own size with the strokes on top.
// The crop tool shows the whole picture with a frame; with any other the part is shown alone.

import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { add, CANVAS_MAX, clamp, clear, cropTo, dragFrame, edgesAt, EMPTY, FONT, INKS, LINE_HEIGHT, paintFrame, paintStrokes, scaleOf, TEXT_SIZE, textWidth, undo, wrapText, type Box, type Drawing, type Item, type Point, type Tool } from '../sketch';
import { IconAttach, IconCheck, IconCrop, IconCross, IconLine, IconOval, IconPencil, IconRect, IconText, IconUndo } from './icons';
import { imageZoom, listenForTouchPinch, listenForTrackpadPinch } from './viewergesture';

const TOOLS = [
  ['pen', 'Pencil', IconPencil],
  ['line', 'Line', IconLine],
  ['rect', 'Rectangle', IconRect],
  ['oval', 'Oval', IconOval],
  ['text', 'Text', IconText],
  ['crop', 'Crop', IconCrop],
] as const;

/** The longer side of the file of an SVG is at least this, in pixels: at the size a browser gives
 *  one without its own (150 px high) the labels are unreadable. */
const VECTOR_SIDE = 2000;
/** A text is at least this high in the file, in pixels and as a part of the file's longer side: an
 *  agent gets a large picture scaled down. Written over a picture zoomed in, it would be smaller. */
const LEAST_TEXT = 16;
const LEAST_TEXT_PART = 1 / 100;

/** The crop's frame, in the screen's px: how near an edge a press takes hold of it, by a finger and
 *  by a mouse, and the shortest side it can be given. */
const TOUCH_REACH = 24;
const MOUSE_REACH = 10;
const LEAST_SIDE = 24;

/** What a press of the crop tool would do, by the edges it would take hold of (`edgesAt`). */
const CURSORS: Record<string, string> = {
  '': 'crosshair',
  '0,1,2,3': 'move',
  '0': 'ew-resize',
  '2': 'ew-resize',
  '1': 'ns-resize',
  '3': 'ns-resize',
  '0,1': 'nwse-resize',
  '2,3': 'nwse-resize',
  '0,3': 'nesw-resize',
  '2,1': 'nesw-resize',
};

/** iOS frees a canvas's memory only when it is collected. */
const free = (canvas: HTMLCanvasElement) => void (canvas.width = canvas.height = 0);

export function DrawView({
  src,
  name,
  phone,
  done,
  onDone,
  onClose,
}: {
  /** A `data:` URL of the picture. */
  src: string;
  name: string;
  phone?: boolean;
  /** The primary button: what `onDone` does with the file. */
  done: 'Attach' | 'Done';
  onDone(file: File): void | Promise<void>;
  onClose(): void;
}) {
  const scrim = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const picture = useRef<HTMLImageElement>(null);
  /** The part of the picture that is left, in the place of the whole of it. */
  const cutout = useRef<HTMLCanvasElement>(null);
  const sheet = useRef<HTMLCanvasElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  // The drawing and what is being made of it are refs: the blur that puts a text and the press on
  // the primary button come in one task, with no render between them.
  const drawing = useRef<Drawing>(EMPTY);
  /** The picture's box as first measured: the drawing's coordinates. */
  const size = useRef<Point | null>(null);
  /** The pointer that draws, and its stroke; a press of the text tool has none. */
  const pointer = useRef<number | null>(null);
  const live = useRef<Item | null>(null);
  /** The crop's frame under that pointer: as it was when `edges` of it were taken hold of at `at`,
   *  and as it is now. */
  const grip = useRef<{ at: Point; frame: Box; edges: number[]; now: Box } | null>(null);
  /** Two fingers are on the picture. */
  const pinching = useRef(false);
  /** Where a text being written was asked for, and the part of the picture seen then, which it is
   *  kept in; the text is the field's. */
  const typing = useRef<{ at: Point; ink: string; scale: number; within: Box } | null>(null);
  /** The file is being made or handed over: nothing is drawn or cancelled any more. */
  const making = useRef(false);
  const [, setVersion] = useState(0);
  const redraw = () => setVersion((v) => v + 1);
  const [tool, setTool] = useState<Tool>('pen');
  const [ink, setInk] = useState(INKS[0].color);
  const [cursor, setCursor] = useState('');
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  /** Cancel and Escape; a ref for the key listener, which is added once. */
  const leave = useRef(() => {});
  leave.current = () => {
    if (!making.current) onClose();
  };

  const cropping = tool === 'crop';
  /** The crop, when its part alone is shown. */
  const cut = cropping ? null : drawing.current.crop;
  const whole = (): Box => [0, 0, ...size.current!];
  /** What is shown of the picture, in the drawing's coordinates, its element, and how many of the
   *  screen's px are one of the drawing's. */
  const part = () => cut ?? whole();
  const shown = () => cutout.current ?? picture.current!;
  const zoom = () => scaleOf(shown().getBoundingClientRect(), part());

  /** The text being written as it goes on the drawing: in lines of the width of its part at most,
   *  moved back inside past the right and the bottom edge. */
  const written = (): (Item & { kind: 'text' }) | null => {
    if (!typing.current) return null;
    const { at, ink, scale, within } = typing.current;
    const [left, top, right, bottom] = within;
    const context = sheet.current!.getContext('2d')!;
    const lines = wrapText(context, field.current!.value, (right - left) / scale);
    const [width, height] = extent(lines);
    return { kind: 'text', ink, scale, at: [Math.max(left, Math.min(at[0], right - width * scale)), Math.max(top, Math.min(at[1], bottom - height * scale))], lines };
  };

  /** The width and the height of a text, at its own scale. */
  const extent = (lines: string[]): Point => {
    const context = sheet.current!.getContext('2d')!;
    return [Math.max(...lines.map((line) => textWidth(context, line))), lines.length * LINE_HEIGHT];
  };

  const paint = () => {
    const canvas = sheet.current;
    if (!canvas || !size.current) return;
    const context = canvas.getContext('2d')!;
    context.setTransform(1, 0, 0, 1, 0, 0);
    context.clearRect(0, 0, canvas.width, canvas.height);
    const { items } = drawing.current;
    const now = live.current ?? written();
    const box = part();
    const scale = scaleOf(canvas, box);
    paintStrokes(context, now ? [...items, now] : items, scale, [box[0], box[1]]);
    if (cropping) paintFrame(context, grip.current?.now ?? drawing.current.crop ?? box, box, scale, zoom());
  };

  /** The field over the text being written, at the picture's current zoom. The canvas shows the
   *  text, the field its caret. */
  const place = () => {
    const text = written();
    if (!text) return;
    const [left, top] = part();
    // The screen's px to one of the drawing's, and to one of the text's own.
    const scale = zoom();
    const own = scale * text.scale;
    const [width, height] = extent(text.lines);
    Object.assign(field.current!.style, {
      left: `${shown().offsetLeft + (text.at[0] - left) * scale}px`,
      top: `${shown().offsetTop + (text.at[1] - top) * scale - ((LINE_HEIGHT - TEXT_SIZE) / 2) * own}px`,
      width: `${width * own}px`,
      height: `${height * own}px`,
      font: FONT.replace(`${TEXT_SIZE}px`, `${TEXT_SIZE * own}px`),
      lineHeight: `${LINE_HEIGHT * own}px`,
      caretColor: text.ink,
    });
  };

  /** The canvas over the box of what is shown. */
  const lay = () => {
    const image = picture.current;
    const canvas = sheet.current;
    // Before the picture is loaded its box is that of the alternative text.
    if (!image || !canvas || !image.complete || !image.naturalWidth || !shown().offsetWidth) return;
    size.current ??= [image.offsetWidth, image.offsetHeight];
    const { width, height } = shown().getBoundingClientRect();
    Object.assign(canvas.style, {
      left: `${shown().offsetLeft}px`,
      top: `${shown().offsetTop}px`,
      width: `${width}px`,
      height: `${height}px`,
    });
    // On every move of a pinch a canvas of megapixels would be allocated and painted anew: what is
    // painted is stretched until the pinch ends.
    if (!pinching.current) {
      // A picture zoomed in on a dense screen would take a canvas of tens of megapixels, painted
      // anew on every move of the pointer.
      const ratio = Math.min(devicePixelRatio, Math.sqrt(CANVAS_MAX / (width * height)));
      canvas.width = Math.round(width * ratio);
      canvas.height = Math.round(height * ratio);
      paint();
    }
    place();
  };

  /** The edges of the part `box` in pixels of the file made of it, whose size is the part's own, of an
   *  SVG `VECTOR_SIDE` at least, within `CANVAS_MAX`; and the scale of the picture's pixels to them. */
  const inFile = (box: Box): { edges: Box; scale: number } => {
    const image = picture.current!;
    const own = [image.naturalWidth / size.current![0], image.naturalHeight / size.current![1]];
    const [width, height] = [(box[2] - box[0]) * own[0], (box[3] - box[1]) * own[1]];
    const enlarged = /^data:image\/svg/i.test(src) ? Math.max(1, VECTOR_SIDE / Math.max(width, height)) : 1;
    const scale = Math.min(enlarged, Math.sqrt(CANVAS_MAX / (width * height)));
    return { edges: box.map((edge, i) => Math.round(edge * own[i % 2] * scale)) as Box, scale };
  };

  /** Paints the part `box` of the picture on `canvas`, which gets the file's size. The whole picture is
   *  painted past the canvas's edges: an SVG stays sharp. */
  const cutOut = (canvas: HTMLCanvasElement, box: Box) => {
    const image = picture.current!;
    const { edges, scale } = inFile(box);
    const [left, top, right, bottom] = edges;
    canvas.width = right - left;
    canvas.height = bottom - top;
    canvas.getContext('2d')!.drawImage(image, -left, -top, image.naturalWidth * scale, image.naturalHeight * scale);
  };

  /** The scale of a text written now: that of the screen, or the one it is readable at in the file. */
  const textScale = () => {
    const [left, top, right, bottom] = inFile(part()).edges;
    const file = { width: right - left, height: bottom - top };
    const least = Math.max(LEAST_TEXT, LEAST_TEXT_PART * Math.max(file.width, file.height));
    return Math.max(1 / zoom(), least / TEXT_SIZE / scaleOf(file, part()));
  };

  useLayoutEffect(() => {
    const canvas = cutout.current;
    if (!canvas) return;
    cutOut(canvas, cut!);
    return () => free(canvas);
  }, [cut]);
  useLayoutEffect(() => {
    const observer = new ResizeObserver(lay);
    observer.observe(shown());
    observer.observe(body.current!);
    return () => observer.disconnect();
  }, [cropping, cut]);
  useLayoutEffect(() => {
    paint();
    place();
  });

  const change = (next: Drawing) => {
    drawing.current = next;
    redraw();
  };

  /** The text being written ends: put on the drawing with `keep`, unless it is empty. */
  const endText = (keep: boolean) => {
    if (!typing.current) return;
    const input = field.current!;
    input.value = input.value.trim();
    const text = keep && input.value ? written() : null;
    typing.current = null;
    input.value = '';
    // Left where it was, it would hold the scroll of a picture zoomed out since.
    input.removeAttribute('style');
    // A window left for another blurs the field too, and focuses it again when it comes back.
    input.blur();
    if (text) change(add(drawing.current, text));
    else redraw();
  };

  /** Before a button's own handler: the text being written is put first. An iPhone may hold back the
   *  end of a touch, and then `taps.ts` presses the button before the focus leaves the field. */
  const putText = () => field.current?.blur();

  useLayoutEffect(() => {
    body.current?.focus();
    // On `window` in the capture phase, as the image viewer: no key reaches the chat behind.
    const key = (e: KeyboardEvent) => {
      e.stopPropagation();
      const writing = !!typing.current;
      if (e.key === 'Escape') {
        e.preventDefault();
        if (!writing) return leave.current();
        endText(false);
      } else if (writing && e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        field.current!.blur();
      } else if (!writing && (e.ctrlKey || e.metaKey) && !e.shiftKey && e.code === 'KeyZ') {
        e.preventDefault();
        change(undo(drawing.current));
      }
    };
    addEventListener('keydown', key, true);
    return () => removeEventListener('keydown', key, true);
  }, []);

  /** What the pointer was making is given up. */
  const drop = () => {
    pointer.current = null;
    live.current = null;
    grip.current = null;
    paint();
  };

  // Anew, with the picture fitted to the window, for each part of it that is shown. Layout effects:
  // Preact cleans up a plain one only after the next frame, which the old size would be seen in.
  useLayoutEffect(() => {
    const image = imageZoom(body.current!);
    const stops = [
      // Every finger begins a stroke; the touch event after its pointer event tells whether there is
      // another on the screen, and then the stroke is none. The finger left after a pinch has none.
      listenForTouchPinch(scrim.current!, image, (on) => {
        pinching.current = on;
        if (on) drop();
        else lay();
      }),
    ];
    // Where fingers are the pointer WebKit sends gesture events for two of them too.
    if (!matchMedia('(pointer: coarse)').matches) stops.push(listenForTrackpadPinch(scrim.current!, body.current!, image));
    return () => stops.forEach((stop) => stop());
  }, [phone, cropping, cut]);

  /** Where the event is in the drawing's coordinates, past the edges of what is shown too. */
  const spot = (e: PointerEvent): Point => {
    const box = sheet.current!.getBoundingClientRect();
    const [left, top, right, bottom] = part();
    return [left + ((e.clientX - box.left) * (right - left)) / box.width, top + ((e.clientY - box.top) * (bottom - top)) / box.height];
  };
  /** The event's point on what is shown, clamped to it. */
  const point = (e: PointerEvent): Point => {
    const [x, y] = spot(e);
    const [left, top, right, bottom] = part();
    return [clamp(x, left, right), clamp(y, top, bottom)];
  };

  /** What of `part` the window shows: all of it, unless the picture is zoomed in. */
  const visible = (): Box => {
    const box = sheet.current!.getBoundingClientRect();
    const { left: x, top: y } = body.current!.getBoundingClientRect();
    const { clientWidth, clientHeight } = body.current!;
    const past = [x - box.left, y - box.top, box.right - x - clientWidth, box.bottom - y - clientHeight].map((px) => Math.max(0, px) / zoom());
    return part().map((edge, i) => (i < 2 ? edge + past[i] : edge - past[i])) as Box;
  };

  /** What a press of the crop tool takes hold of. */
  const gripAt = (e: PointerEvent) => {
    const at = spot(e);
    const frame = drawing.current.crop ?? whole();
    const reach = e.pointerType === 'touch' ? TOUCH_REACH : MOUSE_REACH;
    return { at, frame, edges: edgesAt(at, frame, whole(), reach / zoom()), now: frame };
  };

  /** Whether a press is for the drawing: on the picture, and with the crop tool beside it too, from
   *  where an edge of the frame is taken hold of, but not on a scroll bar. */
  const onDrawing = (e: PointerEvent) => {
    const block = body.current!;
    const { left, top } = block.getBoundingClientRect();
    return e.target === sheet.current || (cropping && e.clientX - left < block.clientWidth && e.clientY - top < block.clientHeight);
  };

  const down = (e: PointerEvent) => {
    if (!onDrawing(e)) return;
    // On iOS it also takes away the compatibility mouse events, which would move the focus.
    e.preventDefault();
    if (e.button !== 0 || pointer.current !== null || !size.current || making.current) return;
    // A press while a text is written only puts it.
    if (typing.current) return field.current!.blur();
    pointer.current = e.pointerId;
    sheet.current!.setPointerCapture(e.pointerId);
    if (tool === 'text') return;
    if (tool === 'crop') {
      grip.current = gripAt(e);
      return;
    }
    const at = point(e);
    const scale = 1 / zoom();
    live.current = tool === 'pen' ? { kind: tool, ink, scale, points: [at] } : { kind: tool, ink, scale, from: at, to: at };
    paint();
  };

  const move = (e: PointerEvent) => {
    if (e.pointerId !== pointer.current) {
      if (cropping && pointer.current === null && size.current && e.pointerType !== 'touch') setCursor(CURSORS[String(gripAt(e).edges)]);
      return;
    }
    const item = live.current;
    if (grip.current) {
      const { at, frame, edges } = grip.current;
      grip.current.now = dragFrame(frame, edges, at, spot(e), whole(), LEAST_SIDE / zoom());
    } else if (item && item.kind !== 'text') {
      const at = point(e);
      live.current = item.kind === 'pen' ? { ...item, points: [...item.points, at] } : { ...item, to: at };
    } else return;
    paint();
  };

  const up = (e: PointerEvent) => {
    if (e.pointerId !== pointer.current) return;
    pointer.current = null;
    const frame = grip.current?.now;
    grip.current = null;
    if (frame) return change(cropTo(drawing.current, String(frame) === String(whole()) ? null : frame));
    const item = live.current;
    live.current = null;
    if (!item) {
      typing.current = { at: point(e), ink, scale: textScale(), within: visible() };
      place();
      // iOS opens the keyboard only for a focus made synchronously in the tap's handler.
      field.current!.focus({ preventScroll: true });
      redraw();
      return;
    }
    // A press without movement is a dot of the pencil and nothing of a shape.
    if (item.kind !== 'pen' && item.kind !== 'text' && item.from[0] === item.to[0] && item.from[1] === item.to[1]) return paint();
    change(add(drawing.current, item));
  };

  const cancel = (e: PointerEvent) => {
    if (e.pointerId === pointer.current) drop();
  };

  /** What is left of the picture with the strokes, or null when it cannot be made. */
  const render = async (): Promise<File | null> => {
    try {
      const { items, crop } = drawing.current;
      const box = crop ?? whole();
      const canvas = document.createElement('canvas');
      cutOut(canvas, box);
      paintStrokes(canvas.getContext('2d')!, items, scaleOf(canvas, box), [box[0], box[1]]);
      // A photo stays a photo: as PNG it would be several times its size.
      const jpeg = /^data:image\/(jpeg|hei[cf])/i.test(src);
      const type = jpeg ? 'image/jpeg' : 'image/png';
      const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, type, 0.92));
      free(canvas);
      const base = name.replace(/\.[^.]*$/, '').replace(/-marked$/, '') || 'image';
      return blob && new File([blob], `${base}-marked.${jpeg ? 'jpg' : 'png'}`, { type });
    } catch (error) {
      console.warn('drawing', error);
      return null;
    }
  };

  const finish = async () => {
    if (making.current) return;
    making.current = true;
    setBusy(true);
    setFailed(false);
    const file = await render();
    if (file) await onDone(file);
    else setFailed(true);
    making.current = false;
    setBusy(false);
  };

  const { items, crop, past } = drawing.current;
  const writing = !!typing.current && !!field.current?.value.trim();

  return (
    <div ref={scrim} class={`modal-scrim viewer-scrim draw-view ${phone ? 'modal-phone' : ''}`}>
      <section class="viewer viewer-image" role="dialog" aria-modal="true" aria-label={name}>
        <header class="viewer-head" onClickCapture={putText}>
          <span class="viewer-name" title={name}>
            {name}
          </span>
          <button type="button" class="btn btn-small btn-ghost" disabled={busy} onClick={() => leave.current()}>
            <IconCross size={12} />
            Cancel
          </button>
          <button type="button" class="btn btn-small btn-primary" disabled={busy || !(items.length || crop || writing)} onClick={() => void finish()}>
            {done === 'Attach' ? <IconAttach size={12} /> : <IconCheck size={12} />}
            {done}
          </button>
        </header>
        <div
          class="viewer-body"
          ref={body}
          tabIndex={-1}
          style={{ cursor: cropping ? cursor : undefined }}
          onPointerDown={down}
          onPointerMove={move}
          onPointerUp={up}
          onPointerCancel={cancel}
        >
          <img ref={picture} src={src} alt={name} draggable={false} onLoad={lay} style={{ display: cut ? 'none' : undefined }} />
          {cut && <canvas key="cutout" ref={cutout} class="draw-cut" />}
          <canvas key="sheet" ref={sheet} class={`draw-sheet ${tool === 'text' ? 'is-text' : ''}`} style={{ cursor: cropping ? 'inherit' : undefined }} />
          {tool === 'text' && (
            <textarea ref={field} class={`draw-text ${typing.current ? 'is-typing' : ''}`} aria-label="Text on the picture" rows={1} onInput={redraw} onBlur={() => endText(true)} />
          )}
        </div>
        {failed && <div class="error-text draw-error">The picture could not be made</div>}
        <footer class="draw-bar" onClickCapture={putText}>
          <div class="draw-group">
            {TOOLS.map(([id, label, Icon]) => (
              <button key={id} type="button" class="draw-btn" aria-label={label} title={label} aria-pressed={tool === id} onClick={() => setTool(id)}>
                <Icon size={16} />
              </button>
            ))}
          </div>
          <div class="draw-group">
            {INKS.map(({ name: label, color }) => (
              <button key={color} type="button" class="draw-btn" aria-label={label} title={label} aria-pressed={ink === color} disabled={cropping} onClick={() => setInk(color)}>
                <span class="draw-ink" style={{ background: color }} />
              </button>
            ))}
          </div>
          <div class="draw-group">
            <button type="button" class="draw-btn" aria-label="Undo" title="Undo" disabled={!past.length} onClick={() => change(undo(drawing.current))}>
              <IconUndo size={16} />
            </button>
            <button type="button" class="draw-btn" disabled={!items.length} onClick={() => change(clear(drawing.current))}>
              Clear
            </button>
          </div>
        </footer>
      </section>
    </div>
  );
}
