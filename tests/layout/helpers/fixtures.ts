import {
  hitRect,
  type AlertInput,
  type IslandLayout,
  type LayoutInput,
  type PillInput,
  type UpdateInteractiveRegionsRequest,
} from '../../../src/lib/layout/compute-island-layout';
import { LAYOUT } from '../../../src/lib/layout/layout-tokens';
import type { Rect } from '../../../src/lib/motion/motion-controller.svelte';

/** TEST_PLAN UI-005 viewports (physical px) and POC-005 scales. */
export const SCREENS = [
  [1366, 768],
  [1920, 1080],
  [2560, 1440],
] as const;
export const SCALES = [1, 1.25, 1.5, 2] as const;
/** Width of the overlay in `src-tauri/tauri.conf.json`; `undefined` = the whole work-area width. */
export const WINDOW_WIDTHS = [undefined, 880] as const;

const TASKBAR = 48; // logical px, Windows 11 default [ASUMSI]
export const MAIN_COMPACT = { width: 280, height: 48 }; // same island the motion harness uses
export const MAIN_EXPANDED = { width: 560, height: 220 }; // `size.expanded-shell-max-width`
export const CALENDAR = { width: 430, height: 260 }; // POC_WINDOW_PLAN example dock
export const ARC_ENTRIES = 32;
const PILL_WIDTHS = [120, 96, 168, 140, 104, 132, 150, 110];
const PILL_EXPANDED = { width: 420, height: 260 };

export const workArea = (width: number, height: number, scale: number): Rect => ({ x: 0, y: 0, width, height: height - Math.round(TASKBAR * scale) });

/** `count` pills, highest priority first; the indexes in `expanded` are hovered or pinned. */
export const pills = (count: number, expanded: readonly number[] = []): PillInput[] =>
  Array.from({ length: count }, (_, index) => ({
    id: `pill-${index + 1}`,
    priority: 100 - index,
    size: { width: PILL_WIDTHS[index % PILL_WIDTHS.length] ?? 120, height: 36 },
    ...(expanded.includes(index) ? { expanded: PILL_EXPANDED } : {}),
  }));

export const ALERTS: AlertInput[] = [
  { id: 'alert-calm', priority: 1, size: { width: 220, height: 44 } },
  { id: 'alert-critical', priority: 3, size: { width: 320, height: 64 } },
  { id: 'alert-attention', priority: 2, size: { width: 260, height: 44 } },
];

export interface Host {
  screen: readonly [number, number];
  scale: number;
  windowWidth: number | undefined;
}

export const HOSTS: Host[] = SCREENS.flatMap((screen) => SCALES.flatMap((scale) => WINDOW_WIDTHS.map((windowWidth) => ({ screen, scale, windowWidth }))));

export const hostName = (host: Host) => `${host.screen.join('x')}@${host.scale * 100}% window ${host.windowWidth ?? 'full'}`;

export function input(host: Host, state: Partial<Omit<LayoutInput, 'workArea' | 'dpiScale' | 'constraints'>> = {}): LayoutInput {
  return {
    workArea: workArea(host.screen[0], host.screen[1], host.scale),
    dpiScale: host.scale,
    main: MAIN_COMPACT,
    pills: [],
    alerts: [],
    ...state,
    constraints: { windowWidth: host.windowWidth },
  };
}

const EXPANSIONS: Record<number, number[][]> = {
  0: [[]],
  1: [[], [0]],
  3: [[], [0], [1], [2], [0, 2]],
  6: [[], [0], [1], [2], [3], [4], [5], [0, 5]],
  8: [[], [0], [7]],
};

/** Every combination of state the solver has to keep sound on one host: 456 layouts. */
export function* states(host: Host): Generator<LayoutInput> {
  for (const main of [MAIN_COMPACT, MAIN_EXPANDED])
    for (const calendar of [undefined, CALENDAR])
      for (const arc of [undefined, { entryCount: ARC_ENTRIES, focusedIndex: 0 }])
        for (const alerts of [[], ALERTS.slice(1, 2), ALERTS])
          for (const [count, variants] of Object.entries(EXPANSIONS))
            for (const expanded of variants) yield input(host, { main, calendar, arc, alerts, pills: pills(Number(count), expanded) });
}

export const describeState = (state: LayoutInput) =>
  `main ${state.main.width} cal ${Boolean(state.calendar)} arc ${Boolean(state.arc)} alerts ${state.alerts.length} pills ${state.pills.map((pill) => (pill.expanded ? 'E' : 'c')).join('')}`;

const EPS = 1e-6;
const right = (r: Rect) => r.x + r.width;
const bottom = (r: Rect) => r.y + r.height;
/** Chebyshev separation: how far two rects are apart on the axis that separates them most. */
export const separation = (a: Rect, b: Rect) => Math.max(a.x - right(b), b.x - right(a), a.y - bottom(b), b.y - bottom(a));
export const contains = (outer: Rect, inner: Rect) =>
  inner.x >= outer.x - EPS && inner.y >= outer.y - EPS && right(inner) <= right(outer) + EPS && bottom(inner) <= bottom(outer) + EPS;

