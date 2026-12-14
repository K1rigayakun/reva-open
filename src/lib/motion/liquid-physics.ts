import { linkKeyframes, liquidKinds, type LinkKind } from './liquid-timeline';
import type { LiquidFrame, Rect } from './motion-controller.svelte';

const CAPSULE_RADIUS = 28; // docs/04 §2
const CARD_RADIUS = 16;
const PILL_PULL_PX = 44; // docs/04 §7, measured from the source bounds along the pull axis
const QUARTER_CIRCLE = (4 * (Math.SQRT2 - 1)) / 3;

const openingBounds = new Map(Object.entries(liquidKinds).map(([kind, presets]) => [
  kind,
  linkKeyframes(presets, true, 0).map(({ to }) => to),
]));

function smoothProgress(p: number, from: number, to: number): number {
  const t = Math.min(1, Math.max(0, (p - from) / (to - from)));
  return t * t * (3 - 2 * t);
}

function mix(from: number, to: number, t: number): number {
  return from * (1 - t) + to * t;
}

function validRect({ x, y, width, height }: Rect): boolean {
  return [x, y, width, height, x + width, y + height].every(Number.isFinite) && width >= 0 && height >= 0;
}

function roundedRect({ x, y, width, height }: Rect, radius: number): string {
  const right = x + width;
  const bottom = y + height;
  const r = Math.min(radius, width / 2, height / 2);
  const inset = r * (1 - QUARTER_CIRCLE);

  return `M ${x + r} ${y} H ${right - r} ` +
    `C ${right - inset} ${y} ${right} ${y + inset} ${right} ${y + r} V ${bottom - r} ` +
    `C ${right} ${bottom - inset} ${right - inset} ${bottom} ${right - r} ${bottom} H ${x + r} ` +
    `C ${x + inset} ${bottom} ${x} ${bottom - inset} ${x} ${bottom - r} V ${y + r} ` +
    `C ${x} ${y + inset} ${x + inset} ${y} ${x + r} ${y} Z`;
}

/**
 * Filled silhouette in the rects' shared SVG coordinate space. Keep source and target
 * roles fixed on merge: p = 0 is merged into source, p = 1 is fully open.
 * Use nonzero fill and no stroke: a zero-width bridge retraces its centerline.
 * Finite p is clamped to [0, 1]. Zero rect dimensions are allowed. Invalid or
 * overflowing geometry throws RangeError. Reduced-motion presentation is left to the sink.
 */
export function path(kind: LinkKind, sourceRect: Rect, targetRect: Rect, frame: LiquidFrame): string {
  const bounds = openingBounds.get(kind);
  if (!bounds || !Number.isFinite(frame.p) || !validRect(sourceRect) || !validRect(targetRect)) {
    throw new RangeError('Invalid liquid kind, progress, or rectangle');
  }

  const p = Math.min(1, Math.max(0, frame.p));
  const [bulgeEnd, formEnd, neckEnd, travelEnd] = bounds;
  const sourceX = sourceRect.x + sourceRect.width / 2;
  const sourceY = sourceRect.y + sourceRect.height / 2;
  const targetX = targetRect.x + targetRect.width / 2;
  const targetY = targetRect.y + targetRect.height / 2;
  const dx = targetX - sourceX;
  const dy = targetY - sourceY;
  const distance = Math.hypot(dx, dy);
  if (!Number.isFinite(distance)) throw new RangeError('Liquid center distance overflowed');

  const ux = distance === 0 ? 0 : dx / distance;
  const uy = distance === 0 ? 0 : dy / distance;
  const sourceEdge = Math.min(
    distance,
    ux === 0 ? distance : sourceRect.width / 2 / Math.abs(ux),
    uy === 0 ? distance : sourceRect.height / 2 / Math.abs(uy),
  );
  const bulge = smoothProgress(p, 0, bulgeEnd);
  // Calendar needs its full silhouette by the start of the content stage.
  let growth = smoothProgress(p, bulgeEnd, kind === 'calendar' ? formEnd : 1);
  let reach = mix(sourceEdge * bulge, distance, growth);
  let bridge = bulge * (1 - smoothProgress(p, bulgeEnd, formEnd));

  if (kind === 'pill') {
    const snap = Math.min(distance, sourceEdge + PILL_PULL_PX);
    const pull = mix(sourceEdge * bulge, snap, smoothProgress(p, bulgeEnd, neckEnd));
    reach = mix(pull, distance, smoothProgress(p, neckEnd, travelEnd));
    growth = smoothProgress(p, travelEnd, 1);
    bridge = bulge * (1 - smoothProgress(p, formEnd, neckEnd));
  }

  const position = distance === 0 ? 0 : reach / distance;
  const x = mix(sourceX, targetX, position);
  const y = mix(sourceY, targetY, position);
  const diameter = Math.min(
    sourceRect.width * 0.68, sourceRect.height * 0.68, targetRect.width * 0.68, targetRect.height * 0.68,
    CAPSULE_RADIUS * 2,
  ) * bulge;
  const width = mix(diameter, targetRect.width, growth);
  const height = mix(diameter, targetRect.height, growth);
  const finalRadius = kind === 'arc-menu' ? Math.min(targetRect.width, targetRect.height) / 2
    : kind === 'calendar' || kind === 'note' ? CARD_RADIUS : CAPSULE_RADIUS;
  const radius = mix(diameter / 2, finalRadius, growth);
  const lobe = growth === 1 ? targetRect : { x: x - width / 2, y: y - height / 2, width, height };

  const sourceHalf = Math.min(sourceRect.width, sourceRect.height) * 0.35 * bridge;
  const lobeHalf = Math.min(width, height) * 0.35 * bridge;
  const waist = Math.min(sourceHalf, lobeHalf) * 0.15;
  // Offset both sides along the normal. Zero width gives identical curves in opposite directions.
  const at = (along: number, offset: number) =>
    `${mix(sourceX, x, along) - uy * offset} ${mix(sourceY, y, along) + ux * offset}`;
  const neck = `M ${at(0, -sourceHalf)} C ${at(1 / 3, -waist)} ${at(2 / 3, -waist)} ${at(1, -lobeHalf)} ` +
    `L ${at(1, lobeHalf)} C ${at(2 / 3, waist)} ${at(1 / 3, waist)} ${at(0, sourceHalf)} Z`;

  const d = `${roundedRect(sourceRect, CAPSULE_RADIUS)} ${roundedRect(lobe, radius)} ${neck}`;
  if (/NaN|Infinity/.test(d)) throw new RangeError('Liquid path coordinates overflowed');
  return d;
}
