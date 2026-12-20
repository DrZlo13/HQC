// T27: the desktop layout shrinks to the phone breakpoint without horizontal scrolling.
// happy-dom has no layout engine, so this checks the CSS rules that make it so; the widths
// themselves were checked in Chrome (docs/notes/t27-questions.md).

import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { LIST_WIDTH_MAX, LIST_WIDTH_MIN } from '../src/ui/SessionList';

const CSS = readFileSync(join(import.meta.dirname, '../src/styles.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const HOOKS = readFileSync(join(import.meta.dirname, '../src/ui/hooks.ts'), 'utf8');

/** The declarations of the rule whose selector list is exactly `selector`. */
function rule(selector: string): Record<string, string> {
  for (const m of CSS.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const sels = m[1].split(',').map((s) => s.trim());
    if (sels.join(', ') !== selector) continue;
    return Object.fromEntries(
      m[2]
        .split(';')
        .map((d) => d.split(':'))
        .filter((d) => d.length >= 2)
        .map(([k, ...v]) => [k.trim(), v.join(':').trim()]),
    );
  }
  throw new Error(`no rule ${selector}`);
}

describe('the permission card', () => {
  it('shows the arguments of a call in a frame that scrolls when it is tall', () => {
    expect(rule('.perm-what pre, .perm-args pre')['max-height']).toBe('240px');
    expect(rule('.perm-what pre, .perm-args pre')['overflow-y']).toBe('auto');
  });
});

describe('layout widths', () => {
  it('the chat column has no minimum and the session column narrows with the window', () => {
    // T49: project bar 72px, sidebar 280-310px unless its edge was dragged (`--list-w`), and
    // never wider than leaves the chat 300px.
    const cols = rule('.layout')['grid-template-columns'];
    expect(cols).toBe('72px min(var(--list-w, clamp(280px, 25vw, 310px)), calc(100vw - 372px)) minmax(0, 1fr)');
    expect(rule('.sidebar, .main')['min-width']).toBe('0');
    // At the breakpoint the rail and the sessions leave the chat more than half the window.
    const breakpoint = Number(/max-width: (\d+)px/.exec(HOOKS)![1]) + 1;
    expect(breakpoint).toBe(900);
    expect(72 + Math.max(280, breakpoint / 4)).toBeLessThan(breakpoint / 2);
    // In the Compact look the bar is as wide as the longest name, at most
    // 320px: a choice of the user, which leaves the chat at least 300px at the breakpoint.
    const named = rule(':root.rail-names .layout')['grid-template-columns'];
    expect(named).toBe('auto min(var(--list-w, clamp(280px, 25vw, 310px)), calc(100vw - 620px)) minmax(0, 1fr)');
    expect(rule(':root.rail-names .rail')['max-width']).toBe('320px');
    expect(breakpoint - 320 - Math.max(280, breakpoint / 4)).toBe(300);

    // The session column as the grid sizes it, for a window `vw` px wide and a dragged width
    // (the grip's whole range) or none: the chat keeps 300px with either bar, the default
    // column stays as it was.
    const column = (template: string, vw: number, dragged?: number) => {
      const reserve = Number(/calc\(100vw - (\d+)px\)/.exec(template)![1]);
      return Math.min(dragged ?? Math.min(310, Math.max(280, vw / 4)), vw - reserve);
    };
    for (const vw of [breakpoint, 1000, 1280, 1920]) {
      for (const dragged of [undefined, LIST_WIDTH_MIN, 400, LIST_WIDTH_MAX]) {
        expect(vw - 72 - column(cols, vw, dragged), `${vw} ${dragged}`).toBeGreaterThanOrEqual(300);
        expect(vw - 320 - column(named, vw, dragged), `names ${vw} ${dragged}`).toBeGreaterThanOrEqual(300);
      }
      expect(column(cols, vw)).toBe(Math.min(310, Math.max(280, vw / 4)));
      expect(column(named, vw)).toBe(Math.min(310, Math.max(280, vw / 4)));
    }
    // The column's grip sits on the grid, out of the column's clipped box.
    expect(rule('.layout')['position']).toBe('relative');
    expect(rule('.col-grip')['position']).toBe('absolute');
    expect(rule('.col-grip')['grid-column']).toBe('2 / 3');
  });

  it('no fixed width, minimum width or flex basis of 300px or more anywhere', () => {
    const wide = [...CSS.matchAll(/(?:^|[;{\s])((?:min-)?width|flex-basis|flex)\s*:\s*([^;}]*)/g)]
      .filter(([, , v]) => [...v.matchAll(/(\d+)px/g)].some(([, n]) => Number(n) >= 300))
      .map(([, k, v]) => `${k}: ${v}`);
    // `max-width` (the 780px feed) caps, it does not push; it is not matched.
    expect(wide).toEqual([]);
  });

  it('long code and wide tables scroll inside themselves', () => {
    expect(rule('.md-code pre')['overflow-x']).toBe('auto');
    expect(rule('.md-code pre')['white-space']).toBe('pre');
    expect(rule('.md-code')['overflow']).toBe('hidden');
    expect(rule('.md-table')['overflow-x']).toBe('auto');
    expect(rule('.md-table th, .md-table td')['overflow-wrap']).toBe('normal');
    expect(rule('.pre')['overflow']).toBe('auto');
    // An attached diff's lines stop at an image's height and scroll inside its block.
    const diff = rule('.attachment-kind-diff .md-code pre');
    expect([diff['max-height'], diff['overflow-y']]).toEqual(['360px', 'auto']);
    expect(rule('.attachment-image img')['max-height']).toBe('360px');
    // SPEC 0.199: an option's preview is never wrapped and its question does not grow with it.
    expect(rule('.choice-preview')['white-space']).toBe('pre');
    expect(rule('.choice-preview')['overflow-x']).toBe('auto');
    expect(rule('.question-previews')['min-width']).toBe('0');
    expect(rule('.timeline')['overflow-y']).toBe('auto');
  });

  it("the user's message keeps its line breaks", () => {
    expect(rule('.msg-text')['white-space']).toBe('pre-wrap');
  });

  it("a chat header's meta row is one line: the address of \"started by\" and the folder give way to an ellipsis", () => {
    const meta = rule('.chat-meta');
    expect([meta['flex-wrap'], meta['white-space'], meta['overflow']]).toEqual(['nowrap', 'nowrap', 'clip']);
    for (const sel of ['.chat-spawned', '.chat-path .mono']) {
      expect([rule(sel)['min-width'], rule(sel)['overflow'], rule(sel)['text-overflow']], sel).toEqual(['0', 'clip', 'ellipsis']);
    }
    // At its narrowest the folder holds its copy and VS Code buttons: it does not run onto the "/"
    // after it.
    expect(rule('.chat-path')['min-width']).toBe('56px');
    // The copy button neither gives way nor grows with "Copied".
    expect([rule('.chat-path .btn-copy')['flex'], rule('.chat-path .btn-copy')['height']]).toEqual(['none', '24px']);
    expect(rule('.chat-spawned a:focus-visible, .chat-path .btn-copy:focus-visible')['outline-offset']).toBe('-2px');
  });

  it('a phone leaves "started", "finished", the "background" chip, the word "tokens" and the tool calls off a subagent\'s cards and rows', () => {
    // Checked in Chromium and WebKit at 390px (SPEC 0.205); render.test.tsx and chat.test.tsx
    // check what stands in these elements.
    expect(
      rule('.layout-phone .subagent-verb, .layout-phone .subagent-chip, .layout-phone .stats-word, .layout-phone .stats-tools')[
        'display'
      ],
    ).toBe('none');
  });

  it("an opened start card says on a phone the background its head leaves out there, and only there", () => {
    // render.test.tsx checks what stands in these elements.
    expect(rule('.subagent-args-type, .subagent-args-lone, .subagent-args-bg, .subagent-args-phone')['display']).toBe('none');
    expect(rule('.layout-phone .subagent-args-bg')['display']).toBe('inline');
    expect(rule('.layout-phone .subagent-args-phone')['display']).toBe('block');
  });

  it("a phone's chat header: the buttons on the title's line, then the state's line and the pills' line with \"started by\", each as wide as the header", () => {
    // Checked in Chromium at 390 px in both looks: the state and the pills at their full text,
    // the title cut only at the first button, the address only at the header's edge.
    const head = rule('.chat-phone .chat-head:has(> .chat-head-top)');
    expect([head['flex-direction'], head['align-items'], head['gap'], head['padding']]).toEqual(['column', 'stretch', '4px', '12px 4px']);
    // Line 1 is the title's height; the buttons, centred on it, overflow into the padding.
    const top = rule('.chat-head-top');
    expect([top['display'], top['align-items'], top['height'], top['position']]).toEqual(['flex', 'center', '20.8px', 'relative']);
    expect([rule('.chat-head-top > .chat-title')['flex'], rule('.chat-head-top > .chat-title')['min-width']]).toEqual(['1', '0']);
    expect(rule('.chat-phone .chat-head > .chat-meta, .chat-phone .chat-head > .chat-pills, .chat-phone .chat-head > .chat-room-agents')['padding-left']).toBe('46px');
    const compact = rule(':root.list-compact .chat-phone .chat-head:has(> .chat-head-top)');
    expect([compact['gap'], compact['padding']]).toEqual(['3px', '9px 4px']);
    expect(rule(':root.list-compact .chat-head-top')['height']).toBe('19px');
    // The pills' line: a pill gives way only past the address, to an ellipsis of its words.
    const line = rule('.chat-pills');
    expect([line['display'], line['flex-wrap'], line['overflow'], line['min-width'], line['white-space']]).toEqual(['flex', 'nowrap', 'clip', '0', 'nowrap']);
    const pill = rule('.chat-pills > .btn-mode-pill, .chat-pills > .btn-model-pill');
    expect([pill['flex'], pill['min-width']]).toEqual(['0 1 auto', '3em']);
    expect([rule('.pill-text')['min-width'], rule('.pill-text')['text-overflow']]).toEqual(['0', 'ellipsis']);
    // "started by" keeps its words; the address takes the room left, up to its width, and ends
    // in an ellipsis when that is short, which stays even when the pills take the whole line.
    expect(rule('.chat-pills > .chat-spawned')['display']).toBe('contents');
    const address = rule('.chat-pills > .chat-spawned a');
    expect([address['flex'], address['min-width'], address['max-width'], address['overflow'], address['text-overflow']]).toEqual([
      '1 1 0',
      '1.2em',
      'max-content',
      'clip',
      'ellipsis',
    ]);
    // In Spacious the computer's 22 px, in Compact 20 px, still round.
    expect(rule('.btn-mode-pill, .btn-model-pill')['height']).toBe('22px');
    const pills = rule(':root.list-compact .chat-phone .btn-mode-pill, :root.list-compact .chat-phone .btn-model-pill');
    expect([pills['height'], pills['border-radius']]).toEqual(['20px', '10px']);
  });

  it("the lists of Settings stand across the page, as the project settings' quick messages", () => {
    // Other pages' bodies line their parts up at their own width (`align-items: flex-start`).
    expect(rule('.page-body')['align-items']).toBe('flex-start');
    expect(rule('.page-body.settings-body')['align-items']).toBe('stretch');
  });

  it("an option's box keeps its 18px beside a long description, the Other field takes the rest", () => {
    expect(rule('.choice input')['flex']).toBe('none');
    expect(rule('.choice-other .input')['flex']).toBe('1');
  });

  it("an answered request's row on a phone wraps the button instead of squeezing the command to nothing", () => {
    // Checked in Chromium and WebKit at 390px: the command ~110px wide, the button on a line of
    // its own inside the row (before: the command 0px, the button 56px past the row).
    expect(rule('.perm-done-row')['flex-wrap']).toBe('wrap');
    expect(rule('.perm-done-what')['flex']).toBe('1 1 4em');
    expect(rule('.perm-done-what')['max-width']).toBe('max-content');
    expect(rule('.perm-done-outcome')['min-width']).toBe('0');
    expect(rule('.perm-done-row .btn-link')['margin-left']).toBe('auto');
  });

  it("a subagent's end card keeps its head inside the card on a phone: the spending cuts first, the task keeps the room", () => {
    // Checked in Chromium and WebKit at 393px on a real end card ("32.7k tokens · 5 tools ·
    // 12s"): before, the task was 0px and the head ran past the card; a card with "367.6k tokens
    // · 265 tools · 1h 17m 22s" made the feed scroll sideways.
    const stats = rule('.subagent-head .subagent-stats');
    expect([stats['flex'], stats['min-width'], stats['overflow'], stats['text-overflow']]).toEqual([
      '0 1000 auto',
      '0',
      'hidden',
      'ellipsis',
    ]);
    const task = rule('.subagent-task');
    expect([task['flex'], task['min-width'], task['overflow']]).toEqual(['0 1 auto', '0', 'hidden']);
  });

  it('a "Background task ·" line keeps inside the feed on a phone: its spending is cut where it does not fit beside the label', () => {
    // The text takes only the room left (a basis of 0); the label stays whole.
    expect(rule('.fold-peek')['flex']).toBe('1');
    expect(rule('.fold-label')['flex']).toBe('none');
    const stats = rule('.fold-stats');
    expect([stats['flex'], stats['min-width'], stats['overflow'], stats['text-overflow']]).toEqual([
      '0 1 auto',
      '0',
      'hidden',
      'ellipsis',
    ]);
  });

  it("a screen reader's word keeps inside the feed: it stands at its containing block's corner, not past the cut of its line", () => {
    // Checked in Chromium and WebKit (iOS Safari) at 375 and 402px on a session whose Tasks
    // heads run five "deleted:" tasks into one line: the feed was 2748px and moved sideways
    // under a swipe; with the corner it is as wide as the window.
    const hidden = rule('.visually-hidden');
    expect([hidden['position'], hidden['top'], hidden['left']]).toEqual(['absolute', '0', '0']);
  });

  it("a call's line and its result share one line, the result three parts to the line's one; a thinking line is one line", () => {
    // Checked in Chromium and WebKit at 1280 and 390px: one line each, the arguments ~25% when
    // both are long, the time and the mark at the right edge.
    const text = rule('.tool-text');
    expect([text['flex'], text['min-width'], text['display']]).toEqual(['1', '0', 'flex']);
    const line = rule('.tool-group-head > .tool-peek.mono, .tool-line');
    expect([line['flex'], line['max-width']]).toEqual(['1 1 0', 'max-content']);
    const result = rule('.tool-result');
    expect([result['flex'], result['min-width'], result['max-width']]).toEqual(['3 1 0', '0', 'max-content']);
    expect([result['white-space'], result['overflow'], result['text-overflow']]).toEqual(['nowrap', 'hidden', 'ellipsis']);
    expect(rule('.tool-line:empty')['display']).toBe('none');
    const think = rule('.thinking-peek');
    expect([think['min-width'], think['white-space'], think['overflow'], think['text-overflow']]).toEqual([
      '0',
      'nowrap',
      'hidden',
      'ellipsis',
    ]);
  });

  it("a message's images stand in one row while they fit, any other file keeps a row of its own", () => {
    for (const box of ['.attachments', '.relay-files']) {
      expect(rule(box)['flex-wrap'], box).toBe('wrap');
      expect(rule(box)['flex-direction'], box).toBeUndefined();
    }
    expect(rule('.attachments > .attachment')['flex']).toBe('1 1 100%');
    expect(rule('.relay-files > *')['flex']).toBe('1 1 100%');
    // Two classes, as `.attachments > .attachment`, and after it: it wins for an image.
    expect(rule('.attachments > .attachment-kind-image, .relay-files > .attachment-kind-image')['flex']).toBe('0 1 auto');
    expect(CSS.indexOf('.attachments > .attachment-kind-image')).toBeGreaterThan(CSS.indexOf('.attachments > .attachment {'));
  });

  it("a room's agents in its header are one line, each name giving way to its state, and its agent's menu is the window's width less the gutter, up to 560px", () => {
    // The line's height is checked in Chromium and WebKit by chat-head.browser.test.tsx; the menu
    // is not checked in a browser.
    expect([rule('.chat-room-agents')['flex-wrap'], rule('.chat-room-agents')['overflow']]).toEqual(['nowrap', 'clip']);
    expect(rule('.chat-room-agent')['grid-template-columns']).toBe('minmax(0, auto) auto');
    expect([rule('.menu-agent')['width'], rule('.menu-agent')['max-width']]).toEqual(['calc(100vw - 32px)', '560px']);
    expect([rule('.room-prompt')['resize'], rule('.room-prompt')['max-height']]).toEqual(['vertical', '45vh']);
  });

  it("a menu and the layer under it start no text selection or browser menu; a field in a menu still does", () => {
    // A phone row's menu opens under the finger of the long press; on an iPhone the press went
    // on into the browser's own selection of the page. Not checkable outside iOS.
    const menu = rule('.menu-scrim, .menu.ctx-menu');
    expect([menu['-webkit-user-select'], menu['user-select'], menu['-webkit-touch-callout']]).toEqual(['none', 'none', 'none']);
    const field = rule('.ctx-menu input, .ctx-menu textarea');
    expect([field['-webkit-user-select'], field['user-select']]).toEqual(['text', 'text']);
  });

  it("a dot has a width as well as a flex basis: Safari sizes a project's running mark by its items' widths", () => {
    expect([rule('.dot')['flex'], rule('.dot')['width']]).toEqual(['0 0 8px', '8px']);
    for (const sel of ['.sessions-phone .dot', '.preview-row .dot']) {
      expect(rule(sel)['width']).toBe(rule(sel)['flex-basis']);
    }
  });

  it("the stripe around a working project is a turning layer, not a gradient repainted on every frame", () => {
    // The gradient's angle as an animated custom property made WebKit resolve and repaint the
    // page on every frame; a transform runs on the stripe's own layer.
    expect(rule('.rail-run')['animation']).toBeUndefined();
    expect(rule('.rail-run')['overflow']).toBe('hidden');
    expect(rule('.rail-run::before')['animation']).toBe('rail-run 18s linear infinite');
    expect(rule('.rail-run::before')['background']).toBe('conic-gradient(transparent 0deg 220deg, var(--text2) 360deg)');
    const frames = /@keyframes rail-run\s*\{([\s\S]*?\})\s*\}/.exec(CSS)![1];
    expect(frames.replace(/\s+/g, ' ').trim()).toBe('to { transform: rotate(360deg); }');
  });

  it("a phone's workers line is its own height in both looks, under the home indicator's room, and the floating button stands on it", () => {
    // `:root.list-compact .wline` (42px) would win over `.sessions-phone .wline` without a height of its own.
    const height = 'calc(var(--wline-h) + env(safe-area-inset-bottom))';
    expect(rule('.sessions-phone .wline')['height']).toBe(height);
    expect(rule(':root.list-compact .sessions-phone .wline')['height']).toBe(height);
    expect(rule('.phone-new-session')['bottom']).toBe('calc(var(--wline-h) + env(safe-area-inset-bottom) + 16px)');
  });
});

describe('notes and spinners', () => {
  it('stands the empty feed\'s note in its middle, and a centred "Loading…" spinner over the word', () => {
    expect(rule('.feed:has(> .feed-note)')['min-height']).toBe('100%');
    const note = rule('.feed-note');
    expect([note['flex'], note['align-items'], note['justify-content']]).toEqual(['1', 'center', 'center']);
    expect(rule('.loading-center')['flex-direction']).toBe('column');
    expect(rule('.spinner')['animation']).toBe('spin 0.8s linear infinite');
    // In a line the spinner is as tall as the text; centred, 20 px.
    expect([rule('.spinner')['width'], rule('.loading-center .spinner')['width']]).toEqual(['1em', '20px']);
  });
});

describe('the image viewer on a phone', () => {
  it('is moved by script alone: the page neither pans nor zooms on it', () => {
    expect(rule('.modal-phone .viewer-image')['touch-action']).toBe('none');
    // The used touch-action goes back to auto at a scroller: the block of the image has its own.
    const body = rule('.modal-phone .viewer-image .viewer-body');
    expect([body['touch-action'], body['overflow']]).toEqual(['none', 'hidden']);
  });
});

describe('a message swiped to the left', () => {
  it('keeps the vertical scroll to the browser and the horizontal to the swipe, and goes back by a transition', () => {
    expect(rule('.feed-block.feed-swipe')['touch-action']).toBe('pan-y pinch-zoom');
    expect(rule('.feed-block.feed-swipe').transition).toContain('transform');
    expect(rule('.feed-block.is-swiping').transition).toBe('none');
    expect(rule('.feed-swipe-icon').display).toBe('none');
  });
});

describe("the owner's quote", () => {
  it('keeps its line breaks above the time too, outside the text whose pre-wrap keeps them', () => {
    expect(rule('.msg-text')['white-space']).toBe('pre-wrap');
    expect(rule('.msg-quote')['white-space']).toBe('pre-wrap');
  });
});
