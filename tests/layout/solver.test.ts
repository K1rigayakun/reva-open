import { describe, expect, it } from 'vitest';
import registry from '../../features/feature-registry.v1.json';
import { arcEntryFor, buildArcEntries } from '../../src/lib/layout/arc-entries';
import { computeIslandLayout, hitRect, layoutRect, toRegionRequest, type LayoutInput } from '../../src/lib/layout/compute-island-layout';
import { LAYOUT } from '../../src/lib/layout/layout-tokens';
import {
  ALERTS,
  ARC_ENTRIES,
  CALENDAR,
  contains,
  describeState,
  hostName,
  HOSTS,
  input,
  MAIN_COMPACT,
  MAIN_EXPANDED,
  nativeNearest,
  pills,
  separation,
  states,
  violations,
  type Host,
} from './helpers/fixtures';

const EPS = 1e-6;
/** Runs `check` on every state of every host and returns the first few failures, labelled. */
function sweep(check: (state: LayoutInput, host: Host) => string[]): { failures: string[]; layouts: number } {
  const failures: string[] = [];
  let layouts = 0;
  for (const host of HOSTS)
    for (const state of states(host)) {
      layouts += 1;
      if (failures.length < 12) for (const problem of check(state, host)) failures.push(`${hostName(host)} | ${describeState(state)} | ${problem}`);
    }
  return { failures, layouts };
}

const FULL = { windowWidth: undefined };
const everything = (host: Host): LayoutInput =>
  input(host, { calendar: CALENDAR, arc: { entryCount: ARC_ENTRIES, focusedIndex: 0 }, alerts: ALERTS, pills: pills(6, [1]) });

describe('LAY-001 no unintended overlap', () => {
  it('keeps every invariant on every host and state of the matrix', () => {
    const { failures, layouts } = sweep((state) => violations(state, computeIslandLayout(state)));
    expect(failures).toEqual([]);
    expect(layouts).toBe(HOSTS.length * 456);
  });

  it('UI-005: 1, 3 and 6 pills fit at 1366x768, 1920x1080 and 2560x1440; a seventh and eighth condense into More', () => {
    for (const screen of [[1366, 768], [1920, 1080], [2560, 1440]] as const) {
      const host = { screen, scale: 1, ...FULL };
      for (const count of [1, 3, 6]) {
        const layout = computeIslandLayout(input(host, { pills: pills(count) }));
        expect(layout.pillRects.map((pill) => pill.id)).toEqual(pills(count).map((pill) => pill.id));
        expect(layout.condensedItems).toEqual([]);
        expect(layout.moreRect).toBeUndefined();
      }
      const crowded = computeIslandLayout(input(host, { pills: pills(8) }));
      expect(crowded.pillRects).toHaveLength(6);
      expect(crowded.condensedItems).toEqual(['pill-7', 'pill-8']); // lowest priority goes first
      expect(crowded.moreRect).toBeDefined();
    }
  });

  it('places by priority, not by input order, and balances the island row left and right', () => {
    const host = { screen: [1920, 1080] as const, scale: 1, ...FULL };
    const forward = computeIslandLayout(input(host, { pills: pills(4) }));
    const reversed = computeIslandLayout(input(host, { pills: pills(4).reverse() }));
    expect(reversed).toEqual(forward);
    const [first, second] = forward.pillRects;
    expect(first?.rect.x).toBeLessThan(forward.mainRect.x); // nearest slot, left wins the tie
    expect(second?.rect.x).toBeGreaterThan(forward.mainRect.x);
    expect(first?.rect.x).toBe(forward.mainRect.x - LAYOUT.gap - 120);
  });

  it('moves pills out of the arc zone and the dock zone instead of covering them', () => {
    const host = { screen: [1920, 1080] as const, scale: 1, ...FULL };
    const open = computeIslandLayout(input(host, { calendar: CALENDAR, arc: { entryCount: ARC_ENTRIES, focusedIndex: 0 }, pills: pills(6) }));
    const zone = open.arcMenu?.rect;
    expect(zone).toBeDefined();
    for (const pill of open.pillRects) {
      if (zone) expect(separation(pill.rect, zone)).toBeGreaterThanOrEqual(LAYOUT.gap);
      if (open.calendarRect) expect(separation(pill.rect, open.calendarRect)).toBeGreaterThanOrEqual(LAYOUT.gap);
    }
  });

  it('rejects ids that would collide inside one snapshot', () => {
    const host = HOSTS[0] as Host;
    expect(() => computeIslandLayout(input(host, { pills: [...pills(1), ...pills(1)] }))).toThrow(/duplicated/);
    expect(() => computeIslandLayout(input(host, { alerts: [{ id: 'main', priority: 1, size: { width: 10, height: 10 } }] }))).toThrow(/reserved/);
    expect(() => computeIslandLayout({ ...input(host), dpiScale: 0 })).toThrow(RangeError);
  });
});

