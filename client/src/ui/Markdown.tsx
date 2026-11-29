// Markdown of message texts (T11): marked's lexer gives tokens, this file turns them into
// Preact elements. Nothing is ever parsed as HTML: raw HTML in the source is shown as
// text, links are made only for http, https and mailto, images are not loaded; a link of
// another scheme is its text.
// Paths of files in the working copy (a relative link, or inline code like
// `src/main.rs:42`) are buttons that copy the path (T16); an absolute one (also `~/…` when the
// session's home is known, and a `file://` link) opens in VS Code with ⌘/Ctrl (SPEC 0.281).
// Code blocks marked `diff` or `patch` colour added and removed lines.
// TeX between `$$…$$`, `\[…\]` (display) or `$…$`, `\(…\)` (inline) becomes MathML by
// Temml, loaded on the first formula; until then, and if it fails, the source is shown.

import { Marked, type MarkedToken, type Token, type TokenizerExtension, type Tokens } from 'marked';
import { Fragment, createContext, type ComponentChildren } from 'preact';
import { useContext, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { copyText } from '../clipboard';
import { onMac } from '../keys';
import { fileUrlPath, vscodeFileHref } from './vscode';
import { IconCheck, IconCopy, IconCross } from './icons';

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
const marked = new Marked({
  gfm: true,
  breaks: true,
  extensions: [mathBlock, mathInline],
  tokenizer: { html: () => undefined },
});

/** GFM with single newlines as <br>, as chat messages are written, and formulas. */
export function parseMarkdown(src: string): Token[] {
  return marked.lexer(src);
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

/** `tail` (a message's buttons) ends the text: inside its last block that holds a line of text,
 *  so that it stands at the end of the last line, else on a line of its own after the blocks. */
export function Markdown({ text, class: cls, tail }: { text: string; class?: string; tail?: ComponentChildren }) {
  const tokens = useMemo(() => {
    try {
      return parseMarkdown(text);
    } catch {
      return null;
    }
  }, [text]);
  const name = cls ? `md ${cls}` : 'md';
  // The lexer never failed on any input tried, but a chat must not break on one message.
  if (!tokens)
    return (
      <div class={`${name} md-plain`}>
        {text}
        {tail}
      </div>
    );
  return <div class={name}>{blocks(tokens, tail)}</div>;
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
function blocks(tokens: Token[], tail?: ComponentChildren): ComponentChildren[] {
  // A `def` shows nothing, as a blank line.
  let last = tail ? tokens.length - 1 : -1;
  while (last >= 0 && (tokens[last].type === 'space' || tokens[last].type === 'def')) last--;
  const out = tokens.map((t, i) =>
    isMath(t) ? <TeX key={i} token={t} /> : block(t as MarkedToken, i, i === last ? tail : undefined),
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

function block(t: MarkedToken, key: number, tail?: ComponentChildren): ComponentChildren {
  switch (t.type) {
    case 'space':
    case 'def':
      return null;
    case 'heading': {
      const H = `h${Math.min(Math.max(t.depth, 1), 6)}` as 'h1';
      return (
        <H key={key}>
          {inline(t.tokens)}
          {tail}
        </H>
      );
    }
    case 'paragraph':
      return (
        <p key={key}>
          {inline(t.tokens)}
          {tail}
        </p>
      );
    case 'text':
      // Block text of a tight list item.
      return (
        <span key={key}>
          {t.tokens ? inline(t.tokens) : decodeEntities(t.text)}
          {tail}
        </span>
      );
    case 'code':
      return <CodeBlock key={key} code={t.text} lang={t.lang?.trim().split(/\s+/)[0] ?? ''} />;
    case 'blockquote':
      return <blockquote key={key}>{blocks(t.tokens)}</blockquote>;
    case 'list': {
      const items = t.items.map((it, i) => (
        <li key={i} class={it.task ? 'md-task' : undefined}>
          {blocks(it.tokens, i === t.items.length - 1 ? tail : undefined)}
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
                    {inline(c.tokens)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {t.rows.map((row, r) => (
                <tr key={r}>
                  {row.map((c, i) => (
                    <td key={i} class={alignClass(c.align)}>
                      {inline(c.tokens)}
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
      return inlineToken(t, key);
  }
}

function inline(tokens: Token[] | undefined): ComponentChildren[] {
  return (tokens ?? []).map((t, i) =>
    isMath(t) ? <TeX key={i} token={t} /> : inlineToken(t as MarkedToken, i),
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

function inlineToken(t: MarkedToken, key: number): ComponentChildren {
  switch (t.type) {
    case 'text':
      return t.tokens ? <span key={key}>{inline(t.tokens)}</span> : decodeEntities(t.text);
    case 'escape':
      return decodeEntities(t.text);
    case 'strong':
      return <strong key={key}>{inline(t.tokens)}</strong>;
    case 'em':
      return <em key={key}>{inline(t.tokens)}</em>;
    case 'del':
      return <del key={key}>{inline(t.tokens)}</del>;
    case 'codespan': {
      const path = filePath(t.text);
      if (path) {
        return (
          <FilePath key={key} path={path} code>
            <code>{t.text}</code>
          </FilePath>
        );
      }
      return <code key={key}>{t.text}</code>;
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
              {inline(t.tokens)}
            </FilePath>
          );
        }
        const path = filePath(t.href, true);
        if (path) {
          return (
            <FilePath key={key} path={path}>
              {inline(t.tokens)}
            </FilePath>
          );
        }
        // Another scheme: the text alone, never its URL.
        if (/^\s*[a-z][a-z0-9+.-]*:/i.test(t.href)) return <span key={key}>{inline(t.tokens)}</span>;
        return t.raw;
      }
      return (
        <a key={key} href={href} title={t.title ?? undefined} target="_blank" rel="noopener noreferrer">
          {inline(t.tokens)}
        </a>
      );
    }
    case 'image': {
      // Not loaded: the alt text and a link to the picture.
      const href = safeHref(t.href);
      return (
        <span key={key} class="md-image">
          <span class="md-image-alt">{decodeEntities(t.text) || 'image'}</span>{' '}
          {href ? (
            <a href={href} target="_blank" rel="noopener noreferrer">
              {t.href}
            </a>
          ) : (
            t.href
          )}
        </span>
      );
    }
    case 'html':
      return t.raw;
    default:
      // Block tokens never appear inline; anything unexpected is shown as its source.
      return (t as { raw?: string }).raw ?? '';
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
 *  (an attached diff shows its file name), `extra` goes into the bar. */
export function CodeBlock({
  code,
  lang,
  title,
  extra,
}: {
  code: string;
  lang: string;
  title?: string;
  extra?: ComponentChildren;
}) {
  const diff = lang === 'diff' || lang === 'patch';
  return (
    <div class={diff ? 'md-code md-code-diff' : 'md-code'}>
      <div class="md-code-bar">
        <span class="md-code-lang">{title ?? lang}</span>
        {extra}
        <CopyButton text={code} withText />
      </div>
      <pre>
        <code>{diff ? diffLines(code) : code}</code>
      </pre>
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
 *  absolute one in VS Code, at its line. `code`: inline code, which keeps its look. */
function FilePath({ path, code, children }: { path: string; code?: boolean; children: ComponentChildren }) {
  const [state, setState] = useState<'idle' | 'done' | 'failed'>('idle');
  const open = vscodeFileHref(path, useContext(PathHome));
  useEffect(() => {
    if (state === 'idle') return;
    const t = setTimeout(() => setState('idle'), 1500);
    return () => clearTimeout(t);
  }, [state]);
  return (
    <button
      type="button"
      class={code ? 'md-path md-path-code' : 'md-path'}
      title={open ? `${path} · click to copy, ${onMac() ? '⌘' : 'Ctrl'}-click to open in VS Code` : `${path} · click to copy`}
      data-open={open ?? undefined}
      onClick={(e) => {
        const doc = (e.currentTarget as HTMLElement).ownerDocument;
        if (open && (e.metaKey || e.ctrlKey)) {
          e.preventDefault();
          openExternal(open, doc);
          return;
        }
        copyText(path, doc).then(
          () => setState('done'),
          () => setState('failed'),
        );
      }}
    >
      {children}
      {state !== 'idle' && (
        <span class="md-path-note" role="status">
          {state === 'done' ? 'Copied' : 'Copy failed'}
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
