import type { SpringPresetId } from './spring-bindings.svelte';

// Stage tables from docs/04 §7. A liquid link is one scalar `p` (0 = merged into its source,
// 1 = fully separated). The opening preset's stage windows partition `p`; the closing preset
// walks the same partition downward, so a reversal continues from the current shape.

export type LinkKind = 'pill' | 'arc-menu' | 'calendar' | 'alert' | 'note';

/** `span` = how many opening stages a closing stage covers (default 1). */
type Stage = readonly [name: string, ms: number, span?: number];

export interface LiquidPreset {
  /** Key into `motionPresets`. */
  id: string;
  /** `spring({ bounce, duration })` bounce for the elastic channel. */
  bounce: number;
  /** Reduced-motion crossfade length. */
  reducedMs: number;
  stages: readonly Stage[];
}

export interface LiquidKind {
  open: LiquidPreset;
  close: LiquidPreset;
  /** Svelte Spring presets for the layout rect while opening / closing. */
  spring: readonly [open: SpringPresetId, close: SpringPresetId];
}

/** "close reverses current path": same windows, played backward. */
const mirrored = (open: LiquidPreset, spring: SpringPresetId): LiquidKind => ({
  open,
  close: { ...open, stages: [...open.stages].reverse() },
  spring: [spring, spring],
});

export const liquidKinds: Record<LinkKind, LiquidKind> = {
  pill: {
    open: {
      id: 'droplet-split',
      bounce: 0.22,
      reducedMs: 100,
      stages: [['bulge', 140], ['stretch', 160], ['neck', 60], ['travel', 100], ['swell', 100]],
    },
    close: {
      id: 'droplet-merge',
      bounce: 0.16,
      reducedMs: 80,
      stages: [['shrink', 160], ['travel', 140], ['neck', 90], ['merge', 90, 2]],
    },
    spring: ['pointer-impact-rebound', 'pill-retarget'],
  },
  'arc-menu': mirrored(
    { id: 'arc-menu-unfold', bounce: 0.18, reducedMs: 100, stages: [['bulge', 120], ['form', 180], ['settle', 180]] },
    'arc-wheel-fling-settle',
  ),
  calendar: mirrored(
    {
      id: 'calendar-grow',
      bounce: 0.14,
      reducedMs: 100,
      stages: [['bulge', 140], ['stretch', 220], ['content', 160], ['settle', 100]],
    },
    'calendar-layout-settle',
  ),
  alert: mirrored(
    { id: 'alert-reveal', bounce: 0.12, reducedMs: 90, stages: [['bulge', 90], ['droplet', 150], ['settle', 120]] },
    'pill-retarget',
  ),
  note: {
    open: { id: 'note-tear', bounce: 0.12, reducedMs: 120, stages: [['tear', 180], ['lift', 240], ['drift', 280]] },
    close: { id: 'note-fold-back', bounce: 0.1, reducedMs: 100, stages: [['fold', 180], ['drift', 240], ['merge', 140]] },
    spring: ['main-hover-bounds', 'arc-wheel-fling-settle'],
  },
};

interface Interval {
  name: string;
  ms: number;
  from: number;
  to: number;
}

/** The `p` interval each stage covers, in play order. */
function intervals(kind: LiquidKind, opening: boolean): Interval[] {
  const total = kind.open.stages.reduce((sum, [, ms]) => sum + ms, 0);
  const bounds = [0];
  for (const [, ms] of kind.open.stages) bounds.push((bounds.at(-1) ?? 0) + ms / total);
  bounds[bounds.length - 1] = 1; // no float drift at the end of the partition

  if (opening) return kind.open.stages.map(([name, ms], i) => ({ name, ms, from: bounds[i] ?? 0, to: bounds[i + 1] ?? 1 }));

  let index = bounds.length - 1;
  return kind.close.stages.map(([name, ms, span = 1]) => {
    const from = bounds[index] ?? 0;
    index -= span;
    return { name, ms, from, to: bounds[index] ?? 0 };
  });
}

export interface LinkKeyframe {
  to: number;
  duration: number;
  ease: 'linear';
}

/** Anime.js keyframes from the current `p` to the end of the direction; a partly played stage is shortened. */
export function linkKeyframes(kind: LiquidKind, opening: boolean, p: number): LinkKeyframe[] {
  const keyframes: LinkKeyframe[] = [];
  for (const { ms, from, to } of intervals(kind, opening)) {
    const remaining = opening ? to - Math.max(p, from) : Math.min(p, from) - to;
    if (remaining > 0) keyframes.push({ to, duration: (ms * remaining) / Math.abs(to - from), ease: 'linear' });
  }
  return keyframes;
}

/**
 * When the content of an opening link enters, counted from the current `p`: inside the stage named
 * `content` when the preset has one (calendar: 360-520 ms), otherwise when the last stage starts.
 * `windowMs` is set only for a `content` stage; the stagger has to fit inside it.
 */
export function contentWindow(kind: LiquidKind, p: number): { delayMs: number; windowMs?: number } {
  const stages = intervals(kind, true);
  const named = stages.findIndex(({ name }) => name === 'content');
  const index = named >= 0 ? named : stages.length - 1;
  const remaining = stages.map(({ ms, from, to }) => (ms * Math.max(0, to - Math.max(p, from))) / (to - from));
  const delayMs = remaining.slice(0, index).reduce((sum, ms) => sum + ms, 0);
  return named >= 0 ? { delayMs, windowMs: remaining[index] } : { delayMs };
}

/** Stage name and 0..1 progress inside it for the given direction. */
export function stageAt(kind: LiquidKind, opening: boolean, p: number): { stage: string; local: number } {
  const list = intervals(kind, opening);
  const hit = list.find(({ to }) => (opening ? p < to : p > to)) ?? list.at(-1);
  if (!hit) return { stage: '', local: 0 };
  return { stage: hit.name, local: Math.min(Math.max((p - hit.from) / (hit.to - hit.from), 0), 1) };
}
