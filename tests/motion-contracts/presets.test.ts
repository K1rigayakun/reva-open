import { describe, expect, it } from 'vitest';
import { motionPresets as generated } from '../../docs/generated/motion-presets';
import fit from '../../docs/generated/spring-fit-results.json';
import { liquidKinds } from '../../src/lib/motion/liquid-timeline';
import { motionPresets } from '../../src/lib/motion/motion-presets';
import type { SpringPresetId } from '../../src/lib/motion/spring-bindings.svelte';
import { createHarness, FRAME_MS, MAIN } from './helpers/harness';

describe('MC-PRESET preset contract', () => {
  it('MC-PRESET-001 src presets equal the generated reference', () => {
    expect(motionPresets).toEqual(generated);
  });

  it.each(Object.entries(fit.presets))(
    'MC-PRESET-002 %s: installed Svelte Spring reproduces spring-fit-results.json',
    async (id, expected) => {
      const h = createHarness();
      h.attach('probe', MAIN);
      const value = h.controller.scalar('probe', 'unit-step', id as SpringPresetId, 0);
      value.retarget(1);
      let peak = 0;
      const frames = await h.until(() => {
        peak = Math.max(peak, value.current);
        return !value.pending;
      });
      expect(frames).toBe(expected.frames);
      expect(frames * FRAME_MS).toBeCloseTo(motionPresets[id]?.durationMs ?? 0, 1);
      expect(peak - 1).toBeCloseTo(expected.overshoot, 4);
      expect(value.current).toBe(1);
      expect(h.controller.pendingSpringCount).toBe(0);
      expect(h.rafQueued).toBe(0);
    },
  );

  it('MC-PRESET-003 liquid stage tables add up to the generated duration and bounce', () => {
    for (const kind of Object.values(liquidKinds)) {
      for (const preset of [kind.open, kind.close]) {
        const reference = motionPresets[preset.id];
        const ease = reference?.animeEase ?? '';
        expect(preset.stages.reduce((sum, [, ms]) => sum + ms, 0), preset.id).toBe(reference?.durationMs);
        expect(Number(/bounce: (\.\d+)/.exec(ease)?.[1]), preset.id).toBe(preset.bounce);
        expect(Number(/duration: (\d+)/.exec(ease)?.[1]), preset.id).toBe(reference?.durationMs);
      }
      // every closing table walks the whole opening partition
      expect(kind.close.stages.reduce((sum, [, , span = 1]) => sum + span, 0)).toBe(kind.open.stages.length);
    }
  });

  it('MC-PRESET-004 a pixel-sized move looks settled on the fitted time; the ticker tail is measured, not assumed', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN);
    h.rects.set('main', { ...MAIN, width: MAIN.width + 300 });
    h.controller.dispatch({ type: 'expand', target: 'main' });
    let frame = 0;
    let lastOutside1Percent = 0;
    const frames = await h.until(() => {
      if (Math.abs(main.view.bounds.width - (MAIN.width + 300)) > 3) lastOutside1Percent = frame;
      frame++;
      return h.controller.idle;
    });
    // the fit (20 frames) is for a unit step; 300 px stays inside 1 % from about the same frame on
    expect(lastOutside1Percent + 1).toBeLessThanOrEqual(fit.presets['main-hover-bounds'].frames + 1);
    expect(main.view.bounds.width).toBe(MAIN.width + 300);
    expect(frames).toBeGreaterThan(fit.presets['main-hover-bounds'].frames); // absolute precision .01 px keeps ticking
    expect(frames).toBeLessThan(60);
  });
});
