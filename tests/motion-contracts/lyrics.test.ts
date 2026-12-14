import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, PILL } from './helpers/harness';

// Motion contract only. The previous/current/next transforms are rendered by the lyrics component (ID 3).
describe('MOT-007 lyrics wheel and karaoke sweep (motion contract)', () => {
  it('the wheel is one Spring-owned line index: a seek retargets it, no stale target survives', async () => {
    const h = createHarness();
    h.attach('lyrics', PILL);
    const wheel = h.controller.scalar('lyrics', 'line', 'arc-wheel-fling-settle');
    wheel.retarget(1);
    await h.frames(3);
    wheel.retarget(2);
    wheel.retarget(14); // seek far ahead while still turning
    expect(wheel.target).toBe(14);
    expect(h.controller.pendingSpringCount).toBe(1);
    await h.settle();
    expect(wheel.current).toBe(14);
  });

  it('the karaoke clip sweeps over the line duration; a seek moves it within 80 ms and the sweep resumes', async () => {
    const h = createHarness();
    h.attach('lyrics', PILL);
    const clip: number[] = [];
    const sweep = (to: number, durationMs: number) =>
      h.controller.tween('lyrics', 'karaoke-clip', to, { durationMs, reducedMs: durationMs }, (value) => clip.push(value));

    sweep(1, 2400); // the line lasts 2.4 s
    await h.frames(30);
    expect(clip.at(-1)).toBeCloseTo(512 / 2400, 2); // linear with playback (500 ms + Anime's 12 ms head start)
    sweep(0.75, 80); // seek
    expect(h.controller.activeAnimationCount).toBe(1);
    const frames = await h.settle();
    expectAt(frames * FRAME_MS, 80);
    expect(clip.at(-1)).toBe(0.75);
    sweep(1, 600);
    await h.settle();
    expect(clip.at(-1)).toBe(1);
  });

  it('reduced motion keeps the sweep (it shows playback progress) but the wheel snaps', async () => {
    const h = createHarness({ reducedMotion: true });
    h.attach('lyrics', PILL);
    const wheel = h.controller.scalar('lyrics', 'line', 'arc-wheel-fling-settle');
    wheel.retarget(5);
    expect(wheel.current).toBe(5);
    expect(h.controller.pendingSpringCount).toBe(0);

    const clip: number[] = [];
    h.controller.tween('lyrics', 'karaoke-clip', 1, { durationMs: 1000, reducedMs: 1000 }, (value) => clip.push(value));
    await h.frames(30);
    expect(clip.at(-1)).toBeGreaterThan(0.4);
    expect(clip.at(-1)).toBeLessThan(0.6);
    h.controller.tween('lyrics', 'focus-glow', 1, { durationMs: 300 }, (value) => clip.push(value)); // decorative: jumps
    expect(clip.at(-1)).toBe(1);
  });
});
