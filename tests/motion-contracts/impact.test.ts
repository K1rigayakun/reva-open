import { describe, expect, it } from 'vitest';
import fit from '../../docs/generated/spring-fit-results.json';
import { impulseFromPointer, strainForSpeed } from '../../src/lib/motion/hit-impulse';
import { createHarness, FRAME_MS, MAIN, PILL } from './helpers/harness';

describe('MOT-003 cursor impact physics', () => {
  it('only a fast hit (>= 450 px/s) produces an impulse; the total vector is capped at 10 px', () => {
    expect(impulseFromPointer(300, 200)).toBeNull(); // 361 px/s
    expect(impulseFromPointer(449, 0)).toBeNull();
    expect(impulseFromPointer(450, 0)?.x).toBeCloseTo(8.1, 10);
    const diagonal = impulseFromPointer(2000, 2000);
    expect(Math.hypot(diagonal?.x ?? 0, diagonal?.y ?? 0)).toBeCloseTo(10, 10); // not 10 per axis
    expect(strainForSpeed(32)).toBe(0.02);
    expect(strainForSpeed(320)).toBeCloseTo(0.1, 10);
    expect(strainForSpeed(9000)).toBe(0.16);
  });

  it('a hit displaces at once, wobbles past home and returns to exactly (0, 0)', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN);
    h.controller.dispatch({ type: 'impact', targetId: 'main', impulse: { x: 9, y: 0 } });
    expect(main.view.offset).toMatchObject({ x: 9, y: 0 });
    expect(main.view.offset.strain).toBeCloseTo(strainForSpeed(500), 10);

    let frame = 0;
    let lastOutside1Percent = 0;
    let lowest = 0;
    await h.until(() => {
      const { x } = main.view.offset;
      lowest = Math.min(lowest, x);
      if (Math.abs(x) > 0.09) lastOutside1Percent = frame;
      frame++;
      return h.controller.idle;
    });
    expect(lowest).toBeLessThan(0); // oscillation
    expect(lastOutside1Percent + 1).toBeLessThanOrEqual(fit.presets['pointer-impact-rebound'].frames + 1); // ~183 ms
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
    expect(main.view.bounds).toEqual(MAIN); // the final island position is untouched
  });

  it('repeated hits add to the motion in flight and never exceed 10 px in total', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN);
    const hit = (x: number, y: number) => h.controller.dispatch({ type: 'impact', targetId: 'main', impulse: { x, y } });

    hit(6, 0);
    await h.frames(3);
    const at = main.view.offset.x;
    hit(3, 0);
    expect(main.view.offset.x).toBeCloseTo(at + 3, 10); // added to where it is, not reset
    await h.frames();
    const fromRest = -0.27 * (at + 3); // the first frame if the spring had restarted from rest
    expect(main.view.offset.x - (at + 3)).toBeLessThan(fromRest); // faster: the live velocity was kept

    let peak = 0;
    for (let i = 0; i < 40; i++) {
      hit(7, 7);
      await h.frames();
      peak = Math.max(peak, Math.hypot(main.view.offset.x, main.view.offset.y));
    }
    expect(peak).toBeLessThanOrEqual(10 + 1e-9);
    expect(h.controller.pendingSpringCount).toBe(1); // one ticker, however many hits
    await h.settle();
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
  });

  it('an open satellite follows through with 35 % after 65 ms; a closed one does not', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const open = h.attach('open', PILL);
    const closed = h.attach('closed', PILL);
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'open' });
    await h.settle();

    h.controller.dispatch({ type: 'impact', targetId: 'main', impulse: { x: 10, y: 0 } });
    expect(open.view.offset.x).toBe(0);
    const frames = await h.until(() => open.view.offset.x !== 0);
    expect(frames * FRAME_MS).toBeGreaterThanOrEqual(65 - 12 - 0.01);
    expect(frames * FRAME_MS).toBeLessThanOrEqual(65 + FRAME_MS);
    expect(open.view.offset.x).toBeCloseTo(3.5, 10);
    await h.settle();
    expect(open.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
    expect(closed.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
  });

  it('reduced motion: a small dent that returns without oscillation', async () => {
    const h = createHarness({ reducedMotion: true });
    const main = h.attach('main', MAIN);
    h.controller.dispatch({ type: 'impact', targetId: 'main', impulse: { x: 10, y: 0 } });
    expect(main.view.offset).toEqual({ x: 2, y: 0, strain: 0 });
    let lowest = 0;
    await h.until(() => {
      lowest = Math.min(lowest, main.view.offset.x);
      return h.controller.idle;
    });
    expect(lowest).toBe(0);
    expect(main.view.offset.x).toBe(0);
  });
});