/** Every surface the layout draws; `arc-label` is drawn but not interactive. */
export function surfaces(layout: IslandLayout): { id: string; rect: Rect }[] {
  return [
    { id: 'main', rect: layout.mainRect },
    ...(layout.calendarRect ? [{ id: 'calendar', rect: layout.calendarRect }] : []),
    ...(layout.arcMenu?.slots ?? []).map((rect, index) => ({ id: `arc-slot-${index}`, rect })),
    ...(layout.arcMenu?.labelRect ? [{ id: 'arc-label', rect: layout.arcMenu.labelRect }] : []),
    ...[...layout.alertRects, ...layout.pillRects].map(({ id, rect }) => ({ id, rect })),
    ...(layout.moreRect ? [{ id: 'more', rect: layout.moreRect }] : []),
  ];
}

/** Everything that must hold for any layout. Returns one line per broken invariant. */
export function violations(state: LayoutInput, layout: IslandLayout): string[] {
  const s = layout.dpiScale;
  const found: string[] = [];
  // the gap is twice the hit margin; LAY-003 checks that against the tightest pair and the token
  const gap = 2 * (layout.interactiveRegions[0]?.margin ?? NaN);
  const drawn = surfaces(layout);
  const client: Rect = { x: 0, y: 0, width: layout.windowBounds.width / s, height: layout.windowBounds.height / s };
  const area = state.workArea;
  const onGrid = (r: Rect) => [r.x, r.y, r.width, r.height].every((v) => Math.abs(v * s - Math.round(v * s)) < EPS);

  // no unintended overlap: every pair keeps the gap (the label belongs to the arc it sits in)
  drawn.forEach((a, index) => {
    for (const b of drawn.slice(index + 1)) {
      const sameArc = a.id.startsWith('arc-') && b.id.startsWith('arc-') && (a.id === 'arc-label' || b.id === 'arc-label');
      if (!sameArc && separation(a.rect, b.rect) < gap - EPS) found.push(`${a.id} and ${b.id} are ${separation(a.rect, b.rect)} apart`);
    }
  });

  // interactive regions are exactly the interactive surfaces, same ids, same rects
  const interactive = drawn.filter((surface) => surface.id !== 'arc-label');
  const regions = layout.interactiveRegions.map((region) => ({ id: region.id, rect: { x: region.x, y: region.y, width: region.w, height: region.h } }));
  if (JSON.stringify(regions) !== JSON.stringify(interactive)) found.push('interactive regions differ from the drawn surfaces');
  if (new Set(regions.map((region) => region.id)).size !== regions.length) found.push('duplicate region id');

  // hit boxes: on the device pixel grid, inside the window, never overlapping each other
  const hits = layout.interactiveRegions.map((region) => ({ id: region.id, rect: hitRect(region) }));
  hits.forEach((a, index) => {
    if (!onGrid(a.rect)) found.push(`hit box ${a.id} is off the pixel grid`);
    if (!contains(client, a.rect)) found.push(`hit box ${a.id} leaves the window`);
    if (a.rect.width <= 0 || a.rect.height <= 0) found.push(`hit box ${a.id} is empty`);
    for (const b of hits.slice(index + 1)) if (separation(a.rect, b.rect) < -EPS) found.push(`hit boxes ${a.id} and ${b.id} overlap`);
  });
  for (const surface of drawn) if (!onGrid(surface.rect)) found.push(`${surface.id} is off the pixel grid`);
  if (layout.arcMenu && !contains(client, layout.arcMenu.rect)) found.push('arc zone leaves the window');

  // the window is whole device pixels inside the work area
  const bounds = layout.windowBounds;
  if (![bounds.x, bounds.y, bounds.width, bounds.height].every(Number.isInteger)) found.push('window bounds are not whole pixels');
  if (!contains(area, bounds)) found.push('window leaves the work area');

  // every pill and alert is either placed or condensed, never both, never lost
  const placed = [...layout.pillRects, ...layout.alertRects].map((item) => item.id);
  const wanted = [...state.pills, ...state.alerts].map((item) => item.id);
  if ([...placed, ...layout.condensedItems].sort().join() !== [...wanted].sort().join()) found.push('placed + condensed is not the input set');
  if (layout.pillRects.length > LAYOUT.maxVisiblePills) found.push('more than six pills visible');
  if (layout.condensedItems.length > 0 && !layout.moreRect) found.push('condensed items without a More chip');

  // requested surfaces exist
  if (state.calendar && !layout.calendarRect) found.push('calendar was not placed');
  if (state.arc && !layout.arcMenu?.slots.length) found.push('arc menu has no slot');
  return found;
}

/**
 * Mirror of `RegionSnapshot::nearest` in `src-tauri/src/platform/windows/poc/regions.rs`:
 * physical client px in, `(distance in logical px, region id)` out; 0 means interactive.
 */
export function nativeNearest(request: UpdateInteractiveRegionsRequest, clientX: number, clientY: number): { distance: number; id: string } | undefined {
  const x = clientX / request.dpiScale;
  const y = clientY / request.dpiScale;
  let best: { distance: number; id: string } | undefined;
  for (const r of request.regions) {
    const dx = Math.max(r.x - r.margin - x, x - (r.x + r.w + r.margin), 0);
    const dy = Math.max(r.y - r.margin - y, y - (r.y + r.h + r.margin), 0);
    const distance = Math.hypot(dx, dy);
    if (!best || distance < best.distance) best = { distance, id: r.id };
  }
  return best;
}
