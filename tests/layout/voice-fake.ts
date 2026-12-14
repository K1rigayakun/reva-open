import { vi } from 'vitest';
import type { RecognitionClass } from '../../src/lib/voice/local-audio';
type R = InstanceType<RecognitionClass>;
export class FakeRecognition implements R {
  static available = async (_options: Parameters<RecognitionClass['available']>[0]) => 'available';
  private local = false;
  get processLocally() { return this.local; }
  set processLocally(value: boolean) { this.local = value; }
  lang = ''; continuous = true; interimResults = true; maxAlternatives = 0;
  onresult: R['onresult'] = null;
  onend: R['onend'] = null;
  onerror: R['onerror'] = null;
  onstart: R['onstart'] = null;
  start = vi.fn<() => void>(() => { this.onstart?.(); });
  stop = vi.fn<() => void>();
  abort = vi.fn<() => void>();
  emit(transcript: string, isFinal = true) {
    this.onresult?.({ results: [{ isFinal, 0: { transcript } }] });
  }
}
