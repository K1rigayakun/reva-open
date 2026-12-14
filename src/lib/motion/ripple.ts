import { motionPresets } from './motion-presets';

/** Ripples that may be visible on one target at once; the oldest is discarded beyond it [ASUMSI]. */
export const RIPPLE_POOL = 2;

export interface RippleFrame {
  x: number;
  y: number;
  r: number;
  opacity: number;
}

/** docs/04 §7 "Press ripple" / "Main ripple". Reduced motion fades at the final radius only. */
export function rippleSpec(main: boolean, height: number, reduced: boolean) {
  const r1 = (main ? 1.1 : 1.25) * height;
  return {
    r0: reduced ? r1 : 4,
    r1,
    opacity: main ? 0.18 : 0.32,
    durationMs: reduced ? (main ? 100 : 120) : (motionPresets[main ? 'main-ripple' : 'press-ripple']?.durationMs ?? 0),
  };
}
