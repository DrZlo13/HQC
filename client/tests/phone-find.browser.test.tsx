// The project search of a phone's first screen starts out of sight: the list is scrolled past
// the field, and pulling it down shows it. Measured in a real browser, Chromium and WebKit
// (`npm run test:browser`; happy-dom has no layout and no scrolling).

import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { AppState } from '../src/app';
import type { Api } from '../src/api';
import type { Project } from '../src/proto';
import { applyTheme } from '../src/theme';
import type { HubSocket } from '../src/ws';
import { PhoneHome } from '../src/ui/PhoneHome';
import '../src/styles.css';

let root: HTMLElement | undefined;

beforeAll(async () => {
  applyTheme(document.documentElement, 'teal', 'warm');
  await Promise.all(['400', '500', '600'].map((w) => document.fonts.load(`${w} 16px Inter`, 'Aя')));
});

afterEach(() => {
  if (root) render(null, root);
  root?.remove();
  root = undefined;
  localStorage.clear();
});

const frames = () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))));

const project = (i: number): Project => ({
  id: `p${i}`,
  name: `project-${String(i).padStart(2, '0')}`,
  slug: `project-${i}`,
  description: '',
  is_personal: false,
  color: 'blue',
  quick_messages: [],
  created_at: '2026-10-20T10:00:00Z',
});

/** The first screen on a phone with `count` projects. */
async function openPhone(count: number) {
  await page.viewport(390, 844);
  root = document.createElement('div');
  root.style.cssText = 'height: 100vh; display: flex; flex-direction: column;';
  document.body.appendChild(root);
  const app = new AppState({} as unknown as Api, { onState: () => () => {} } as unknown as HubSocket);
  const add = (from: number, to: number) => {
    for (let i = from; i < to; i++) app.projects.set(`p${i}`, project(i));
  };
  add(0, count);
  await act(async () => render(<PhoneHome app={app} />, root!));
  await frames();
  // Projects that arrive later, as the hub's lists do.
  const arrive = async (to: number) => {
    add(count, to);
    await act(async () => app.setDevice({}));
    await frames();
  };
  const scroller = root.querySelector<HTMLElement>('.session-scroll')!;
  const field = root.querySelector<HTMLElement>('.phone-find')!;
  return { arrive, scroller, field };
}

describe('the project search on a phone', () => {
  it('is above the scroll container\'s visible top, the list starting right under it', async () => {
    const { scroller, field } = await openPhone(20);
    const top = scroller.getBoundingClientRect().top;
    expect(scroller.scrollTop).toBeGreaterThan(0);
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(top + 0.5);
    const group = scroller.querySelector<HTMLElement>('.session-group')!;
    expect(Math.abs(group.getBoundingClientRect().top - top)).toBeLessThan(1);
  });

  it('shows when the list is pulled down to its top', async () => {
    const { scroller, field } = await openPhone(20);
    scroller.scrollTop = 0;
    await frames();
    const box = scroller.getBoundingClientRect();
    const at = field.getBoundingClientRect();
    expect(at.top).toBeGreaterThanOrEqual(box.top);
    expect(at.bottom).toBeLessThanOrEqual(box.bottom);
    expect(at.height).toBe(44);
  });

  it('is out of sight over a short list and stays so while projects arrive', async () => {
    const { arrive, scroller, field } = await openPhone(2);
    const top = () => scroller.getBoundingClientRect().top;
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(top() + 0.5);
    await arrive(20);
    expect(field.getBoundingClientRect().bottom).toBeLessThanOrEqual(top() + 0.5);
    const group = scroller.querySelector<HTMLElement>('.session-group')!;
    expect(Math.abs(group.getBoundingClientRect().top - top())).toBeLessThan(1);
  });

  it('leaves a scroll of the user\'s own where it is when the list changes', async () => {
    const { arrive, scroller } = await openPhone(20);
    // Pulled down by any means (a swipe over a live card's frame reaches the list without a
    // touch event of its own).
    scroller.scrollTop = 0;
    await frames();
    await arrive(25);
    expect(scroller.scrollTop).toBe(0);
  });
});
