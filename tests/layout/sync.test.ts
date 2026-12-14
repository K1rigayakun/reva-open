import { describe, expect, it, vi, onTestFinished } from 'vitest';
import { computeIslandLayout, toRegionRequest, type LayoutInput, type UpdateInteractiveRegionsRequest } from '../../src/lib/layout/compute-island-layout';
import { bootstrapQueue, canActivateLayout, createGestureCapture, emitLayoutEvent, gestureTypes, type GeometryPort, layoutAttempt, LayoutSync, markPreMutationError, measureClient, updateStatus, type LayoutHost } from '../../src/lib/layout/layout-sync.svelte';
import { MotionController, type Rect } from '../../src/lib/motion/motion-controller.svelte';
import type { BootstrapState, GeometryReading } from '../../src/lib/services/tauri-client';
import { CALENDAR, input, MAIN_EXPANDED, pills } from './helpers/fixtures';

const HOST = { screen: [1920, 1080] as const, scale: 1.25, windowWidth: 880 };
const state = (extra: Parameters<typeof input>[1] = {}): LayoutInput => input(HOST, extra);
const wide = input({ ...HOST, scale: 1 });
const narrow = input({ ...HOST, scale: 1, windowWidth: 640 });

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

/** Stand-in for `RegionStore::apply` (regions.rs): a revision must be strictly newer, the swap is whole. */
function native(current = 0) {
  const log: string[] = [];
  const native = {
    log,
    snapshot: undefined as UpdateInteractiveRegionsRequest | undefined,
    sends: 0,
    host: {
      async sendRegions(request) {
        native.sends += 1;
        if (request.revision <= current) {
          log.push(`rejected:${request.revision}`);
          throw { code: 'regions/stale-revision' };
        }
        current = request.revision;
        native.snapshot = request;
        log.push(`regions:${request.revision}`);
      },
      async setWindowBounds(bounds) {
        log.push(`window:${bounds.height}`);
      },
      applied(_layout, revision) {
        log.push(`applied:${revision}`);
      },
    } satisfies LayoutHost,
  };
  return native;
}

describe('LAY-004 revisions are monotonic and a snapshot is applied whole', () => {
  it('rejects every coalesced caller with the error from the shared snapshot', async () => {
    const os = native(10);
    const sync = new LayoutSync(os.host);
    const results = await Promise.allSettled([sync.request(state()), sync.request(state({ pills: pills(2) }))]);
    const rejection = { status: 'rejected', reason: { code: 'regions/stale-revision' } };
    expect(results).toEqual([rejection, rejection]);
    expect(os.log.filter((entry) => entry.startsWith('rejected'))).toEqual(['rejected:1']);
    expect(sync.layout).toBeUndefined();
    expect(sync.revision).toBe(0);
  });

  it('coalesces pending callers onto the newest geometry and waits for its acknowledgement', async () => {
    const os = native();
    const accepted = deferred();
    const release = deferred();
    const sync = new LayoutSync({
      ...os.host,
      async sendRegions(request) {
        await os.host.sendRegions(request);
        accepted.resolve();
        await release.promise;
      },
    });
    const latest = state({ pills: pills(2) });
    const seen: number[] = [];
    const first = sync.request(state()).then(() => seen.push(sync.revision));
    const second = sync.request(latest).then(() => seen.push(sync.revision));
    await accepted.promise;
    try {
      expect(seen).toEqual([]);
      expect(sync.layout).toBeUndefined();
      expect(os.snapshot).toEqual(toRegionRequest(computeIslandLayout(latest), 1));
    } finally {
      release.resolve();
      await Promise.all([first, second]);
    }
    expect(seen).toEqual([1, 1]);
    expect(os.sends).toBe(1);
    expect(sync.layout).toEqual(computeIslandLayout(latest));
  });

  it('suspends input at once and waits for an old publication before the next bootstrap', async () => {
    const started = deferred();
    const release = deferred();
    const sync = new LayoutSync({
      ...native().host,
      async sendRegions() {
        started.resolve();
        await release.promise;
        throw new Error('old session');
      },
    });
    const old = Promise.allSettled([sync.request(state())]);
    await started.promise;
    sync.transition(1, null);
    const issued = vi.fn();
    const next = sync.beforeBootstrap().then(issued);
    await Promise.resolve();
    await Promise.resolve();
    expect(sync.layout).toBeUndefined();
    expect(issued).not.toHaveBeenCalled();
    release.resolve();
    await next;
    expect((await old)[0].status).toBe('rejected');
    expect(issued).toHaveBeenCalledTimes(1);
  });

  it('keeps an in-flight result separate from a later superseding batch and its rejection', async () => {
    const os = native();
    const started = [deferred(), deferred()];
    const release = [deferred(), deferred()];
    const error = new Error('latest snapshot refused');
    const attempted: UpdateInteractiveRegionsRequest[] = [];
    const sync = new LayoutSync({
      ...os.host,
      async sendRegions(request) {
        const index = attempted.push(request) - 1;
        started[index].resolve();
        await release[index].promise;
        if (index === 1) throw error;
        await os.host.sendRegions(request);
      },
    });
    const first = sync.request(state());
    await started[0].promise;
    const latest = state({ pills: pills(3) });
    const later = Promise.allSettled([sync.request(state({ pills: pills(1) })), sync.request(latest)]);
    release[0].resolve();
    await first;
    await started[1].promise;
    try {
      expect(attempted[1]).toEqual(toRegionRequest(computeIslandLayout(latest), 2));
      expect(sync.layout).toEqual(computeIslandLayout(state()));
      expect(sync.revision).toBe(1);
    } finally {
      release[1].resolve();
      await later;
    }
    expect(await later).toEqual([{ status: 'rejected', reason: error }, { status: 'rejected', reason: error }]);
    expect(sync.revision).toBe(os.snapshot?.revision);
  });

  it('positions the client at x=640 before sending a narrower layout', async () => {
    const os = native();
    let client: Rect | undefined;
    const origins: (number | undefined)[] = [];
    const sync = new LayoutSync({
      async setWindowBounds(bounds) { client = bounds; },
      async sendRegions(request) {
        origins.push(client?.x);
        await os.host.sendRegions(request);
      },
    });
    await sync.request(wide);
    expect(client).toMatchObject({ x: 520, width: 880 });
    await sync.request(narrow);
    expect(origins).toEqual([520, 640]);
    expect(client).toEqual(computeIslandLayout(narrow).windowBounds);
    const main = sync.layout!.mainRect;
    expect(client!.x + main.x + main.width / 2).toBe(960);
  });

  it('rejects a changed origin on a size-only host before sending any new regions', async () => {
    const os = native();
    let client = computeIslandLayout(wide).windowBounds;
    const error = new Error('host cannot reposition');
    const sync = new LayoutSync({
      ...os.host,
      async setWindowBounds(bounds) {
        if (bounds.x !== client.x || bounds.y !== client.y) throw error;
        client = bounds;
      },
    });
    await sync.request(wide);
    const accepted = sync.layout;
    await expect(sync.request(narrow)).rejects.toBe(error);
    expect(client).toEqual(accepted?.windowBounds);
    expect(sync.layout).toBe(accepted);
    expect(sync.revision).toBe(1);
    expect(os.sends).toBe(1);
  });

  it('restores the prior client bounds when native refuses a layout after a move', async () => {
    const os = native();
    let client: Rect | undefined;
    const moves: number[] = [];
    const sync = new LayoutSync({
      async setWindowBounds(bounds) { client = bounds; moves.push(bounds.x); },
      async sendRegions(request) {
        if (request.revision === 2) throw new Error('regions refused');
        await os.host.sendRegions(request);
      },
    });
    await sync.request(wide);
    await expect(sync.request(narrow)).rejects.toThrow('regions refused');
    expect(moves).toEqual([520, 640, 520]);
    expect(client).toEqual(sync.layout?.windowBounds);
    expect(sync.revision).toBe(os.snapshot?.revision);
  });

  it('distinguishes native acceptance, UI publication, and a deferred DOM commit', async () => {
    const os = native();
    const nativeAccepted = deferred();
    const acknowledge = deferred();
    let commitDom = () => {};
    let domRevision = 0;
    const sync = new LayoutSync({
      ...os.host,
      async sendRegions(request) {
        await os.host.sendRegions(request);
        if (request.revision === 1) return;
        nativeAccepted.resolve();
        await acknowledge.promise;
      },
      applied(_layout, revision) {
        commitDom = () => { domRevision = revision; };
      },
    });
    await sync.request(state());
    commitDom();
    const latest = state({ pills: pills(1) });
    const pending = sync.request(latest);
    await nativeAccepted.promise;
    try {
      expect([os.snapshot?.revision, sync.revision, domRevision]).toEqual([2, 1, 1]);
      expect(sync.layout).toEqual(computeIslandLayout(state()));
    } finally {
      acknowledge.resolve();
      await pending;
    }
    expect([os.snapshot?.revision, sync.revision, domRevision]).toEqual([2, 2, 1]);
    expect(sync.layout).toEqual(computeIslandLayout(latest));
    commitDom();
    expect(domRevision).toBe(2);
  });

  it('sends one snapshot per geometry change and nothing for a repeated request', async () => {
    const os = native();
    const sync = new LayoutSync(os.host);
    await sync.request(state({ pills: pills(3) }));
    expect(sync.revision).toBe(1);
    expect(os.snapshot).toEqual(toRegionRequest(computeIslandLayout(state({ pills: pills(3) })), 1));

    // the same state every frame for a second: no IPC, no new revision
    for (let frame = 0; frame < 60; frame++) await sync.request(state({ pills: pills(3) }));
    expect(os.sends).toBe(1);
    expect(sync.revision).toBe(1);

    await sync.request(state({ pills: pills(1) }));
    expect(os.sends).toBe(2);
    expect(os.snapshot?.revision).toBe(2);
    // the whole snapshot was replaced: no region of revision 1 survives
    expect(os.snapshot?.regions.map((region) => region.id)).toEqual(['main', 'pill-1']);
    expect(sync.layout).toEqual(computeIslandLayout(state({ pills: pills(1) })));
  });

  it('a burst of different requests collapses into the latest, also while a send is in flight', async () => {
    const os = native();
    const sync = new LayoutSync(os.host);
    await Promise.all(Array.from({ length: 50 }, (_, index) => sync.request(state({ pills: pills((index % 6) + 1) }))));
    expect(os.sends).toBe(1);
    expect(sync.layout).toEqual(computeIslandLayout(state({ pills: pills((49 % 6) + 1) })));

    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    const send = os.host.sendRegions;
    os.host.sendRegions = async (request) => {
      await gate;
      return send(request);
    };
    const inFlight = sync.request(state({ calendar: CALENDAR }));
    await new Promise((resolve) => setTimeout(resolve)); // the first send is now waiting on native
    const burst = Array.from({ length: 20 }, (_, index) => sync.request(state({ pills: pills((index % 5) + 1) })));
    release();
    await Promise.all([inFlight, ...burst]);
    expect(os.sends).toBe(3); // the one in flight plus the latest of the burst
    expect(os.log.filter((entry) => entry.startsWith('regions'))).toEqual(['regions:1', 'regions:2', 'regions:3']);
    expect(sync.layout).toEqual(computeIslandLayout(state({ pills: pills((19 % 5) + 1) })));
    expect(os.snapshot?.revision).toBe(sync.revision);
  });

  it('a stale revision is refused by native and changes nothing on either side', async () => {
    const os = native(10); // native already holds revision 10, e.g. after a webview reload
    const sync = new LayoutSync(os.host);
    await expect(sync.request(state())).rejects.toEqual({ code: 'regions/stale-revision' });
    expect(sync.layout).toBeUndefined();
    expect(os.snapshot).toBeUndefined();
    expect(os.log.some((entry) => entry.startsWith('applied'))).toBe(false);

    // seeded at or above the native revision, the next snapshot goes through
    const seeded = new LayoutSync(os.host, 10);
    await seeded.request(state());
    expect(os.snapshot?.revision).toBe(11);
    expect(seeded.layout).toBeDefined();
  });

  it('keeps the accepted layout when a later snapshot is refused, and recovers with a higher revision', async () => {
    const os = native();
    const sync = new LayoutSync(os.host);
    await sync.request(state());
    const accepted = sync.layout;

    const send = os.host.sendRegions;
    os.host.sendRegions = async () => {
      throw { code: 'regions/invalid-geometry' };
    };
    await expect(sync.request(state({ pills: pills(2) }))).rejects.toEqual({ code: 'regions/invalid-geometry' });
    expect(sync.layout).toBe(accepted); // UI and native still share revision 1
    expect(os.snapshot?.revision).toBe(1);

    os.host.sendRegions = send;
    await sync.request(state({ pills: pills(2) }));
    expect(os.snapshot?.revision).toBe(3); // 2 was spent on the refused attempt
    expect(sync.layout?.pillRects).toHaveLength(2);
  });

  it('grows the window before the regions and holds a shrink until motion has settled', async () => {
    const os = native();
    const sync = new LayoutSync(os.host);
    await sync.request(state());
    const compact = sync.layout?.windowBounds.height;
    await sync.request(state({ calendar: CALENDAR }));
    const open = sync.layout?.windowBounds.height;
    expect(open).toBeGreaterThan(compact ?? Infinity);
    await sync.request(state());
    expect(os.log).toEqual([`window:${compact}`, 'regions:1', 'applied:1', `window:${open}`, 'regions:2', 'applied:2', 'regions:3', 'applied:3']);

    await sync.settle(); // MotionController idle: the dock has finished closing
    expect(os.log.at(-1)).toBe(`window:${compact}`);
    await sync.settle();
    expect(os.log.filter((entry) => entry.startsWith('window'))).toHaveLength(3); // nothing left to apply
  });

  it('settle and request are one queue: a shrink that is still in flight cannot land after a later grow', async () => {
    // a host that takes its time, and finishes whatever was asked last first
    const pending: { bounds: Rect; resolve: () => void }[] = [];
    const os = { window: undefined as Rect | undefined, snapshot: undefined as UpdateInteractiveRegionsRequest | undefined, mostInFlight: 0 };
    const sync = new LayoutSync({
      async sendRegions(request) {
        os.snapshot = request;
      },
      setWindowBounds: (bounds) =>
        new Promise<void>((resolve) => {
          pending.push({
            bounds,
            resolve: () => {
              os.window = bounds;
              resolve();
            },
          });
          os.mostInFlight = Math.max(os.mostInFlight, pending.length);
        }),
    });
    const tick = () => new Promise((resolve) => setTimeout(resolve));
    const finish = async (work: Promise<unknown>) => {
      let done = false;
      const markDone = () => { done = true; };
      const observed = work.then(markDone, markDone);
      for (let turn = 0; turn < 50 && !done; turn++) {
        await tick();
        pending.pop()?.resolve();
      }
      await observed;
      await work;
    };
    const compact = state();
    const expanded = state({ calendar: CALENDAR });
    const tall = computeIslandLayout(expanded).windowBounds;
    const short = computeIslandLayout(compact).windowBounds;

    await finish(sync.request(compact));
    await finish(sync.request(expanded));
    await finish(sync.request(compact)); // the shrink is held: the dock is still animating out
    expect(os.window).toEqual(tall);

    const settling = sync.settle();
    await tick();
    expect(pending.map((call) => call.bounds)).toEqual([short]); // the shrink is on its way to the host
    const again = sync.request(expanded); // the dock reopens before the shrink has finished
    await tick();
    await finish(Promise.all([settling, again]));

    expect(os.mostInFlight).toBe(1); // never two resizes racing
    expect(sync.layout).toEqual(computeIslandLayout(expanded));
    expect(os.window).toEqual(tall); // the window fits the newest snapshot
    expect(os.snapshot?.revision).toBe(sync.revision);
    const lowest = Math.max(...(os.snapshot?.regions ?? []).map((region) => (region.y + region.h + region.margin) * (os.snapshot?.dpiScale ?? 1)));
    expect(lowest).toBeLessThanOrEqual(os.window?.height ?? 0);

    await finish(sync.settle()); // nothing left to shrink
    expect(os.window).toEqual(tall);
  });

  it('a window that is still large from a held shrink is reused, not resized again', async () => {
    const os = native();
    const sync = new LayoutSync(os.host);
    await sync.request(state({ calendar: CALENDAR }));
    await sync.request(state());
    await sync.request(state({ calendar: CALENDAR })); // reopened before settle
    await sync.settle();
    expect(os.log.filter((entry) => entry.startsWith('window'))).toHaveLength(1);
    expect(os.snapshot?.revision).toBe(3);
  });

  it('preserves both causes if the send and rollback fail', async () => {
    const os = native();
    const refused = new Error('refused');
    const restore = new Error('restore');
    const sync = new LayoutSync({
      async setWindowBounds(bounds) {
        if (os.snapshot && bounds.x === 520) throw restore;
      },
      async sendRegions(request) {
        if (os.snapshot) throw refused;
        await os.host.sendRegions(request);
      },
    });
    await sync.request(wide);
    const error = await sync.request(narrow).catch(reason => reason);
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors).toEqual([refused, restore]);
    expect(sync.layout).toBeUndefined();
    expect(sync.revision).toBe(0);
  });

  it.each(['sync', 'async'])('propagates %s applied failure and spends the acknowledged revision', async mode => {
    const os = native();
    const error = new Error('publication failed');
    const sync = new LayoutSync({
      ...os.host,
      applied(_, revision) {
        if (revision !== 2) return;
        if (mode === 'sync') throw error;
        return Promise.reject(error);
      },
    });
    await sync.request(wide);
    await expect(sync.request(narrow)).rejects.toBe(error);
    expect(os.snapshot?.revision).toBe(2);
    expect(sync.layout).toBeUndefined();
    expect(sync.rectOf('main')).toBeUndefined();
    expect(sync.revision).toBe(0);
    await sync.request(narrow);
    expect(sync.revision).toBe(3);
    expect(os.sends).toBe(3);
  });

  it('REG-ORG-02 rejects a y-only client shift before reusing identical geometry', async () => {
    const os = native();
    const bounds = computeIslandLayout(wide).windowBounds;
    let client = bounds;
    const sync = new LayoutSync({
      ...os.host,
      async getWindowBounds() { return client; },
      async setWindowBounds(target) {
        if (target.y !== client.y) throw new Error('vertical drift');
      },
    });
    await sync.request(wide);
    client = { ...bounds, y: bounds.y + 1 };
    await expect(sync.request(wide)).rejects.toThrow('vertical drift');
    expect(sync.layout).toBeUndefined();
    expect(os.sends).toBe(1);
    client = bounds;
    await sync.request(wide);
    expect(os.sends).toBe(2);
  });

  it('feeds MotionController.rectOf and drives layout-shift with the accepted revision', async () => {
    let controller: MotionController | undefined;
    const os = native();
    const sync = new LayoutSync({ ...os.host, applied: (_layout, revision) => { controller?.dispatch({ type: 'layout-shift', layoutRevision: revision }); } });
    await sync.request(state({ pills: pills(1) }));
    controller = new MotionController({ rectOf: sync.rectOf, reducedMotion: true });
    onTestFinished(() => controller?.dispose());
    const main = controller.attach('main');
    const pill = controller.attach('pill-1');
    expect(main.bounds).toEqual(sync.layout?.mainRect);
    expect(pill.bounds).toEqual(sync.layout?.pillRects[0]?.rect);
    expect(sync.rectOf('calendar')).toBeUndefined();

    await sync.request(state({ main: MAIN_EXPANDED, pills: pills(1) }));
    expect(main.bounds).toEqual(sync.layout?.mainRect); // followed the new revision
    expect(main.bounds.width).toBe(MAIN_EXPANDED.width);
    expect(pill.bounds).toEqual(sync.layout?.pillRects[0]?.rect);
    expect(controller.idle).toBe(true);
  });
});

