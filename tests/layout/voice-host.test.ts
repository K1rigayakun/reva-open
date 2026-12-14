import { afterEach, expect, it, vi } from 'vitest';
import { attachBar, revokeBar } from '../../src/lib/voice/bar-host';
import type { GeometryPort, LayoutSync } from '../../src/lib/layout/layout-sync.svelte';
import type { LayoutInput, IslandLayout } from '../../src/lib/layout/compute-island-layout';

const port = vi.hoisted(() => ({
  session: 0, broken: true, hit: false, off: vi.fn(), notify: (_e: { payload: number }) => {},
  abort: vi.fn(async (cause: unknown): Promise<never> => { throw cause; })
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (_name: string, cb: typeof port.notify) => { port.notify = cb; return port.off; }
}));
vi.mock('../../src/lib/services/tauri-client', () => ({
  awaitDocumentToken: async () => 'demo',
  invokeCommand: async (name: string) => {
    if (name === 'update_interactive_regions') return;
    if (name !== 'get_bootstrap_state') throw new Error(name);
    const rect = { x: 0, y: 0, width: 880, height: 64 };
    return { hostInstanceId: 'demo', webviewSession: ++port.session, nativeScaleFactor: 1,
      geometryState: 'available', workAreaPhysical: rect, clientBoundsPhysical: rect };
  }
}));
vi.mock('../../src/lib/layout/layout-sync.svelte', async importOriginal => {
  const { gestureTypes, createGestureCapture } = await importOriginal<typeof import('../../src/lib/layout/layout-sync.svelte')>();
  const { computeIslandLayout, toRegionRequest } = await import('../../src/lib/layout/compute-island-layout');
  return {
    deadline: (work: () => Promise<void>) => work(), gestureTypes, createGestureCapture,
    bootstrapQueue: (_token: unknown, get: () => Promise<unknown>) => (current: () => boolean) => current() ? get() : undefined,
    canActivateLayout: (sync: LayoutSync, s: { ready: boolean; domRevision: number; activeGeneration: number; appliedGeneration: number }) =>
      s.ready && s.domRevision === sync.revision && s.activeGeneration === s.appliedGeneration,
    LayoutSync: class {
      layout?: IslandLayout;
      revision = 0;
      constructor(readonly host: { geometry: GeometryPort }) {}
      static fromBootstrap(s: unknown) { return s; }
      transition() {}
      async beforeBootstrap() {}
      async invalidate(_scale: number, input: () => LayoutInput) {
        const g = this.host.geometry;
        const layout = this.layout = computeIslandLayout(input());
        const request = toRegionRequest(layout, ++this.revision);
        g.stage(layout, this.revision);
        await g.write(request as unknown as Parameters<GeometryPort['write']>[0]);
        g.verify(layout, request);
      }
      abort(cause: unknown) {
        return port.abort(port.broken ? new AggregateError([cause, new Error('retire')]) : cause);
      }
    }
  };
});
afterEach(() => { vi.unstubAllGlobals(); });
it('memisahkan sebab asli, stale-session dan kegagalan cleanup', async () => {
  const cause = new Error('dom');
  const reject = (error: unknown) => ({ abort: async () => { throw error; } }) as Pick<LayoutSync, 'abort'>;
  expect((await revokeBar(reject(cause), cause)).state).toBe('confirmed');
  const stale = { code: 'regions/stale-session' };
  expect((await revokeBar(reject(stale), stale)).state).toBe('unknown');
  const aggregate = new AggregateError([cause, new Error('abort')]);
  expect(await revokeBar(reject(aggregate), cause)).toEqual({ state: 'unknown', primary: cause, failure: aggregate });
  expect((await revokeBar(reject(aggregate), aggregate)).state).toBe('unknown');
});
it('attachBar menutup input, membatasi bootstrap, memulihkan sesi dan menunggu teardown', async () => {
  const w = Object.assign(new EventTarget(), { devicePixelRatio: 1, matchMedia: () => new EventTarget() });
  vi.stubGlobal('window', w); vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }));
  const style = { left: '', top: '', width: '', height: '', pointerEvents: '' };
  const node: HTMLElement = {
    style, isConnected: true, inert: true, contains: (v: unknown) => v === node,
    ownerDocument: { elementFromPoint: (x: number, y: number): HTMLElement | null => port.hit && x >= 25 && x < 855 && y >= 3 && y < 37 ? node : null },
    getBoundingClientRect: () => ({ x: parseFloat(style.left), y: parseFloat(style.top), width: parseFloat(style.width), height: parseFloat(style.height) })
  } as unknown as HTMLElement;
  const publish = vi.fn(); const host = attachBar(node, true, publish, vi.fn());
  await vi.waitFor(() => expect(port.abort).toHaveBeenCalledTimes(2));
  expect(host.shutdown?.state).toBe('unknown'); expect(host.can()).toBe(false);
  expect(node.inert).toBe(true); expect(style.pointerEvents).toBe('none');
  expect(publish).toHaveBeenLastCalledWith(false, expect.stringContaining('belum terkonfirmasi'));
  port.broken = false; port.hit = true; port.notify({ payload: 1 });
  await Promise.resolve(); expect(port.session).toBe(2); expect(host.can()).toBe(false);
  port.notify({ payload: 2 }); await vi.waitFor(() => expect(host.can()).toBe(true));
  expect(port.session).toBe(3); expect(host.shutdown).toBeUndefined();
  w.dispatchEvent(new Event('pagehide')); expect(host.can()).toBe(false);
  await vi.waitFor(() => expect(host.shutdown?.state).toBe('confirmed'));
  w.dispatchEvent(new Event('pageshow')); await vi.waitFor(() => expect(host.can()).toBe(true));
  port.broken = true;
  let finish!: () => void;
  port.abort.mockImplementationOnce(cause => new Promise<never>((_, reject) => { finish = () => reject(cause); }));
  w.dispatchEvent(new Event('pagehide')); w.dispatchEvent(new Event('pageshow'));
  const failedOff = new Error('unlisten');
  port.off.mockImplementationOnce(async () => { throw failedOff; });
  const result = host.dispose(); expect(host.dispose()).toBe(result); expect(host.can()).toBe(false);
  finish(); expect((await result)?.state).toBe('unknown'); expect(port.off).toHaveBeenCalledOnce();
  expect(await result).toMatchObject({ state: 'unknown', primary: { state: 'unknown' }, failure: failedOff });
  port.notify({ payload: 0 }); await Promise.resolve();
  expect(port.session).toBe(4); expect(host.can()).toBe(false);
});
