// A `mermaid` code block as its diagram (SPEC §6). pele, loaded on the first one, and then the
// type of the diagram (a chunk each) turn the source into SVG markup, which is shown as an
// `<img>` of a `data:` URL: nothing of it is parsed into the page, and an SVG in an `<img>` runs no
// script and loads nothing. It takes neither the page's CSS variables nor its web fonts, so the
// theme's colors are written into its root, with the background they are read on (the viewer, a
// drawing over it and the saved file have no block behind them), and it is measured and drawn with
// the system's font.
// The source stays in the DOM, hidden under the diagram: the count of the letters and digits of a
// text, which places reactions and quotes, reads it.

import type { RenderOptions } from 'pele/lazy';
import { createContext } from 'preact';
import { useContext, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { CodeBlock } from './Markdown';

/** True inside a message that is still being written: its diagrams stay source. */
export const Writing = createContext(false);

/** Shows a diagram's image large, in the viewer over the chat; absent: there is no viewer, and a
 *  diagram is an image alone. */
export const OpenDiagram = createContext<((src: string) => void) | undefined>(undefined);

const FONT = "system-ui, -apple-system, 'Segoe UI', sans-serif";

/** The variables of the page's theme (theme.ts) that pele's colors are taken from. */
const COLORS: readonly (readonly [pele: string, theme: string])[] = [
  ['bg', '--code'],
  ['fg', '--text'],
  ['muted', '--muted'],
  ['line', '--text2'],
  ['surface', '--surface'],
  ['surface-alt', '--side-plain'],
  ['border', '--muted'],
  ['accent', '--accent'],
  ['critical', '--danger'],
  ...Array.from({ length: 8 }, (_, i) => [`series-${i + 1}`, `--model-${i + 1}`] as const),
];

/** The theme on the document root as the declarations of pele's variables. */
function themeColors(): string {
  const style = document.documentElement.style;
  return COLORS.map(([pele, theme]) => {
    const value = style.getPropertyValue(theme).trim();
    return value ? `--pele-${pele}:${value};` : '';
  }).join('');
}

const onTheme = new Set<() => void>();
let observer: MutationObserver | undefined;

/** `themeColors`, again when the theme or the project's color changes: one observer of the root's
 *  style for all diagrams. */
function useThemeColors(): string {
  const [colors, setColors] = useState(themeColors);
  useLayoutEffect(() => {
    const read = () => setColors(themeColors());
    onTheme.add(read);
    if (!observer) {
      observer = new MutationObserver(() => onTheme.forEach((f) => f()));
      observer.observe(document.documentElement, { attributes: true, attributeFilter: ['style'] });
    }
    read();
    return () => {
      onTheme.delete(read);
      if (onTheme.size) return;
      observer!.disconnect();
      observer = undefined;
    };
  }, []);
  return colors;
}

/** What came of a source: its image, or why it cannot be drawn. */
type Drawn = { src: string; width: number; height: number } | { error: string };

/** What pele may make of a source: one line of text can ask for a drawing of 50,000 elements. */
const LIMITS = { limit: 50_000, maxEdges: 500, outputLimit: 500_000 };
const BLANK_LINES = 500;
const TOO_LONG: Drawn = { error: `The source is too long to draw: over ${LIMITS.limit} characters or ${BLANK_LINES} blank lines.` };
/** Looked at before pele sees the source: it finds the type before it checks the length, in a time
 *  that grows with the square of a run of blank lines (30 s for 200 KB of them). All of them count,
 *  not the longest run: pele joins the runs on both sides of a directive (`%%{…}%%`). */
const tooLong = (code: string) => code.length > LIMITS.limit || (code.match(/^\s*?$/gm)?.length ?? 0) > BLANK_LINES;

let pele: typeof import('pele/lazy') | undefined;

/** The last diagrams drawn, by source, width and theme: one shown again is there at once. */
const drawnBefore = new Map<string, Drawn>();
const KEPT = 50;

const drawnKey = (code: string, width: number, colors: string) => `${width}\n${colors}\n${code}`;

/** `code` drawn for a block `width` px wide (0: unknown) in `colors`, once its type is loaded. */
function draw(loaded: typeof import('pele/lazy'), code: string, width: number, colors: string): Drawn {
  // A diagram neither navigates nor loads anything. Not `responsive`: the root keeps its own size,
  // the image's natural one.
  const options: RenderOptions = { ...LIMITS, links: false, images: false, responsive: false, fontFamily: FONT, maxWidth: width || undefined };
  let drawn: Drawn;
  try {
    const r = loaded.render(code, options);
    // The first `style` is the root's.
    const svg = r.svg.replace(' style="', ` style="background:var(--pele-bg);${colors}`);
    drawn = { src: `data:image/svg+xml,${encodeURIComponent(svg)}`, width: Math.round(r.width), height: Math.round(r.height) };
  } catch (e) {
    drawn = { error: (e as Error).message };
  }
  drawnBefore.set(drawnKey(code, width, colors), drawn);
  if (drawnBefore.size > KEPT) drawnBefore.delete(drawnBefore.keys().next().value!);
  return drawn;
}

/** `draw`, when it was drawn before or its type is loaded already; that it is too long to draw. */
function drawNow(code: string, width: number, colors: string): Drawn | undefined {
  if (tooLong(code)) return TOO_LONG;
  return drawnBefore.get(drawnKey(code, width, colors)) ?? (pele?.supports(code) ? draw(pele, code, width, colors) : undefined);
}

/** The type of diagram `code` is; none for a source that does not even say, which `draw` reports. */
function typeOf(loaded: typeof import('pele/lazy'), code: string) {
  try {
    return loaded.detectType(code);
  } catch {
    return null;
  }
}

/** `draw`, once the renderer and the type of `code` have loaded; undefined when they did not. They are
 *  asked for again the next time, which helps in WebKit: Chromium and Firefox keep a failed module
 *  until the page is loaded again. */
async function drawLater(code: string, width: number, colors: string): Promise<Drawn | undefined> {
  try {
    pele ??= await import('pele/lazy');
    await pele.load(typeOf(pele, code));
  } catch {
    return undefined;
  }
  return draw(pele, code, width, colors);
}

/** The width of the block drawn last. The next one is most often as wide, so its diagram is there
 *  in its first render, before the feed around it is measured. */
let lastWidth = 0;

/** A `mermaid` code block: the diagram in place of the source, with a switch between the two. The
 *  source alone while the message is written, while the diagram loads or when it did not, and when
 *  it cannot be drawn, then with why under it. */
export function Mermaid({ code }: { code: string }) {
  const writing = useContext(Writing);
  const open = useContext(OpenDiagram);
  const colors = useThemeColors();
  const block = useRef<HTMLDivElement>(null);
  const [drawn, setDrawn] = useState<{ code: string; out: Drawn | undefined }>(() => ({
    code,
    out: writing ? undefined : drawNow(code, lastWidth, colors),
  }));
  const [asSource, setAsSource] = useState(false);
  useLayoutEffect(() => {
    if (writing) return;
    let live = true;
    // None inside a closed fold: it opens as wide as the others.
    const width = (lastWidth = block.current!.clientWidth || lastWidth);
    const show = (out: Drawn | undefined) => live && setDrawn((d) => (d.code === code && d.out === out ? d : { code, out }));
    const out = drawNow(code, width, colors);
    if (out) show(out);
    else void drawLater(code, width, colors).then(show);
    return () => {
      live = false;
    };
  }, [code, colors, writing]);
  const out = !writing && drawn.code === code ? drawn.out : undefined;
  const diagram = out && 'src' in out ? out : undefined;
  const shown = asSource ? undefined : diagram;
  const image = shown && <img src={shown.src} width={shown.width} height={shown.height} alt="Diagram" />;
  return (
    <CodeBlock
      code={code}
      lang="mermaid"
      blockRef={block}
      hideCode={!!shown}
      extra={
        diagram && (
          <button type="button" class="btn-copy md-diagram-switch" onClick={() => setAsSource(!asSource)}>
            {asSource ? 'Diagram' : 'Code'}
          </button>
        )
      }
    >
      {shown && (
        <div class="md-diagram" style={{ '--width': shown.width }}>
          {open ? (
            <button type="button" class="md-diagram-open" aria-label="Open the diagram" onClick={() => open(shown.src)}>
              {image}
            </button>
          ) : (
            image
          )}
        </div>
      )}
      {out && 'error' in out && <div class="md-diagram-error">{out.error}</div>}
    </CodeBlock>
  );
}
