type Result = { isFinal: boolean; 0?: { transcript: string } };
type Recognition = {
  processLocally: boolean; lang: string; continuous: boolean; interimResults: boolean; maxAlternatives: number;
  start(): void; stop(): void; abort(): void;
  onstart: (() => void) | null;
  onresult: ((event: { results: ArrayLike<Result> }) => void) | null;
  onerror: (() => void) | null; onend: (() => void) | null;
};
export type RecognitionClass = {
  new (): Recognition;
  prototype: Recognition;
  available(options: { langs: string[]; processLocally: true }): Promise<string>;
};
export type AudioPort = {
  secure: boolean;
  recognition?: RecognitionClass | undefined;
  synth?: Pick<SpeechSynthesis, 'getVoices' | 'speak' | 'cancel' | 'speaking' | 'pending'>;
  utterance?: typeof SpeechSynthesisUtterance;
};
export function browserAudio(): AudioPort {
  const host = window as unknown as { SpeechRecognition?: RecognitionClass; webkitSpeechRecognition?: RecognitionClass };
  try {
    return { secure: window.isSecureContext, recognition: host.SpeechRecognition ?? host.webkitSpeechRecognition, synth: window.speechSynthesis, utterance: window.SpeechSynthesisUtterance };
  } catch { return { secure: false }; }
}
export type VoicePhase = 'checking' | 'activating' | 'recording' | 'finishing' | 'final' | 'failed';
export function createLocalAudio(port: AudioPort, status: (message: string, phase?: VoicePhase) => void, live: () => boolean) {
  let generation = 0;
  let recorder: Recognition | undefined;
  let confirmed: Recognition | undefined;
  let autoStop = false;
  let speech: SpeechSynthesisUtterance | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let finishTimer: ReturnType<typeof setTimeout> | undefined;
  let held = false;
  let disposed = false;
  function clear() { clearTimeout(timer); clearTimeout(finishTimer); }
  let stopping = false;
  const blocked = () => stopping && !!(recorder || speech);
  function report(message: string, phase?: VoicePhase) {
    if (!disposed) status(blocked() ? 'Audio belum pasti berhenti. Coba Henti atau ketik.' : message, phase);
  }
  function stop(message = 'Ketik atau tahan untuk bicara') {
    const pending = !stopping && (held || !!recorder);
    generation++; held = false; clear(); stopping = true;
    const prior = recorder;
    if (prior) {
      confirmed = undefined; prior.onstart = null; prior.onresult = null; prior.onerror = null;
      try { prior.abort(); }
      catch { if (recorder === prior) try { prior.stop(); } catch { /* tunggu end */ } }
    }
    const old = speech;
    const synth = port.synth;
    if (old && synth) {
      try {
        synth.cancel();
        if (speech === old && synth.speaking === false && synth.pending === false) {
          speech = undefined; old.onend = old.onerror = null;
        }
      } catch { /* simpan sampai end, error atau Henti berikutnya */ }
    }
    report(message, pending ? 'failed' : undefined);
    return !blocked();
  }
  function interrupt() {
    if (autoStop && blocked()) return false;
    autoStop = true;
    queueMicrotask(() => { autoStop = false; });
    return stop();
  }
  function fallback() { stop('Suara lokal tidak tersedia. Gunakan ketik.'); }
  function release() {
    if (!held) return;
    const current = recorder;
    if (!current || confirmed !== current) { fallback(); return; }
    held = false;
    clearTimeout(timer);
    const n = generation;
    report('Menyelesaikan transkrip', 'finishing');
    finishTimer = setTimeout(() => { if (n === generation) fallback(); }, 2500);
    try { current.stop(); } catch { fallback(); }
  }
  async function hold(deliver: (text: string) => boolean | void) {
    if (disposed || held || recorder || blocked() || !live()) return;
    if (speech && !stop()) { report('', 'failed'); return; }
    generation++; stopping = false; held = true;
    const n = generation;
    const current = () => !disposed && n === generation && live();
    report('Memeriksa id-ID lokal', 'checking');
    timer = setTimeout(() => { if (n === generation) fallback(); }, 15000);
    try {
      const R = port.recognition;
      if (!port.secure || !R || typeof R.available !== 'function' || !R.prototype || !('processLocally' in R.prototype)) throw new Error('local');
      const state = await R.available({ langs: ['id-ID'], processLocally: true });
      if (n !== generation || !held) return;
      if (!current()) { fallback(); return; }
      if (state !== 'available') throw new Error('unavailable');
      const r = new R();
      if (!('processLocally' in r)) throw new Error('local');
      r.processLocally = true;
      r.lang = 'id-ID'; r.continuous = false; r.interimResults = false; r.maxAlternatives = 1;
      if (r.processLocally !== true || r.lang !== 'id-ID') throw new Error('local');
      let text = '';
      recorder = r;
      let returned = false, signaled = false;
      function activate() {
        if (recorder !== r || n !== generation || confirmed === r) return;
        if (!held || !current() || r.processLocally !== true || r.lang !== 'id-ID') { fallback(); return; }
        confirmed = r;
        report('Pengenal lokal aktif. Lepas untuk berhenti.', 'recording');
      }
      r.onstart = () => { signaled = true; if (returned) activate(); };
      r.onresult = event => {
        if (disposed || n !== generation || recorder !== r) return;
        if (!live()) { fallback(); return; }
        if (confirmed !== r) return;
        const parts: string[] = [];
        for (let i = 0; i < event.results.length; i++) {
          const result = event.results[i];
          if (result?.isFinal && typeof result[0]?.transcript === 'string') parts.push(result[0].transcript);
        }
        const value = parts.join(' ').trim();
        text = value.length <= 400 ? value : '';
      };
      r.onerror = () => { if (n === generation && recorder === r) fallback(); };
      r.onend = () => {
        if (recorder !== r) return;
        const accept = confirmed === r && current();
        confirmed = undefined; r.onstart = null;
        clear(); recorder = undefined; held = false; generation++;
        r.onresult = null; r.onerror = null; r.onend = null;
        if (stopping) { report('Mikrofon berhenti.'); return; }
        if (accept && text && deliver(text) !== false) report('Periksa transkrip sebelum Proses', 'final');
        else report('Tidak ada hasil sah. Gunakan ketik.', 'failed');
      };
      if (!current() || !held) { stop(); return; }
      r.start();
      returned = true;
      if (n !== generation || recorder !== r) return;
      if (signaled) activate();
      else report('Menunggu konfirmasi pengenal lokal. Tetap tahan atau lepas untuk batal.', 'activating');
    } catch { if (n === generation) fallback(); }
  }
  function speak(text: string) {
    if (disposed || !live() || blocked() || !stop()) return false;
    stopping = false;
    const n = generation;
    try {
      const synth = port.synth; const U = port.utterance;
      if (!synth || !U || synth.speaking || synth.pending) throw new Error('busy');
      const voice = synth.getVoices().find(v => v.localService === true && /^id[-_]ID$/i.test(v.lang));
      if (!voice || voice.localService !== true) throw new Error('local');
      const u = new U(text.slice(0, 500)); u.voice = voice; u.lang = 'id-ID';
      if (u.voice !== voice || u.voice.localService !== true) throw new Error('local');
      speech = u;
      function ended(ok: boolean) {
        if (speech !== u) return;
        speech = undefined; u.onend = u.onerror = null;
        report(n !== generation ? 'Pembacaan berhenti.' : ok ? 'Selesai dibacakan' : 'Pembacaan gagal. Gunakan teks.');
      }
      u.onend = () => ended(true);
      u.onerror = () => ended(false);
      report('Membacakan jawaban lokal'); synth.speak(u); return true;
    } catch { fallback(); return false; }
  }
  return { hold, release, speak, stop, interrupt, blocked, isHeld: () => held, dispose() { disposed = true; return autoStop && blocked() ? false : stop(); } };
}
