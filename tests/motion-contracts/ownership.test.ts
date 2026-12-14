import { describe, expect, it } from 'vitest';
import { createHarness, MAIN } from './helpers/harness';

describe('MC-OWN one engine per channel', () => {
  it('MC-OWN-001 a channel claimed by Svelte Spring cannot be animated by Anime.js, and vice versa', () => {
    const h = createHarness();
    h.attach('arc', MAIN);
    h.controller.scalar('arc', 'angle', 'arc-wheel-fling-settle');
    expect(() => h.controller.tween('arc', 'angle', 1, { durationMs: 100 }, () => {})).toThrow(/owned by svelte-spring/);

    h.controller.tween('arc', 'focus-scale', 1.08, { durationMs: 100, from: 1 }, () => {});
    expect(() => h.controller.scalar('arc', 'focus-scale', 'arc-wheel-fling-settle')).toThrow(/owned by animejs/);
  });

  it('MC-OWN-002 a channel never has two live writers: restarting replaces the running animation', async () => {
    const h = createHarness();
    h.attach('arc', MAIN);
    const written: number[] = [];
    const run = (to: number) =>
      h.controller.tween('arc', 'focus-scale', to, { durationMs: 200, from: 1 }, (value) => written.push(value));
    run(2);
    await h.frames(4);
    run(1);
    run(3);
    expect(h.controller.activeAnimationCount).toBe(1);
    const mid = written.at(-1) ?? 0;
    await h.frames();
    expect(written.at(-1)).toBeGreaterThan(mid); // continues from the current value toward the newest target
    await h.settle();
    expect(written.at(-1)).toBe(3);
  });

  it('MC-OWN-003 scalar() hands out one binding per channel; ownership is released on detach', () => {
    const h = createHarness();
    const arc = h.attach('arc', MAIN);
    const angle = h.controller.scalar('arc', 'angle', 'arc-wheel-fling-settle');
    expect(h.controller.scalar('arc', 'angle', 'arc-wheel-fling-settle')).toBe(angle);
    expect(() => h.controller.scalar('nowhere', 'angle', 'pill-retarget')).toThrow(/not attached/);

    angle.retarget(3);
    arc.view.detach();
    expect(h.controller.idle).toBe(true);
    h.attach('arc', MAIN);
    expect(() => h.controller.tween('arc', 'angle', 1, { durationMs: 50 }, () => {})).not.toThrow();
  });
});
