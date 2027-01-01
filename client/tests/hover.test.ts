// The styles of `:hover` as the build serves them (hover.config.ts): a mouse's only, a finger's
// press on a touch screen. The app's own Vite config makes them here.

import { beforeAll, describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { preprocessCSS, resolveConfig } from 'vite';
import app from '../vite.config';

const ROOT = join(import.meta.dirname, '..');
const FILE = join(ROOT, 'src/styles.css');

/** The served styles without white space: the blocks of each media query, and what is outside. */
let css = '';
const block = (media: string, rule: string) => css.includes(`@media(hover:${media}){${rule}`);

beforeAll(async () => {
  const config = await resolveConfig({ ...app, root: ROOT, configFile: false }, 'build');
  const { code } = await preprocessCSS(readFileSync(FILE, 'utf8'), FILE, config);
  css = code.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\s+/g, '');
}, 30_000);

describe('hover styles', () => {
  it('a row of the phone lists is lit under a mouse, and under a finger only while it is held', () => {
    expect(block('hover', '.phone-project:hover{background:var(--row-hover)')).toBe(true);
    expect(block('none', '.phone-project:active{background:var(--row-hover)')).toBe(true);
  });

  it('no hover style is left for a touch screen', () => {
    const outside = css.replace(/@media\(hover:hover\)\{[^{}]*\{[^{}]*\}\}/g, '');
    expect(outside.match(/[^{}]*:hover[^{}]*\{/g)).toBeNull();
  });

  it("a rule's other selectors apply everywhere", () => {
    expect(css).toContain('}.session-row.is-menu{background:var(--row-hover)');
    expect(block('hover', '.session-row:hover{background:var(--row-hover)')).toBe(true);
  });
});
