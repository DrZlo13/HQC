// Markdown of message texts (T11): marked's lexer gives tokens, this file turns them into
// Preact elements. Nothing is ever parsed as HTML: raw HTML in the source is shown as
// text, links are made only for http, https and mailto, images are not loaded; a link of
// another scheme is its text.
// Paths of files in the working copy (a relative link, or inline code like
// `src/main.rs:42`) are buttons that copy the path (T16); an absolute one (also `~/…` when the
// session's home is known, and a `file://` link) opens in VS Code with ⌘/Ctrl (SPEC 0.281).
// Code blocks marked `diff` or `patch` colour added and removed lines; one marked `mermaid` is
// drawn as its diagram (Mermaid.tsx).
// TeX between `$$…$$`, `\[…\]` (display) or `$…$`, `\(…\)` (inline) becomes MathML by
// Temml, loaded on the first formula; until then, and if it fails, the source is shown.
// Marks (SPEC 0.303): pieces of the text the owner reacted to are tinted, and a chip per
// reaction stands after the piece's last character. A piece is told by the letters and digits of
// the text, counted by the very traversal that builds the elements (`Walk`), so the count and
// the drawing cannot differ; a formula is not counted, and what is in a code block is counted but
// not tinted.

import { Marked, type MarkedToken, type Token, type TokenizerExtension, type Tokens } from 'marked';
import { Fragment, createContext, type ComponentChildren, type Ref } from 'preact';
import { useContext, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { copyText } from '../clipboard';
import { onMac } from '../keys';
import type { DiffRow } from './feed';
import { appOpen, hasAppOpen } from './macapp';
import { fileUrlPath, localPath, vscodeFileHref } from './vscode';
import { IconCheck, IconCopy, IconCross } from './icons';
import { keyChars, placePiece } from './keychars';
import { Mermaid } from './Mermaid';

interface MathToken {
  type: 'math';
  raw: string;
  tex: string;
  display: boolean;
}

/** `$…$` stays on one line, opens on a non-space and closes on a non-space not followed by
 *  a letter or digit, so "$5 and $10" and "$PATH/$HOME" stay text. Inside, `\$` is a dollar. */
const MATH_RULES: [RegExp, boolean][] = [
  [/^\$\$([\s\S]+?)\$\$/, true],
  [/^\\\[([\s\S]+?)\\\]/, true],
  [/^\\\(([\s\S]+?)\\\)/, false],
  [/^\$(?=[^\s$])((?:\\.|[^\\\n$])*?[^\s\\$])\$(?!\w)/, false],
];

function mathToken(src: string): MathToken | undefined {
  for (const [re, display] of MATH_RULES) {
    const m = re.exec(src);
    if (m && m[1].trim()) return { type: 'math', raw: m[0], tex: m[1].trim(), display };
  }
  return undefined;
}

/** A formula on lines of its own; one inside a paragraph is found by `mathInline`. */
const mathBlock: TokenizerExtension = {
  name: 'math',
  level: 'block',
  tokenizer(src) {
    if (!src.startsWith('$$') && !src.startsWith('\\[')) return undefined;
    const t = mathToken(src);
    const rest = t && /^[ \t]*(?:\n|$)/.exec(src.slice(t.raw.length));
    return t && rest ? { ...t, raw: t.raw + rest[0] } : undefined;
  },
};

const mathInline: TokenizerExtension = {
  name: 'math',
  level: 'inline',
  start: (src) => src.match(/\$|\\[([]/)?.index,
  tokenizer: (src) => mathToken(src),
};

// No HTML blocks: by CommonMark a line that starts with a tag opens one that runs to the next
// blank line, and as HTML is shown as text, the Markdown under such a line was shown raw too (a
// compaction summary starts with a `<system-reminder>` line). The tags are inline HTML of a
// paragraph instead, shown as text, and the lines after them are Markdown.
const parser = (breaks: boolean) =>
  new Marked({
    gfm: true,
    breaks,
    extensions: [mathBlock, mathInline],
    tokenizer: { html: () => undefined },
  });
const messages = parser(true);
const files = parser(false);

/** GFM with single newlines as <br>, as chat messages are written, and formulas. */
export function parseMarkdown(src: string): Token[] {
  return messages.lexer(src);
}

/** The Markdown of a file, whose lines are wrapped at the width its author wrote at: a single
 *  newline is a space. */
function parseMarkdownFile(src: string): Token[] {
  const tokens = files.lexer(src);
  files.walkTokens(tokens, (t) => {
    if (t.type === 'text') t.text = t.text.replace(/\n/g, ' ');
  });
  return tokens;
}

function isMath(t: Token): t is Token & MathToken {
  return t.type === 'math';
}

/** Markdown `src` as one line of plain text: the words without their marks, blocks and line
 *  breaks as spaces (the peek of a folded line). */
export function markdownLine(src: string): string {
  let text: string;
  try {
    text = plain(parseMarkdown(src), ' ');
  } catch {
    text = src;
  }
  return text.replace(/\s+/g, ' ').trim();
}

/** Markdown `src` as plain text, its blocks apart by a blank line (a heading is a sentence of its
 *  own for a segmenter); the text itself when it does not parse. */
export function markdownText(src: string): string {
  try {
    return parseMarkdown(src)
      .map((tok) => plain([tok], ' ').trim())
      .filter(Boolean)
      .join('\n\n');
  } catch {
    return src;
  }
}

/** The words of `tokens` without their marks (a link and an image by their text, a task
 *  without its checkbox), joined by `sep`: a space between blocks, nothing between the pieces
 *  of one line. A line break, a list item and a table row stay lines. */
function plain(tokens: Token[] | undefined, sep: string): string {
  return (tokens ?? [])
    .map((tok): string => {
      if (isMath(tok)) return tok.raw;
      const t = tok as MarkedToken;
      switch (t.type) {
        case 'space':
        case 'def':
        case 'hr':
        case 'checkbox':
          return '';
        case 'br':
          return '\n';
        case 'list':
          return t.items.map((it) => plain(it.tokens, ' ')).join('\n');
        case 'blockquote':
          return plain(t.tokens, ' ');
        case 'table':
          return [t.header, ...t.rows].map((row) => row.map((c) => plain(c.tokens, '')).join(' ')).join('\n');
        case 'code':
        case 'codespan':
        case 'html':
          return t.text;
        default:
          return 'tokens' in t && t.tokens ? plain(t.tokens, '') : decodeEntities(t.text);
      }
    })
    .join(sep);
}

/** A reaction's mark on a piece of the text: the piece is `len` letters and digits from `at` of
 *  the text's key, placed by `placePiece` with `key` (the quote's letters and digits); `emoji` is
 *  the chip, `title` its tooltip. */
export interface TextMark {
  at: number;
  len: number;
  key: string;
  emoji: string;
  title: string;
}

/** A mark found in the text: the letters and digits `s` up to `e` (not including) are its piece. */
interface Placed {
  s: number;
  e: number;
  mark: TextMark;
}

/** Where each mark's piece is in `key`, the text's letters and digits. */
function placeMarks(marks: readonly TextMark[], key: string): Placed[] {
  const out: Placed[] = [];
  for (const mark of marks) {
    const at = placePiece(key, mark.at, mark.len, mark.key);
    if (at) out.push({ s: at[0], e: at[1], mark });
  }
  return out;
}

/** The chips of the reactions that end at one place. */
function chipGroup(marks: readonly TextMark[], key?: string | number) {
  return (
    <span key={key} class="rx-chips">
      {marks.map((m, i) => (
        <span key={i} class="rx-chip" title={m.title}>
          {m.emoji}
        </span>
      ))}
    </span>
  );
}

/** The count of letters and digits, which the traversal that builds the elements keeps as it goes;
 *  with `placed` it also cuts the text it passes at the marks. */
class Walk {
  /** The letters and digits passed. */
  n = 0;
  key = '';
  private readonly ends = new Map<number, TextMark[]>();
  constructor(
    private readonly placed: readonly Placed[] = [],
    private readonly collect = false,
  ) {
    for (const p of placed) this.ends.set(p.e - 1, [...(this.ends.get(p.e - 1) ?? []), p.mark]);
  }

  /** `text`, counted; cut at the marks into tinted pieces and the chips after the pieces' ends. */
  text(text: string): ComponentChildren {
    const chars = [...keyChars(text)];
    const from = this.n;
    this.n += chars.length;
    if (this.collect) for (const c of chars) this.key += c.ch;
    if (!this.placed.length || !text) return text;
    const to = this.n;
    // The tinted stretches of `text` (the characters between a piece's first and last letter or
    // digit, those in other text of the piece whole) and where chips stand.
    const tints: [number, number][] = [];
    for (const { s, e } of this.placed) {
      if (s >= to || e <= from) continue;
      const last = chars[e - 1 - from];
      tints.push([s >= from ? chars[s - from].at : 0, last ? last.at + last.len : text.length]);
    }
    const chips = new Map<number, TextMark[]>();
    for (let j = from; j < to; j++) {
      const marks = this.ends.get(j);
      if (marks) chips.set(chars[j - from].at + chars[j - from].len, marks);
    }
    if (!tints.length && !chips.size) return text;
    const cuts = [...new Set([0, text.length, ...tints.flat(), ...chips.keys()])].sort((a, b) => a - b);
    const out: ComponentChildren[] = [];
    for (let i = 0; i + 1 < cuts.length; i++) {
      const [a, b] = [cuts[i], cuts[i + 1]];
      const piece = text.slice(a, b);
      out.push(tints.some(([x, y]) => x <= a && b <= y) ? <span key={a} class="rx-tint">{piece}</span> : piece);
      const marks = chips.get(b);
      if (marks) out.push(chipGroup(marks, `c${b}`));
    }
    return out;
  }

  /** Counts `text` without tinting it (a code block), and gives the marks that end in it: their
   *  chips stand after the block. */
  skip(text: string): TextMark[] {
    const from = this.n;
    for (const c of keyChars(text)) {
      this.n++;
      if (this.collect) this.key += c.ch;
    }
    const out: TextMark[] = [];
    for (let j = from; j < this.n; j++) out.push(...(this.ends.get(j) ?? []));
    return out;
  }
}

/** Plain texts that make one text (the pieces of an owner's message between its quotes and links) with the
 *  marks whose piece is in it: tinted, the chips after each piece. The pieces are counted as one
 *  run of letters and digits, as the DOM walk counts the message, so a mark's `at` finds its
 *  place across them. `done` gets the marks placed, so the caller can put the others (a
 *  whole-message reaction, a piece in a quote) at the end. */
export function markPlainRun(texts: readonly string[], marks: readonly TextMark[], done: Set<TextMark>): ComponentChildren[] {
  const key = texts.map((t) => [...keyChars(t)].map((c) => c.ch).join('')).join('');
  const placed: Placed[] = [];
  for (const mark of marks) {
    if (done.has(mark) || !mark.key || !key.includes(mark.key)) continue;
    const at = placePiece(key, mark.at, mark.len, mark.key);
    if (!at) continue;
    placed.push({ s: at[0], e: at[1], mark });
    done.add(mark);
  }
  if (!placed.length) return [...texts];
  const walk = new Walk(placed);
  return texts.map((t) => walk.text(t));
}

/** One plain text (a thinking, a service line: everything `Plain` draws) with the marks whose piece
 *  is in it, as `markPlainRun`. */
export function markPlain(text: string, marks: readonly TextMark[], done: Set<TextMark>): ComponentChildren {
  return markPlainRun([text], marks, done)[0];
}

/** Plain text of an event that takes reactions, in an element of its own (`tag`): its text
 *  (`data-rx-text` `rxText`, the event's `seq`) with the `marks` on it tinted, the chips of those
 *  that are on no piece after it; `rxHolder`: the element is the event's holder too, as for
 *  `Markdown`. */
export function Plain({
  text,
  tag = 'div',
  class: cls,
  rxText,
  rxHolder,
  marks,
}: {
  text: string;
  tag?: 'div' | 'span';
  class?: string;
  rxText?: number;
  rxHolder?: boolean;
  marks?: readonly TextMark[];
}) {
  // A tag that is a variable: the two have the same attributes here.
  const Tag = tag as 'div';
  const done = new Set<TextMark>();
  return (
    <Tag class={cls} data-rx-text={rxText} data-rx-seq={rxHolder ? rxText : undefined}>
      {marks ? markPlain(text, marks, done) : text}
      {marks && markChips(marks.filter((m) => !done.has(m)))}
    </Tag>
  );
}

/** The chips of the marks on a block of code or arguments that is not cut into tinted pieces: in
 *  a line after it. */
export function ChipsLine({ marks }: { marks: readonly TextMark[] }) {
  return <div class="rx-chips-line">{chipGroup(marks)}</div>;
}

/** The chips of marks that stand on no piece of the text: after it. */
export function markChips(marks: readonly TextMark[]): ComponentChildren {
  return marks.length ? chipGroup(marks, 'rest') : null;
}

/** `text` as the walk counts it, if there is one. */
const leaf = (w: Walk | undefined, text: string): ComponentChildren => (w ? w.text(text) : text);

/** The letters and digits of what Markdown `src` shows as text, in the order it shows them: the
 *  key a mark's `at` counts in and its `key` is looked for in. */
export function markdownKey(src: string): string {
  return tokensKey(parseMarkdown(src));
}

function tokensKey(tokens: Token[]): string {
  const w = new Walk([], true);
  blocks(tokens, w);
  return w.key;
}

/** `tail` (a message's buttons) ends the text: inside its last block that holds a line of text,
 *  so that it stands at the end of the last line, else on a line of its own after the blocks.
 *  `marks`: the reactions on pieces of the text (SPEC 0.303). `rxText`: the `seq` of the event whose
 *  text this is, when it takes reactions: the text a piece is counted in (`data-rx-text`).
 *  `rxHolder`: this text is all there is of the event that takes the reaction (its own
 *  `data-rx-seq`), not a part of a larger element of the feed that is. `file`: the text is that of
 *  the file with this id, laid out as a file's (`parseMarkdownFile`); its reactions are told from
 *  the event's own by the id (`data-rx-file`). */
export function Markdown({
  text,
  class: cls,
  tail,
  marks,
  rxText,
  rxHolder,
  file,
}: {
  text: string;
  class?: string;
  tail?: ComponentChildren;
  marks?: readonly TextMark[];
  rxText?: number;
  rxHolder?: boolean;
  file?: string;
}) {
  const tokens = useMemo(() => {
    try {
      return file === undefined ? parseMarkdown(text) : parseMarkdownFile(text);
    } catch {
      return null;
    }
  }, [text, file === undefined]);
  // Found once per text and marks: the traversal that counts the text runs once more for it.
  const marked = marks?.map((m) => `${m.at}\0${m.len}\0${m.key}\0${m.emoji}\0${m.title}`).join('\n') ?? '';
  const placed = useMemo(() => (tokens && marks?.length ? placeMarks(marks, tokensKey(tokens)) : []), [tokens, marked]);
  // A mark on no piece found (an agent's reaction to the whole message, SPEC 0.311): its chip
  // ends the text, before the buttons.
  const loose = marks?.filter((m) => !m.key && m.len > 0) ?? [];
  if (loose.length) tail = [chipGroup(loose, 'loose'), tail];
  const name = cls ? `md ${cls}` : 'md';
  // The feed renders again on every streamed piece; a file's text runs to hundreds of KB.
  const body = useMemo(() => tokens && blocks(tokens, placed.length ? new Walk(placed) : undefined, tail), [tokens, placed, tail]);
  // The lexer never failed on any input tried, but a chat must not break on one message.
  if (!tokens)
    return (
      <div class={`${name} md-plain`} data-rx-text={rxText} data-rx-seq={rxHolder ? rxText : undefined} data-rx-file={file}>
        {text}
        {tail}
      </div>
    );
  return (
    <div class={name} data-rx-text={rxText} data-rx-seq={rxHolder ? rxText : undefined} data-rx-file={file}>
      {body}
    </div>
  );
}

const SAFE_PROTOCOLS = new Set(['http:', 'https:', 'mailto:']);

/** The URL to put into `href`, or null if it is not an absolute http, https or mailto URL. */
export function safeHref(href: string): string | null {
  try {
    const url = new URL(href);
    return SAFE_PROTOCOLS.has(url.protocol) ? url.href : null;
  } catch {
    return null;
  }
}

/** Blocks that end in a line of text: `tail` goes into the last of them. */
const TAILED = new Set(['paragraph', 'heading', 'text', 'list']);

/** The blocks of `tokens`. `tail` is put at the end of the last block that holds a line of text
 *  (a paragraph, a heading, a list's last item, recursively); when the last block is something
 *  else (a code block, a table, a rule, a quote, a formula) or there is none, on a line of its
 *  own after the blocks. */
function blocks(tokens: Token[], w: Walk | undefined, tail?: ComponentChildren): ComponentChildren[] {
  // A `def` shows nothing, as a blank line.
  let last = tail ? tokens.length - 1 : -1;
  while (last >= 0 && (tokens[last].type === 'space' || tokens[last].type === 'def')) last--;
  const out = tokens.map((t, i) =>
    isMath(t) ? <TeX key={i} token={t} /> : block(t as MarkedToken, i, w, i === last ? tail : undefined),
  );
  if (tail && (last < 0 || isMath(tokens[last]) || !TAILED.has(tokens[last].type))) {
    out.push(
      <div key="tail" class="msg-tail-line">
        {tail}
      </div>,
    );
  }
  return out;
}

function block(t: MarkedToken, key: number, w: Walk | undefined, tail?: ComponentChildren): ComponentChildren {
  switch (t.type) {
    case 'space':
    case 'def':
      return null;
    case 'heading': {
      const H = `h${Math.min(Math.max(t.depth, 1), 6)}` as 'h1';
      return (
        <H key={key}>
          {inline(t.tokens, w)}
          {tail}
        </H>
      );
    }
    case 'paragraph':
      return (
        <p key={key}>
          {inline(t.tokens, w)}
          {tail}
        </p>
      );
    case 'text':
      // Block text of a tight list item.
      return (
        <span key={key}>
          {t.tokens ? inline(t.tokens, w) : leaf(w, decodeEntities(t.text))}
          {tail}
        </span>
      );
    case 'code': {
      const lang = t.lang?.trim().split(/\s+/)[0] ?? '';
      const code = lang === 'mermaid' ? <Mermaid key={key} code={t.text} /> : <CodeBlock key={key} code={t.text} lang={lang} />;
      // What is in a code block is counted, not tinted; a chip of a piece that ends in it stands after it.
      const ends = w?.skip(t.text) ?? [];
      return ends.length ? (
        <Fragment key={key}>
          {code}
          <ChipsLine marks={ends} />
        </Fragment>
      ) : (
        code
      );
    }
    case 'blockquote':
      return <blockquote key={key}>{blocks(t.tokens, w)}</blockquote>;
    case 'list': {
      const items = t.items.map((it, i) => (
        <li key={i} class={it.task ? 'md-task' : undefined}>
          {blocks(it.tokens, w, i === t.items.length - 1 ? tail : undefined)}
        </li>
      ));
      if (!t.ordered) return <ul key={key}>{items}</ul>;
      return (
        <ol key={key} start={typeof t.start === 'number' && t.start !== 1 ? t.start : undefined}>
          {items}
        </ol>
      );
    }
    case 'table':
      return (
        <div key={key} class="md-table">
          <table>
            <thead>
              <tr>
                {t.header.map((c, i) => (
                  <th key={i} class={alignClass(c.align)}>
                    {inline(c.tokens, w)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {t.rows.map((row, r) => (
                <tr key={r}>
                  {row.map((c, i) => (
                    <td key={i} class={alignClass(c.align)}>
                      {inline(c.tokens, w)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    case 'hr':
      return <hr key={key} />;
    default:
      return inlineToken(t, key, w);
  }
}

function inline(tokens: Token[] | undefined, w: Walk | undefined): ComponentChildren[] {
  return (tokens ?? []).map((t, i) =>
    isMath(t) ? <TeX key={i} token={t} /> : inlineToken(t as MarkedToken, i, w),
  );
}

let temml: Promise<typeof import('temml').default> | undefined;

/** A formula: MathML once Temml has rendered it, else its source. Temml builds the nodes
 *  itself (no HTML is parsed) into an element Preact leaves empty; `trust` stays off, so
 *  `\href` and the like are errors. */
function TeX({ token }: { token: MathToken }) {
  const out = useRef<HTMLSpanElement>(null);
  const [state, setState] = useState<'source' | 'math'>('source');
  useEffect(() => {
    let live = true;
    setState('source');
    (temml ??= import('temml').then((m) => m.default)).then(
      (t) => {
        if (!live || !out.current) return;
        try {
          t.render(token.tex, out.current, { displayMode: token.display, throwOnError: true });
          setState('math');
        } catch {
          out.current.textContent = '';
        }
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [token.tex, token.display]);
  const cls = token.display ? 'md-math md-math-display' : 'md-math';
  return (
    <span class={cls}>
      {state === 'source' && <code class="md-math-src">{token.raw.trim()}</code>}
      <span ref={out} />
    </span>
  );
}

function inlineToken(t: MarkedToken, key: number, w: Walk | undefined): ComponentChildren {
  switch (t.type) {
    case 'text':
      return t.tokens ? <span key={key}>{inline(t.tokens, w)}</span> : leaf(w, decodeEntities(t.text));
    case 'escape':
      return leaf(w, decodeEntities(t.text));
    case 'strong':
      return <strong key={key}>{inline(t.tokens, w)}</strong>;
    case 'em':
      return <em key={key}>{inline(t.tokens, w)}</em>;
    case 'del':
      return <del key={key}>{inline(t.tokens, w)}</del>;
    case 'codespan': {
      const path = filePath(t.text);
      if (path) {
        return (
          <FilePath key={key} path={path} code>
            <code>{leaf(w, t.text)}</code>
          </FilePath>
        );
      }
      return <code key={key}>{leaf(w, t.text)}</code>;
    }
    case 'br':
      return <br key={key} />;
    case 'checkbox':
      return <input key={key} type="checkbox" class="md-checkbox" checked={t.checked} disabled />;
    case 'link': {
      const href = safeHref(t.href);
      if (!href) {
        // A file the agent names (SPEC 0.281): its text, the path copied or opened.
        const file = fileUrlPath(t.href);
        if (file) {
          return (
            <FilePath key={key} path={file}>
              {inline(t.tokens, w)}
            </FilePath>
          );
        }
        const path = filePath(t.href, true);
        if (path) {
          return (
            <FilePath key={key} path={path}>
              {inline(t.tokens, w)}
            </FilePath>
          );
        }
        // Another scheme: the text alone, never its URL.
        if (/^\s*[a-z][a-z0-9+.-]*:/i.test(t.href)) return <span key={key}>{inline(t.tokens, w)}</span>;
        return leaf(w, t.raw);
      }
      return (
        <a key={key} href={href} title={t.title ?? undefined} target="_blank" rel="noopener noreferrer">
          {inline(t.tokens, w)}
        </a>
      );
    }
    case 'image': {
      // Not loaded: the alt text and a link to the picture.
      const href = safeHref(t.href);
      return (
        <span key={key} class="md-image">
          <span class="md-image-alt">{leaf(w, decodeEntities(t.text) || 'image')}</span>{' '}
          {href ? (
            <a href={href} target="_blank" rel="noopener noreferrer">
              {leaf(w, t.href)}
            </a>
          ) : (
            leaf(w, t.href)
          )}
        </span>
      );
    }
    case 'html':
      return leaf(w, t.raw);
    default:
      // Block tokens never appear inline; anything unexpected is shown as its source.
      return leaf(w, (t as { raw?: string }).raw ?? '');
  }
}

function alignClass(align: Tokens.TableCell['align']): string | undefined {
  return align ? `align-${align}` : undefined;
}

const NAMED: Record<string, string> = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ' };

/** Character references in text: numeric ones and the few named ones people type. */
export function decodeEntities(s: string): string {
  if (!s.includes('&')) return s;
  return s.replace(/&(?:#(\d{1,7})|#[xX]([0-9a-fA-F]{1,6})|([a-zA-Z]+));/g, (m, dec, hex, name) => {
    if (name) return NAMED[name] ?? m;
    const cp = dec ? Number(dec) : parseInt(hex, 16);
    const bad = cp === 0 || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff);
    return String.fromCodePoint(bad ? 0xfffd : cp);
  });
}

/** A code block; `diff`/`patch` get coloured lines. `title` replaces the language label
 *  (an attached diff shows its file name), `extra` goes into the bar. `rxText`: the code is a text
 *  of the event at that `seq` that takes reactions (`data-rx-text`). `children` stand under the
 *  code; with `hideCode` they are shown instead of it, the code staying in the DOM (a diagram's
 *  source). `blockRef`: the block's element. */
export function CodeBlock({
  code,
  lang,
  title,
  extra,
  rxText,
  rows,
  copy = code,
  hideCode,
  blockRef,
  children,
}: {
  code: string;
  lang: string;
  title?: string;
  extra?: ComponentChildren;
  rxText?: number;
  /** The lines of `code`, a diff without file or hunk headers, numbered. */
  rows?: DiffRow[];
  /** What Copy gives, when it is not `code`. */
  copy?: string;
  hideCode?: boolean;
  blockRef?: Ref<HTMLDivElement>;
  children?: ComponentChildren;
}) {
  const diff = lang === 'diff' || lang === 'patch';
  // The numbers' column fits the longest of them.
  const digits = rows?.reduce((n, r) => Math.max(n, String(r.n ?? '').length), 0);
  return (
    <div ref={blockRef} class={diff ? `md-code md-code-diff${rows ? ' md-code-numbered' : ''}` : 'md-code'}>
      <div class="md-code-bar">
        <span class="md-code-lang">{title ?? lang}</span>
        {extra}
        <CopyButton text={copy} withText />
      </div>
      <pre data-rx-text={rxText} hidden={hideCode} style={rows && { '--nw': `${digits}ch` }}>
        <code>{rows ? numberedLines(rows) : diff ? diffLines(code) : code}</code>
      </pre>
      {children}
    </div>
  );
}

/** Class of a line of a unified diff, if it is marked. */
export function diffClass(line: string): string | undefined {
  if (line.startsWith('+++') || line.startsWith('---')) return 'diff-file';
  if (line.startsWith('@@')) return 'diff-hunk';
  if (line.startsWith('+')) return 'diff-add';
  if (line.startsWith('-')) return 'diff-del';
  return undefined;
}

function diffLines(code: string): ComponentChildren[] {
  const lines = code.split('\n');
  return lines.map((l, i) => {
    const end = i < lines.length - 1 ? '\n' : '';
    let cls = diffClass(l);
    // File headers come as a pair; a `---` or `+++` line alone removes `--…` or adds `++…`.
    const pair = l.startsWith('---') ? lines[i + 1]?.startsWith('+++') : lines[i - 1]?.startsWith('---');
    if (cls === 'diff-file' && !pair) cls = l.startsWith('-') ? 'diff-del' : 'diff-add';
    // The newline stays outside a marked line's inline block: inside it, it would end a line
    // of the block only, and the next line would follow the block on the same row.
    return cls ? (
      <Fragment key={i}>
        <span class={cls}>{l}</span>
        {end}
      </Fragment>
    ) : (
      `${l}${end}`
    );
  });
}

/** The lines of a patch's diff: every line a box that carries its number for CSS to draw, so the
 *  number is no text of the page: not selected, copied, quoted or counted by a reaction. */
function numberedLines(rows: DiffRow[]): ComponentChildren[] {
  return rows.map(({ text, n, gap }, i) => {
    const mark = text[0] === '+' ? ' diff-add' : text[0] === '-' ? ' diff-del' : text[0] === '\\' ? ' diff-note' : '';
    return (
      <Fragment key={i}>
        {gap && <span class="diff-gap" />}
        <span class={`diff-line${mark}`} data-n={n}>
          {text}
        </span>
        {i < rows.length - 1 ? '\n' : ''}
      </Fragment>
    );
  });
}

/** Extensions that make a bare name (no slash) look like a file. */
const FILE_EXT =
  /\.(rs|ts|tsx|js|jsx|mjs|cjs|json|jsonl|toml|ya?ml|md|txt|py|go|rb|java|kt|swift|c|h|cc|cpp|hpp|cs|sh|zsh|bash|sql|html?|css|scss|vue|svelte|lock|xml|proto|ini|cfg|conf|env|gradle|dart|lua|php|exs?|zig|nix|tf|csv|log|diff|patch|png|jpe?g|gif|svg|webp|pdf)$/i;

/** The path as written if `s` looks like a file of the working copy: `src/main.rs`,
 *  `./a/b/`, `/abs/x.ts`, `main.rs:42`, `src/a.ts:3:7`, `docs/x.md#L10`; otherwise null.
 *  URLs, text with spaces and bare words with an unknown extension are not paths.
 *  `relative`: absolute paths are not accepted either (link targets: `/api/...` is the hub). */
export function filePath(s: string, relative = false): string | null {
  const t = s.trim();
  if (!t || t.length > 300 || /\s/.test(t)) return null;
  const m = /^(.+?)(?::\d+(?::\d+)?|#L\d+(?:-L?\d+)?)?$/.exec(t);
  const path = m ? m[1] : t;
  if (/^[a-z][a-z0-9+.-]*:/i.test(path) || path.startsWith('//')) return null;
  if (relative && (path.startsWith('/') || path.startsWith('~'))) return null;
  if (!/^[\w.@+~/-]+$/.test(path) || !/[a-z]/i.test(path)) return null;
  const parts = path.replace(/^\.{0,2}\//, '').replace(/\/$/, '').split('/');
  if (parts.some((p) => !p || p === '.')) return null;
  if (path.includes('/')) return t;
  return FILE_EXT.test(path) && !path.startsWith('.') ? t : null;
}

/** The home folder of the machine the shown session's paths are on (`homeOf` of its folder):
 *  a `~/…` path opens in VS Code only with it. */
export const PathHome = createContext<string | undefined>(undefined);

/** A path in a message: a click copies it and says so; ⌘-click (Ctrl elsewhere) opens an
 *  absolute one in VS Code, at its line. In HQC.app a click opens an absolute path with its
 *  default program (or shows it in Finder) and a right click copies it. `code`: inline code,
 *  which keeps its look. */
function FilePath({ path, code, children }: { path: string; code?: boolean; children: ComponentChildren }) {
  const [note, setNote] = useState<string | null>(null);
  // The last right press copied the path (outside a selection): its menu is not shown.
  const rightCopied = useRef(false);
  const home = useContext(PathHome);
  const open = vscodeFileHref(path, home);
  const inApp = hasAppOpen();
  const local = inApp ? localPath(path, home) : null;
  useEffect(() => {
    if (note === null) return;
    const t = setTimeout(() => setNote(null), 1500);
    return () => clearTimeout(t);
  }, [note]);
  const copy = (doc: Document) =>
    copyText(path, doc).then(
      () => setNote('Copied'),
      () => setNote('Copy failed'),
    );
  const key = onMac() ? '⌘' : 'Ctrl';
  const title = !open
    ? `${path} · click to copy`
    : local
      ? `${path} · click to open, right-click to copy, ${key}-click to open in VS Code`
      : `${path} · click to copy, ${key}-click to open in VS Code`;
  return (
    <button
      type="button"
      class={code ? 'md-path md-path-code' : 'md-path'}
      title={title}
      data-open={open ?? undefined}
      onClick={(e) => {
        const doc = (e.currentTarget as HTMLElement).ownerDocument;
        if (open && (e.metaKey || e.ctrlKey)) {
          e.preventDefault();
          openExternal(open, doc);
          return;
        }
        if (local) {
          const reply = appOpen(local);
          if (reply) {
            reply.then(
              (r) => {
                if (r === 'missing') setNote('Not found on this Mac');
                else if (r === 'revealed') setNote('Shown in Finder');
                else if (r !== 'opened') setNote('Open failed');
              },
              () => setNote('Open failed'),
            );
            return;
          }
        }
        copy(doc);
      }}
      // The right click copies on the press: WebKit gives no clipboard to a `contextmenu`
      // handler (it is no user gesture there, writeText is refused), a press it does; the menu
      // that follows is then not shown. On a Mac Control-click is the same menu click: the press
      // is the left button with Control, and no `click` follows.
      onMouseDown={
        inApp
          ? (e) => {
              if (!(e.button === 2 || (e.button === 0 && e.ctrlKey && onMac()))) return;
              const button = e.currentTarget as HTMLElement;
              const doc = button.ownerDocument;
              // A click inside a selection keeps the chat's own menu for selected text: inside by
              // the point, as the chat decides (`Chat.tsx`), where the browser can tell it.
              const sel = doc.getSelection();
              const range = sel && !sel.isCollapsed && sel.rangeCount ? sel.getRangeAt(0) : null;
              const at = range ? doc.caretRangeFromPoint?.(e.clientX, e.clientY) : null;
              const inside = range
                ? at
                  ? range.isPointInRange(at.startContainer, at.startOffset)
                  : range.intersectsNode(button)
                : false;
              rightCopied.current = !inside;
              if (rightCopied.current) copy(doc);
            }
          : undefined
      }
      onContextMenu={
        inApp
          ? (e) => {
              if (!rightCopied.current) return;
              rightCopied.current = false;
              e.preventDefault();
            }
          : undefined
      }
    >
      {children}
      {note !== null && (
        <span class="md-path-note" role="status">
          {note}
        </span>
      )}
    </button>
  );
}

/** Opens `href` (a `vscode:` link) as the header's "Open in VS Code" does: the system hands it
 *  to the app, the page stays. */
function openExternal(href: string, doc: Document): void {
  const a = doc.createElement('a');
  a.href = href;
  a.click();
}

/** Puts `text` into the clipboard as is and says so for a moment; a function gives the text
 *  at the click. `withText`: the caption next to the icon (code blocks), otherwise the icon
 *  alone. `icon`: the result as an icon in the same button, which keeps its size (a message's
 *  buttons), not as a caption. */
export function CopyButton({
  text,
  label = 'Copy',
  withText,
  icon,
}: {
  text: string | (() => string);
  label?: string;
  withText?: boolean;
  icon?: boolean;
}) {
  const [state, setState] = useState<'idle' | 'done' | 'failed'>('idle');
  useEffect(() => {
    if (state === 'idle') return;
    const t = setTimeout(() => setState('idle'), 1500);
    return () => clearTimeout(t);
  }, [state]);
  const said = state === 'done' ? 'Copied' : state === 'failed' ? 'Copy failed' : label;
  return (
    <button
      type="button"
      class={`btn-copy ${(state === 'idle' || icon) && !withText ? 'btn-copy-idle' : ''} ${icon && state !== 'idle' ? `btn-copy-${state}` : ''}`}
      aria-label={icon ? said : label}
      title={icon ? said : label}
      onClick={(e) =>
        copyText(typeof text === 'function' ? text() : text, (e.currentTarget as HTMLElement).ownerDocument).then(
          () => setState('done'),
          () => setState('failed'),
        )
      }
    >
      {icon && state !== 'idle' ? (
        state === 'done' ? <IconCheck /> : <IconCross />
      ) : state === 'done' ? (
        'Copied'
      ) : state === 'failed' ? (
        'Copy failed'
      ) : (
        <>
          <IconCopy />
          {withText && label}
        </>
      )}
    </button>
  );
}