describe('D-033 / D-034 native authority and transitions', () => {
  const wireBootstrap = (extra: Partial<BootstrapState> = {}): BootstrapState => ({
    appVersion: 'test', hostInstanceId: 'A', webviewSession: 1, constraintsRevision: 1, regionRevision: 10,
    clientBoundsPhysical: computeIslandLayout(wide).windowBounds, workAreaPhysical: { ...wide.workArea },
    nativeScaleFactor: 1, preferredWidthLogical: 880, geometryState: 'available', ...extra,
  });
  const bootstrap = (extra: Partial<BootstrapState> = {}) => LayoutSync.fromBootstrap(wireBootstrap(extra));

  it.each(['degraded', 'unavailable'] as const)('blocks %s and drops the key', async geometryState => {
    const os = native(10);
    const sync = new LayoutSync(os.host);
    sync.transition(1, bootstrap());
    await sync.request(wide);
    const missing = geometryState === 'degraded' ? { workAreaPhysical: null }
      : { clientBoundsPhysical: null, workAreaPhysical: null, nativeScaleFactor: null };
    sync.transition(2, bootstrap({ geometryState, regionRevision: 11, ...missing }));
    expect(sync.layout).toBeUndefined();
    expect(sync.revision).toBe(0);
    await expect(sync.request(wide)).rejects.toThrow('geometry-unavailable');
    expect(os.sends).toBe(1);
    sync.transition(3, bootstrap({ regionRevision: 11 }));
    await sync.request(wide);
    expect(sync.revision).toBe(12);
  });

  it('accepts the 1e-6 boundary and rejects the next larger delta', () => {
    const sync = new LayoutSync(native().host);
    sync.transition(1, bootstrap({ nativeScaleFactor: 1e-6 }));
    expect(sync.matches(1, 2e-6)).toBe(true);
    expect(sync.matches(1, 2.000001e-6)).toBe(false);
  });

  it('invalidates at constant scale and republishes identical pixels once', async () => {
    const os = native(10);
    const sync = new LayoutSync(os.host);
    sync.transition(1, bootstrap());
    await sync.request(wide);
    await sync.invalidate(1);
    expect(os.snapshot).toEqual({ revision: 12, dpiScale: 1, regions: [] });
    expect(sync.layout).toBeUndefined();
    expect(sync.rectOf('main')).toBeUndefined();
    expect(sync.revision).toBe(12);
    await sync.request(wide);
    await sync.request(wide);
    expect(os.snapshot).toEqual(toRegionRequest(computeIslandLayout(wide), 13));
    expect(os.log).toEqual(['regions:11', 'applied:11', 'regions:12', 'regions:13', 'applied:13']);
  });

  it('fences queued invalidation and refuses unsafe revisions', async () => {
    const os = native();
    const sync = new LayoutSync(os.host);
    const old = sync.invalidate(1);
    sync.transition(1, bootstrap({ regionRevision: Number.MAX_SAFE_INTEGER }));
    await expect(old).rejects.toThrow('stale-transition');
    await expect(sync.invalidate(1.5)).rejects.toThrow('scale-or-generation-mismatch');
    await expect(sync.invalidate(1)).rejects.toThrow('revision-exhausted');
    expect(os.sends).toBe(0);
  });

  it('publishes and activates at matching 175% using render coordinates', async () => {
    const os = native(10);
    const sync = new LayoutSync(os.host);
    const scaled = input({ ...HOST, scale: 1.75 });
    const layout = computeIslandLayout(scaled);
    sync.transition(1, bootstrap({ nativeScaleFactor: 1.75, clientBoundsPhysical: layout.windowBounds }));
    await sync.request(scaled);
    await sync.settle();
    expect(sync.layout?.dpiScale).toBe(1.75);
    expect(os.snapshot).toEqual(toRegionRequest(layout, 11));
    const gate = { ready: true, applying: 0, geometryState: 'available', activeGeneration: 1, appliedGeneration: 1,
      domRevision: 11, dpr: 1.75, nativeScaleFactor: 1.75 } as const;
    expect(canActivateLayout(sync, { ...gate, nativeScaleFactor: 1.5 })).toBe(false);
    expect(canActivateLayout(sync, { ...gate, dpr: 1.5 })).toBe(false);
    expect(canActivateLayout(sync, gate)).toBe(true);
    expect(canActivateLayout(sync, { ...gate, ready: false })).toBe(false);
    expect(canActivateLayout(sync, { ...gate, applying: 1 })).toBe(false);
    expect(canActivateLayout(sync, { ...gate, geometryState: 'degraded' })).toBe(false);
    expect(canActivateLayout(sync, { ...gate, activeGeneration: 2 })).toBe(false);
    expect(canActivateLayout(sync, { ...gate, domRevision: 10 })).toBe(false);
  });

  it('rejects 175% rendering on a 150% native monitor before effects', async () => {
    const os = native(10);
    const sync = new LayoutSync(os.host);
    const scaled = input({ ...HOST, scale: 1.75 });
    sync.transition(1, bootstrap({ nativeScaleFactor: 1.5 }));
    await expect(sync.request(scaled)).rejects.toThrow('scale-or-generation-mismatch');
    expect(os.log).toEqual([]);
    expect(sync.layout).toBeUndefined();
  });

  function rig(height?: number) {
    const bounds = computeIslandLayout(wide).windowBounds;
    const r = {
      cleared: 0,
      client: { ...bounds, height: height ?? bounds.height }, epoch: 1, reads: 0, moves: 0,
      staged: 0, verified: 0, sizes: [] as number[], writes: [] as string[],
      effective: null as GeometryReading['effective'],
      beforeRead: () => {}, beforeWrite: async () => {},
    };
    const geometry: GeometryPort = {
      async retire() {},
      clearPublication() { r.cleared++; },
      async measure(webviewSession) {
        r.reads++;
        r.beforeRead();
        return { hostInstanceId: 'A', webviewSession, clientBoundsPhysical: { ...r.client },
          workAreaPhysical: { ...wide.workArea },
          nativeScaleFactor: 1, geometryProof: r.epoch + '/' + r.reads, geometryGeneration: String(r.epoch),
          measurementAttempt: String(r.reads), effective: r.effective };
      },
      async write(w) {
        r.writes.push(w.revision + ':' + w.geometryProof);
        await r.beforeWrite();
        if (w.geometryProof !== r.epoch + '/' + r.reads) throw { code: 'regions/stale-geometry' };
        const empty = !w.regions.length;
        r.effective = { revision: w.revision, committedAttempt: String(r.reads), empty, passive: empty };
        return null;
      },
      async setSize(b, m) {
        if (m.geometryProof !== r.epoch + '/' + r.reads || !r.effective?.passive ||
            m.clientBoundsPhysical.height !== r.client.height) throw new Error('layout/stale-geometry');
        r.sizes.push(b.height);
        r.client = { ...b };
        r.epoch++;
        r.effective = null;
      },
      stage() { r.staged++; },
      verify() { r.verified++; },
    };
    const host: LayoutHost = { ...native().host, geometry };
    const sync = new LayoutSync(host);
    sync.transition(1, bootstrap({ clientBoundsPhysical: r.client, regionRevision: 6 }));
    const run = () => sync.invalidate(1, () => { r.moves++; return wide; });
    return { r, sync, run, bounds, geometry, host };
  }

  it.each([0, 1, 2, 3])('reserves the last empty revision from M-%i', async gap => {
    const M = Number.MAX_SAFE_INTEGER;
    for (const resize of [false, true]) {
      const { sync, r, run, geometry } = rig(resize ? 1 : undefined);
      sync.transition(2, bootstrap({ regionRevision: M - gap, clientBoundsPhysical: r.client }));
      const sent: [number, boolean][] = [];
      const write = geometry.write;
      geometry.write = w => { sent.push([w.revision, !w.regions.length]); return write(w); };
      geometry.verify = () => { throw new Error('verify'); };
      const active = !resize && gap === 3;
      await expect(run()).rejects.toThrow(active ? 'verify' : 'regions/revision-exhausted');
      const expected: [number, boolean][] = [];
      if (gap) expected.push([M - gap + 1, true]);
      if (resize && gap >= 2) expected.push([M - gap + 2, true]);
      if (active) expected.push([M - 1, false], [M, true]);
      expect(sent).toEqual(expected);
      expect(r.sizes).toHaveLength(Number(resize && gap >= 2));
      expect(r.staged).toBe(Number(active));
      expect(sync.layout).toBeUndefined();
      if (gap) expect(r.effective).toMatchObject({ empty: true, passive: true });
    }
  });

  async function expectBlocked(sync: LayoutSync, run: () => Promise<void>, cleanup: Error) {
    await expect(run()).rejects.toThrow('layout/reconcile-required');
    const primary = new Error('abort');
    const again = await sync.abort(primary).catch(e => e);
    expect(again).toBeInstanceOf(AggregateError);
    expect(again.errors[0]).toBe(primary);
    expect(again.errors[1]).toBe(cleanup);
  }

  function receiptClock() {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    const now = vi.spyOn(performance, 'now').mockReturnValue(0);
    onTestFinished(() => { now.mockRestore(); vi.useRealTimers(); });
    return now;
  }

  function holdRead({ geometry, r }: ReturnType<typeof rig>, at: number,
    finish: (m: GeometryReading) => GeometryReading) {
    const entered = deferred(), gate = deferred();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const index = r.reads + 1;
      const m = await measure(s);
      if (index !== at) return m;
      entered.resolve();
      await gate.promise;
      return finish(m);
    };
    return { entered: entered.promise, release: gate.resolve };
  }

  function failRead({ geometry, r }: ReturnType<typeof rig>, at: number, syncThrow: boolean, error: unknown) {
    const measure = geometry.measure;
    geometry.measure = s => {
      if (r.reads + 1 !== at) return measure(s);
      r.reads++;
      r.beforeRead();
      if (syncThrow) throw error;
      return Promise.reject(error);
    };
  }

  function mutateAfterObserver(syncThrow: boolean, change: () => void) {
    const turn = Promise.resolve();
    void (syncThrow ? turn : turn.then(() => {})).then(change);
  }

  it.each([true, false])('pins pending drift at rejection, sync=%s', async direct => {
    const now = receiptClock();
    const drift = 'regions/stale-geometry';
    for (const ms of [499, 500, 501]) for (const initial of [drift, 'ipc/rejected', undefined]) {
      now.mockReturnValue(0);
      const test = rig();
      const { run, sync, r } = test;
      await run();
      const cause: Error & { code?: string } = new Error('layout/stale-geometry');
      if (initial) cause.code = initial;
      r.beforeRead = () => {
        if (r.reads === 5 && r.effective) r.effective.passive = false;
        if (r.reads !== 6) return;
        now.mockReturnValue(ms);
        mutateAfterObserver(direct, () => {
          if (initial === 'ipc/rejected' && direct) delete cause.code;
          else if (initial === 'ipc/rejected') cause.code = drift;
          else cause.code = 'ipc/rejected';
        });
      };
      failRead(test, 6, direct, cause);
      const result = await run().catch(e => e);
      const retry = ms < 500 && initial !== 'ipc/rejected';
      expect([r.reads, r.writes.slice(2)]).toEqual(retry ? [8, ['9:1/4', '10:1/7']] : [6, ['9:1/4']]);
      if (retry) await expectFenced(test);
      else {
        expect(result).toBeInstanceOf(AggregateError);
        expect(result.errors[1].message).toBe('layout/unconfirmed');
        await expectBlocked(sync, run, result.errors[1]);
      }
      expect(vi.getTimerCount()).toBe(0);
    }
  });

  it.each([true, false])('isolates the primary, cleanup and status, sync=%s', async direct => {
    receiptClock();
    for (const at of [4, 5]) {
      const test = rig();
      const { run, sync, r } = test;
      await run();
      const cause = Object.assign(new Error('layout/stale-authority'), { code: 'ipc/rejected' });
      r.beforeRead = () => {
        if (r.reads === at) mutateAfterObserver(direct, () => { cause.code = 'regions/stale-session'; });
      };
      failRead(test, at, direct, cause);
      let snapshot: unknown;
      const primary = new Error('abort');
      const result = await (at === 4
        ? sync.invalidate(1, () => wide, undefined, value => { snapshot = value; })
        : sync.abort(primary)).catch(e => e);
      if (at === 4) {
        expect(result).toBe(cause);
        expect(r.effective).toMatchObject({ revision: 9, passive: true });
        expect(snapshot).toEqual({ code: 'ipc/rejected' });
        expect(Object.isFrozen(snapshot)).toBe(true);
      } else {
        expect(result.errors[0]).toBe(primary);
        expect(result.errors[1].message).toBe('layout/unconfirmed');
        await expectBlocked(sync, run, result.errors[1]);
      }
      expect(cause.code).toBe('regions/stale-session');
      expect(vi.getTimerCount()).toBe(0);
    }
  });

  it.each([true, false])('keeps uncertainty per write when the same error is reused, sync=%s', async direct => {
    receiptClock();
    const cause = Object.assign(new Error('other'), { code: '' });
    for (const rejected of [true, false]) {
      const { run, geometry, r } = rig();
      const write = geometry.write;
      const invalid = 'regions/invalid-geometry';
      cause.code = rejected ? invalid : 'ipc/rejected';
      geometry.write = w => {
        if (w.revision !== 7) return write(w);
        r.writes.push('7:' + w.geometryProof);
        mutateAfterObserver(direct, () => { cause.code = rejected ? 'ipc/rejected' : invalid; });
        if (direct) throw cause;
        return Promise.reject(cause);
      };
      await expect(run()).rejects.toBe(cause);
      expect(r.writes).toEqual(rejected ? ['7:1/1'] : ['7:1/1', '8:1/2']);
      expect(vi.getTimerCount()).toBe(0);
    }
  });

  it.each([true, false])('binds abort evidence before enqueue, stale=%s', async stale => {
    receiptClock();
    const lost = 'regions/stale-session';
    const cause = { code: '', message: 'other' };
    for (const replace of [false, true]) {
      const { r, run, sync } = rig();
      await run();
      cause.code = stale ? lost : 'ipc/rejected';
      const result = sync.abort(cause);
      cause.code = stale ? 'ipc/rejected' : lost;
      if (replace) sync.transition(2, bootstrap({ webviewSession: 2 }));
      await expect(result).rejects.toBe(cause);
      expect([r.reads, r.writes.slice(2)]).toEqual(stale || replace ? [3, []] : [5, ['9:1/4']]);
      if (replace) {
        await run();
        expect(sync.revision).toBe(12);
      }
      expect(vi.getTimerCount()).toBe(0);
    }
  });
  it.each([true, false])('classifies one shared cause twice on the same Risk, stale cleanup=%s', async stale => {
    receiptClock();
    const test = rig();
    const { run, geometry, sync, r } = test;
    await run();
    const cause = Object.assign(new Error('layout/stale-authority'), { code: '' });
    geometry.measure = () => {
      cause.code = ++r.reads === 5 && stale ? 'regions/stale-session' : 'ipc/rejected';
      mutateAfterObserver(false, () => { cause.code = 'regions/stale-session'; });
      return Promise.reject(cause);
    };
    const error = await run().catch(e => e);
    if (stale) {
      expect(error).toBe(cause);
      await expectFenced(test);
    } else {
      expect(error.errors[0]).toBe(cause);
      expect(error.errors[1]).toBe(cause);
      await expectBlocked(sync, run, cause);
    }
    expect([r.reads, r.writes.length, vi.getTimerCount()]).toEqual([5, 2, 0]);
  });

  it('records a synchronous session fence before the port reuses its error', async () => {
    receiptClock();
    const test = rig();
    const { r, run } = test;
    await run();
    const cause = Object.assign(new Error('layout/stale-geometry'), { code: 'regions/stale-session' });
    r.beforeRead = () => {
      if (r.reads === 4) void Promise.resolve().then(() => { cause.code = 'ipc/rejected'; });
    };
    failRead(test, 4, true, cause);
    await expect(run()).rejects.toBe(cause);
    expect(cause.code).toBe('ipc/rejected');
    await expectFenced(test);
    expect([r.reads, r.writes.slice(2), r.cleared, vi.getTimerCount()]).toEqual([4, [], 1, 0]);
  });

  // Even a malformed code field prevents fallback to the message.
  const codes = ['regions/stale-session', 'regions/stale-geometry', 'regions/invalid-geometry', 'ipc/rejected', undefined];
  const messages = ['other', 'layout/stale-geometry', 'layout/stale-authority'];

  it.each([true, false])('uses the code on entry and both receipts, sync throw=%s', async syncThrow => {
    receiptClock();
    for (const at of [3, 4, 5]) for (const code of codes) for (const message of messages) {
      const test = rig();
      const { r, run } = test;
      if (at !== 3) await run();
      const cause = Object.assign(new Error(message), { code });
      failRead(test, at, syncThrow, cause);
      const error = await run().catch(e => e);
      const fenced = code === 'regions/stale-session';
      if (fenced || at === 4) expect(error).toBe(cause);
      else expect(error.message).toBe(code === 'regions/stale-geometry' ? 'layout/stale-geometry' : 'layout/unconfirmed');
      await expectFenced(test);
      const proof = at === 4 ? 5 : 4;
      expect(r.writes.slice(2)).toEqual(fenced && at !== 5 ? [] : ['9:1/' + proof]);
      expect(r.reads).toBe(fenced ? at : at === 3 ? 5 : 6);
      if (!fenced) expect(r.effective).toMatchObject({ revision: 9, empty: true, passive: true });
      expect([r.cleared, vi.getTimerCount()]).toEqual([1, 0]);
    }
  });

  it.each([499, 500])('retries pending cleanup only for timely drift at %i ms', async ms => {
    const now = receiptClock();
    for (const syncThrow of [true, false]) for (const code of codes) for (const message of messages) {
      now.mockReturnValue(0);
      const test = rig();
      const { r, run, sync } = test;
      await run();
      r.beforeRead = () => {
        if (r.reads === 5 && r.effective) r.effective.passive = false;
        if (r.reads === 6) now.mockReturnValue(ms);
      };
      failRead(test, 6, syncThrow, Object.assign(new Error(message), { code }));
      const error = await run().catch(e => e);
      const retry = code === 'regions/stale-geometry' && ms < 500;
      if (retry || code === 'regions/stale-session') {
        expect(error.message).toBe('layout/unconfirmed');
        await expectFenced(test);
      } else {
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/unconfirmed']);
        await expectBlocked(sync, run, error.errors[1]);
      }
      expect([r.reads, r.writes.slice(2)]).toEqual(retry ? [8, ['9:1/4', '10:1/7']] : [6, ['9:1/4']]);
      expect(r.effective).toMatchObject({ revision: retry ? 10 : 9, empty: true, passive: retry });
      expect([r.cleared, vi.getTimerCount()]).toEqual([1, 0]);
    }
  });

  it.each([true, false])('revokes after a coded write failure unless fenced, sync throw=%s', async syncThrow => {
    receiptClock();
    for (const code of codes) {
      const test = rig();
      const { geometry, r, run } = test;
      await run();
      const write = geometry.write;
      const cause = Object.assign(new Error('layout/stale-authority'), { code });
      geometry.write = w => {
        if (w.revision !== 9) return write(w);
        r.writes.push('9:' + w.geometryProof);
        if (syncThrow) throw cause;
        return Promise.reject(cause);
      };
      await expect(run()).rejects.toBe(cause);
      await expectFenced(test);
      const fenced = code === 'regions/stale-session';
      expect([r.reads, r.writes.slice(2)]).toEqual(fenced ? [4, ['9:1/4']] : [6, ['9:1/4', '10:1/5']]);
      if (!fenced) expect(r.effective).toMatchObject({ revision: 10, empty: true, passive: true });
      expect([r.cleared, vi.getTimerCount()]).toEqual([1, 0]);
    }
  });

  it.each([true, false])('keeps late authority evidence over a coded pending failure, foreign=%s', async foreign => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    await run();
    const slow = holdRead(test, 5, m => {
      if (foreign) return { ...m, hostInstanceId: 'B', geometryProof: '' };
      throw Object.assign(new Error('layout/stale-geometry'), { code: 'regions/stale-session' });
    });
    const pending = holdRead(test, 6, () => {
      throw Object.assign(new Error('layout/stale-authority'), { code: 'regions/stale-geometry' });
    });
    const result = run().catch(e => e);
    await slow.entered;
    now.mockReturnValue(500);
    await vi.advanceTimersByTimeAsync(500);
    await pending.entered;
    slow.release();
    await vi.advanceTimersByTimeAsync(0);
    pending.release();
    const error = await result;
    if (foreign) {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/stale-authority']);
      expect(error.errors[1]).not.toHaveProperty('code');
      await expectBlocked(sync, run, error.errors[1]);
    } else {
      expect(error.message).toBe('layout/unconfirmed');
      await expectFenced(test);
    }
    expect([r.reads, r.writes.slice(2), r.cleared, vi.getTimerCount()]).toEqual([6, ['9:1/4'], 1, 0]);
  });

  it.each([499, 500, 510])('limits drift retries to an unexpired pending receipt at %i ms', async ms => {
    const now = receiptClock();
    for (const structured of [true, false]) {
      now.mockReturnValue(0);
      const test = rig();
      const { r, run, sync } = test;
      await run();
      r.beforeRead = () => {
        if (r.reads === 5 && r.effective) r.effective.passive = false;
      };
      const h = holdRead(test, 6, () => {
        if (structured) throw { code: 'regions/stale-geometry', message: 'drift' };
        throw new Error('layout/stale-geometry');
      });
      const result = run().catch(e => e);
      await h.entered;
      now.mockReturnValue(ms);
      h.release();
      const error = await result;
      if (ms < 500) {
        expect(error.message).toBe('layout/unconfirmed');
        expect([r.reads, r.writes.slice(2)]).toEqual([8, ['9:1/4', '10:1/7']]);
        expect(r.effective).toEqual({ revision: 10, committedAttempt: '7', empty: true, passive: true });
        await expectFenced(test);
      } else {
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/unconfirmed']);
        await expectBlocked(sync, run, error.errors[1]);
        expect([r.reads, r.writes.slice(2)]).toEqual([6, ['9:1/4']]);
      }
      expect([r.staged, r.verified, sync.layout, sync.revision, vi.getTimerCount()]).toEqual([1, 1, undefined, 0, 0]);
    }
  });

  it.each([1499, 1500, 1510])('spends a cleanup revision only on dispatch at %i ms', async ms => {
    const now = receiptClock();
    const M = Number.MAX_SAFE_INTEGER;
    for (const seed of [6, M - 5]) {
      now.mockReturnValue(0);
      const test = rig();
      const { r, run, sync } = test;
      if (seed !== 6) sync.transition(2, bootstrap({ regionRevision: seed }));
      await run();
      expect(sync.revision).toBe(seed + 2);
      const h = holdRead(test, 4, m => m);
      const primary = new Error('abort');
      const result = sync.abort(primary).catch(e => e);
      await h.entered;
      now.mockReturnValue(1499);
      h.release();
      // Resume between the last read check and clear without running timers.
      for (let i = 0; i < 6; i++) await Promise.resolve();
      now.mockReturnValue(ms);
      const error = await result;
      if (ms < 1500) {
        expect(error).toBe(primary);
        await expectFenced(test);
        expect([r.reads, r.writes.slice(2)]).toEqual([5, [seed + 3 + ':1/4']]);
      } else {
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors[0]).toBe(primary);
        expect(error.errors[1].message).toBe('layout/unconfirmed');
        await expectBlocked(sync, run, error.errors[1]);
        expect([r.reads, r.writes.length]).toEqual([4, 2]);
        sync.transition(seed === 6 ? 2 : 3, bootstrap({ webviewSession: 2, regionRevision: seed + 2 }));
        await run();
        expect(r.writes.slice(2)).toEqual([seed + 3 + ':1/5', seed + 4 + ':1/6']);
        expect(sync.revision).toBe(seed + 4);
        const after = new Error('after');
        await expect(sync.abort(after)).rejects.toBe(after);
        expect(r.writes.slice(4)).toEqual([seed + 5 + ':1/8']);
        expect(r.effective).toMatchObject({ revision: seed + 5, empty: true, passive: true });
      }
      expect(vi.getTimerCount()).toBe(0);
    }
  });

  it.each([2, 3])('preserves revision 9 on late authority loss after %i turns', async turns => {
    const now = receiptClock();
    for (const foreign of [false, true]) {
      now.mockReturnValue(0);
      const test = rig();
      const { r, run, sync } = test;
      const slow = holdRead(test, 3, m => foreign ? { ...m, hostInstanceId: 'B', geometryProof: '' } : rejectSession());
      const cleanup = holdRead(test, 4, m => m);
      const result = run().catch(e => e);
      await slow.entered;
      now.mockReturnValue(500);
      await vi.advanceTimersByTimeAsync(500);
      await cleanup.entered;
      cleanup.release();
      for (let i = 0; i < turns; i++) await Promise.resolve();
      slow.release();
      const error = await result;
      if (foreign) {
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/stale-authority']);
        await expectBlocked(sync, run, error.errors[1]);
      } else {
        expect(error.message).toBe('layout/unconfirmed');
        await expectFenced(test);
      }
      expect([r.reads, r.writes, r.verified]).toEqual([4, ['7:1/1', '8:1/2'], 0]);
      sync.transition(2, bootstrap({ webviewSession: 2, regionRevision: 8 }));
      await run();
      expect(r.writes.slice(2)).toEqual(['9:1/5', '10:1/6']);
      expect([sync.revision, r.verified, vi.getTimerCount()]).toEqual([10, 1, 0]);
    }
  });

  it.each([499, 500, 510])('checks the active receipt deadline just before confirm at %i ms', async ms => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    const h = holdRead(test, 3, m => m);
    const result = run().catch(e => e);
    await h.entered;
    expect(r.effective).toMatchObject({ revision: 8, empty: false });
    now.mockReturnValue(499);
    h.release();
    // Resume after read returns but before awaitReceipt resumes. Keep these turns inline.
    for (let i = 0; i < 5; i++) await Promise.resolve();
    now.mockReturnValue(ms);
    const error = await result;
    if (ms === 499) {
      expect(error).toBeUndefined();
      expect([sync.revision, r.verified, r.reads]).toEqual([8, 1, 3]);
      expect(r.writes).toEqual(['7:1/1', '8:1/2']);
    } else {
      expect(error.message).toBe('layout/unconfirmed');
      expect([r.verified, r.reads, r.writes.slice(2)]).toEqual([0, 5, ['9:1/4']]);
      await expectFenced(test);
    }
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each([499, 500, 510])('checks pendingEmpty again before confirm at %i ms', async ms => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync, geometry } = test;
    await run();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      return r.reads === 5 && m.effective ? { ...m, effective: { ...m.effective, passive: false } } : m;
    };
    const h = holdRead(test, 6, m => m);
    const result = run().catch(e => e);
    await h.entered;
    now.mockReturnValue(499);
    h.release();
    // Cleanup yields one extra turn in read.
    for (let i = 0; i < 6; i++) await Promise.resolve();
    now.mockReturnValue(ms);
    const error = await result;
    if (ms === 499) {
      expect(error.message).toBe('layout/unconfirmed');
      await expectFenced(test);
    } else {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/unconfirmed']);
      await expectBlocked(sync, run, error.errors[1]);
    }
    expect([r.reads, r.writes.slice(2), r.verified, sync.layout, sync.revision]).toEqual([6, ['9:1/4'], 1, undefined, 0]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each([1499, 1500, 1510])('caps abort confirmation at the cleanup deadline at %i ms', async ms => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    await run();
    r.beforeWrite = async () => { now.mockReturnValue(1200); };
    const h = holdRead(test, 5, m => m);
    const primary = new Error('abort');
    const result = sync.abort(primary).catch(e => e);
    await h.entered;
    expect(r.effective).toEqual({ revision: 9, committedAttempt: '4', empty: true, passive: true });
    now.mockReturnValue(1499);
    h.release();
    for (let i = 0; i < 6; i++) await Promise.resolve();
    now.mockReturnValue(ms);
    const error = await result;
    if (ms === 1499) {
      expect(error).toBe(primary);
      await expectFenced(test);
    } else {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors).toHaveLength(2);
      expect(error.errors[0]).toBe(primary);
      expect(error.errors[1].message).toBe('layout/unconfirmed');
      await expectBlocked(sync, run, error.errors[1]);
    }
    expect([r.reads, r.writes.slice(2), r.verified, sync.layout, sync.revision]).toEqual([5, ['9:1/4'], 1, undefined, 0]);
    expect(vi.getTimerCount()).toBe(0);
  });

  const releaseOrders = ['slow-first', 0, 1, 2, 3] as const;

  async function releaseReads(order: typeof releaseOrders[number],
    slow: ReturnType<typeof holdRead>, cleanup: ReturnType<typeof holdRead>) {
    await cleanup.entered;
    if (order === 'slow-first') {
      slow.release();
      await vi.advanceTimersByTimeAsync(0);
      cleanup.release();
      return;
    }
    cleanup.release();
    for (let i = 0; i < order; i++) await Promise.resolve();
    slow.release();
  }

  it.each(releaseOrders)('rejects superseded passive receipt 6, release order %s', async order => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    await run();
    expect(r.effective).toMatchObject({ revision: 8, empty: false });
    const slow = holdRead(test, 5, m => ({ ...m, measurementAttempt: '7', geometryProof: '1/7', effective: null }));
    const cleanup = holdRead(test, 6, m => m);
    const result = run().catch(e => e);
    await slow.entered;
    now.mockReturnValue(500);
    await vi.advanceTimersByTimeAsync(500);
    await releaseReads(order, slow, cleanup);
    const error = await result;
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/unconfirmed']);
    await expectBlocked(sync, run, error.errors[1]);
    expect(r.writes.slice(2)).toEqual(['9:1/4']);
    expect([r.reads, r.verified, sync.layout, sync.revision]).toEqual([6, 1, undefined, 0]);
  });

  it.each(releaseOrders)('rejects superseded cleanup proof 4 after active 8, release order %s', async order => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    const slow = holdRead(test, 3, m => ({ ...m, measurementAttempt: '5', geometryProof: '1/5', effective: null }));
    const cleanup = holdRead(test, 4, m => m);
    const result = run().catch(e => e);
    await slow.entered;
    expect(r.effective).toMatchObject({ revision: 8, empty: false });
    now.mockReturnValue(500);
    await vi.advanceTimersByTimeAsync(500);
    await releaseReads(order, slow, cleanup);
    const error = await result;
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/invalid-measurement']);
    await expectBlocked(sync, run, error.errors[1]);
    expect(r.writes).toEqual(['7:1/1', '8:1/2']);
    expect([r.reads, r.verified, sync.layout, sync.revision]).toEqual([4, 0, undefined, 0]);
  });

  it('retires a live session after both confirmation and cleanup time out', async () => {
    const now = receiptClock();
    const test = rig();
    const { r, run, geometry, sync } = test;
    const retire = vi.fn(async () => { r.effective = null; });
    geometry.retire = retire;
    const slow = holdRead(test, 3, m => m);
    const cleanup = holdRead(test, 4, m => m);
    const result = run().catch(e => e);
    await slow.entered;
    expect(r.effective).toMatchObject({ revision: 8, empty: false });
    now.mockReturnValue(500);
    await vi.advanceTimersByTimeAsync(500);
    await cleanup.entered;
    now.mockReturnValue(2000);
    await vi.advanceTimersByTimeAsync(1500);
    const error = await result;
    expect(error).toBeInstanceOf(AggregateError);
    expect(retire).toHaveBeenCalledWith('A', 1);
    expect(r.effective).toBeNull();
    slow.release();
    cleanup.release();
    await expectBlocked(sync, run, error.errors[1]);
    expect(retire).toHaveBeenCalledTimes(1);
    expect(r.writes).toEqual(['7:1/1', '8:1/2']);
    expect(r.effective).toBeNull();
  });

  function rejectSession(): never {
    throw { code: 'regions/stale-session', message: 'fenced' };
  }

  async function expectFenced({ sync, run }: ReturnType<typeof rig>) {
    await expect(run()).rejects.toThrow('layout/reconcile-required');
    const primary = new Error('abort');
    await expect(sync.abort(primary)).rejects.toBe(primary);
    expect([sync.layout, sync.revision]).toEqual([undefined, 0]);
  }

  it.each([499, 500])('rejects foreign active receipts before the clock check at %i ms', async ms => {
    const now = receiptClock();
    for (const foreign of [{ hostInstanceId: 'B' }, { webviewSession: 2 }]) {
      for (const geometryProof of ['1/3', '']) {
        now.mockReturnValue(0);
        const test = rig();
        const { r, run, sync } = test;
        const held = holdRead(test, 3, m => ({ ...m, ...foreign, geometryProof }));
        const result = run().catch(e => e);
        await held.entered;
        expect(r.effective).toMatchObject({ revision: 8, empty: false });
        now.mockReturnValue(ms);
        held.release();
        const error = await result;
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors[0].message).toBe('layout/stale-authority');
        expect(error.errors[1]).toBe(error.errors[0]);
        await expectBlocked(sync, run, error.errors[0]);
        expect([r.reads, r.writes, r.verified]).toEqual([3, ['7:1/1', '8:1/2'], 0]);
      }
    }
  });

  it('recovers on the same Risk after a foreign first read at 500 ms', async () => {
    const now = receiptClock();
    const test = rig();
    const held = holdRead(test, 1, m => ({ ...m, hostInstanceId: 'B', measurementAttempt: '99' }));
    const result = test.run().catch(e => e);
    await held.entered;
    now.mockReturnValue(500);
    held.release();
    expect((await result).message).toBe('layout/stale-authority');
    expect(test.r.writes).toEqual([]);
    await test.run();
    expect(test.r.writes).toEqual(['7:1/2', '8:1/3']);
  });

  it('stops passive polling when read 5 rejects during the 20 ms wait', async () => {
    const now = receiptClock();
    const test = rig();
    const { geometry, r, run, sync } = test;
    await run();
    const slow = holdRead(test, 5, rejectSession);
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      return r.reads === 6 ? { ...m, effective: null } : m;
    };
    const result = run().catch(e => e);
    await slow.entered;
    now.mockReturnValue(500);
    await vi.advanceTimersByTimeAsync(500);
    expect(r.reads).toBe(6);
    now.mockReturnValue(510);
    await vi.advanceTimersByTimeAsync(10);
    slow.release();
    await vi.advanceTimersByTimeAsync(0);
    now.mockReturnValue(520);
    await vi.advanceTimersByTimeAsync(10);
    expect((await result).message).toBe('layout/unconfirmed');
    await expectFenced(test);
    expect([r.reads, r.writes.slice(2)]).toEqual([6, ['9:1/4']]);
    sync.transition(2, bootstrap({ webviewSession: 2 }));
    await run();
    expect(sync.revision).toBe(12);
  });

  it.each([
    { foreign: false, replaced: false }, { foreign: true, replaced: false },
    { foreign: false, replaced: true }, { foreign: true, replaced: true },
  ])('fences late read 3 before cleanup writes, foreign=$foreign replaced=$replaced', async ({ foreign, replaced }) => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    const slow = holdRead(test, 3, m => foreign ? { ...m, hostInstanceId: 'B', geometryProof: '' } : rejectSession());
    const cleanup = holdRead(test, 4, m => m);
    const result = run().catch(e => e);
    await slow.entered;
    now.mockReturnValue(500);
    await vi.advanceTimersByTimeAsync(500);
    await cleanup.entered;
    if (replaced) sync.transition(2, bootstrap({ webviewSession: 2 }));
    slow.release();
    await vi.advanceTimersByTimeAsync(0);
    cleanup.release();
    const error = await result;
    if (foreign) {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/stale-authority']);
      if (!replaced) await expectBlocked(sync, run, error.errors[1]);
    } else {
      expect(error.message).toBe('layout/unconfirmed');
      if (!replaced) await expectFenced(test);
    }
    expect([r.reads, r.writes]).toEqual([4, ['7:1/1', '8:1/2']]);
    if (!replaced) sync.transition(2, bootstrap({ webviewSession: 2 }));
    await run();
    expect(sync.revision).toBe(12);
  });

  it('stops cleanup when write 9 rejects after the transaction timeout', async () => {
    const now = receiptClock();
    const test = rig();
    const { r, run, sync } = test;
    await run();
    const entered = deferred(), gate = deferred();
    r.beforeWrite = async () => {
      if (r.writes.length !== 3) return;
      entered.resolve();
      await gate.promise;
      rejectSession();
    };
    const cleanup = holdRead(test, 5, m => m);
    const result = run().catch(e => e);
    await entered.promise;
    now.mockReturnValue(5000);
    await vi.advanceTimersByTimeAsync(5000);
    await cleanup.entered;
    gate.resolve();
    await vi.advanceTimersByTimeAsync(0);
    cleanup.release();
    expect((await result).message).toBe('layout/unconfirmed');
    await expectFenced(test);
    expect([r.reads, r.writes.slice(2)]).toEqual([5, ['9:1/4']]);
    sync.transition(2, bootstrap({ webviewSession: 2 }));
    await run();
    expect(sync.revision).toBe(12);
  });

  it.each([false, true])('checks late evidence before starting cleanup, foreign=%s', async foreign => {
    const now = receiptClock();
    const test = rig();
    const { geometry, r, run, sync } = test;
    await run();
    const ui = new Error('ui');
    geometry.clearPublication = () => { throw ui; };
    const held = holdRead(test, 4, m => foreign ? { ...m, webviewSession: 2 } : rejectSession());
    const result = run().catch(e => e);
    await held.entered;
    now.mockReturnValue(5000);
    // Settle the timer first, then the read, before draining either continuation.
    vi.advanceTimersByTime(5000);
    held.release();
    const error = await result;
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors[0].message).toBe('layout/unconfirmed');
    if (foreign) {
      expect(error.errors[1].message).toBe('layout/stale-authority');
      expect(error.cause).toBe(ui);
      await expectBlocked(sync, run, error.errors[1]);
    } else {
      expect(error.errors[1]).toBe(ui);
      await expectFenced(test);
    }
    expect([r.reads, r.writes.length]).toEqual([4, 2]);
  });

  it.each(['entry', 'write', 'receipt', 'suspend', 'ui', 'replaced'])(
    'stops native calls after a stale session at %s', async phase => {
      receiptClock();
      const { geometry, r, sync, run } = rig();
      await run();
      expect(r.effective).toMatchObject({ revision: 8, empty: false });
      const stale = { code: 'regions/stale-session', message: 'fenced' };
      const ui = new Error('ui');
      const at = phase === 'entry' || phase === 'write' ? 4 : 5;
      r.beforeWrite = async () => {
        if (phase === 'write' && r.writes.length === 3) throw stale;
      };
      r.beforeRead = () => {
        if (phase === 'write' || r.reads !== at) return;
        if (phase === 'suspend') sync.transition(2, null);
        if (phase === 'replaced') sync.transition(2, bootstrap({ webviewSession: 2 }));
        throw stale;
      };
      if (phase === 'ui') geometry.clearPublication = () => { r.cleared++; throw ui; };
      const error = await run().catch(e => e);
      if (phase === 'ui') {
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors[0]).toBe(stale);
        expect(error.errors[1]).toBe(ui);
      } else expect(error).toBe(stale);
      expect([sync.layout, sync.revision]).toEqual([undefined, 0]);
      if (phase !== 'replaced') {
        sync.transition(3, bootstrap());
        await expect(run()).rejects.toThrow('layout/reconcile-required');
        await expect(sync.abort(stale)).rejects.toBe(stale);
        sync.transition(4, bootstrap({ webviewSession: 2 }));
      }
      expect([r.reads, r.writes.slice(2), r.cleared]).toEqual([
        at, phase === 'entry' ? [] : ['9:1/4'], phase === 'replaced' ? 0 : 1,
      ]);
      r.reads = 0;
      r.effective = null;
      await run();
      expect(r.writes.slice(-2)).toEqual(['11:1/1', '12:1/2']);
      expect(sync.revision).toBe(12);
    });

  it.each([{ hostInstanceId: 'B' }, { webviewSession: 2 }])('stops on foreign authority %o', async foreign => {
    receiptClock();
    for (const phase of ['entry', 'lower', 'bad-proof', 'active', 'pending', 'cleanup']) {
      const { geometry, r, run, sync } = rig();
      if (phase !== 'active') await run();
      const at = phase === 'active' ? 3 : (phase === 'pending' || phase === 'cleanup') ? 5 : 4;
      const ui = new Error('ui');
      if (phase === 'pending') geometry.clearPublication = () => { throw ui; };
      const measure = geometry.measure;
      geometry.measure = async s => {
        const m = await measure(s);
        if (r.reads !== at) return m;
        if (phase === 'pending') sync.transition(2, null);
        if (phase === 'lower') return { ...m, ...foreign, measurementAttempt: '1', geometryProof: '1/1' };
        if (phase === 'bad-proof') return { ...m, ...foreign, geometryProof: '' };
        return { ...m, ...foreign };
      };
      const dom = new Error('dom');
      const error = await (phase === 'cleanup' ? sync.abort(dom) : run()).catch(e => e);
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.message).toBe('Native revocation failed');
      if (phase === 'pending') expect(error.cause).toBe(ui);
      expect(error.errors[1].message).toBe('layout/stale-authority');
      expect(error.errors[0]).toBe(phase === 'cleanup' ? dom : error.errors[1]);
      await expectBlocked(sync, run, error.errors[1]);
      expect([r.reads, r.writes.slice(2), sync.layout]).toEqual([at, at === 5 ? ['9:1/4'] : [], undefined]);
    }
  });

  it.each(['1/1', ''])('rejects a foreign first read without advancing the local attempt, proof %s', async geometryProof => {
    receiptClock();
    const { geometry, r, run } = rig();
    const measure = geometry.measure;
    geometry.measure = async s => ({ ...await measure(s), hostInstanceId: 'B', measurementAttempt: '99', geometryProof });
    await expect(run()).rejects.toThrow('layout/stale-authority');
    expect([r.reads, r.writes]).toEqual([1, []]);
    geometry.measure = measure;
    await run();
    expect(r.writes).toEqual(['7:1/2', '8:1/3']);
  });

  it.each([{ hostInstanceId: '' }, { webviewSession: 0 }, { webviewSession: 1.5 }])(
    'rejects malformed measurement identity %o before comparing authority', async bad => {
      const { geometry, r, run } = rig();
      const measure = geometry.measure;
      geometry.measure = async s => ({ ...await measure(s), ...bad });
      await expect(run()).rejects.toThrow('layout/invalid-measurement');
      expect(r.writes).toEqual([]);
    });

  it.each([{ hostInstanceId: 'B' }, { webviewSession: 2 }])('stops pending cleanup on %o', async foreign => {
    const { geometry, r, run } = rig();
    await run();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      if (r.reads === 5 && m.effective) return { ...m, effective: { ...m.effective, passive: false } };
      return r.reads === 6 ? { ...m, ...foreign } : m;
    };
    const error = await run().catch(e => e);
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/stale-authority']);
    expect([r.reads, r.writes.slice(2)]).toEqual([6, ['9:1/4']]);
  });

  it.each(['5', '7'])('remembers attempt 6 despite area drift before receipt %s', async attempt => {
    const { geometry, r, run } = rig();
    await run();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      if (r.reads === 5) return { ...m, measurementAttempt: '6', geometryProof: '1/6',
        workAreaPhysical: { ...wide.workArea, y: wide.workArea.y + 1 } };
      return r.reads === 6 ? { ...m, measurementAttempt: attempt, geometryProof: '1/' + attempt } : m;
    };
    const error = await run().catch(e => e);
    if (attempt === '5') {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/stale-geometry', 'layout/unconfirmed']);
    } else expect(error.message).toBe('layout/stale-geometry');
    expect([r.reads, r.writes.slice(2)]).toEqual([6, ['9:1/4']]);
  });

  async function holdSix({ geometry, r, run }: ReturnType<typeof rig>, next: string) {
    await run();
    const entered = deferred(), gate = deferred();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      if (r.reads === 5) {
        entered.resolve();
        await gate.promise;
        return { ...m, measurementAttempt: '6', geometryProof: '1/6' };
      }
      return r.reads === 6 ? { ...m, measurementAttempt: next, geometryProof: '1/' + next } : m;
    };
    const result = run().catch(e => e);
    await entered.promise;
    return { result, release: gate.resolve };
  }

  it.each(['suspend', 'dpr'])('records in-flight attempt 6 before %s invalidation', async mode => {
    for (const next of ['5', '7']) {
      const test = rig();
      const { host, sync, r, run } = test;
      const live = { activeGeneration: 1, dpr: 1, nativeScaleFactor: 1 };
      host.live = () => live;
      const held = await holdSix(test, next);
      if (mode === 'suspend') sync.transition(2, null);
      else live.dpr = 2;
      held.release();
      const error = await held.result;
      const primary = mode === 'suspend' ? 'layout/stale-transition' : 'layout/scale-or-generation-mismatch';
      if (next === '5') {
        expect(error).toBeInstanceOf(AggregateError);
        expect(error.errors.map((e: Error) => e.message)).toEqual([primary, 'layout/unconfirmed']);
        await expectBlocked(sync, run, error.errors[1]);
      } else {
        expect(error.message).toBe(primary);
        const after = new Error('after');
        await expect(sync.abort(after)).rejects.toBe(after);
      }
      expect([r.reads, r.writes.slice(2)]).toEqual([6, ['9:1/4']]);
    }
  });

  it.each([
    { ms: 499, next: '5' }, { ms: 500, next: '5' }, { ms: 500, next: '6' }, { ms: 500, next: '7' },
  ])('retains attempt 6 when the race resolves at $ms ms before cleanup $next', async ({ ms, next }) => {
    const now = receiptClock();
    const test = rig();
    const { geometry, sync, r, run } = test;
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      return r.reads === 5 ? { ...m, workAreaPhysical: { ...wide.workArea, y: wide.workArea.y + 1 } } : m;
    };
    const held = await holdSix(test, next);
    expect(r.effective).toEqual({ revision: 9, committedAttempt: '4', empty: true, passive: true });
    // Only change the post-race clock. The timeout callback cannot run.
    now.mockReturnValue(ms);
    held.release();
    const error = await held.result;
    const primary = ms < 500 ? 'layout/stale-geometry' : 'layout/unconfirmed';
    if (next === '7') {
      expect(error.message).toBe(primary);
      const again = new Error('abort');
      await expect(sync.abort(again)).rejects.toBe(again);
    } else {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors.map((e: Error) => e.message)).toEqual([primary, 'layout/unconfirmed']);
      await expectBlocked(sync, run, error.errors[1]);
    }
    expect([r.reads, r.writes.slice(2), r.verified, sync.layout]).toEqual([6, ['9:1/4'], 1, undefined]);
  });

  it.each([
    { next: { hostInstanceId: 'B' }, ms: 0 }, { next: { webviewSession: 2 }, ms: 0 },
    { next: { hostInstanceId: 'B' }, ms: 500 }, { next: { webviewSession: 2 }, ms: 500 },
  ])('isolates in-flight 6 from $next at $ms ms', async ({ next, ms }) => {
    const now = receiptClock();
    const test = rig();
    const { geometry, sync, r, run } = test;
    const measure = geometry.measure;
    const held = await holdSix(test, '5');
    sync.transition(2, bootstrap(next));
    now.mockReturnValue(ms);
    held.release();
    expect((await held.result).message).toBe('layout/stale-transition');
    expect([r.reads, r.writes.slice(2), r.cleared]).toEqual([5, ['9:1/4'], 0]);
    r.reads = 0;
    r.effective = null;
    geometry.measure = async s => ({ ...await measure(s), ...next });
    await run();
    expect(r.writes.slice(3)).toEqual(['11:1/1', '12:1/2']);
  });

  it('stops one Risk at replay 5 after area drift 6 and never consumes 7', async () => {
    const { geometry, r, run, sync } = rig();
    await run();
    const remaining = ['4', '6', '5', '7'];
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      const attempt = remaining.shift();
      if (!attempt) throw new Error('unexpected read');
      return { ...m, measurementAttempt: attempt, geometryProof: '1/' + attempt,
        workAreaPhysical: attempt === '6' ? { ...wide.workArea, y: wide.workArea.y + 1 } : m.workAreaPhysical };
    };
    const error = await run().catch(e => e);
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/stale-geometry', 'layout/unconfirmed']);
    expect(r.effective).toEqual({ revision: 9, committedAttempt: '4', empty: true, passive: true });
    expect([r.reads, remaining]).toEqual([6, ['7']]);
    await expectBlocked(sync, run, error.errors[1]);
    expect([r.reads, remaining, r.writes.slice(2)]).toEqual([6, ['7'], ['9:1/4']]);
  });

  it.each([false, true])('rejects same-session replay on entry, abort %s', async abort => {
    const { geometry, r, run, sync } = rig();
    await run();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      return r.reads === 4 ? { ...m, measurementAttempt: '3' } : m;
    };
    if (abort) {
      const error = await sync.abort(new Error('dom')).catch(e => e);
      expect(error.errors[1].message).toBe('layout/invalid-measurement');
      expect(r.writes).toHaveLength(2);
    } else {
      await expect(run()).rejects.toThrow('layout/invalid-measurement');
      expect(r.writes.slice(2)).toEqual(['9:1/5']);
    }
  });

  it('revokes with null work area and never activates it', async () => {
    const { geometry, r, run } = rig();
    await run();
    const measure = geometry.measure;
    geometry.measure = async s => ({ ...await measure(s), workAreaPhysical: null });
    await expect(run()).rejects.toThrow('layout/stale-geometry');
    expect(r.writes.slice(2)).toEqual(['9:1/5']);
    expect(r.effective).toMatchObject({ revision: 9, empty: true, passive: true });
  });

  it.each(['pending', 'non-passive', 'late', 'drift', 'fenced', 'failed', 'replay'])(
    'rechecks the same empty revision over a prior active snapshot, %s', async mode => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
      try {
        const { geometry, run, r, sync } = rig();
        await run();
        expect(r.effective).toMatchObject({ revision: 8, empty: false });
        const measure = geometry.measure;
        const start = performance.now();
        geometry.measure = async s => {
          if (r.reads === 5 && mode === 'drift') r.epoch++;
          const m = await measure(s);
          if (r.reads < 5) return m;
          if (mode === 'pending' || (mode === 'late' && performance.now() - start < 520))
            return { ...m, effective: null };
          if (r.reads === 6 && mode === 'replay') return { ...m, measurementAttempt: '5' };
          if (r.reads === 6 && mode === 'fenced') throw { code: 'regions/stale-session' };
          if (r.reads === 6 && mode === 'failed') throw new Error('offline');
          if ((mode === 'non-passive' || r.reads === 5) && m.effective)
            return { ...m, effective: { ...m.effective, passive: false } };
          return m;
        };
        const result = run().catch(e => e);
        await vi.advanceTimersByTimeAsync(2100);
        const error = await result;
        expect(r.reads).toBeGreaterThanOrEqual(6);
        if (['pending', 'non-passive', 'failed', 'replay'].includes(mode)) {
          expect(error).toBeInstanceOf(AggregateError);
          expect(error.message).toBe('Native revocation failed');
          expect(error.errors.map((e: Error) => e.message)).toEqual(['layout/unconfirmed', 'layout/unconfirmed']);
        } else expect(error.message).toBe('layout/unconfirmed');
        expect(r.writes.slice(2)).toEqual(mode === 'drift' ? ['9:1/4', '10:2/7'] : ['9:1/4']);
        if (mode === 'drift') expect(r.effective).toMatchObject({ revision: 10, empty: true, passive: true });
        expect([r.staged, r.verified, sync.layout]).toEqual([1, 1, undefined]);
      } finally { vi.useRealTimers(); }
    });

  it('fences a stalled setter across timeout and successor until the original settles', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    try {
      const { geometry, run, sync, r } = rig(1);
      const gate = deferred();
      const setSize = geometry.setSize;
      const setter = vi.fn(async (b: Rect, m: GeometryReading) => { await gate.promise; await setSize(b, m); });
      geometry.setSize = setter;
      const old = expect(run()).rejects.toThrow('layout/unconfirmed');
      await vi.advanceTimersByTimeAsync(1);
      expect(setter).toHaveBeenCalledTimes(1);
      await expect(run()).rejects.toThrow('layout/reconcile-required');
      sync.transition(2, bootstrap({ webviewSession: 2 }));
      await expect(run()).rejects.toThrow('layout/reconcile-required');
      await vi.advanceTimersByTimeAsync(5100);
      await old;
      await expect(run()).rejects.toThrow('layout/reconcile-required');
      expect([r.reads, r.writes.length, r.staged]).toEqual([3, 1, 0]);
      gate.resolve();
      await vi.advanceTimersByTimeAsync(1);
      await run();
      expect(setter).toHaveBeenCalledTimes(1);
      expect([r.verified, sync.revision]).toEqual([1, 12]);
    } finally { vi.useRealTimers(); }
  });

  it.each(['reject', 'missing', 'wrong', 'active'])('holds motion and queue on %s empty confirmation', async mode => {
    const { r, sync, run } = rig();
    const start = deferred(), release = deferred();
    r.beforeWrite = async () => {
      start.resolve();
      await release.promise;
      if (mode === 'reject') throw new Error('refused');
    };
    r.beforeRead = () => {
      if (!r.effective) return;
      if (mode === 'missing') r.effective = null;
      else if (mode === 'wrong') r.effective.revision++;
      else r.effective.passive = false;
    };
    const first = run();
    await start.promise;
    const queued = sync.request(wide);
    expect([r.moves, r.staged]).toEqual([0, 0]);
    release.resolve();
    await expect(first).rejects.toThrow();
    await expect(queued).rejects.toThrow('reconcile-required');
    expect([r.moves, r.staged, r.verified, r.writes.length]).toEqual([0, 0, 0, mode === 'reject' ? 2 : 1]);
    r.beforeRead = () => {};
    sync.transition(2, bootstrap({ webviewSession: 2 }));
    r.beforeWrite = async () => {};
    await run();
    expect(r.writes.slice(-2).map(s => s.split(':')[0])).toEqual(['11', '12']);
  });

  it('never restamps a delayed revision 8 at unchanged DPI', async () => {
    const { r, sync, run } = rig();
    const start = deferred(), release = deferred();
    r.beforeWrite = async () => { if (r.staged) { start.resolve(); await release.promise; } };
    const pending = run();
    await start.promise;
    r.client.width *= 2;
    r.epoch++;
    release.resolve();
    await expect(pending).rejects.toMatchObject({ code: 'regions/stale-geometry' });
    expect(r.writes).toEqual(['7:1/1', '8:1/2']);
    expect([sync.layout, r.verified]).toEqual([undefined, 0]);
  });

  it.each([1, 500])('settles from %i then measures, clears and commits without dedup', async h => {
    const { r, run, bounds } = rig(h);
    await run();
    expect(r.sizes).toEqual([bounds.height]);
    expect(r.writes).toEqual(['7:1/1', '8:2/4', '9:2/5']);
    await run();
    expect(r.writes.slice(-2)).toEqual(['10:2/7', '11:2/8']);
    expect(r.verified).toBe(2);
  });

  it('drops an effective ack lost between commit and DOM verification', async () => {
    const { r, sync, run } = rig();
    r.beforeRead = () => { if (r.reads === 3) r.epoch++; };
    await expect(run()).rejects.toThrow('stale-geometry');
    expect(r.effective).toMatchObject({ revision: 9, empty: true, passive: true });
    expect([r.staged, r.verified, sync.revision]).toEqual([1, 0, 0]);
  });

  it.each([true, false])('clears without a second setter, drift %s', async drift => {
    const { r, run, bounds } = rig(1);
    r.beforeWrite = async () => {
      if (r.writes.length !== 3) return;
      if (drift) r.client.height = 140;
      throw { code: 'regions/invalid-geometry' };
    };
    await expect(run()).rejects.toMatchObject({ code: 'regions/invalid-geometry' });
    expect(r.sizes).toEqual([bounds.height]);
    expect(r.client.height).toBe(drift ? 140 : bounds.height);
    expect(r.writes).toEqual(['7:1/1', '8:2/4', '9:2/5']);
    expect(r.effective).toMatchObject({ revision: 8, empty: true, passive: true });
  });

  it('refuses a height change after the final passive measurement returns', async () => {
    const { r, geometry, run } = rig(100);
    const measure = geometry.measure;
    geometry.measure = async session => {
      const reading = await measure(session);
      if (r.reads === 3) {
        r.client.height = 140;
        r.epoch++;
        r.effective = null;
      }
      return reading;
    };
    await expect(run()).rejects.toThrow('stale-geometry');
    expect([r.client.height, r.sizes.length, r.staged]).toEqual([140, 0, 0]);
  });

  it('checks height immediately before the setter at the same origin', async () => {
    const { r, run } = rig(100);
    r.beforeRead = () => { if (r.reads === 3) r.client.height = 140; };
    await expect(run()).rejects.toThrow('stale-geometry');
    expect([r.client.height, r.sizes, r.staged]).toEqual([140, [], 0]);
  });

  it('polls only the reading for pending empty and active receipts', async () => {
    const { r, geometry, run } = rig();
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      return [2, 4].includes(r.reads) ? { ...m, effective: null } : m;
    };
    await run();
    expect(r.writes).toEqual(['7:1/1', '8:1/3']);
    expect([r.reads, r.moves, r.verified]).toEqual([5, 1, 1]);
  });

  it.each(['area', 'generation', 'pending', 'preflight'])('rejects isolated %s drift', async mode => {
    const { r, geometry, run } = rig(mode === 'preflight' ? 1 : undefined);
    const measure = geometry.measure;
    geometry.measure = async s => {
      const m = await measure(s);
      if (mode === 'pending' && r.reads === 2) return { ...m, effective: null };
      if (r.reads !== (mode === 'pending' || mode === 'preflight' ? 3 : 2)) return m;
      if (mode === 'generation') return { ...m, geometryGeneration: '2' };
      return { ...m, workAreaPhysical: { ...wide.workArea, height: wide.workArea.height - 1 } };
    };
    await expect(run()).rejects.toThrow('stale-geometry');
    expect([r.sizes, r.writes.length, r.staged]).toEqual([[], 1, 0]);
  });

  it.each(['ok', 'fenced', 'failed', 'not-passive'])('revokes after verify without resizing, %s', async mode => {
    const { r, sync, run, geometry } = rig();
    const primary = new Error('dom-drift');
    geometry.verify = () => { throw primary; };
    r.beforeRead = () => {
      if (r.reads === 4 && mode === 'fenced') throw { code: 'regions/stale-session' };
      if (r.reads === 4 && mode === 'failed') throw new Error('read failed');
      if (r.reads === 5 && mode === 'not-passive' && r.effective) r.effective.passive = false;
    };
    const error = await run().catch(e => e);
    if (mode === 'failed' || mode === 'not-passive') {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors[0]).toBe(primary);
      expect(error.errors[1]).toBeInstanceOf(Error);
    } else expect(error).toBe(primary);
    expect([r.cleared, sync.layout, r.sizes]).toEqual([1, undefined, []]);
    if (mode === 'ok') {
      expect(r.writes).toEqual(['7:1/1', '8:1/2', '9:1/4']);
      expect(r.effective).toMatchObject({ empty: true, passive: true, committedAttempt: '4' });
    } else if (mode === 'fenced') expect(r.writes).toHaveLength(2);
    await expect(run()).rejects.toThrow('reconcile-required');
  });

  it('does not restore an independent target at generation plus one', async () => {
    const { r, geometry, run, bounds } = rig(1);
    geometry.setSize = async b => {
      r.sizes.push(b.height);
      r.client = { ...bounds };
      r.epoch++;
      throw new Error('setter');
    };
    await expect(run()).rejects.toThrow('setter');
    expect(r.sizes).toEqual([bounds.height]);
    expect(r.effective).toMatchObject({ revision: 8, empty: true, passive: true });
  });

  it.each(['measure', 'write', 'resize', 'total', 'cleanup'])('bounds %s and releases the queue', async mode => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    try {
      const { geometry, sync, run, r } = rig(mode === 'resize' ? 1 : undefined);
      const stall = deferred();
      const write = geometry.write;
      if (mode === 'measure') geometry.measure = () => new Promise<GeometryReading>(() => {});
      if (mode === 'resize') geometry.setSize = () => stall.promise;
      if (mode === 'cleanup') geometry.verify = () => { throw new Error('verify'); };
      geometry.write = async w => {
        const result = await write(w);
        if ((mode === 'write' && w.regions.length) || (mode === 'cleanup' && w.revision === 9)) await stall.promise;
        if (mode === 'total' && w.revision < 9) await new Promise<void>(resolve => setTimeout(resolve, 3000));
        return result;
      };
      const failure = run().catch(e => e);
      const queued = run().catch(e => e);
      await vi.advanceTimersByTimeAsync(6600);
      const error = await failure;
      if (mode === 'cleanup') expect(error).toBeInstanceOf(AggregateError);
      else expect(error.message).toBe('layout/unconfirmed');
      expect((await queued).message).toBe('layout/reconcile-required');
      if (mode !== 'measure') expect(r.effective).toMatchObject({ empty: true, passive: true });
      stall.resolve();
      await vi.advanceTimersByTimeAsync(1000);
      expect([sync.layout, r.cleared]).toEqual([undefined, 1]);
    } finally { vi.useRealTimers(); }
  });

  it.each(['0', '18446744073709551615', '01', '18446744073709551616', '+1', '1.0'])('checks u64 %s', async value => {
    const { geometry, run } = rig();
    const measure = geometry.measure;
    geometry.measure = async s => ({ ...await measure(s), geometryGeneration: value });
    if (value === '0' || value === '18446744073709551615') await run();
    else await expect(run()).rejects.toThrow('invalid-measurement');
  });

  it('rejects zero session and overflowing attempt before writing', async () => {
    const { sync, geometry, run, r } = rig();
    const measure = geometry.measure;
    geometry.measure = async s => ({ ...await measure(s), measurementAttempt: '18446744073709551616' });
    await expect(run()).rejects.toThrow('invalid-measurement');
    expect(r.writes).toHaveLength(0);
    expect(() => sync.transition(2, bootstrap({ webviewSession: 0 }))).toThrow('invalid-authority');
  });

  it.each([{ hostInstanceId: 1 }, { geometryState: 'bogus' }, { workAreaPhysical: { width: 0 } },
    { clientBoundsPhysical: [] }, { nativeScaleFactor: Infinity }, { regionRevision: -1 },
    { constraintsRevision: 0.5 }, { webviewSession: 0 }, { appVersion: null }, { preferredWidthLogical: 0 }])(
    'keeps the active authority for abort after malformed %o', async bad => {
      const { sync, run, r } = rig();
      await run();
      const next = Object.assign(bootstrap({ hostInstanceId: 'B', regionRevision: 99 }), bad);
      expect(() => sync.transition(2, next)).toThrow('layout/invalid-authority');
      expect([sync.matches(1, 1), sync.revision]).toEqual([true, 8]);
      const primary = new Error('invalid bootstrap');
      await expect(sync.abort(primary)).rejects.toBe(primary);
      expect(r.writes.slice(2)).toEqual(['9:1/4']);
      expect(r.effective).toMatchObject({ empty: true, passive: true });
    });

  it('rejects contradictory geometry before replacing active 8 or its suspended Risk', async () => {
    const { sync, r, run } = rig();
    await run();
    const full = wireBootstrap({ hostInstanceId: 'B', regionRevision: 99 });
    for (let mask = 0; mask < 8; mask++) {
      const fields = { ...full, clientBoundsPhysical: mask & 1 ? full.clientBoundsPhysical : null,
        workAreaPhysical: mask & 2 ? full.workAreaPhysical : null,
        nativeScaleFactor: mask & 4 ? full.nativeScaleFactor : null };
      const expected = mask === 7 ? 'available' : mask === 0 ? 'unavailable' : 'degraded';
      for (const geometryState of ['available', 'degraded', 'unavailable'] as const) {
        const convert = () => LayoutSync.fromBootstrap({ ...fields, geometryState });
        if (geometryState === expected) {
          expect(convert().geometryState).toBe(mask === 7 ? 'ready' : 'unavailable');
        } else expect(convert).toThrow('layout/invalid-authority');
      }
      expect(() => sync.transition(2, { ...fields, geometryState: mask === 7 ? 'unavailable' : 'ready' }))
        .toThrow('layout/invalid-authority');
    }
    expect([sync.matches(1, 1), sync.revision]).toEqual([true, 8]);
    sync.transition(2, null);
    expect(() => sync.transition(3, LayoutSync.fromBootstrap({ ...full, workAreaPhysical: null })))
      .toThrow('layout/invalid-authority');
    const primary = new Error('refresh');
    await expect(sync.abort(primary)).rejects.toBe(primary);
    expect(r.writes.slice(2)).toEqual(['9:1/4']);
    expect(r.effective).toMatchObject({ empty: true, passive: true });
  });

  it('rejects unknown IPC states before conversion', () => {
    expect(() => LayoutSync.fromBootstrap(Object.assign(wireBootstrap(), { geometryState: 'ready' })))
      .toThrow('layout/invalid-authority');
  });

  it.each([{ hostInstanceId: 'B' }, { webviewSession: 2 }])('isolates failed cleanup from %o', async next => {
    const { sync, r, run } = rig();
    await run();
    const cleanup = new Error('offline');
    r.beforeRead = () => { throw cleanup; };
    await expect(sync.abort(new Error('old'))).rejects.toThrow('Native revocation failed');
    sync.transition(2, null);
    const primary = new Error('refresh');
    const failure = await sync.abort(primary).catch(e => e);
    expect(failure.errors).toEqual([primary, cleanup]);
    sync.transition(3, bootstrap(next));
    await expect(sync.abort(primary)).rejects.toBe(primary);
    expect(r.writes).toHaveLength(2);
  });

  it.each(['sync', 'async'])('releases the issuer after a %s failure', async mode => {
    const error = new Error('issue');
    let calls = 0;
    const request = bootstrapQueue(async () => 'test', () => {
      if (++calls > 1) return Promise.resolve(wireBootstrap());
      if (mode === 'sync') throw error;
      return Promise.reject(error);
    });
    await expect(request(() => true)).rejects.toBe(error);
    await expect(request(() => true)).resolves.toEqual(wireBootstrap());
    expect(calls).toBe(2);
  });

  it.each(['null', 'listen', 'receipt', 'fallback', 'nan', 'null-x', 'extra', 'host', 'session', 'dpi', 'area', 'success'])(
    'reports harness outcome during %s', async mode => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    vi.resetModules();
    const gate = deferred();
    const emit = vi.fn(async () => {});
    const { geometry, r } = rig();
    const hostInstanceId = '1a2b-17c0ffee';
    let boot = 0;
    const invokeCommand = vi.fn(async (command: string, args: unknown) => {
      if (command === 'get_bootstrap_state') {
        if (mode === 'fallback') throw new Error('layout/private-123');
        if (++boot !== 1 || mode === 'null') return null;
        r.client = computeIslandLayout({ workArea: wide.workArea, dpiScale: 1, main: { width: 280, height: 48 },
          alerts: [], pills: [], constraints: { windowWidth: 880 } }).windowBounds;
        return wireBootstrap({ hostInstanceId, clientBoundsPhysical: r.client, workAreaPhysical: wide.workArea, regionRevision: 6 });
      }
      if (command === 'update_interactive_regions') return geometry.write(args as Parameters<GeometryPort['write']>[0]);
      if (command !== 'measure_interactive_geometry') throw new Error(command);
      const m = { ...await geometry.measure(1), hostInstanceId };
      const rect = m.clientBoundsPhysical;
      if (mode === 'nan') return { ...m, clientBoundsPhysical: { ...rect, x: NaN } };
      if (mode === 'null-x') return { ...m, clientBoundsPhysical: { ...rect, x: null } };
      if (mode === 'extra') return { ...m, clientBoundsPhysical: { ...rect, foreign: true } };
      if (mode === 'host') return { ...m, hostInstanceId: 'ab-cd' };
      if (mode === 'session') return { ...m, webviewSession: 2 };
      if (mode === 'dpi') return { ...m, nativeScaleFactor: 1.25 };
      if (mode === 'area') return { ...m, workAreaPhysical: { ...wide.workArea, y: wide.workArea.y - 1 } };
      if (r.reads === 5) await gate.promise;
      return r.reads >= 5 ? { ...m, effective: null } : m;
    });
    let changed: (event?: { payload?: unknown }) => void = () => {};
    vi.doMock('@tauri-apps/api/core', () => ({ isTauri: () => true }));
    vi.doMock('@tauri-apps/api/dpi', () => ({ PhysicalSize: vi.fn() }));
    vi.doMock('@tauri-apps/api/window', () => ({ getCurrentWindow: vi.fn() }));
    vi.doMock('@tauri-apps/api/event', () => ({
      emit, listen: async (_: string, callback: () => void) => {
        changed = callback;
        if (mode === 'listen') await gate.promise;
        return () => {};
      },
    }));
    vi.doMock('../../src/lib/services/tauri-client', () => ({ awaitDocumentToken: async () => 'test', invokeCommand }));
    try {
      const layout = await import('../../src/lib/layout/layout-sync.svelte');
      const abort = vi.spyOn(layout.LayoutSync.prototype, 'abort');
      const notice = { style: {}, setAttribute() {}, textContent: '' };
      let advance = () => {};
      function element() {
        const style = { left: '', top: '', width: '', height: '' };
        return { style, dataset: {}, firstElementChild: { style: {} }, append() {}, remove() {},
          getBoundingClientRect: () => ({ x: parseFloat(style.left), y: parseFloat(style.top),
            width: parseFloat(style.width), height: parseFloat(style.height) }),
          addEventListener(type: string, fn: (event: { preventDefault(): void }) => void) {
            if (type === 'contextmenu') advance = () => fn({ preventDefault() {} });
          } };
      }
      const createElement = vi.fn<() => unknown>(element).mockReturnValueOnce(notice);
      vi.stubGlobal('document', { createElement, getElementById: () => ({ append() {} }) });
      vi.stubGlobal('window', { devicePixelRatio: 1, addEventListener() {}, matchMedia: () => ({ addEventListener() {} }) });
      await import('../windows-integration/layout-harness/main');
      const empty = { hostInstanceId: null, webviewSession: null, constraintsRevision: null,
        nativeScaleFactor: null, clientBeforePx: null, clientAfterPx: null, appliedGeneration: -1 };
      if (!['null', 'listen', 'fallback'].includes(mode)) {
        await vi.advanceTimersByTimeAsync(1);
        const identity = { hostInstanceId, webviewSession: 1, constraintsRevision: 1, activeGeneration: 2,
          nativeScaleFactor: 1, dpr: 1, solverDpiScale: 1, solverWorkArea: wide.workArea, requestedClientPx: r.client };
        if (mode !== 'receipt' && mode !== 'success') {
          const code = mode === 'host' || mode === 'session' ? 'layout/stale-authority'
            : mode === 'dpi' || mode === 'area' ? 'layout/stale-geometry' : 'layout/invalid-measurement';
          expect(abort).toHaveBeenCalledWith(expect.objectContaining({ message: code }));
          expect(r.writes).toHaveLength(0);
          expect(notice.textContent).toBe('ERR ' + code);
          expect(emit).toHaveBeenCalledWith('poc:ui-event', expect.objectContaining({ ...identity,
            type: 'layout-error', status: 'ERR ' + code, appliedGeneration: -1, clientBeforePx: null, clientAfterPx: null }));
          return;
        }
        expect(emit).toHaveBeenCalledWith('poc:ui-event', expect.objectContaining({ ...identity,
          type: 'layout-applied', status: '', appliedGeneration: 2, revision: 8, wireRevision: 8, domRevision: 8,
          clientBeforePx: r.client, clientAfterPx: r.client }));
        expect(r.writes).toEqual(['7:1/1', '8:1/2']);
        expect(abort).not.toHaveBeenCalled();
        for (const payload of [null, false, undefined, '', '0', -1, 0.5, 2, NaN, Infinity, 2 ** 53]) {
          changed({ payload });
        }
        changed();
        await vi.advanceTimersByTimeAsync(101);
        expect(boot).toBe(1);
        if (mode === 'success') return;
        expect(r.effective).toMatchObject({ revision: 8, empty: false });
        advance();
        await vi.advanceTimersByTimeAsync(1);
        expect([r.reads, r.writes.slice(2)]).toEqual([5, ['9:1/4']]);
        changed({ payload: 0 });
        await vi.advanceTimersByTimeAsync(1);
        expect(abort).toHaveBeenCalledWith(expect.objectContaining({ message: 'layout/invalid-bootstrap' }));
        gate.resolve();
        await vi.advanceTimersByTimeAsync(1600);
        expect(r.reads).toBeGreaterThan(6);
        expect(r.writes).toHaveLength(3);
        expect(notice.textContent).toBe('ERR layout/cleanup-failed');
        expect(emit).toHaveBeenCalledWith('poc:ui-event', expect.objectContaining({ ...empty, activeGeneration: 3,
          changeReason: 'constraints', type: 'layout-error', status: 'ERR layout/cleanup-failed',
          solverWorkArea: null, requestedClientPx: null, wireRevision: null, domRevision: 0 }));
        expect(emit).toHaveBeenCalledTimes(2);
        return;
      }
      await vi.advanceTimersByTimeAsync(5001);
      const message = mode === 'listen' ? 'layout/unconfirmed'
        : mode === 'fallback' ? 'layout/private-123' : 'layout/invalid-bootstrap';
      expect(abort).toHaveBeenCalledWith(expect.objectContaining({ message }));
      const status = mode === 'fallback' ? 'ERR layout/failed' : 'ERR ' + message;
      expect(notice.textContent).toBe(status);
      expect(emit).toHaveBeenCalledWith('poc:ui-event', expect.objectContaining({ ...empty, status,
        type: 'layout-error', activeGeneration: mode === 'listen' ? 0 : 1 }));
      if (mode === 'listen') {
        gate.resolve();
        await vi.advanceTimersByTimeAsync(1);
        changed();
        await vi.advanceTimersByTimeAsync(1);
      }
      expect(r.writes).toHaveLength(0);
      expect(emit).toHaveBeenCalledTimes(1);
      expect(invokeCommand).toHaveBeenCalledTimes(mode === 'listen' ? 0 : 1);
    } finally {
      vi.doUnmock('@tauri-apps/api/core');
      vi.doUnmock('@tauri-apps/api/dpi');
      vi.doUnmock('@tauri-apps/api/window');
      vi.doUnmock('@tauri-apps/api/event');
      vi.doUnmock('../../src/lib/services/tauri-client');
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.resetModules();
      vi.useRealTimers();
    }
  });

  it('releases bootstrapTail but fences a late session issuer', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    try {
      const gate = deferred();
      let calls = 0;
      const request = bootstrapQueue(async () => 'test', async () => {
        calls++;
        await gate.promise;
        return wireBootstrap({ webviewSession: calls });
      });
      const first = expect(request(() => true)).rejects.toThrow('unconfirmed');
      const next = expect(request(() => true)).rejects.toThrow('reconcile-required');
      await vi.advanceTimersByTimeAsync(5100);
      await Promise.all([first, next]);
      await expect(request(() => true)).rejects.toThrow('reconcile-required');
      expect(calls).toBe(1);
      gate.resolve();
      await vi.advanceTimersByTimeAsync(1);
      await expect(request(() => true)).resolves.toMatchObject({ webviewSession: 2 });
    } finally { vi.useRealTimers(); }
  });

  it.each([Object.freeze(new Error('same')), 17])('classifies a reused cause per operation', async cause => {
    const prior = computeIslandLayout(wide).windowBounds;
    let client = prior, calls = 0;
    const sync = new LayoutSync({
      ...native().host,
      async getWindowBounds() { return client; },
      async setWindowBounds(bounds, check) {
        if (++calls === 1) throw markPreMutationError(check, cause);
        client = bounds;
        if (calls === 2) throw cause;
      },
    });
    for (let i = 0; i < 2; i++) await expect(sync.request(narrow)).rejects.toBe(cause);
    expect([calls, client]).toEqual([3, prior]);
  });

  it('does not resize over a 100 to 140 independent change on origin refusal', async () => {
    const os = native();
    const refused = Object.freeze(new Error('layout/origin-mismatch'));
    const prior = { ...computeIslandLayout(wide).windowBounds, y: 1, height: 100 };
    let client = prior;
    const sizes: number[] = [];
    const guards: Parameters<LayoutHost['setWindowBounds']>[1][] = [];
    const sync = new LayoutSync({
      ...os.host,
      async getWindowBounds() { return client; },
      async setWindowBounds(bounds, check) {
        guards.push(check);
        client = { ...client, height: 140 };
        if (bounds.y !== client.y) throw markPreMutationError(check, refused);
        sizes.push(bounds.height);
        client = bounds;
      },
    });
    await expect(sync.request(wide)).rejects.toBe(refused);
    expect(guards[0]?.refused).toBe(true);
    expect(sizes).toEqual([]);
    expect(client.height).toBe(140);
    expect(os.sends).toBe(0);
  });

  it.each([false, true])('restores after partial resize verification failure, dual failure %s', async dual => {
    const os = native(10);
    const prior = computeIslandLayout(wide).windowBounds;
    let client = prior;
    const calls: Rect[] = [];
    const verify = new Error('verification');
    const restore = new Error('restore');
    const sync = new LayoutSync({
      ...os.host,
      async getWindowBounds() { return client; },
      async setWindowBounds(bounds) {
        calls.push(bounds);
        if (calls.length === 2 && dual) throw restore;
        client = bounds;
        if (calls.length === 1) throw verify;
      },
    });
    sync.transition(1, bootstrap());
    await sync.request(wide);
    const error = await sync.request(narrow).catch(reason => reason);
    expect(calls).toEqual([computeIslandLayout(narrow).windowBounds, prior]);
    if (dual) {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors[0]).toBe(verify);
      expect(error.errors[1]).toBe(restore);
    } else {
      expect(error).toBe(verify);
      expect(client).toEqual(prior);
    }
    expect(os.sends).toBe(1);
    expect(sync.layout).toBeUndefined();
    expect(sync.revision).toBe(0);
  });

  it.each([false, true])('restores the held client after a failed settle, dual failure %s', async dual => {
    const os = native(10);
    const small = computeIslandLayout(wide).windowBounds;
    const prior = { ...small, height: small.height + 100 };
    let client = prior;
    const calls: Rect[] = [];
    const verify = new Error('settle');
    const restore = new Error('restore');
    const sync = new LayoutSync({
      ...os.host,
      async getWindowBounds() { return client; },
      async setWindowBounds(bounds) {
        calls.push(bounds);
        client = bounds;
        if (calls.length === 1) throw verify;
        if (dual) throw restore;
      },
    });
    sync.transition(1, bootstrap({ clientBoundsPhysical: prior }));
    await sync.request(wide);
    expect(sync.revision).toBe(11);
    const error = await sync.settle().catch(reason => reason);
    expect(calls).toEqual([small, prior]);
    if (dual) {
      expect(error).toBeInstanceOf(AggregateError);
      expect(error.errors).toEqual([verify, restore]);
    } else expect(error).toBe(verify);
    expect(client).toEqual(prior);
    expect(sync.layout).toBeUndefined();
    expect(sync.revision).toBe(0);
  });

  it.each([true, false])('drops a DPR shift during the bounds read before notification, resize %s', async resize => {
    const os = native(10);
    const started = deferred();
    const release = deferred();
    const scaled = input({ ...HOST, scale: 1.5 });
    const bounds = computeIslandLayout(scaled).windowBounds;
    const attempt = layoutAttempt(scaled);
    let dpr = 1.5;
    const sync = new LayoutSync({
      ...os.host,
      live: () => ({ activeGeneration: 1, dpr, nativeScaleFactor: 1.5 }),
      getWindowBounds: requested => measureClient(attempt, requested, async () => {
        started.resolve();
        await release.promise;
        return resize ? { ...bounds, height: 1 } : bounds;
      }),
    });
    sync.transition(1, bootstrap({ nativeScaleFactor: 1.5, clientBoundsPhysical: bounds }));
    const pending = sync.request(scaled);
    await started.promise;
    expect(attempt.requestedClientPx).toEqual(bounds);
    dpr = 1.75;
    release.resolve();
    await expect(pending).rejects.toThrow('scale-or-generation-mismatch');
    const events: unknown[] = [];
    await emitLayoutEvent(async (_, data) => { events.push(data); }, wireBootstrap({ nativeScaleFactor: 1.5 }),
      { ...attempt, dpr, activeGeneration: 1, appliedGeneration: -1, changeReason: 'resize' });
    expect(events[0]).toMatchObject({ dpr: 1.75, solverDpiScale: 1.5, solverWindowWidth: scaled.constraints?.windowWidth ?? null,
      solverWorkArea: scaled.workArea, requestedClientPx: bounds });
    expect(os.log).toEqual([]);
    expect(sync.layout).toBeUndefined();
  });

  it('keeps requested geometry when the first measurement rejects', async () => {
    const scaled = input({ ...HOST, scale: 1.5 });
    const attempt = layoutAttempt(scaled);
    const bounds = computeIslandLayout(scaled).windowBounds;
    const error = new Error('read');
    await expect(measureClient(attempt, bounds, async () => { throw error; })).rejects.toBe(error);
    expect(attempt).toMatchObject({ requestedClientPx: bounds, clientBeforePx: null, clientAfterPx: null });
  });

  it('removes stale labels and shows a non-interactive failure without telemetry', () => {
    const removed: string[] = [];
    const nodes = new Map(['hit', 'label'].map(id => [id, { remove() { removed.push(id); } }] as const));
    const notice = { textContent: '', hidden: true, style: { pointerEvents: '' } };
    updateStatus(nodes, notice, '', true);
    expect(removed).toEqual(['hit', 'label']);
    expect(nodes.size).toBe(0);
    updateStatus(nodes, notice, 'ERR bounds', true);
    expect(notice).toEqual({ textContent: 'ERR bounds', hidden: false, style: { pointerEvents: 'none' } });
    updateStatus(nodes, notice, '', false);
    expect(notice.hidden).toBe(true);
  });

  function gestures() {
    const capture = createGestureCapture();
    const target = new EventTarget();
    let clock = 20;
    function fire(type: string, pointerId: number | undefined, generation = 1, button = 0, enabled = true,
      timeStamp = ++clock, pointerType = pointerId === 1 ? 'mouse' : 'pen') {
      let prevented = false;
      let stopped = false;
      const menu = capture.handle({ type, target, button, timeStamp, pointerId, pointerType,
        preventDefault() { prevented = true; },
        stopImmediatePropagation() { stopped = true; },
      }, enabled, 10, generation);
      expect(prevented).toBe(stopped);
      if (menu) menus.push(timeStamp);
      return !stopped;
    }
    const menus: number[] = [];
    return { capture, fire, menus };
  }

  it.each([true, false])('holds quarantine across reset and disabled input, overlap %s', overlap => {
    const { capture, fire } = gestures();
    expect(fire('pointerdown', 1)).toBe(true);
    if (overlap) expect(fire('pointerdown', 7)).toBe(false);
    expect(fire('pointerdown', undefined)).toBe(false);
    capture.reset();
    expect(capture.isQuarantined()).toBe(true);
    for (const type of ['wheel', 'pointerenter', 'pointerleave', 'pointerdown', 'pointerup', 'click'])
      expect(fire(type, 9)).toBe(false);
    expect(fire('pointerdown', 8, 1, 0, false, 50)).toBe(false);
    expect(fire('pointercancel', 8, 1, 0, false, 49)).toBe(false);
    expect(fire('pointerup', 1, 1, 0, false)).toBe(false);
    if (overlap) expect(fire('pointercancel', 7)).toBe(false);
    expect(capture.isQuarantined()).toBe(true);
    expect(fire('pointerup', 8, 0, 0, false, 51)).toBe(false);
    expect(capture.isQuarantined()).toBe(true);
    expect(fire('pointercancel', 8, 1, 0, false, 50)).toBe(false);
    expect(capture.isQuarantined()).toBe(false);
    capture.reset();
    expect(fire('pointerdown', 8, 1, 0, true, 50)).toBe(false);
    expect(fire('pointerdown', 9) && fire('pointerup', 9) && fire('click', 9)).toBe(true);
  });

  it.each(['overlap', 'reset', 'disabled'])('keeps equal-time up quarantined during %s', mode => {
    const { capture, fire } = gestures();
    expect(fire('pointerdown', 7, 1, 0, true, 30)).toBe(true);
    if (mode === 'overlap') expect(fire('pointerdown', 1, 1, 0, true, 31)).toBe(false);
    if (mode === 'reset') capture.reset();
    expect(fire('pointerup', 7, 1, 0, mode !== 'disabled', 30)).toBe(false);
    if (mode === 'overlap') expect(fire('pointerup', 1, 1, 0, true, 32)).toBe(false);
    expect(capture.isQuarantined()).toBe(true);
    expect(fire('wheel', 7, 1, 0, true, 33)).toBe(false);
    expect(fire('pointerup', 7, 1, 0, true, 34)).toBe(false);
    expect(capture.isQuarantined()).toBe(false);
    for (const [i, type] of ['pointerdown', 'pointerup', 'click'].entries())
      expect(fire(type, 9, 1, 0, true, 35 + i)).toBe(true);
  });

  it('cancels equal timestamps but ignores older or foreign cancels after reuse', () => {
    const { fire } = gestures();
    const at = (type: string, t: number, device = 'pen') => fire(type, 7, 1, 0, true, t, device);
    expect(at('pointerdown', 30)).toBe(true);
    expect(at('pointercancel', 30)).toBe(false);
    for (const [i, type] of ['pointerup', 'click'].entries()) expect(at(type, 31 + i)).toBe(false);
    expect(at('pointerdown', 30)).toBe(false);
    expect(at('pointerdown', 40)).toBe(true);
    expect(at('pointercancel', 39)).toBe(false);
    expect(at('pointercancel', 40, 'mouse')).toBe(false);
    expect(at('pointerup', 41) && at('click', 42)).toBe(true);
    expect(at('pointerdown', 50) && at('pointerup', 51)).toBe(true);
    expect(at('pointercancel', 50) || at('click', 52)).toBe(false);
  });

  it('keeps the overlap until all known pointers finish despite ambiguous downs', () => {
    const { fire } = gestures();
    expect(fire('pointerdown', 1)).toBe(true);
    expect(fire('pointerdown', 7)).toBe(false);
    expect(fire('pointerdown', undefined)).toBe(false);
    expect(fire('pointerdown', 8, 1, 0, true, 24, '')).toBe(false);
    for (const type of ['pointerdown', 'pointerup', 'click']) expect(fire(type, 9)).toBe(false);
    expect(fire('pointerup', 1)).toBe(false);
    expect(fire('pointercancel', 7)).toBe(false);
    expect(fire('pointerdown', 9) && fire('pointerup', 9) && fire('click', 9)).toBe(true);
  });

  it('rejects complete replays through reset, scoped by generation, device and id', () => {
    const { capture, fire } = gestures();
    const click = (start: number, kind = 'pen', id = 7, g = 1) =>
      ['pointerdown', 'pointerup', 'click'].map((t, i) => fire(t, id, g, 0, true, start + i, kind));
    const yes = [true, true, true];
    expect(click(30)).toEqual(yes);
    capture.reset();
    for (const t of [20, 30, 32]) expect(click(t)).toEqual([false, false, false]);
    expect(fire('pointercancel', 7, 1, 0, true, 32)).toBe(false);
    expect(click(20, 'mouse')).toEqual(yes);
    expect(click(20, 'pen', 8)).toEqual(yes);
    expect(click(20, 'pen', 7, 2)).toEqual(yes);
  });

  it('rejects absent IDs, recycled timestamps and cross-device release', () => {
    const { capture, fire } = gestures();
    for (const t of ['pointerdown', 'pointerup', 'click']) expect(fire(t, undefined)).toBe(false);
    const at = (type: string, t: number, device = 'pen') => fire(type, 7, 1, 0, true, t, device);
    expect(at('pointerdown', 15)).toBe(true);
    capture.reset();
    expect(capture.isQuarantined()).toBe(true);
    expect(at('pointerup', 16)).toBe(false);
    expect(at('pointerdown', 30)).toBe(true);
    expect(at('pointerup', 22) || at('click', 23) || at('pointerup', 30) || at('pointerup', 31, 'mouse')).toBe(false);
    expect(at('pointerup', 32)).toBe(true);
    expect(at('click', 31) || at('click', 32) || at('click', 33, 'mouse')).toBe(false);
    expect(at('click', 34)).toBe(true);
    expect(at('pointerdown', 40) && at('pointerup', 41)).toBe(true);
    expect(at('pointerup', 42) || at('click', 43)).toBe(false);
    expect(at('pointerdown', 50)).toBe(true);
    expect(at('pointercancel', 51) || at('pointerup', 52) || at('click', 53)).toBe(false);
  });

  it.each(['before', 'after', 'aux-first'])('dispatches one right action %s', order => {
    const { fire, menus } = gestures();
    const right = (t: string) => fire(t, 7, 1, 2);
    expect(right('pointerdown')).toBe(true);
    if (order === 'before') expect(right('contextmenu')).toBe(false);
    expect(menus).toEqual([]);
    expect(right('pointerup')).toBe(true);
    if (order === 'aux-first') expect(right('auxclick')).toBe(false);
    expect(Number(right('contextmenu')) + menus.length).toBe(1);
    expect(right('auxclick') || right('contextmenu')).toBe(false);
  });

  it('rejects stale mouse A after reset without consuming pen B', () => {
    const { capture, fire } = gestures();
    expect(fire('pointerdown', 1)).toBe(true);
    capture.reset();
    expect(fire('pointerdown', 7, 2)).toBe(true);
    expect(fire('pointerup', 1, 2)).toBe(false);
    expect(fire('click', 1, 2)).toBe(false);
    expect(fire('pointerup', 7, 2)).toBe(true);
    expect(fire('click', 7, 2)).toBe(true);
    expect(fire('click', 7, 2)).toBe(false);
  });

  it('blocks overlapping presses through the final release and requires a new down', () => {
    const { fire } = gestures();
    expect(fire('pointerdown', 1)).toBe(true);
    expect(fire('pointerdown', 7)).toBe(false);
    expect(fire('pointerup', 7)).toBe(false);
    expect(fire('click', 7)).toBe(false);
    expect(fire('pointerdown', 9)).toBe(false);
    expect(fire('pointercancel', 9)).toBe(false);
    expect(fire('pointerup', 1)).toBe(false);
    expect(fire('click', 1)).toBe(false);
    expect(fire('pointerdown', 1) && fire('pointerup', 1) && fire('click', 1)).toBe(true);
  });

  it.each([{ type: 'click', button: 0 }, { type: 'auxclick', button: 1 }, { type: 'contextmenu', button: 2 }])(
    'binds $type to the released pointer and button', ({ type, button }) => {
      const { fire, capture } = gestures();
      expect(fire('pointerdown', 7, 1, button)).toBe(true);
      for (const id of [1, undefined]) {
        expect(fire('pointercancel', id, 1, button)).toBe(false);
        expect(fire('pointerup', id, 1, button)).toBe(false);
      }
      expect(fire('pointerup', 7, 1, button)).toBe(true);
      const fake = Object.assign(new Event('wheel', { cancelable: true }), { button, pointerId: 7 });
      capture.handle(fake, true, 0, 1);
      expect(fake.defaultPrevented).toBe(true);
      for (const id of [1, undefined]) expect(fire(type, id, 1, button)).toBe(false);
      expect(fire(type, 7, 1, button)).toBe(true);
    });

  it('enforces reset within a generation, timestamps, release and generation ownership', () => {
    const { fire, capture } = gestures();
    expect(fire('pointerdown', 1) && fire('pointerup', 1)).toBe(true);
    capture.reset();
    expect(fire('click', 1)).toBe(false);
    expect(fire('pointerdown', 1, 1, 0, true, 9)).toBe(false);
    expect(fire('pointerdown', 1, 1, 0, false)).toBe(false);
    expect(capture.isQuarantined()).toBe(true);
    expect(fire('pointerup', 1, 1, 0, false)).toBe(false);
    expect(fire('pointerdown', 1)).toBe(true);
    expect(fire('click', 1)).toBe(false);
    expect(fire('pointerup', 1)).toBe(false);
    expect(fire('pointerdown', 1) && fire('pointerup', 1)).toBe(true);
    expect(fire('click', 1, 2)).toBe(false);
  });

  it.each(['pointerenter', 'pointerleave', 'wheel', 'contextmenu', 'auxclick'])('blocks %s during invalid geometry or transition', async type => {
    const sync = new LayoutSync(native(10).host);
    sync.transition(1, bootstrap());
    await sync.request(wide);
    const gate = { ready: true, applying: 0, geometryState: 'available', activeGeneration: 1, appliedGeneration: 1,
      domRevision: 11, dpr: 1, nativeScaleFactor: 1 } as const;
    const { fire } = gestures();
    expect(gestureTypes).toContain(type);
    const button = type === 'contextmenu' ? 2 : type === 'auxclick' ? 1 : 0;
    for (const current of [{ ...gate, geometryState: 'unavailable' as const }, { ...gate, applying: 1 }, gate]) {
      expect(fire('pointerdown', 1, 1, button) && fire('pointerup', 1, 1, button)).toBe(true);
      expect(fire(type, 1, 1, button, canActivateLayout(sync, current))).toBe(current === gate);
    }
  });

  it('observes a rejected emit once with the failed constraints and generation', async () => {
    const failed = new Error('emit failed');
    const failures: unknown[] = [];
    const events: unknown[] = [];
    const snapshot = wireBootstrap({ constraintsRevision: 8, webviewSession: 4 });
    const data = { type: 'layout-error', changeReason: 'constraints', activeGeneration: 6, appliedGeneration: -1,
      domRevision: 0, wireRevision: null, solverWorkArea: snapshot.workAreaPhysical,
      clientBeforePx: snapshot.clientBoundsPhysical, requestedClientPx: null, clientAfterPx: null };
    await emitLayoutEvent(async (name, payload) => {
      events.push([name, payload]);
      throw failed;
    }, snapshot, data, error => failures.push(error));
    expect(failures).toEqual([failed]);
    expect(events).toEqual([['poc:ui-event', { ...data, constraintsRevision: 8, webviewSession: 4,
      hostInstanceId: 'A', nativeScaleFactor: 1, geometryState: 'available' }]]);
  });

  it('republishes identical pixels across session, constraints, revision and host changes', async () => {
    const sent: number[] = [];
    const sync = new LayoutSync({
      async setWindowBounds() {},
      async sendRegions(request) { sent.push(request.revision); },
    });
    const session = bootstrap({ webviewSession: 2 });
    const constraints = { ...session, constraintsRevision: 2 };
    const snapshots = [bootstrap(), session, constraints, { ...constraints, regionRevision: 30 },
      bootstrap({ hostInstanceId: 'B', regionRevision: 0 })];
    for (const [index, snapshot] of snapshots.entries()) {
      sync.transition(index + 1, snapshot);
      await sync.request(wide);
      await sync.request(wide);
    }
    expect(sent).toEqual([11, 12, 13, 31, 1]);
    expect(() => sync.transition(4, constraints)).toThrow('stale-transition');
    expect(sync.revision).toBe(1);
  });

  it('fences a late native acknowledgement before the DOM callback and retries the same input', async () => {
    const os = native(10);
    const started = deferred();
    const release = deferred();
    const sync = new LayoutSync({
      ...os.host,
      async sendRegions(request) {
        await os.host.sendRegions(request);
        started.resolve();
        await release.promise;
      },
    });
    sync.transition(1, bootstrap());
    const old = sync.request(wide);
    await started.promise;
    sync.transition(2, null);
    release.resolve();
    await expect(old).rejects.toThrow('stale-transition');
    expect(os.log).not.toContain('applied:11');
    expect(sync.layout).toBeUndefined();
    await expect(sync.request(wide)).rejects.toThrow('geometry-unavailable');
    sync.transition(3, bootstrap({ webviewSession: 2, regionRevision: 11 }));
    await sync.request(wide);
    expect(os.log).toContain('applied:12');
  });

  it('does not publish a stale asynchronous callback completion', async () => {
    const os = native(10);
    const started = deferred();
    const release = deferred();
    const sync = new LayoutSync({
      ...os.host,
      async applied() { started.resolve(); await release.promise; },
    });
    sync.transition(1, bootstrap());
    const old = sync.request(wide);
    await started.promise;
    expect(sync.layout).toBeUndefined();
    sync.transition(2, bootstrap({ constraintsRevision: 2, regionRevision: 11 }));
    release.resolve();
    await expect(old).rejects.toThrow('stale-transition');
    expect(sync.revision).toBe(0);
    expect(canActivateLayout(sync, {
      ready: true, applying: 0, geometryState: 'available', activeGeneration: 2, appliedGeneration: 1, domRevision: 0,
      dpr: 1, nativeScaleFactor: 1,
    })).toBe(false);
    await sync.request(wide);
    expect(sync.revision).toBe(12);
  });
});