describe('LAY-002 two activations reach all 240 features', () => {
  const entries = buildArcEntries(registry.features);
  const entryIds = new Set(entries.map((entry) => entry.id));

  it('has an arc entry for the home of every registry feature, Quick Search first, Settings last', () => {
    expect(registry.features.map((feature) => feature.id)).toEqual(Array.from({ length: 240 }, (_, index) => index + 1));
    expect(entries[0]?.id).toBe('quick-search');
    expect(entries.at(-1)?.id).toBe('settings');
    expect(entryIds.size).toBe(entries.length);
    const unreachable = registry.features.filter((feature) => !entryIds.has(arcEntryFor(feature)) || !entryIds.has(`category:${feature.categoryId}`));
    expect(unreachable.map((feature) => feature.id)).toEqual([]);
    expect(entries.filter((entry) => entry.kind === 'category')).toHaveLength(15);
  });

  it('orders pinned before recent without duplicates', () => {
    const ids = buildArcEntries(registry.features, [32, 1], [1, 235]).map((entry) => entry.id);
    expect(ids.slice(6, 9)).toEqual(['feature:32', 'feature:1', 'feature:235']);
  });

  it('activation 1 (island) and activation 2 (focused entry) are hittable for every entry on every host', () => {
    const failures: string[] = [];
    for (const host of HOSTS)
      for (const main of [MAIN_COMPACT, MAIN_EXPANDED])
        for (const calendar of [undefined, CALENDAR])
          for (let focusedIndex = 0; focusedIndex < entries.length; focusedIndex++) {
            const state = input(host, { main, calendar, alerts: ALERTS, pills: pills(6), arc: { entryCount: entries.length, focusedIndex } });
            const layout = computeIslandLayout(state);
            const ids = layout.interactiveRegions.map((region) => region.id);
            const problems = violations(state, layout);
            if (!ids.includes('main')) problems.push('island is not interactive');
            if (!ids.includes('arc-slot-0')) problems.push('focused entry is not interactive');
            // slots past the end of the list must not stay interactive
            if ((layout.arcMenu?.slots.length ?? 0) > entries.length - focusedIndex) problems.push('empty slot is interactive');
            if (failures.length < 12) for (const problem of problems) failures.push(`${hostName(host)} focus ${focusedIndex}: ${problem}`);
          }
    expect(failures).toEqual([]);
  });

  it('turning the wheel does not change geometry until the list runs out', () => {
    const host = { screen: [1920, 1080] as const, scale: 1.25, ...FULL };
    const at = (focusedIndex: number) => computeIslandLayout(input(host, { arc: { entryCount: entries.length, focusedIndex } }));
    expect(at(0).arcMenu?.slots).toHaveLength(4);
    expect(at(17)).toEqual(at(0)); // same snapshot: no IPC while scrolling
    expect(at(entries.length - 1).arcMenu?.slots).toHaveLength(1);
    expect(at(entries.length - 1).arcMenu?.rect).toEqual(at(0).arcMenu?.rect); // the reserved zone stays
  });
});

