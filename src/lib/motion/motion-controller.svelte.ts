import { animate, createTimer, spring, stagger, type AnimationParams } from 'animejs';
import { AnimationLifecycle, type MotionHandle } from './animation-lifecycle';
import {
  clampVector,
  IMPULSE_PER_SPEED,
  MAX_DISPLACEMENT_PX,
  REDUCED_DENT_PX,
  SATELLITE_DELAY_MS,
  SATELLITE_SHARE,
  strainForSpeed,
  type Vector,
} from './hit-impulse';
import { contentWindow, linkKeyframes, liquidKinds, stageAt, type LinkKind } from './liquid-timeline';
import { motionPresets, type MotionOwner } from './motion-presets';
import { RIPPLE_POOL, rippleSpec, type RippleFrame } from './ripple';
import { ImpulseBinding, SpringBinding, type Offset, type SpringPresetId } from './spring-bindings.svelte';

/** Semantic command union, locked by docs/05 §10. */
export type MotionCommand =
  | { type: 'expand'; target: string }
  | { type: 'collapse'; target: string }
  | { type: 'split'; sourceId: string; targetId: string }
  | { type: 'merge'; sourceId: string; targetId: string }
  | { type: 'ripple'; targetId: string; origin: { x: number; y: number } }
  | { type: 'impact'; targetId: string; impulse: { x: number; y: number } }
  | { type: 'pin'; targetId: string; pinned: boolean }
  | { type: 'layout-shift'; layoutRevision: number };

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** What the liquid sink draws from. `p` is the shape coordinate, `elastic` the preset spring (overshoots). */
export interface LiquidFrame {
  preset: string;
  opening: boolean;
  reduced: boolean;
  p: number;
  elastic: number;
  stage: string;
  local: number;
}

/**
 * Anime.js-owned outputs of one target. Each sink is called only from the controller's Anime.js
 * tick and is the only place allowed to write `d`, `clip-path`, `r`, filter attributes or the
 * content wrapper opacity; Svelte templates must not bind those.
 */
export interface MotionSinks {
  /** Selects the liquid preset pair for `split` / `merge` aimed at this target. Default `pill`. */
  kind?: LinkKind;
  /** Number of content stagger groups. */
  contentGroups?: number;
  content?(group: number, opacity: number): void;
  pin?(cue: number): void;
  /** `null` hides the pooled ripple element. */
  ripple?(slot: number, frame: RippleFrame | null): void;
  liquid?(frame: LiquidFrame): void;
}

/** Svelte Spring-owned values of one target. Both getters are reactive. */
export interface MotionView {
  readonly bounds: Rect;
  readonly offset: Offset;
  /** Removes this attachment only; a no-op once another `attach` replaced it. */
  detach(): void;
}

export interface MotionControllerOptions {
  /** Latest layout rect of a target (layout solver output). */
  rectOf(id: string): Rect | undefined;
  /** Target that uses the "Main ripple" preset. Default `main`. */
  mainId?: string;
  /** App-level override; leave undefined to follow the OS `prefers-reduced-motion` setting. */
  reducedMotion?: boolean;
}

// docs/04 §7 rows without a generated preset id
const CONTENT_DELAY_MS = 90;
const CONTENT_STAGGER_MS = 35;
const CONTENT_FADE_MS = 80; // exit is specified; the reveal reuses it [ASUMSI]
const PIN_CUE_MS = 180;
const MAIN_COLLAPSE: SpringPresetId = 'calendar-layout-settle'; // same .10/.42/.01 fit as "Main collapse"

interface Entry {
  sinks: MotionSinks;
  bounds: SpringBinding<Rect>;
  offset: ImpulseBinding;
  scalars: Map<string, SpringBinding<number>>;
  tweens: Map<string, { v: number }>;
  preset: SpringPresetId;
  /** Bounds wait for the content exit before they collapse. */
  hold: boolean;
  /** Set while this target is split off `sourceId`; it then follows impacts on the source. */
  sourceId?: string;
  /** Last commanded states: a command that repeats one must not restart its transition. */
  expanded: boolean;
  open: boolean;
  pinned: boolean;
  link: { p: number; elastic: number };
  content: { v: number }[];
  pin: { v: number };
  ripples: (RippleFrame | null)[];
  oldestRipple: number;
}

