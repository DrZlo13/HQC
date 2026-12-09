// The stripe around a working project's tile keeps its turn when Recent moves the tile. WebKit
// gives a moved node a new CSS animation, from the start of the slowest lap; Chromium keeps the
// one it has. Measured in a real browser, Chromium and WebKit, with the real styles
// (`npm run test:browser`; happy-dom runs no CSS animation).

import { afterEach, expect, it } from 'vitest';
import { render } from 'preact';
import { RailRun, runSpeed } from '../src/ui/ProjectRail';
import '../src/styles.css';

const root = document.createElement('div');
document.body.append(root);
afterEach(() => render(null, root));

const RATE = 100;
const bar = (order: string[]) => (
  <div>
    {order.map((id) => (
      <div key={id} id={id}>
        <RailRun rate={RATE} />
      </div>
    ))}
  </div>
);

function turnOf(id: string) {
  const [a] = root.querySelector(`#${id} .rail-run`)!.getAnimations({ subtree: true });
  return { at: a.effect!.getComputedTiming().progress!, lap: Number(a.effect!.getTiming().duration) };
}

it('a tile moved in the bar goes on with its turn and its lap', async () => {
  render(bar(['a', 'b', 'c']), root);
  await new Promise((r) => setTimeout(r, 1500));
  const before = { a: turnOf('a'), b: turnOf('b'), c: turnOf('c') };
  // The last tile to the front: the one node that moves.
  render(bar(['c', 'a', 'b']), root);
  for (const id of ['a', 'b', 'c'] as const) {
    const after = turnOf(id);
    expect(before[id].at, id).toBeGreaterThan(0.1);
    expect(after.at, id).toBeCloseTo(before[id].at, 1);
    expect(after.lap, id).toBeCloseTo(18000 / runSpeed(RATE), 0);
  }
});
