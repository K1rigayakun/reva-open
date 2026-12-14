import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, MAIN, stageStarts } from './helpers/harness';

const ARC = { x: 590, y: 0, width: 220, height: 220 };

// Motion contract only. Focus label, clipping and outside-click closing are component tests (slice 1E).
describe('MOT-004 arc menu (motion contract)', () => {
  it('unfolds bulge -> form -> settle in 480 ms and a close mid-way reverses the current path', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const arc = h.attach('arc', ARC, { kind: 'arc-menu' });
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'arc' });
    await h.until(() => arc.liquid.at(-1)?.p === 1);
    const starts = stageStarts(arc.liquid);
    expect(starts.map(([stage]) => stage)).toEqual(['bulge', 'form', 'settle']);
    [FRAME_MS, 120, 300].forEach((ms, index) => expectAt(starts[index]?.[1] ?? NaN, ms));
    expectAt(arc.liquid.length * FRAME_MS, 480);
    await h.settle();

    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'arc' }); // already open: nothing restarts
    expect(h.controller.idle).toBe(true);

    h.controller.dispatch({ type: 'merge', sourceId: 'main', targetId: 'arc' });
    await h.frames(10);
    const mid = arc.liquid.at(-1)?.p ?? 0;
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'arc' });
    await h.frames();
    expect(arc.liquid.at(-1)?.p).toBeGreaterThan(mid);
    await h.settle();
    expect(arc.liquid.at(-1)).toMatchObject({ preset: 'arc-menu-unfold', p: 1, elastic: 1 });
  });

  it('wheel/drag retargets one Spring-owned angle; a fling keeps its momentum and lands on the index', async () => {
    const h = createHarness();
    h.attach('arc', ARC, { kind: 'arc-menu' });
    const angle = h.controller.scalar('arc', 'angle', 'arc-wheel-fling-settle');

    angle.retarget(1);
    await h.frames(4);
    const moving = angle.current;
    angle.retarget(3); // next wheel notch before the first settled
    angle.retarget(2, { preserveMomentum: 120 }); // fling released toward index 2
    expect(h.controller.pendingSpringCount).toBe(1);
    await h.frames();
    expect(angle.current).toBeGreaterThan(moving); // keeps travelling, no restart
    expect(angle.target).toBe(2);
    await h.settle();
    expect(angle.current).toBe(2);
  });
});