describe('LAY-003 interactive regions are the rendered hit boxes', () => {
  it('native hit-testing and the rendered hit boxes own exactly the same device pixels, edges and gaps included', () => {
    const failures: string[] = [];
    let compared = 0;
    for (const host of HOSTS) {
      const layout = computeIslandLayout(everything(host));
      const request = toRegionRequest(layout, 1);
      const s = layout.dpiScale;
      // what the DOM draws: whole device pixels, [left, right) x [top, bottom)
      const boxes = layout.interactiveRegions.map((region) => {
        const rect = hitRect(region);
        return { id: region.id, x0: Math.round(rect.x * s), y0: Math.round(rect.y * s), x1: Math.round((rect.x + rect.width) * s), y1: Math.round((rect.y + rect.height) * s) };
      });
      const probe = (px: number, py: number) => {
        compared += 1;
        const rendered = boxes.find((box) => px >= box.x0 && px < box.x1 && py >= box.y0 && py < box.y1)?.id;
        const native = nativeNearest(request, px, py);
        const nativeId = native && native.distance <= 0 ? native.id : undefined; // `distance <= 0.0` in watcher.rs
        if (rendered !== nativeId && failures.length < 12) failures.push(`${hostName(host)} (${px},${py}): rendered ${rendered}, native ${nativeId}`);
      };
      const { width, height } = layout.windowBounds;
      const reach = 3 * Math.round(LAYOUT.gap * s);
      for (const box of boxes) {
        // through the middle across the whole window, and along both sides of every edge
        for (let px = 0; px < width; px++) probe(px, Math.floor((box.y0 + box.y1) / 2));
        for (let py = 0; py < height; py++) probe(Math.floor((box.x0 + box.x1) / 2), py);
        for (const py of [box.y0 - 1, box.y0, box.y1 - 1, box.y1]) for (let px = box.x0 - reach; px < box.x1 + reach; px++) probe(px, py);
        for (const px of [box.x0 - 1, box.x0, box.x1 - 1, box.x1]) for (let py = box.y0 - reach; py < box.y1 + reach; py++) probe(px, py);
      }
    }
    expect(failures).toEqual([]);
    expect(compared).toBeGreaterThan(500_000);
  });

  it('the snapshot is the layout regions, one scale, one revision, shifted half a device pixel for the inclusive native compare', () => {
    const layout = computeIslandLayout(everything({ screen: [1920, 1080], scale: 1.25, ...FULL }));
    const request = toRegionRequest(layout, 42);
    expect(request.revision).toBe(42);
    expect(request.dpiScale).toBe(1.25);
    expect(request.regions.map((region) => region.id)).toEqual([
      'main', 'calendar', 'arc-slot-0', 'arc-slot-1', 'alert-critical', 'alert-attention', 'alert-calm',
      'pill-1', 'pill-2', 'pill-3', 'pill-4', 'pill-5', 'pill-6',
    ]);
    expect(request.regions).toEqual(layout.interactiveRegions.map((region) => ({ ...region, x: region.x - 0.5 / 1.25, y: region.y - 0.5 / 1.25 })));
    expect(request.regions.length).toBeLessThanOrEqual(64); // MAX_REGIONS in regions.rs
    for (const region of request.regions) expect(layoutRect(layout, region.id.startsWith('arc-slot') ? 'arc' : region.id)).toBeDefined();
  });

  it('the margin is exactly half the gap in device pixels at every scale, so hit boxes that are neighbours touch', () => {
    for (const host of HOSTS) {
      const s = host.scale;
      // the tightest pair of the whole matrix is two surfaces the solver put side by side
      let tightest = Infinity;
      let margin = NaN;
      for (const state of states(host)) {
        const layout = computeIslandLayout(state);
        margin = Math.round((layout.interactiveRegions[0]?.margin ?? NaN) * s);
        const rects = layout.interactiveRegions.map((region) => ({ x: region.x, y: region.y, width: region.w, height: region.h }));
        rects.forEach((a, index) => {
          for (const b of rects.slice(index + 1)) tightest = Math.min(tightest, Math.round(separation(a, b) * s));
        });
      }
      expect(tightest, hostName(host)).toBe(2 * margin);
      expect(Math.abs(tightest - LAYOUT.gap * s), hostName(host)).toBeLessThanOrEqual(1); // within one device px of the token
    }
  });

  it('island, dock, alerts and row neighbours leave no click-through pixel between them, and none is owned twice', () => {
    const failures: string[] = [];
    let checked = 0;
    for (const host of HOSTS)
      for (const main of [MAIN_COMPACT, MAIN_EXPANDED]) {
        const layout = computeIslandLayout(input(host, { main, calendar: CALENDAR, alerts: ALERTS.slice(1), pills: pills(4) }));
        const request = toRegionRequest(layout, 1);
        const s = host.scale;
        const hit = (id: string) => {
          const region = layout.interactiveRegions.find((candidate) => candidate.id === id);
          return region && hitRect(region);
        };
        const alerts = layout.alertRects.map((alert) => alert.id);
        const column = ['main', 'calendar', ...alerts.filter((id) => (hit(id)?.y ?? 0) > (hit('calendar')?.y ?? Infinity))];
        const pairs: (readonly [string, string, 'x' | 'y'])[] = column.slice(1).map((id, index) => [column[index] as string, id, 'y'] as const);
        // row neighbours of the island, where the host is wide enough to have them
        for (const pill of layout.pillRects) {
          const box = hit(pill.id);
          const island = hit('main');
          if (box && island && box.y < island.y + island.height && box.y + box.height > island.y && Math.abs(separation(box, island)) < 2 / s) pairs.push(['main', pill.id, 'x']);
        }
        for (const [first, second, axis] of pairs) {
          const a = hit(first);
          const b = hit(second);
          if (!a || !b) continue;
          if (Math.abs(separation(a, b)) > EPS) failures.push(`${hostName(host)} main ${main.width}: ${first} and ${second} are ${separation(a, b) * s} device px apart`);
          // walk the device pixels from inside one box to inside the other: every one has exactly one owner
          const fixed =
            axis === 'y'
              ? Math.round(((Math.max(a.x, b.x) + Math.min(a.x + a.width, b.x + b.width)) / 2) * s)
              : Math.round(((Math.max(a.y, b.y) + Math.min(a.y + a.height, b.y + b.height)) / 2) * s);
          const from = Math.round((axis === 'y' ? Math.min(a.y, b.y) : Math.min(a.x, b.x)) * s);
          const to = Math.round((axis === 'y' ? Math.max(a.y + a.height, b.y + b.height) : Math.max(a.x + a.width, b.x + b.width)) * s);
          for (let p = from; p < to; p++) {
            const [px, py] = axis === 'y' ? [fixed, p] : [p, fixed];
            const owners = request.regions.filter((region) => (nativeNearest({ ...request, regions: [region] }, px, py)?.distance ?? 1) <= 0).map((region) => region.id);
            if (owners.length !== 1 && failures.length < 12) failures.push(`${hostName(host)} main ${main.width} (${px},${py}) between ${first} and ${second}: owners [${owners}]`);
          }
        }
        // the island and its dock are neighbours on every host; narrow hosts have no row neighbours
        if (pairs.length < 1) failures.push(`${hostName(host)}: no neighbours to check`);
        checked += pairs.length;
      }
    expect(failures).toEqual([]);
    expect(checked).toBeGreaterThan(150);
  });
});

