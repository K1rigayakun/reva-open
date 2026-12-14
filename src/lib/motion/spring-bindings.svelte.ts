import { Spring } from 'svelte/motion';
import type { AnimationLifecycle } from './animation-lifecycle';
import { clampVector, MAX_DISPLACEMENT_PX, MAX_STRAIN } from './hit-impulse';
import { motionPresets } from './motion-presets';

export type SpringPresetId =
  | 'main-hover-bounds'
  | 'pill-retarget'
  | 'pointer-impact-rebound'
  | 'arc-wheel-fling-settle'
  | 'calendar-layout-settle';

/** Svelte `Spring` plus the "pending ticker" bookkeeping the idle invariant needs. */
export class SpringBinding<T extends number | object> {
  readonly #spring: Spring<T>;
  readonly #lifecycle: AnimationLifecycle;
  readonly #instant: () => boolean;
  #latest: Promise<void> | null = null;
  #disposed = false;

  /** `instant` is asked on every retarget: reduced motion or a hidden page must not start a ticker. */
  constructor(value: T, preset: SpringPresetId, lifecycle: AnimationLifecycle, instant: () => boolean) {
    this.#spring = new Spring(value);
    this.#lifecycle = lifecycle;
    this.#instant = instant;
    this.use(preset);
  }

  /** Reactive: reading it in a template or `$derived` tracks the spring. */
  get current(): T {
    return this.#spring.current;
  }

  get target(): T {
    return this.#spring.target;
  }

  get pending(): boolean {
    return this.#latest !== null;
  }

  /** Applies a fitted preset; `damping` 1 removes the overshoot. */
  use(preset: SpringPresetId, damping?: number): void {
    const fit = motionPresets[preset];
    if (!fit) return;
    this.#spring.stiffness = fit.stiffness ?? this.#spring.stiffness;
    this.#spring.damping = damping ?? fit.damping ?? this.#spring.damping;
    this.#spring.precision = fit.precision ?? this.#spring.precision;
  }

  /**
   * Moves toward `value` from the current value and velocity; instant under reduced motion or
   * while hidden. Does nothing once the binding's target was detached.
   */
  retarget(value: T, options: { instant?: boolean; preserveMomentum?: number } = {}): void {
    if (this.#disposed) return;
    if (options.instant || this.#instant()) {
      void this.#spring.set(value, { instant: true });
      this.#track(null);
      return;
    }
    const settled = this.#spring.set(value, options);
    this.#track(settled);
    // a rejection means a newer retarget superseded this one and owns the pending flag
    settled.then(
      () => {
        if (this.#latest === settled) this.#track(null);
      },
      () => {},
    );
  }

  /** Snaps to the target and stops the ticker. */
  stop(): void {
    this.retarget(this.#spring.target, { instant: true });
  }

  /** Unmount: stops and invalidates for good, so a reference kept by a component cannot wake a ticker. */
  dispose(): void {
    this.stop();
    this.#disposed = true;
  }

  #track(promise: Promise<void> | null): void {
    if (promise && !this.#latest) this.#lifecycle.springPending(1);
    if (!promise && this.#latest) this.#lifecycle.springPending(-1);
    this.#latest = promise;
  }
}

export interface Offset {
  x: number;
  y: number;
  strain: number;
}

/**
 * Collision displacement that always springs back to exactly zero.
 * A kick shifts the frame of reference (`bias`) instead of the spring value, because a Svelte
 * retarget keeps the live velocity while an instant set would restart from rest.
 */
export class ImpulseBinding {
  readonly #binding: SpringBinding<Offset>;
  #bias: Offset = { x: 0, y: 0, strain: 0 };

  constructor(lifecycle: AnimationLifecycle) {
    // reduced motion still shows a small dent, so this binding never goes instant on its own
    this.#binding = new SpringBinding<Offset>({ x: 0, y: 0, strain: 0 }, 'pointer-impact-rebound', lifecycle, () => false);
  }

  /** Reactive rendered offset, clamped so the total displacement never exceeds the cap. */
  get current(): Offset {
    const raw = this.#raw();
    return {
      ...clampVector(raw.x, raw.y, MAX_DISPLACEMENT_PX),
      strain: Math.min(Math.max(raw.strain, -MAX_STRAIN), MAX_STRAIN),
    };
  }

  get pending(): boolean {
    return this.#binding.pending;
  }

  /** Adds `impulse` to where the offset visibly is now; `oscillate` false returns without overshoot. */
  kick(impulse: Offset, oscillate: boolean): void {
    const raw = this.#raw();
    const now = this.current;
    const next = {
      ...clampVector(now.x + impulse.x, now.y + impulse.y, MAX_DISPLACEMENT_PX),
      strain: Math.min(now.strain + impulse.strain, MAX_STRAIN),
    };
    this.#bias = {
      x: this.#bias.x + next.x - raw.x,
      y: this.#bias.y + next.y - raw.y,
      strain: this.#bias.strain + next.strain - raw.strain,
    };
    this.#binding.use('pointer-impact-rebound', oscillate ? undefined : 1);
    this.#binding.retarget({ x: -this.#bias.x, y: -this.#bias.y, strain: -this.#bias.strain });
  }

  stop(): void {
    this.#binding.stop();
  }

  dispose(): void {
    this.#binding.dispose();
  }

  #raw(): Offset {
    const value = this.#binding.current;
    return { x: value.x + this.#bias.x, y: value.y + this.#bias.y, strain: value.strain + this.#bias.strain };
  }
}
