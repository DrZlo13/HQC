// Drawing over a picture: a full overlay with the image viewer's panel, the picture where the
// viewer had it, a canvas with the strokes over it and a strip of tools. What is made is a new
// image file: the picture at its own size with the strokes on top.

import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { add, CANVAS_MAX, clear, EMPTY, FONT, INKS, LINE_HEIGHT, paintStrokes, TEXT_SIZE, textWidth, undo, wrapText, type Drawing, type Item, type Point, type Tool } from '../sketch';
import { IconAttach, IconCheck, IconCross, IconLine, IconOval, IconPencil, IconRect, IconText, IconUndo } from './icons';
import { listenForTrackpadPinch } from './viewergesture';

const TOOLS = [
  ['pen', 'Pencil', IconPencil],
  ['line', 'Line', IconLine],
  ['rect', 'Rectangle', IconRect],
  ['oval', 'Oval', IconOval],
  ['text', 'Text', IconText],
] as const;

/** The longer side of the file of an SVG is at least this, in pixels: at the size a browser gives
 *  one without its own (150 px high) the labels are unreadable. */
const VECTOR_SIDE = 2000;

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
  /** Where a text being written was asked for; the text is the field's. */
  const typing = useRef<{ at: Point; ink: string } | null>(null);
  /** The file is being made or handed over: nothing is drawn or cancelled any more. */
  const making = useRef(false);
  const [, setVersion] = useState(0);
  const redraw = () => setVersion((v) => v + 1);
  const [tool, setTool] = useState<Tool>('pen');
  const [ink, setInk] = useState(INKS[0].color);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  /** Cancel and Escape; a ref for the key listener, which is added once. */
  const leave = useRef(() => {});
  leave.current = () => {
    if (!making.current) onClose();
  };

  /** The text being written as it goes on the drawing: in lines of the picture's width at most,
   *  moved back inside past the right and the bottom edge. */
  const written = (): (Item & { kind: 'text' }) | null => {
    const text = typing.current;
    if (!text || !size.current) return null;
    const [w, h] = size.current;
    const context = sheet.current!.getContext('2d')!;
    const lines = wrapText(context, field.current!.value, w);
    const [width, height] = extent(lines);
    return { kind: 'text', ink: text.ink, at: [Math.max(0, Math.min(text.at[0], w - width)), Math.max(0, Math.min(text.at[1], h - height))], lines };
  };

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
    paintStrokes(context, now ? [...items, now] : items, canvas.width / size.current[0]);
  };

  /** The field over the text being written, at the picture's current zoom. The canvas shows the
   *  text, the field its caret. */
  const place = () => {
    const text = written();
    if (!text) return;
    const image = picture.current!;
    const zoom = image.offsetWidth / size.current![0];
    const [width, height] = extent(text.lines);
    Object.assign(field.current!.style, {
      left: `${image.offsetLeft + text.at[0] * zoom}px`,
      top: `${image.offsetTop + (text.at[1] - (LINE_HEIGHT - TEXT_SIZE) / 2) * zoom}px`,
      width: `${width * zoom}px`,
      height: `${height * zoom}px`,
      font: FONT.replace(`${TEXT_SIZE}px`, `${TEXT_SIZE * zoom}px`),
      lineHeight: `${LINE_HEIGHT * zoom}px`,
      caretColor: text.ink,
    });
  };

  /** The canvas over the picture's box. */
  const lay = () => {
    const image = picture.current;
    const canvas = sheet.current;
    // Before the picture is loaded its box is that of the alternative text.
    if (!image || !canvas || !image.complete || !image.naturalWidth || !image.offsetWidth) return;
    size.current ??= [image.offsetWidth, image.offsetHeight];
    Object.assign(canvas.style, {
      left: `${image.offsetLeft}px`,
      top: `${image.offsetTop}px`,
      width: `${image.offsetWidth}px`,
      height: `${image.offsetHeight}px`,
    });
    // A picture zoomed in on a dense screen would take a canvas of tens of megapixels, painted anew
    // on every move of the pointer.
    const ratio = Math.min(devicePixelRatio, Math.sqrt(CANVAS_MAX / (image.offsetWidth * image.offsetHeight)));
    canvas.width = Math.round(image.offsetWidth * ratio);
    canvas.height = Math.round(image.offsetHeight * ratio);
    paint();
    place();
  };

  useLayoutEffect(() => {
    const observer = new ResizeObserver(lay);
    observer.observe(picture.current!);
    observer.observe(body.current!);
    return () => observer.disconnect();
  }, []);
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

  useEffect(() => {
    // As in the image viewer: on an iPhone WebKit sends gesture events for two fingers on the
    // screen too.
    if (phone && matchMedia('(pointer: coarse)').matches) return;
    return listenForTrackpadPinch(scrim.current!, body.current!);
  }, [phone]);

  /** The event's point on the drawing, clamped to it. */
  const point = (e: PointerEvent): Point => {
    const box = sheet.current!.getBoundingClientRect();
    const [w, h] = size.current!;
    const clamp = (value: number, side: number) => Math.min(side, Math.max(0, value));
    return [clamp(((e.clientX - box.left) * w) / box.width, w), clamp(((e.clientY - box.top) * h) / box.height, h)];
  };

  const down = (e: PointerEvent) => {
    // On iOS it also takes away the compatibility mouse events, which would move the focus.
    e.preventDefault();
    if (e.button !== 0 || pointer.current !== null || !size.current || making.current) return;
    // A press while a text is written only puts it.
    if (typing.current) return field.current!.blur();
    pointer.current = e.pointerId;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    if (tool === 'text') return;
    const at = point(e);
    live.current = tool === 'pen' ? { kind: tool, ink, points: [at] } : { kind: tool, ink, from: at, to: at };
    paint();
  };

  const move = (e: PointerEvent) => {
    const item = live.current;
    if (e.pointerId !== pointer.current || !item || item.kind === 'text') return;
    const at = point(e);
    live.current = item.kind === 'pen' ? { ...item, points: [...item.points, at] } : { ...item, to: at };
    paint();
  };

  const up = (e: PointerEvent) => {
    if (e.pointerId !== pointer.current) return;
    pointer.current = null;
    const item = live.current;
    live.current = null;
    if (!item) {
      typing.current = { at: point(e), ink };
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
    if (e.pointerId !== pointer.current) return;
    pointer.current = null;
    live.current = null;
    paint();
  };

  /** The picture at its own size (an SVG at `VECTOR_SIDE` at least) with the strokes, or null when it
   *  cannot be made. */
  const render = async (): Promise<File | null> => {
    try {
      const image = picture.current!;
      const enlarged = /^data:image\/svg/i.test(src) ? Math.max(1, VECTOR_SIDE / Math.max(image.naturalWidth, image.naturalHeight)) : 1;
      const scale = Math.min(enlarged, Math.sqrt(CANVAS_MAX / (image.naturalWidth * image.naturalHeight)));
      const canvas = document.createElement('canvas');
      canvas.width = Math.floor(image.naturalWidth * scale);
      canvas.height = Math.floor(image.naturalHeight * scale);
      const context = canvas.getContext('2d')!;
      context.drawImage(image, 0, 0, canvas.width, canvas.height);
      paintStrokes(context, drawing.current.items, canvas.width / size.current![0]);
      // A photo stays a photo: as PNG it would be several times its size.
      const jpeg = /^data:image\/(jpeg|hei[cf])/i.test(src);
      const type = jpeg ? 'image/jpeg' : 'image/png';
      const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, type, 0.92));
      // iOS frees a canvas's memory only when it is collected.
      canvas.width = canvas.height = 0;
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

  const { items, past } = drawing.current;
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
          <button type="button" class="btn btn-small btn-primary" disabled={busy || !(items.length || writing)} onClick={() => void finish()}>
            {done === 'Attach' ? <IconAttach size={12} /> : <IconCheck size={12} />}
            {done}
          </button>
        </header>
        <div class="viewer-body" ref={body} tabIndex={-1}>
          <img ref={picture} src={src} alt={name} draggable={false} onLoad={lay} />
          <canvas
            ref={sheet}
            class={`draw-sheet ${tool === 'text' ? 'is-text' : ''}`}
            onPointerDown={down}
            onPointerMove={move}
            onPointerUp={up}
            onPointerCancel={cancel}
          />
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
              <button key={color} type="button" class="draw-btn" aria-label={label} title={label} aria-pressed={ink === color} onClick={() => setInk(color)}>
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