describe('LAY-005 coordinates match at 100, 125, 150 and 200%', () => {
  it('centres the island on the monitor at every scale and screen size', () => {
    for (const host of HOSTS) {
      const state = input(host);
      const layout = computeIslandLayout(state);
      const s = host.scale;
      const centre = layout.windowBounds.x + (layout.mainRect.x + layout.mainRect.width / 2) * s;
      expect(Math.abs(centre - state.workArea.width / 2), hostName(host)).toBeLessThanOrEqual(1); // device px
      expect(layout.windowBounds.y + layout.mainRect.y * s).toBe(Math.round(LAYOUT.safeMargin * s));
      expect(layout.mainRect.width * s).toBeCloseTo(Math.min(Math.round(MAIN_COMPACT.width * s), layout.windowBounds.width - 2 * Math.round(LAYOUT.safeMargin * s)), 6);
    }
  });

  it('gives the same logical layout at every scale once the work area is the same logical size', () => {
    // 1920x1080@100% and 3840x2160@200% are the same desktop in logical px
    const base = computeIslandLayout({ ...everything({ screen: [1920, 1080], scale: 1, ...FULL }), workArea: { x: 0, y: 0, width: 1920, height: 1032 } });
    const doubled = computeIslandLayout({ ...everything({ screen: [3840, 2160], scale: 2, ...FULL }), workArea: { x: 0, y: 0, width: 3840, height: 2064 } });
    expect(doubled.interactiveRegions.map((region) => region.id)).toEqual(base.interactiveRegions.map((region) => region.id));
    doubled.interactiveRegions.forEach((region, index) => {
      const other = base.interactiveRegions[index];
      // arc slots sit on a circle: at 200% they round to the nearer half logical px
      for (const key of ['x', 'y', 'w', 'h', 'margin'] as const) expect(Math.abs(region[key] - (other?.[key] ?? NaN)), `${region.id}.${key}`).toBeLessThanOrEqual(0.5);
    });
    expect(doubled.windowBounds).toEqual({ x: 0, y: 0, width: base.windowBounds.width * 2, height: base.windowBounds.height * 2 });
  });

  it('positions the window like the native host: centred with truncating division, top of the work area', () => {
    const layout = computeIslandLayout({ ...input({ screen: [1921, 1080], scale: 1.25, windowWidth: 880 }), workArea: { x: 100, y: 30, width: 1921, height: 1020 } });
    expect(layout.windowBounds).toMatchObject({ x: 100 + Math.floor((1921 - 1100) / 2), y: 30, width: 1100 });
  });

  it('maps device pixels back to the region they were drawn in (physical / dpiScale, as native does)', () => {
    for (const host of HOSTS) {
      const layout = computeIslandLayout(everything(host));
      const request = toRegionRequest(layout, 1);
      for (const region of request.regions) {
        const rect = hitRect(region);
        const s = host.scale;
        const corners = [
          [Math.round(rect.x * s) + 1, Math.round(rect.y * s) + 1],
          [Math.round((rect.x + rect.width) * s) - 2, Math.round((rect.y + rect.height) * s) - 2],
        ] as const;
        for (const [px, py] of corners) expect(nativeNearest(request, px, py), `${hostName(host)} ${region.id}`).toEqual({ distance: 0, id: region.id });
        // two device px outside the hit box, on the side facing away from every neighbour: not interactive
        const above = nativeNearest(request, Math.round((rect.x + rect.width / 2) * s), Math.round(rect.y * s) - 2);
        if (region.id === 'main') expect(above?.distance).toBeGreaterThan(0);
      }
    }
  });
});

