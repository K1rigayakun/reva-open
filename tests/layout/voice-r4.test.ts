import { expect, it, vi } from 'vitest';
import { createMeeting, DAYS, PEOPLE, SAMPLE } from '../../src/lib/voice/meeting';
import { createLocalAudio, type VoicePhase } from '../../src/lib/voice/local-audio';
import { FakeRecognition } from './voice-fake';
import { barInput, cssBox, inspectBar, inspectTargets } from '../../src/lib/voice/bar-host';
import { computeIslandLayout, hitRect, toRegionRequest } from '../../src/lib/layout/compute-island-layout';

function approved(late = false) {
  const allow = {};
  const d = createMeeting(() => 1000, (kind, e) => kind === 'allow' && e === allow);
  d.turn(SAMPLE); d.edit('person', PEOPLE[0]); d.edit('day', late ? DAYS[2] : DAYS[1]);
  if (late) d.edit('time', '16.00');
  expect(d.allow(allow, d.view().preview)).toBe(true);
  return d;
}
it.each(['Tunda rapat Pak Arif','ganti ke Arif 02 dan majukan','mundurkan rapat Pak Arif besok','geser ke Arif 02'])('01 %s', raw => {
  const d = approved(), old = d.view().grant!;
  d.turn(raw);
  expect(d.view().required).toContain('person');
  expect(d.view().required).toContain('time');
  expect(d.view().grant).toBeUndefined();
  expect(d.view().active).toBe(old.preview.job);
  d.turn('Arif 01'); d.turn('15 Desember 2026');
  expect(d.view().required).toEqual(['time']);
  expect(d.review()).toBe(false);
  expect(d.view().preview).toBeUndefined();
  d.turn('jam 16');
  expect(d.view().preview?.time).toBe('16.00');
  expect(d.view().receipts).toHaveLength(0);
});
it.each(['Tolong ubah','Mohon ganti','Mohon rapatnya geser'])('02 %s yang tadi', prefix => {
  const d = approved();
  d.start(); d.edit('person', PEOPLE[1]); d.edit('day', DAYS[1]);
  const before = d.view().jobs;
  expect(d.turn(prefix + ' yang tadi ke jam 16')).toBe(false);
  expect(d.view().active).toBeUndefined();
  expect(d.view().phase).toBe('Klarifikasi');
  expect(d.turn('pukul 16')).toBe(false);
  before.forEach((job, i) => {
    expect(d.view().jobs[i]).toBe(job);
    d.choose(job.id); expect(d.view().required).toEqual([]);
  });
  d.choose(before[0]!.id); d.turn('pukul 16');
  expect(d.view().jobs[0]?.time).toBe('16.00');
  expect(d.view().jobs[1]).toBe(before[1]);
});
it.each(['14:00:30','14.00:30','14:00.30','14.00.30','14:30:00','14::00'])('03 tolak %s', token => {
  const d = approved(true), job = d.view().active!;
  expect(d.turn('pukul ' + token)).toBe(false);
  expect(d.view().active).toBe(job);
  expect(d.view().active?.time).toBe('16.00');
  expect(d.view().grant).toBeUndefined();
  expect(d.view().preview).toBeUndefined();
  expect(d.review()).toBe(false);
  const empty = createMeeting();
  empty.turn('Siapkan rapat dengan Pak Arif pukul ' + token);
  expect(empty.view().jobs).toHaveLength(0);
});
it.each(['14:00','14.00','14.30','14:30'])('03 terima token utuh %s', token => {
  const d = approved(true);
  expect(d.turn('pukul ' + token)).toBe(true);
  expect(d.view().preview?.time).toBe(token.replace(':','.'));
  expect(d.view().grant).toBeUndefined();
});

