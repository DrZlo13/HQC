// The styles of `:hover`, made for a mouse only. A touch screen has no pointer that leaves: iOS keeps
// the point of the last tap it made into mouse events and hovers whatever is rendered under it, and a
// tap the page presses itself (src/taps.ts) gives it no new point, so a row nobody touched stayed lit
// from one list to the next. Both Vite configs use it, so the browser tests measure the same styles.

import type { Plugin } from 'vite';

/** Puts each rule of a `:hover` selector under `@media (hover: hover)`, and the same rule with
 *  `:active` in its place under `@media (hover: none)`: there what a finger is on is lit while it is
 *  held. The rule's other selectors stay where they are. */
export function hoverPlugin(): Plugin {
  return {
    name: 'hqc-hover',
    config: () => ({
      css: {
        postcss: {
          plugins: [
            {
              postcssPlugin: 'hqc-hover',
              Once(root, { AtRule }) {
                root.walkRules(/:hover/, (rule) => {
                  // The one put below for a mouse, met again by this walk.
                  if (rule.parent?.type === 'atrule' && (rule.parent as InstanceType<typeof AtRule>).params === '(hover: hover)') return;
                  const hover = rule.selectors.filter((s) => s.includes(':hover'));
                  const other = rule.selectors.filter((s) => !s.includes(':hover'));
                  const media = (params: string, selectors: string[]) => {
                    const at = new AtRule({ name: 'media', params });
                    at.append(rule.clone({ selectors }));
                    return at;
                  };
                  rule.after([
                    media('(hover: hover)', hover),
                    media('(hover: none)', hover.map((s) => s.replaceAll(':hover', ':active'))),
                  ]);
                  if (other.length) rule.selectors = other;
                  else rule.remove();
                });
              },
            },
          ],
        },
      },
    }),
  };
}
