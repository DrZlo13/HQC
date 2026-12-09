// A menu's links are not draggable. A phone's long press opens the menu under its finger, often
// with "Open in new tab" right under it, and a finger that rests there a moment longer makes iOS
// lift a draggable link into a drag that takes the touch from the page: the slide over the items
// then lights and presses nothing, and the item lit before stays lit. Checked in a real engine,
// Chromium and WebKit (`npm run test:browser`): happy-dom has no `draggable`, and a link with an
// href is draggable by default in both engines.

import { afterEach, expect, it } from 'vitest';
import { render } from 'preact';
import { ContextMenu, type MenuEntry } from '../src/ui/ContextMenu';
import '../src/styles.css';

const root = document.createElement('div');
// The node the long press went down on, outside the menu.
const row = document.createElement('span');
document.body.append(root, row);
afterEach(() => render(null, root));

it("a long press's menu has no draggable link", () => {
  const items: MenuEntry[] = [
    { label: 'Open in new tab', cls: 'btn-open-tab', href: '#/s/s1', newTab: true },
    { label: 'Rename', cls: 'btn-rename', onSelect: () => {} },
    { label: 'Settings…', cls: 'btn-settings', href: '#/settings' },
  ];
  render(<ContextMenu x={100} y={50} label="Session" items={items} backdrop held={row} onClose={() => {}} />, root);
  const links = [...root.querySelectorAll<HTMLAnchorElement>('.ctx-menu a.menu-item')];
  expect(links.map((a) => [a.textContent, a.draggable])).toEqual([
    ['Open in new tab', false],
    ['Settings…', false],
  ]);
});