describe('LAY-006 nothing covers primary access or traps the pointer', () => {
  it('hovering a pill never moves it: the expanded rect contains the compact one, and nothing above it in the order changes', () => {
    const { failures } = sweep((state) => {
      const before = computeIslandLayout(state);
      const problems: string[] = [];
      for (const pill of before.pillRects.filter((placed) => !placed.expanded)) {
        const hovered = { ...state, pills: state.pills.map((p) => (p.id === pill.id ? { ...p, expanded: { width: 420, height: 260 } } : p)) };
        const after = computeIslandLayout(hovered);
        const grown = after.pillRects.find((placed) => placed.id === pill.id);
        if (!grown?.expanded) problems.push(`${pill.id} vanished on hover`);
        else if (!contains(grown.rect, pill.rect)) problems.push(`${pill.id} moved away from the pointer on hover`);
        for (const error of violations(hovered, after)) problems.push(`hover ${pill.id}: ${error}`);
        // everything placed before this pill stays exactly where it was
        const fixed = ['mainRect', 'calendarRect', 'arcMenu', 'alertRects'] as const;
        for (const key of fixed) if (JSON.stringify(after[key]) !== JSON.stringify(before[key])) problems.push(`hover ${pill.id} moved ${key}`);
        const priority = state.pills.find((p) => p.id === pill.id)?.priority ?? 0;
        for (const other of before.pillRects) {
          const higher = (state.pills.find((p) => p.id === other.id)?.priority ?? 0) > priority;
          const now = after.pillRects.find((placed) => placed.id === other.id);
          // a higher pill may only disappear to make room for More, never shift
          if (higher && now && JSON.stringify(now) !== JSON.stringify(other)) problems.push(`hover ${pill.id} moved ${other.id}`);
        }
      }
      return problems;
    });
    expect(failures).toEqual([]);
  });

  it('the island stays where it is and stays interactive in every state', () => {
    const { failures } = sweep((state, host) => {
      const layout = computeIslandLayout(state);
      const bare = computeIslandLayout(input(host, { main: state.main }));
      const problems: string[] = [];
      if (JSON.stringify(layout.mainRect) !== JSON.stringify(bare.mainRect)) problems.push('island moved');
      if (layout.interactiveRegions[0]?.id !== 'main') problems.push('island is not the first region');
      if (layout.mainRect.y * layout.dpiScale !== Math.round(LAYOUT.safeMargin * layout.dpiScale)) problems.push('island left the top edge');
      return problems;
    });
    expect(failures).toEqual([]);
  });

  it('expanding the island keeps the pointer inside it', () => {
    for (const host of HOSTS) {
      const compact = computeIslandLayout(input(host)).mainRect;
      const expanded = computeIslandLayout(input(host, { main: MAIN_EXPANDED })).mainRect;
      expect(contains(expanded, compact), hostName(host)).toBe(true);
    }
  });

  it('calendar, arc, pills and alerts open together without covering one another', () => {
    for (const host of HOSTS) {
      const layout = computeIslandLayout(everything(host));
      const ids = layout.interactiveRegions.map((region) => region.id);
      expect(ids, hostName(host)).toEqual(expect.arrayContaining(['main', 'calendar', 'arc-slot-0']));
      // the critical alert is never the one that gets condensed
      if (layout.condensedItems.some((id) => id.startsWith('alert'))) expect(layout.condensedItems).not.toContain('alert-critical');
      expect(violations(everything(host), layout), hostName(host)).toEqual([]);
    }
  });

  it('a pill with no room to expand is cut and flagged, not laid over a neighbour', () => {
    const host = { screen: [1366, 768] as const, scale: 2, ...FULL };
    const layout = computeIslandLayout(input(host, { calendar: CALENDAR, arc: { entryCount: ARC_ENTRIES, focusedIndex: 0 }, pills: pills(6, [0, 5]) }));
    expect(violations(input(host, { calendar: CALENDAR, arc: { entryCount: ARC_ENTRIES, focusedIndex: 0 }, pills: pills(6, [0, 5]) }), layout)).toEqual([]);
    expect(layout.pillRects.some((pill) => pill.expanded && pill.constrained)).toBe(true);
  });

  it('is a pure function: the same input gives the same layout, so collapsing restores the previous one', () => {
    const state = everything(HOSTS[9] as Host);
    expect(JSON.stringify(computeIslandLayout(state))).toBe(JSON.stringify(computeIslandLayout(structuredClone(state))));
  });
});
