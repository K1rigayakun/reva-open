import { afterEach, expect, it, vi } from 'vitest';
import { createLocalAudio } from '../../src/lib/voice/local-audio';
import { FakeRecognition } from './voice-fake';

const fail = () => { throw new Error('audio'); };
function fixture() {
  const list: FakeRecognition[] = [];
  class R extends FakeRecognition { constructor() { super(); list.push(this); } }
  const status = vi.fn(), deliver = vi.fn(() => true);
  const audio = createLocalAudio({ secure: true, recognition: R }, status, () => true);
  return { R, audio, deliver, status, list, hold: () => audio.hold(deliver) };
}
afterEach(() => { vi.useRealTimers(); });
it('rekaman lokal, pelepasan, hasil final dan callback usang', async () => {
  const f = fixture(); const available = vi.spyOn(f.R, 'available');
  await f.hold(); const r = f.list[0]!;
  expect(available).toHaveBeenCalledWith({ langs: ['id-ID'], processLocally: true });
  expect(r.start).toHaveBeenCalledOnce(); expect(r.processLocally).toBe(true); expect(r.lang).toBe('id-ID');
  const end = r.onend!, result = r.onresult!;
  f.audio.release(); expect(r.stop).toHaveBeenCalledOnce();
  r.emit('jam 16'); expect(f.deliver).not.toHaveBeenCalled();
  end(); expect(f.deliver).toHaveBeenCalledWith('jam 16');
  expect(f.status.mock.calls.map(c => c[1])).toEqual(['checking', 'recording', 'finishing', 'final']);
  await f.hold(); result({ results: [{ isFinal: true, 0: { transcript: 'jam 14' } }] }); end();
  expect(f.audio.isHeld()).toBe(true); f.audio.stop(); f.list[1]!.onend?.();
  expect(f.deliver).toHaveBeenCalledOnce();
});
it.each(['empty', 'interim', 'error', 'cancel', 'deadline', 'release', 'throw'])('menolak %s', async kind => {
  vi.useFakeTimers(); const f = fixture(); await f.hold(); const r = f.list[0]!;
  r.emit(kind === 'empty' ? ' ' : 'jam 14', kind !== 'interim');
  if (kind === 'error') r.onerror!();
  if (kind === 'cancel') f.audio.stop();
  if (kind === 'deadline') vi.advanceTimersByTime(15000);
  if (kind === 'throw') { r.stop.mockImplementation(fail); f.audio.release(); }
  if (kind === 'release') { f.audio.release(); vi.advanceTimersByTime(2500); }
  if (!['empty', 'interim'].includes(kind)) expect(r.abort).toHaveBeenCalledOnce();
  r.onend!(); expect(f.deliver).not.toHaveBeenCalled(); expect(f.audio.blocked()).toBe(false);
  expect(f.status.mock.calls.some(c => c[1] === 'failed')).toBe(true);
  expect(vi.getTimerCount()).toBe(0);
});
it('pemeriksaan terlambat, waktu habis dan izin ditolak', async () => {
  vi.useFakeTimers(); const f = fixture(); let resolve!: (s: string) => void;
  f.R.available = () => new Promise<string>(done => { resolve = done; });
  const job = f.hold(); vi.advanceTimersByTime(15000); resolve('available'); await job;
  f.R.available = async () => fail(); await f.hold();
  expect(f.list).toHaveLength(0); expect(f.audio.isHeld()).toBe(false);
  expect(f.status).toHaveBeenLastCalledWith(expect.any(String), 'failed');
});
it('abort dan stop gagal, pemanggilan ulang sampai dispose tetap memiliki recorder', async () => {
  const f = fixture(); await f.hold(); const r = f.list[0]!;
  r.abort.mockImplementation(fail); r.stop.mockImplementation(fail);
  const late = r.onresult!; expect(f.audio.stop()).toBe(false);
  await f.hold(); expect(f.list).toHaveLength(1); expect(f.audio.blocked()).toBe(true);
  f.audio.stop(); expect(f.audio.dispose()).toBe(false);
  expect(r.abort).toHaveBeenCalledTimes(3); expect(r.stop).toHaveBeenCalledTimes(3);
  late({ results: [{ isFinal: true, 0: { transcript: 'jam 14' } }] }); r.onend!();
  expect(f.audio.blocked()).toBe(false); expect(f.deliver).not.toHaveBeenCalled();
});
it('abort gagal, stop cadangan dan end membuka sesi baru', async () => {
  const f = fixture(); await f.hold(); const r = f.list[0]!; r.abort.mockImplementation(fail);
  f.audio.stop(); expect(r.stop).toHaveBeenCalledOnce(); expect(f.audio.blocked()).toBe(true);
  r.onend!(); await f.hold(); expect(f.list[1]!.start).toHaveBeenCalledOnce();
  f.audio.dispose(); f.list[1]!.onend!();
});
it('cancel gagal, tidak ada TTS kedua dan end terlambat melepaskan keluaran', () => {
  class U {}
  const cancel = vi.fn(fail), speak = vi.fn((_u: SpeechSynthesisUtterance) => {});
  const synth = { speak, cancel, speaking: false, pending: false, getVoices: () => [{ localService: true, lang: 'id-ID' } as SpeechSynthesisVoice] };
  const a = createLocalAudio({ secure: true, synth, utterance: U as unknown as typeof SpeechSynthesisUtterance }, vi.fn(), () => true);
  expect(a.speak('Uji')).toBe(true); expect(a.stop()).toBe(false); expect(a.speak('Lagi')).toBe(false);
  expect(speak).toHaveBeenCalledOnce(); expect(a.dispose()).toBe(false); expect(cancel).toHaveBeenCalledTimes(2);
  const u = speak.mock.calls[0]![0]; u.onend!.call(u, {} as SpeechSynthesisEvent); expect(a.blocked()).toBe(false);
});