function microphone(throws = false) {
  let r!: FakeRecognition;
  class R extends FakeRecognition {
    constructor() {
      super(); r = this;
      this.start.mockImplementation(() => { if (throws) { throws = false; this.onstart?.(); throw Error('start'); } });
    }
  }
  const phases: VoicePhase[] = [], deliver = vi.fn(() => true);
  const audio = createLocalAudio({ secure: true, recognition: R }, (_, p) => { if (p) phases.push(p); }, () => true);
  return { audio, phases, deliver, hold: async () => { await audio.hold(deliver); return r; } };
}
it('05 konfirmasi diperlukan dan hasil awal dibuang', async () => {
  const f = microphone(), r = await f.hold();
  expect(f.phases).toEqual(['checking','activating']);
  r.emit('batal'); r.onstart?.(); r.onstart?.();
  expect(f.phases).toEqual(['checking','activating','recording']);
  f.audio.release(); r.onend?.();
  expect(f.deliver).not.toHaveBeenCalled();
  expect(f.phases.at(-1)).toBe('failed');
});
it.each(['deny','release','dispose','throw'])('05 tanpa aktivasi palsu %s', async mode => {
  const f = microphone(mode === 'throw'), r = await f.hold();
  const late = r.onstart;
  if (mode === 'deny') r.onerror?.();
  if (mode === 'release') f.audio.release();
  if (mode === 'dispose') f.audio.dispose();
  late?.(); r.emit('batal');
  expect(f.audio.blocked()).toBe(true);
  expect(r.abort).toHaveBeenCalledOnce();
  expect(f.phases).not.toContain('recording');
  r.onend?.(); expect(f.audio.blocked()).toBe(false);
  if (mode !== 'dispose') {
    const next = await f.hold(); late?.();
    expect(f.phases.at(-1)).toBe('activating');
    next.onstart?.(); expect(f.phases.at(-1)).toBe('recording');
    f.audio.stop(); next.onend?.();
  }
  expect(f.deliver).not.toHaveBeenCalled();
});
it('satu interupsi otomatis saat pelepasan tetap unknown bila gagal', async () => {
  const f = microphone(), r = await f.hold();
  const fail = () => { throw Error('stop'); };
  r.onstart?.(); r.abort.mockImplementation(fail); r.stop.mockImplementation(fail);
  f.audio.interrupt(); f.audio.interrupt(); expect(f.audio.dispose()).toBe(false);
  expect(r.abort).toHaveBeenCalledOnce(); expect(r.stop).toHaveBeenCalledOnce();
  expect(f.audio.blocked()).toBe(true); r.onend?.();
});
it.each([1,1.25,1.5,1.75,2])('R7 hit dan wire sesudah kuantisasi %s', scale => {
  const area = { x: 0, y: 0, width: 880 * scale, height: 64 * scale };
  const layout = computeIslandLayout(barInput(area, area, scale));
  const wire = toRegionRequest(layout, 1);
  const ideal = hitRect(layout.interactiveRegions[0]!);
  const box = cssBox(ideal);
  const edges = (v: typeof box) => [v.x,v.y,v.x+v.width,v.y+v.height];
  expect(edges(box)).toEqual(edges(ideal).map(x => Math.round(x * 64) / 64));
  if (scale === 1.5) expect(edges(box)).toEqual([24.671875,2.671875,855.328125,37.328125]);
  let leaked = false;
  const node: HTMLElement = {
    getBoundingClientRect: () => box, isConnected: true, contains: (v: unknown) => v === node,
    ownerDocument: { elementFromPoint: (x: number, y: number): HTMLElement | null =>
      leaked || (x >= box.x && x < box.x + box.width && y >= box.y && y < box.y + box.height) ? node : null }
  } as unknown as HTMLElement;
  inspectBar(node, layout, wire); inspectTargets(node, layout);
  leaked = true; expect(() => inspectTargets(node, layout)).toThrow('layout/hit-drift');
  box.width -= 0.04; expect(() => inspectBar(node, layout, wire)).toThrow('layout/dom-drift');
});


// Regression controls derived from R4 review. Each test starts with a valid granted draft.
it.each(['14.30','14:30','16.00'])('combined recipient and clock cannot carry old time %s', token => {
  const d = approved(true), job = d.view().active;
  expect(d.turn('Ganti ke Pak Arif ' + token)).toBe(false);
  expect(d.view().active).toBe(job);
  expect(d.view().required).toEqual(expect.arrayContaining(['person', 'time']));
  expect(d.view().grant).toBeUndefined();
  d.turn('Arif 02');
  expect(d.review()).toBe(false);
  expect(d.view().required).toEqual(['time']);
  expect(d.view().preview).toBeUndefined();
});
it.each(['15:00','15.00','14:00'])('clock in date cannot edit draft %s', token => {
  const d = approved(true), previous = d.view().active;
  expect(d.turn('ubah tanggal ' + token + ' Desember 2026')).toBe(false);
  expect(d.view().active).toBe(previous);
  expect(d.view().required).toContain('day');
  expect(d.review()).toBe(false);
  expect(d.view().grant).toBeUndefined();
});
it.each(['14:00:30','14.00:30','14:00.30','14.00.30','14:30:00','14::00'])('malformed standalone time blocks review %s', raw => {
  const d = approved(true), previous = d.view().active;
  expect(d.turn(raw)).toBe(false);
  expect(d.view().active).toBe(previous);
  expect(d.view().required).toContain('time');
  expect(d.review()).toBe(false);
  expect(d.view().grant).toBeUndefined();
});
it('current recognition stops once when capture is lost before a result, stale callbacks cannot affect next hold', async () => {
  let active = true, current!: FakeRecognition;
  class R extends FakeRecognition { constructor() { super(); current = this; } }
  const phases: VoicePhase[] = [], deliver = vi.fn(() => true);
  const a = createLocalAudio({ secure:true, recognition:R }, (_,p)=>{ if(p) phases.push(p); }, ()=>active);
  await a.hold(deliver); const first = current;
  first.onstart?.(); const late=first.onresult;
  active=false; first.emit('batal');
  expect(first.abort).toHaveBeenCalledTimes(1);
  expect(phases.at(-1)).toBe('failed');
  first.onend?.(); active=true; await a.hold(deliver); current.onstart?.();
  late?.({results:[{isFinal:true, 0:{transcript:'batal'}}]});
  expect(current.abort).not.toHaveBeenCalled();
  expect(phases.at(-1)).toBe('recording');
  a.stop(); current.onend?.(); expect(deliver).not.toHaveBeenCalled();
});
