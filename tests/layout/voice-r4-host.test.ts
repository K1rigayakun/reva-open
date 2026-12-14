import { afterEach, expect, it, vi } from 'vitest';
import { attachBar } from '../../src/lib/voice/bar-host';
import type { GeometryPort, LayoutSync } from '../../src/lib/layout/layout-sync.svelte';
import type { IslandLayout, LayoutInput } from '../../src/lib/layout/compute-island-layout';

const port = vi.hoisted(() => ({
  listen: vi.fn<(name: string, cb: (e: { payload: number }) => void) => Promise<() => void>>(),
  write: vi.fn<() => Promise<void>>(), session: 0
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: port.listen }));
vi.mock('../../src/lib/services/tauri-client', () => ({
  awaitDocumentToken: async () => 'demo',
  invokeCommand: async (name: string) => {
    if (name === 'update_interactive_regions') return port.write();
    if (name !== 'get_bootstrap_state') throw Error(name);
    const rect = { x: 0, y: 0, width: 880, height: 64 };
    return { hostInstanceId: 'demo', webviewSession: ++port.session, nativeScaleFactor: 1,
      geometryState: 'available', workAreaPhysical: rect, clientBoundsPhysical: rect };
  }
}));
vi.mock('../../src/lib/layout/layout-sync.svelte', async load => {
  const { deadline, gestureTypes, createGestureCapture } = await load<typeof import('../../src/lib/layout/layout-sync.svelte')>();
  const { computeIslandLayout, toRegionRequest } = await import('../../src/lib/layout/compute-island-layout');
  return {
    deadline, gestureTypes, createGestureCapture,
    bootstrapQueue: (_token: unknown, get: () => Promise<unknown>) => (live: () => boolean) => live() ? get() : undefined,
    canActivateLayout: (sync: LayoutSync, v: { ready: boolean; activeGeneration: number; appliedGeneration: number; domRevision: number }) =>
      v.ready && v.activeGeneration === v.appliedGeneration && sync.revision === v.domRevision,
    LayoutSync: class {
      layout?: IslandLayout;
      revision = 0;
      constructor(readonly adapter: { geometry: GeometryPort }) {}
      static fromBootstrap(v: unknown) { return v; }
      transition() {}
      async beforeBootstrap() {}
      async invalidate(_scale: number, input: () => LayoutInput) {
        const io = this.adapter.geometry;
        const layout = this.layout = computeIslandLayout(input());
        const request = toRegionRequest(layout, ++this.revision);
        io.stage(layout, this.revision);
        await io.write(request as unknown as Parameters<GeometryPort['write']>[0]);
        io.verify(layout, request);
      }
      async abort(cause: unknown) { throw cause; }
    }
  };
});
function fixture() {
  vi.useFakeTimers();
  const w = Object.assign(new EventTarget(), { devicePixelRatio: 1, matchMedia: () => new EventTarget() });
  vi.stubGlobal('window', w); vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }));
  const node: HTMLElement = {
    style: {}, dataset: {}, isConnected: true, inert: true, contains: (v: unknown) => v === node,
    ownerDocument: { elementFromPoint: (x: number, y: number): HTMLElement | null =>
      x >= 25 && x < 855 && y >= 3 && y < 37 ? node : null },
    getBoundingClientRect: () => ({ x: 25, y: 3, width: 830, height: 34 })
  } as unknown as HTMLElement;
  const publish = vi.fn();
  const host = attachBar(node, true, publish, vi.fn());
  return { node, host, publish, event: (type: string) => w.dispatchEvent(new Event(type)) };
}
afterEach(() => {
  vi.useRealTimers(); vi.unstubAllGlobals(); port.listen.mockReset(); port.write.mockReset(); port.session = 0;
});
it('06 retry tunggal, publikasi wajib, pulih tanpa remount', async () => {
  const off = vi.fn();
  port.listen.mockRejectedValueOnce(Error('listen')).mockResolvedValue(off);
  let ack!: () => void;
  port.write.mockImplementationOnce(() => new Promise<void>(resolve => { ack = resolve; }));
  const f = fixture();
  await vi.advanceTimersByTimeAsync(0);
  expect(f.node.inert).toBe(true); expect(f.host.can()).toBe(false);
  f.event('resize'); f.event('resize');
  expect(port.listen).toHaveBeenCalledOnce();
  await vi.advanceTimersByTimeAsync(250);
  expect(port.listen).toHaveBeenCalledTimes(2); expect(port.write).toHaveBeenCalledOnce();
  expect(f.node.inert).toBe(true); expect(f.host.can()).toBe(false);
  ack(); await vi.advanceTimersByTimeAsync(0);
  expect(f.host.can()).toBe(true); expect(f.node.inert).toBe(false);
  await f.host.dispose(); expect(off).toHaveBeenCalledOnce();
});
it('06 timeout, listener lama tidak berwenang dan dibersihkan', async () => {
  const late = vi.fn(), active = vi.fn();
  let resolve!: (off: () => void) => void;
  port.listen.mockImplementationOnce(() => new Promise(done => { resolve = done; })).mockResolvedValue(active);
  const f = fixture();
  f.event('resize'); expect(port.listen).toHaveBeenCalledOnce();
  await vi.advanceTimersByTimeAsync(5300);
  f.event('resize'); expect(port.listen).toHaveBeenCalledOnce(); expect(f.host.can()).toBe(false);
  const old = port.listen.mock.calls[0]![1];
  resolve(late); await vi.advanceTimersByTimeAsync(250);
  expect(port.listen).toHaveBeenCalledTimes(2); expect(f.host.can()).toBe(true);
  old({ payload: 0 }); await vi.advanceTimersByTimeAsync(0);
  expect(port.write).toHaveBeenCalledOnce(); expect(late).toHaveBeenCalledOnce();
  await f.host.dispose(); expect(active).toHaveBeenCalledOnce();
});
it('06 tiga percobaan maksimum, tetap pasif', async () => {
  port.listen.mockRejectedValue(Error('listen'));
  const f = fixture(); await vi.advanceTimersByTimeAsync(1500);
  f.event('resize'); f.event('pagehide'); f.event('pageshow');
  await vi.advanceTimersByTimeAsync(1000);
  expect(port.listen).toHaveBeenCalledTimes(3);
  expect(f.host.can()).toBe(false); expect(port.write).not.toHaveBeenCalled();
  await f.host.dispose();
});
it('06 dispose membatalkan retry dan membersihkan hasil tertunda', async () => {
  const off = vi.fn();
  let resolve!: (off: () => void) => void;
  port.listen.mockRejectedValueOnce(Error('listen')).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  const f = fixture();
  await vi.advanceTimersByTimeAsync(250);
  expect((await f.host.dispose()).state).toBe('unknown');
  resolve(off); await vi.advanceTimersByTimeAsync(6000);
  expect(off).toHaveBeenCalledOnce(); expect(f.host.can()).toBe(false);
  expect(port.listen).toHaveBeenCalledTimes(2); expect(port.write).not.toHaveBeenCalled();
});
it('06 dispose sebelum timer pemulihan', async () => {
  port.listen.mockRejectedValueOnce(Error('listen')).mockResolvedValue(vi.fn());
  const f = fixture(); await vi.advanceTimersByTimeAsync(0);
  await f.host.dispose(); await vi.advanceTimersByTimeAsync(1000);
  expect(port.listen).toHaveBeenCalledOnce(); expect(port.write).not.toHaveBeenCalled();
});
it('06 pagehide menahan registrasi sampai pageshow', async () => {
  const off = vi.fn();
  port.listen.mockRejectedValueOnce(Error('listen')).mockResolvedValue(off);
  const f = fixture(); await vi.advanceTimersByTimeAsync(0);
  f.event('pagehide'); await vi.advanceTimersByTimeAsync(1000);
  expect(port.listen).toHaveBeenCalledOnce(); expect(f.host.can()).toBe(false);
  f.event('pageshow'); await vi.advanceTimersByTimeAsync(0);
  expect(f.host.can()).toBe(true); expect(port.listen).toHaveBeenCalledTimes(2);
  await f.host.dispose(); expect(off).toHaveBeenCalledOnce();
});
