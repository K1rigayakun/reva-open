// Pointer-hit calibration from docs/04 §12.2. Values tagged [B] are candidates to tune on WebView2.

export const HIT_SPEED_THRESHOLD = 450; // px/s [B]
export const IMPULSE_PER_SPEED = 0.018; // px of displacement per px/s [B]
export const MAX_DISPLACEMENT_PX = 10; // Set A cap on the total displacement vector
export const MAX_STRAIN = 0.16; // [B]
export const SATELLITE_SHARE = 0.35; // [B]
export const SATELLITE_DELAY_MS = 65; // [B]
export const REDUCED_DENT_PX = 2; // [ASUMSI] "immediate small dent" under reduced motion

export interface Vector {
  x: number;
  y: number;
}

/** Clamps the vector length, never each axis on its own (a diagonal would exceed the cap). */
export function clampVector(x: number, y: number, max: number): Vector {
  const length = Math.hypot(x, y);
  return length > max ? { x: (x * max) / length, y: (y * max) / length } : { x, y };
}

export function strainForSpeed(speed: number): number {
  return Math.min(Math.max(speed / 3200, 0.02), MAX_STRAIN);
}

/** Impulse for the `impact` command, or `null` when the approach is too slow to react to. */
export function impulseFromPointer(vx: number, vy: number): Vector | null {
  if (Math.hypot(vx, vy) < HIT_SPEED_THRESHOLD) return null;
  return clampVector(vx * IMPULSE_PER_SPEED, vy * IMPULSE_PER_SPEED, MAX_DISPLACEMENT_PX);
}