/**
 * The only motion API for components: create, retarget, reverse, cancel, reduced motion, cleanup.
 * Svelte Spring owns layout values (`bounds`, `offset`, `scalar`); Anime.js owns everything that
 * goes through a sink or `tween`. A channel belongs to one engine for as long as its target lives.
 */
export class MotionController {
  readonly #lifecycle = new AnimationLifecycle();
  readonly #entries = new Map<string, Entry>();
  readonly #owners = new Map<string, MotionOwner>();
  readonly #options: MotionControllerOptions;
  readonly #osReducedMotion = typeof matchMedia === 'function' ? matchMedia('(prefers-reduced-motion: reduce)') : undefined;
  #reducedOverride: boolean | undefined;
  /** While the page is hidden no frame arrives, so nothing may start: every change lands at once. */
  #hidden = false;
  #layoutRevision = -Infinity;
  #sequence = 0;

  constructor(options: MotionControllerOptions) {
    this.#options = options;
    this.#reducedOverride = options.reducedMotion;
    this.#osReducedMotion?.addEventListener('change', this.#onReducedMotionChange);
    if (typeof document !== 'undefined') {
      this.#hidden = document.hidden;
      document.addEventListener('visibilitychange', this.#onVisibility);
    }
  }

  /** Live Anime.js animations and timers. Must be 0 at idle. */
  get activeAnimationCount(): number {
    return this.#lifecycle.activeAnimationCount;
  }

  /** Svelte Springs still ticking. Must be 0 at idle. */
  get pendingSpringCount(): number {
    return this.#lifecycle.pendingSpringCount;
  }

  get idle(): boolean {
    return this.activeAnimationCount === 0 && this.pendingSpringCount === 0;
  }

  /** The app override if set, otherwise the live OS setting. */
  get reducedMotion(): boolean {
    return this.#reducedOverride ?? this.#osReducedMotion?.matches ?? false;
  }

  /** Turning it on finishes everything in flight so no decorative motion keeps running. */
  set reducedMotion(value: boolean | undefined) {
    this.#reducedOverride = value;
    if (this.reducedMotion) this.settleNow();
  }

  /** Registers a target. Initial visual state: closed link, hidden content groups, no pin cue. */
  attach(id: string, sinks: MotionSinks = {}): MotionView {
    this.detach(id);
    const entry: Entry = {
      sinks,
      bounds: new SpringBinding(this.#options.rectOf(id) ?? { x: 0, y: 0, width: 0, height: 0 }, 'pill-retarget', this.#lifecycle, this.#instant),
      offset: new ImpulseBinding(this.#lifecycle),
      scalars: new Map(),
      tweens: new Map(),
      preset: 'pill-retarget',
      hold: false,
      expanded: false,
      open: false,
      pinned: false,
      link: { p: 0, elastic: 0 },
      content: Array.from({ length: sinks.contentGroups ?? 0 }, () => ({ v: 0 })),
      pin: { v: 0 },
      ripples: Array.from({ length: RIPPLE_POOL }, () => null),
      oldestRipple: 0,
    };
    this.#entries.set(id, entry);
    return {
      get bounds() {
        return entry.bounds.current;
      },
      get offset() {
        return entry.offset.current;
      },
      // only its own attachment: the id may already belong to a component that mounted later
      detach: () => {
        if (this.#entries.get(id) === entry) this.detach(id);
      },
    };
  }

  /** Unmount by id: cancels the target's animations and invalidates every binding handed out for it. */
  detach(id: string): void {
    const entry = this.#entries.get(id);
    if (!entry) return;
    this.#lifecycle.cancel(id);
    entry.bounds.dispose();
    entry.offset.dispose();
    for (const binding of entry.scalars.values()) binding.dispose();
    this.#entries.delete(id);
    for (const key of [...this.#owners.keys()]) if (key.startsWith(`${id}\u0000`)) this.#owners.delete(key);
  }

  dispose(): void {
    for (const id of [...this.#entries.keys()]) this.detach(id);
    this.#osReducedMotion?.removeEventListener('change', this.#onReducedMotionChange);
    if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', this.#onVisibility);
  }

  /** Jumps every transition to its end state and stops all tickers (hidden window, reduced motion). */
  settleNow(): void {
    // a finished handle may start its follow-up (content exit -> liquid close), so drain a few passes
    for (let pass = 0; pass < 8 && this.#lifecycle.activeAnimationCount > 0; pass++) this.#lifecycle.finish();
    this.#lifecycle.cancel();
    for (const entry of this.#entries.values()) this.#stopSprings(entry);
  }

  dispatch(command: MotionCommand): void {
    switch (command.type) {
      case 'expand':
        return this.#expand(command.target);
      case 'collapse':
        return this.#collapse(command.target);
      case 'split':
        return this.#open(command.sourceId, command.targetId);
      case 'merge':
        return this.#close(command.targetId);
      case 'ripple':
        return this.#ripple(command.targetId, command.origin);
      case 'impact':
        return this.#impact(command.targetId, command.impulse, 1);
      case 'pin':
        return this.#pin(command.targetId, command.pinned);
      case 'layout-shift':
        if (command.layoutRevision < this.#layoutRevision) return; // stale layout
        this.#layoutRevision = command.layoutRevision;
        for (const [id, entry] of this.#entries) this.#moveBounds(id, entry);
    }
  }

  /**
   * Spring-owned generic value (arc angle, lyrics wheel, date navigation). The same call returns
   * the same binding, so a component retargets it instead of creating its own `Spring`.
   */
  scalar(id: string, channel: string, preset: SpringPresetId, initial = 0): SpringBinding<number> {
    const entry = this.#entry(id);
    this.#own(id, channel, 'svelte-spring');
    let binding = entry.scalars.get(channel);
    if (!binding) {
      binding = new SpringBinding(initial, preset, this.#lifecycle, this.#instant);
      entry.scalars.set(channel, binding);
    }
    return binding;
  }

  /**
   * Anime.js-owned generic value (karaoke clip, focus scale, mascot or particle detail). Restarting
   * a channel continues from its current value. Under reduced motion it jumps to `to` unless
   * `reducedMs` says the progress itself carries meaning; while hidden it always jumps.
   */
  tween(
    id: string,
    channel: string,
    to: number,
    timing: { durationMs: number; ease?: string; from?: number; reducedMs?: number },
    write: (value: number) => void,
  ): void {
    const entry = this.#entry(id);
    this.#own(id, channel, 'animejs');
    let state = entry.tweens.get(channel);
    if (!state) entry.tweens.set(channel, (state = { v: timing.from ?? 0 }));
    const value = state;
    const duration = this.#hidden ? 0 : this.reducedMotion ? (timing.reducedMs ?? 0) : timing.durationMs;
    if (duration <= 0) {
      this.#lifecycle.cancelChannel(id, `tween:${channel}`);
      value.v = to;
      return write(to);
    }
    this.#play(id, `tween:${channel}`, value, { v: to, duration, ease: timing.ease ?? 'linear' }, () => write(value.v));
  }

  #expand(id: string): void {
    const entry = this.#entries.get(id);
    if (!entry) return;
    if (entry.expanded) return this.#moveBounds(id, entry); // already expanding: only follow the layout
    entry.expanded = true;
    entry.hold = false;
    entry.preset = 'main-hover-bounds';
    this.#moveBounds(id, entry);
    this.#content(id, entry, 1, { delayMs: CONTENT_DELAY_MS });
  }

  #collapse(id: string): void {
    const entry = this.#entries.get(id);
    if (!entry) return;
    if (!entry.expanded) return this.#moveBounds(id, entry); // already collapsing (bounds may still be held)
    entry.expanded = false;
    entry.preset = MAIN_COLLAPSE;
    entry.hold = true; // content leaves first
    this.#content(id, entry, 0, { delayMs: 0 }, () => {
      entry.hold = false;
      this.#moveBounds(id, entry);
    });
  }

  #open(sourceId: string, id: string): void {
    const entry = this.#entries.get(id);
    if (!entry) return;
    const kind = liquidKinds[entry.sinks.kind ?? 'pill'];
    entry.sourceId = sourceId;
    if (entry.open) return this.#moveBounds(id, entry); // already opening: only follow the layout
    entry.open = true;
    entry.hold = false;
    entry.preset = kind.spring[0];
    this.#moveBounds(id, entry);
    // content enters once the shape has room for it
    this.#content(id, entry, 1, contentWindow(kind, entry.link.p));
    this.#liquid(id, entry, true);
  }

  #close(id: string): void {
    const entry = this.#entries.get(id);
    if (!entry) return;
    if (!entry.open) return this.#moveBounds(id, entry); // already closing (bounds may still be held)
    entry.open = false;
    entry.preset = liquidKinds[entry.sinks.kind ?? 'pill'].spring[1];
    entry.hold = true; // content leaves before the shape shrinks
    this.#content(id, entry, 0, { delayMs: 0 }, () => {
      entry.hold = false;
      this.#moveBounds(id, entry);
      this.#liquid(id, entry, false);
    });
  }

  #liquid(id: string, entry: Entry, opening: boolean): void {
    const kind = liquidKinds[entry.sinks.kind ?? 'pill'];
    const preset = opening ? kind.open : kind.close;
    const end = opening ? 1 : 0;
    const link = entry.link;
    const reduced = this.reducedMotion;
    const write = () =>
      entry.sinks.liquid?.({ preset: preset.id, opening, reduced, p: link.p, elastic: link.elastic, ...stageAt(kind, opening, link.p) });
    const done = () => {
      if (!opening) entry.sourceId = undefined;
    };

    if (link.p === end && link.elastic === end) {
      this.#lifecycle.cancelChannel(id, 'liquid'); // e.g. an opening that had not left p = 0 yet
      return done();
    }
    if (reduced) {
      // crossfade to the stable target: no neck, no filter, no spring
      return this.#play(id, 'liquid', link, { p: end, elastic: end, duration: preset.reducedMs, ease: 'linear' }, write, done);
    }
    // inverse built from the current progress: only the stages still ahead of `p`
    const keyframes = linkKeyframes(kind, opening, link.p);
    const elastic = { to: end, ease: spring({ bounce: preset.bounce, duration: motionPresets[preset.id]?.durationMs }) };
    this.#play(id, 'liquid', link, keyframes.length ? { p: keyframes, elastic } : { elastic }, write, done);
  }

  /**
   * Content wrapper opacity per stagger group; `after` runs once the groups reached `to`.
   * With `windowMs` the stagger is tightened so the last group is fully visible inside the window.
   */
  #content(id: string, entry: Entry, to: 0 | 1, timing: { delayMs: number; windowMs?: number }, after?: () => void): void {
    if (!entry.sinks.content || entry.content.every((group) => group.v === to)) {
      this.#lifecycle.cancelChannel(id, 'content'); // drops a reveal still waiting in its delay
      return after?.();
    }
    const write = () => entry.content.forEach((group, index) => entry.sinks.content?.(index, group.v));
    const room = timing.windowMs === undefined ? Infinity : Math.max(0, timing.windowMs - CONTENT_FADE_MS);
    const step = Math.min(CONTENT_STAGGER_MS, room / Math.max(1, entry.content.length - 1));
    const params: AnimationParams =
      to === 1 && !this.reducedMotion
        ? { v: 1, duration: CONTENT_FADE_MS, delay: stagger(step, { start: timing.delayMs }), ease: 'out(2)' }
        : { v: to, duration: CONTENT_FADE_MS, ease: 'out(3)' };
    this.#play(id, 'content', entry.content, params, write, after);
  }

  #ripple(id: string, origin: Vector): void {
    const entry = this.#entries.get(id);
    if (!entry?.sinks.ripple) return;
    const spec = rippleSpec(id === (this.#options.mainId ?? 'main'), entry.bounds.target.height, this.reducedMotion);
    const free = entry.ripples.indexOf(null);
    const slot = free >= 0 ? free : entry.oldestRipple;
    const othersBusy = entry.ripples.some((frame, index) => index !== slot && frame);
    entry.oldestRipple = othersBusy ? (slot + 1) % RIPPLE_POOL : slot;

    const frame: RippleFrame = { x: origin.x, y: origin.y, r: spec.r0, opacity: spec.opacity };
    entry.ripples[slot] = frame;
    this.#play(
      id,
      `ripple${slot}`,
      frame,
      { r: spec.r1, opacity: 0, duration: spec.durationMs, ease: 'out(3)' },
      () => entry.sinks.ripple?.(slot, frame),
      () => {
        entry.ripples[slot] = null;
        entry.sinks.ripple?.(slot, null);
      },
    );
  }

  #impact(id: string, impulse: Vector, share: number): void {
    const entry = this.#entries.get(id);
    if (!entry || this.#hidden) return; // an unseen wobble has no end state to keep
    const reduced = this.reducedMotion;
    const kick = clampVector(impulse.x * share, impulse.y * share, reduced ? REDUCED_DENT_PX : MAX_DISPLACEMENT_PX);
    const strain = reduced ? 0 : strainForSpeed(Math.hypot(kick.x, kick.y) / IMPULSE_PER_SPEED);
    entry.offset.kick({ ...kick, strain }, !reduced);
    if (share !== 1) return;

    // satellites follow through later and weaker
    for (const [satelliteId, satellite] of this.#entries) {
      if (satellite.sourceId !== id || satellite.link.p <= 0) continue;
      this.#after(satelliteId, SATELLITE_DELAY_MS, () => this.#impact(satelliteId, impulse, SATELLITE_SHARE));
    }
  }

  #pin(id: string, pinned: boolean): void {
    const entry = this.#entries.get(id);
    if (!entry?.sinks.pin || entry.pinned === pinned) return;
    entry.pinned = pinned;
    const write = () => entry.sinks.pin?.(entry.pin.v);
    if (this.reducedMotion || this.#hidden) {
      // immediate state cue
      this.#lifecycle.cancelChannel(id, 'pin');
      entry.pin.v = pinned ? 1 : 0;
      return write();
    }
    this.#play(id, 'pin', entry.pin, { v: pinned ? 1 : 0, duration: PIN_CUE_MS, ease: 'out(3)' }, write);
  }

  #moveBounds(id: string, entry: Entry): void {
    const rect = this.#options.rectOf(id);
    if (!rect || entry.hold) return;
    const target = entry.bounds.target;
    const same = target.x === rect.x && target.y === rect.y && target.width === rect.width && target.height === rect.height;
    if (same) return; // already there or already on its way: leave the ticker as it is
    entry.bounds.use(entry.preset);
    entry.bounds.retarget(rect);
  }

  /** Starts an Anime.js animation as the only writer of the channel; the previous one is cancelled in place. */
  #play(id: string, channel: string, state: object, params: AnimationParams, write: () => void, after?: () => void): void {
    let animation: { cancel(): unknown; complete(): unknown } | undefined;
    const handle: MotionHandle = {
      cancel: () => {
        animation?.cancel();
        this.#lifecycle.release(id, channel, handle);
      },
      finish: () => void animation?.complete(), // fires onComplete below
    };
    this.#lifecycle.claim(id, channel, handle);
    animation = animate(state, {
      ...params,
      onUpdate: write,
      onComplete: () => {
        this.#lifecycle.release(id, channel, handle);
        after?.();
      },
    });
    if (this.#hidden) handle.finish(); // no frame will come: write the end state now
  }

  /** Delay on the Anime.js clock, so it pauses, cancels and counts like every other animation. */
  #after(id: string, ms: number, run: () => void): void {
    const channel = `after${this.#sequence++}`;
    let timer: { cancel(): unknown } | undefined;
    const end = () => {
      timer?.cancel();
      this.#lifecycle.release(id, channel, handle);
    };
    const handle: MotionHandle = {
      cancel: end,
      finish: () => {
        end();
        run();
      },
    };
    this.#lifecycle.claim(id, channel, handle);
    timer = createTimer({
      duration: ms,
      onComplete: () => {
        this.#lifecycle.release(id, channel, handle);
        run();
      },
    });
  }

  /** A `scalar` / `tween` channel name is written by one engine only, for the whole life of its target. */
  #own(id: string, channel: string, engine: MotionOwner): void {
    const key = `${id}\u0000${channel}`;
    const owner = this.#owners.get(key);
    if (owner && owner !== engine) throw new Error(`motion channel ${id}:${channel} is owned by ${owner}, not ${engine}`);
    this.#owners.set(key, engine);
  }

  #entry(id: string): Entry {
    const entry = this.#entries.get(id);
    if (!entry) throw new Error(`motion target ${id} is not attached`);
    return entry;
  }

  #stopSprings(entry: Entry): void {
    entry.bounds.stop();
    entry.offset.stop();
    for (const binding of entry.scalars.values()) binding.stop();
  }

  /** Springs skip their ticker under reduced motion and while hidden. */
  #instant = (): boolean => this.#hidden || this.reducedMotion;

  #onVisibility = (): void => {
    this.#hidden = document.hidden;
    if (this.#hidden) this.settleNow();
  };

  /** The OS setting changed: if motion is now reduced (and the app did not override it), stop what runs. */
  #onReducedMotionChange = (): void => {
    if (this.reducedMotion) this.settleNow();
  };
}
