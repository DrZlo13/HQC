// The way back from a page that takes the place of the session column and the chat (Search,
// Usage): "‹ <project>" in its bar, and Esc.

import type { RefObject } from 'preact';
import { useEffect } from 'preact/hooks';
import type { AppState } from '../app';
import { goUp, onBack } from '../nav';
import { projectName } from './Appearance';
import { IconBack } from './icons';

/** Esc goes back, unless something else took it (the project bar's search, a menu) or the
 *  session column is slid out over the page (a narrow window: its Esc puts the column away). */
export function usePageEsc(page: RefObject<HTMLElement | null>, back: string): void {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || document.querySelector('.sidebar-slide')) return;
      const t = e.target as Node | null;
      if (t && t !== document.body && !page.current?.contains(t)) return;
      e.preventDefault();
      goUp(back);
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [back]);
}

/** The macOS app's "New Session" leaves the page by the link's class (`ActionScripts.swift`). */
export function PageBack({ app, back, phone }: { app: AppState; back: string; phone?: boolean }) {
  const current = app.currentProject();
  return (
    <a
      class="sp-back"
      href={back}
      aria-label={`Back to ${current ? projectName(current) : 'the sessions'}`}
      onClick={(e) => onBack(e, back)}
    >
      <IconBack size={16} />
      {!phone && <span class="sp-back-name">{current ? projectName(current) : 'Back'}</span>}
    </a>
  );
}
