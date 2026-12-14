export const SAMPLE = 'Siapkan rapat dengan Pak Arif pukul 14, buat draf undangan, jangan kirim sebelum izin.';
export const PEOPLE = ['ARIF-DEMO-01', 'ARIF-DEMO-02'] as const;
export const DAYS = ['14 Desember 2026', '15 Desember 2026', '22 Desember 2026'] as const;
export const TIMES = ['14.00', '14.30', '15.00', '16.00'] as const;
export const INITIAL = 'Evaluasi rencana kerja dan langkah berikutnya.';
export type Person = typeof PEOPLE[number];
export type Day = typeof DAYS[number];
export type Time = typeof TIMES[number];
export type Field = 'person' | 'day' | 'time' | 'topic';
type Phase = 'Siap' | 'Klarifikasi' | 'Bentrok' | 'Draf' | 'Pratinjau' | 'Diizinkan' | 'Ditahan' | 'Ditolak' | 'Dibatalkan' | 'Kedaluwarsa' | 'Gagal' | 'Tercatat' | 'Simulasi dibatalkan';
export type Job = Readonly<{ id: string; version: number; person: Person | null; day: Day | null; time: Time | null; topic: string; confirmTime: boolean }>;
export type Preview = Readonly<{ job: Job; id: string; action: 'SIMULASI_UNDANGAN'; person: Person; day: Day; time: Time; timezone: 'Asia/Jakarta'; duration: 30; body: string; display: string; created: number; expires: number }>;
type Binding = ReturnType<typeof binding>;
export type Grant = Readonly<{ id: string; preview: Preview; created: number; expires: number; binding: Binding }>;
function binding(p: Preview, sessionId: symbol, grantId: string, created: number) {
  return Object.freeze({ ownerId: 'OWNER-001', sessionId, actionId: p.job.id, action: p.action,
    recipientId: p.person, body: p.body, date: p.day, start: p.time, end: minutes(p.time) + p.duration,
    timezone: p.timezone, version: p.job.version, previewId: p.id, grantId, created,
    expiresAtMs: Math.min(p.expires, created + 20000) });
}
export function matchesBinding(value: unknown, expected: Binding) {
  if (!value || typeof value !== 'object') return false;
  return (Object.keys(expected) as (keyof Binding)[]).every(k =>
    Object.getOwnPropertyDescriptor(value, k)?.value === expected[k]);
}
export type Receipt = Readonly<{ id: string; actionId: string; grantId: string; preview: Preview; kind: 'SIMULASI'; external: false }>;
export type GestureKind = 'allow' | 'commit' | 'undo';
export type GestureCheck = (kind: GestureKind, event: unknown) => boolean;
const freeze = Object.freeze;
const validTopic = (v: unknown): v is string => typeof v === 'string' && v.length <= 140 && v.trim().length >= 4 && /^[A-Za-z][A-Za-z ,.?!()\-]*$/.test(v);
const validInput = (v: unknown): v is string => typeof v === 'string' && v.length <= 400 && !!v.trim() && !/[\u0000-\u001f\u007f<>\u200b-\u200f\u202a-\u202e\u2066-\u2069]/.test(v);
const member = <T extends string>(values: readonly T[], v: unknown): v is T => typeof v === 'string' && values.some(x => x === v);
const slots = (day: Day) => TIMES.filter(t => day === DAYS[2] || t !== '14.30');
const minutes = (t: Time) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3));
function free(day: Day, time: Time) {
  const busy: readonly (readonly [number, number])[] = day === DAYS[0] ? [[840, 870], [855, 885]] : day === DAYS[1] ? [[900, 930]] : [];
  const start = minutes(time);
  return slots(day).includes(time) && busy.every(([a, b]) => start + 30 <= a || start >= b);
}
function period(time: Time) {
  const end = minutes(time) + 30;
  return `${time}-${Math.floor(end / 60)}.${String(end % 60).padStart(2, '0')} WIB`;
}
function complete(job: Job): job is Job & { person: Person; day: Day; time: Time } {
  return Object.isFrozen(job) && Number.isSafeInteger(job.version) && job.version > 0 && member(PEOPLE, job.person) && member(DAYS, job.day) && member(TIMES, job.time) && !job.confirmTime && validTopic(job.topic) && free(job.day, job.time);
}
function draft(j: Job & { person: Person; day: Day; time: Time }) {
  return `Selamat siang, Pak Arif. Apakah Bapak berkenan mengikuti rapat pada ${j.day}, pukul ${period(j.time)}? ${j.topic.trim()} Mohon konfirmasi kesediaan Bapak. Terima kasih.`;
}
function normal(raw: string) {
  return raw.toLowerCase().trim().replace(/\bempat belas\b/g, '14').replace(/\blima belas\b/g, '15').replace(/\benam belas\b/g, '16').replace(/[,!?]/g, ' ').replace(/\.$/, '').replace(/\s+/g, ' ').trim();
}
// Normalize clock tokens only for clock grammar, never for dates, names or IDs.
function clockWords(text: string) {
  return text.split(' ').map(token => /^(?:14|15|16)[.:]00$/.test(token) ? token.slice(0, 2)
      : /^14[.:]30$/.test(token) ? '14:30' : token).join(' ');
}
function readTime(s: string): Time | null {
  if (s === '14:30') return '14.30';
  if (s === '14' || s === '15' || s === '16') return `${s}.00` as Time;
  return null;
}
export function trustedGesture(kind: GestureKind, event: unknown): boolean {
  return typeof MouseEvent !== 'undefined' && event instanceof MouseEvent && event.type === 'click' && event.isTrusted && event.button === 0 && event.detail === 1 && event.currentTarget instanceof HTMLButtonElement && event.target === event.currentTarget && event.currentTarget.dataset.action === kind && !event.currentTarget.disabled && event.currentTarget.isConnected && !document.hidden;
}
export function createMeeting(now: () => number = () => performance.now(), check: GestureCheck = trustedGesture, failWrite: () => boolean = () => false) {
  let jobs: Job[] = [];
  let active: Job | undefined;
  let preview: Preview | undefined;
  let grant: Grant | undefined;
  let phase: Phase = 'Siap';
  let reply = 'Gunakan contoh atau ketik perintah. Tidak ada pengiriman nyata.';
  const sessionId = Symbol('demo');
  let serial = 0;
  let sequence = 0;
  let pendingVoice: Readonly<{ sequence: number; job: Job | undefined }> | undefined;
  let finalVoice: Readonly<{ ticket: NonNullable<typeof pendingVoice>; text: string }> | undefined;
  type Slot = Exclude<Field, 'topic'>;
  const required = new Map<string, Set<Slot>>();
  const labels = { person: 'penerima', day: 'tanggal', time: 'jam' };
  const missing = () => active ? [...(required.get(active.id) ?? [])] : [];
  function clarify(...fields: Slot[]) {
    if (!active) { say('Klarifikasi', 'Pilih draf dahulu.'); return false; }
    const open = required.get(active.id) ?? new Set<Slot>();
    for (const field of fields) open.add(field);
    required.set(active.id, open);
    say('Klarifikasi', 'Pilih ulang ' + [...open].map(f => labels[f]).join(', ') + ' melalui Jadwal.');
    return false;
  }
  let lastTime = -Infinity;
  let locked = false;
  const receipts = new Map<string, Receipt>();
  const revoked = new Set<string>();
  const usedEvents = new WeakSet<object>();
  const history: string[] = [];
  function note(text: string) { history.push(`${history.length + 1}. ${text}`); }
  function say(p: Phase, text: string) { phase = p; reply = text; }
  function time(): number | undefined {
    try {
      const value = now();
      if (!Number.isFinite(value) || value < 0 || value < lastTime || value > Number.MAX_SAFE_INTEGER - 60000) return;
      lastTime = value;
      return value;
    } catch { return; }
  }
  function revoke(reason: string) {
    if (grant) note(`${grant.id} gugur. ${reason}`);
    preview = undefined;
    grant = undefined;
  }
  function interrupt(reason = 'Masukan berubah.') {
    sequence++;
    pendingVoice = undefined; finalVoice = undefined;
    const had = !!preview || !!grant;
    revoke(reason);
    if (had) say('Ditahan', 'Izin gugur. Tinjau ulang draf.');
  }
  function expire() {
    if (!preview) return false;
    const t = time();
    if (t === undefined || t < preview.created || t >= preview.expires || (grant && (t < grant.created || t >= grant.expires))) {
      revoke('Masa berlaku berakhir.');
      say('Kedaluwarsa', 'Waktu persetujuan habis atau tidak dapat diverifikasi. Tinjau ulang.');
      return true;
    }
    return false;
  }
  function view() {
    return { required: missing(), phase, reply, active, preview, grant, jobs: [...jobs], receipts: [...receipts.values()], revoked: [...revoked], history: [...history], sequence, activeCount: receipts.size - revoked.size };
  }
  function plan() {
    const j = active;
    if (!j) { say('Klarifikasi', jobs.length ? 'Pilih draf yang dimaksud.' : 'Belum ada draf rapat aktif.'); return false; }
    if (required.has(j.id)) return clarify();
    if (!j.person) { say('Klarifikasi', 'Ada dua Pak Arif sintetis. Pilih Arif 01 atau Arif 02.'); return false; }
    if (!j.day) { say('Klarifikasi', 'Pilih tanggal demo 14, 15 atau 22 Desember 2026. Semua waktu WIB.'); return false; }
    if (!j.time) { say('Klarifikasi', 'Jam belum pasti. Pilih satu jam mulai dalam format 24 jam WIB.'); return false; }
    if (j.confirmTime && j.day === DAYS[2]) { say('Klarifikasi', 'Usulan 22 Desember pukul 14.30 WIB belum pasti. Pilih sendiri jam rapat.'); return false; }
    if (j.confirmTime || !slots(j.day).includes(j.time)) { say('Klarifikasi', 'Pilih jam mulai yang tersedia dalam format 24 jam WIB.'); return false; }
    if (!validTopic(j.topic)) { say('Draf', 'Isi agenda sintetis harus 4 sampai 140 karakter dengan huruf dan tanda baca sederhana.'); return false; }
    note(`cek_agenda ${j.id} v${j.version} ${j.day} ${j.time} WIB`);
    if (!free(j.day, j.time)) {
      const alternatives = slots(j.day).filter(t => free(j.day as Day, t));
      say('Bentrok', `${j.time} WIB sibuk. Pilih ${alternatives.join(' atau ')} WIB.`);
      return false;
    }
    if (!complete(j)) { say('Gagal', 'Data draf tidak valid.'); return false; }
    const t = time();
    if (t === undefined) { say('Gagal', 'Penghitung masa berlaku tidak tersedia.'); return false; }
    const body = draft(j);
    const id = `P${++serial}`;
    const display = `SIMULASI ${j.id} v${j.version} | ${j.person} | ${j.day} | ${period(j.time)} | ${body}`;
    preview = freeze({ job: j, id, action: 'SIMULASI_UNDANGAN' as const, person: j.person, day: j.day, time: j.time, timezone: 'Asia/Jakarta' as const, duration: 30 as const, body, display, created: t, expires: t + 60000 });
    note(`buat_draf ${j.id} v${j.version}`);
    note(`pratinjau ${id}`);
    say('Pratinjau', `${j.person}, ${j.day}, ${period(j.time)}. Draf siap. Belum ada pengiriman.`);
    return true;
  }
  function review() { interrupt('Tinjauan baru.'); return plan(); }
  function start(request: Time | null = '14.00') {
    interrupt('Draf baru.');
    if (jobs.length >= 2) { active = undefined; say('Klarifikasi', 'Dua draf aktif. Pilih satu atau batalkan dahulu.'); return false; }
    const job: Job = freeze({ id: `D${++serial}`, version: 1, person: null, day: null, time: member(TIMES, request) ? request : null, topic: INITIAL, confirmTime: !member(TIMES, request) });
    jobs = [...jobs, job]; active = job;
    note(`${job.id} dibuat. Larangan kirim aktif.`);
    return plan();
  }
  function choose(id: string) {
    interrupt('Pilihan draf berubah.');
    active = jobs.find(j => j.id === id);
    if (!active) { say('Klarifikasi', 'Pilih ID draf aktif.'); return false; }
    if (required.has(active.id)) { clarify(); return true; }
    say('Draf', `${active.id} v${active.version}, ${active.person ?? 'pilih penerima'}, ${active.day ?? 'pilih tanggal'}, ${active.time ?? 'pilih waktu'} WIB. Tinjau atau koreksi.`);
    return true;
  }
  function edit(field: Field, value: unknown) {
    interrupt('Draf diedit.');
    const previous = active;
    if (!previous) return false;
    const next = { ...previous, version: previous.version + 1 };
    if (field === 'person' && member(PEOPLE, value)) next.person = value;
    else if (field === 'day' && member(DAYS, value)) { next.day = value; next.confirmTime = !next.time || value === DAYS[2]; }
    else if (field === 'time' && member(TIMES, value)) { next.time = value; next.confirmTime = false; }
    else if (field === 'topic' && typeof value === 'string' && value.length <= 140) next.topic = value;
    else { say('Ditahan', 'Perubahan tidak valid. Tidak ada izin.'); return false; }
    const open = required.get(previous.id);
    if (open && field !== 'topic') {
      open.delete(field);
      if (!open.size) required.delete(previous.id);
    }
    const updated: Job = freeze(next);
    jobs = jobs.map(j => j === previous ? updated : j);
    active = updated;
    if (field === 'topic') { say('Draf', 'Isi berubah. Tinjau ulang untuk memeriksa versi baru.'); return true; }
    return plan();
  }
  function cancel(reject = false) {
    interrupt('Dihentikan sebelum aksi.');
    if (!active) { say('Klarifikasi', 'Tidak ada draf terpilih.'); return false; }
    const id = active.id; note(id + ' v' + (active.version + 1) + ' ditutup.');
    required.delete(id);
    jobs = jobs.filter(j => j !== active);
    active = undefined;
    note(`${id} ${reject ? 'ditolak' : 'dibatalkan'} sebelum aksi.`);
    say(reject ? 'Ditolak' : 'Dibatalkan', 'Tidak ada bukti baru atau pengiriman.');
    return true;
  }
  function reference(reopen = false) {
    if (jobs.length > 1) { active = undefined; say('Klarifikasi', `Draf ${jobs.map(j => j.id).join(' atau ')}? Pilih dahulu.`); return false; }
    const only = jobs[0];
    if (only) return choose(only.id) && (!reopen || plan());
    const last = [...receipts.values()].at(-1);
    if (last) { say(revoked.has(last.id) ? 'Simulasi dibatalkan' : 'Tercatat', `${last.id} SIMULASI ${revoked.has(last.id) ? 'dibatalkan' : 'tercatat'}. Tidak ada pengiriman nyata.`); return true; }
    say('Klarifikasi', 'Belum ada draf aktif atau tanda terima sesi ini.'); return false;
  }
  function turn(raw: unknown) {
    interrupt('Giliran baru.');
    if (!validInput(raw)) {
      say('Ditahan', 'Masukan tidak dikenal. Gunakan data rekaan.'); return false;
    }
    const s = normal(raw);
    const clock = clockWords(s);
    const initial = /^siapkan rapat dengan pak arif(?: (?:pukul|jam) (14:30|14|15|16|2|dua)(?: wib)?)?(?: buat (?:draf|draft) undangan)?(?: jangan kirim(?: sebelum izin)?)?$/.exec(clock);
    if (initial) return start(readTime(initial[1] ?? ''));
    if (['yang tadi', 'yang tadi bagaimana', 'lanjutkan yang tadi', 'draf yang tadi', 'pakai yang tadi'].includes(s)) return reference();
    if (s === 'yang tadi tampilkan lagi drafnya') return reference(true);
    if (s === 'lanjutkan besok') {
      if (!reference() || !active) return false;
      return clarify('day');
    }
    const chosen = /^pilih (?:draf )?(d[1-9][0-9]*)$/.exec(s);
    if (chosen?.[1]) return choose(chosen[1].toUpperCase());
    if (['batal', 'batalkan', 'batalkan draf', 'batal sebelum aksi'].includes(s)) return cancel();
    if (['tolak', 'tolak izin'].includes(s)) return cancel(true);
    if (s === 'batalkan simulasi') { say('Ditahan', 'Gunakan tombol pembatalan pada bukti simulasi.'); return false; }
    if (['cek agenda', 'buat draf', 'buat draf undangan', 'pratinjau', 'tinjau ulang', 'tampilkan draf'].includes(s)) return review();
    if (/\byang tadi\b/.test(s) && (!reference() || !active)) return false;
    const relative = /\b(?:tunda|majukan|mundurkan|undur|maju|mundur|lebih|percepat|perlambat|geser)\b/.test(s);
    const target = s.replace(/^(?:ubah|ganti|koreksi|pindah)(?: yang tadi)?(?: ke| menjadi)? /, '');
    const who = /^(?:pilih )?(?:penerima (?:ke )?)?(?:pak )?arif (01|02|satu|dua)$/.exec(target);
    if (who) return edit('person', who[1] === '01' || who[1] === 'satu' ? PEOPLE[0] : PEOPLE[1]);
    if (target === 'yang dari keuangan') return edit('person', PEOPLE[1]);
    const date = target.replace(/^(?:tanggal|hari)(?: ke)? /, '');
    if (['14 desember 2026', 'senin 14 desember 2026', 'senin'].includes(date) || target === 'hari ini') return edit('day', DAYS[0]);
    if (['15 desember 2026', 'selasa 15 desember 2026', 'besok'].includes(date)) return edit('day', DAYS[1]);
    if (['22 desember 2026', 'selasa 22 desember 2026', 'untuk 22 desember 2026'].includes(date)) return edit('day', DAYS[2]);
    const correction = /^(?:bukan (?:jam |pukul )?(?:14:30|14|15|16|dua|2) (?:tapi |melainkan )?)?(?:(?:ubah|ganti|koreksi)(?: yang tadi)?(?: ke)? )?(?:pukul |jam )?(14:30|14|15|16)(?: wib)?$/.exec(clock);
    if (correction?.[1]) return edit('time', readTime(correction[1]));
    if (active && (relative || /^(?:(?:tolong|mohon) )?(?:rapatnya )?(?:ubah|ganti|koreksi|bukan|geser|pindah|tunda|majukan|mundurkan|undur|maju|mundur|lebih|percepat|perlambat|jadwal|pukul|jam|waktu|sejam|setengah|dua|tanggal|hari|sehari|besok|lusa|senin|selasa|rabu|kamis|jumat|sabtu|minggu|penerima|pak|arif|pilih|yang tadi)\b/.test(s) || /^\d{1,2}(?:[.:]| |$)/.test(s))) {
      const fields: Slot[] = [];
      if (/\b(?:penerima|arif|pak|kontak|orang|keuangan)\b/.test(s)) fields.push('person');
      if (/\b(?:tanggal|hari|sehari|pekan|senin|selasa|rabu|kamis|jumat|sabtu|minggu|besok|lusa|desember|bulan)\b/.test(s)) fields.push('day');
      const rest = s.replace(/\barif (?:01|02|satu|dua)(?= |$)/g, '').replace(/(?:^| )\d{1,2} desember(?: 2026)?\b/g, ' ');
      if (/\b(?:jam|pukul|waktu|sejam|setengah|menit|siang|sore|malam|pagi|awal|cepat|lambat|sedikit|dua)\b|\b\d{1,2}[.:]\d+|\b(?:14|15|16)\b/.test(rest) ||
          relative || /\bpindah\b/.test(s) || (!fields.length && /\b\d{1,2}\b/.test(s))) fields.push('time');
      return fields.length ? clarify(...fields) : clarify('person', 'day', 'time');
    }
    say('Ditahan', 'Larangan kirim tetap aktif. Perintah tidak memberi izin. Tinjau draf atau koreksi waktu.');
    return false;
  }
  function beginVoice() {
    interrupt('Aktivasi mikrofon diminta.');
    pendingVoice = freeze({ sequence, job: active });
    return pendingVoice;
  }
  function finishVoice(token: unknown, text: unknown) {
    const tokenNow = pendingVoice;
    if (!tokenNow || token !== tokenNow || tokenNow.sequence !== sequence || tokenNow.job !== active || !validInput(text)) return false;
    pendingVoice = undefined;
    finalVoice = freeze({ ticket: tokenNow, text });
    return true;
  }
  function consumeVoice(token: unknown, text: unknown) {
    const result = finalVoice;
    if (!result || token !== result.ticket || result.ticket.sequence !== sequence ||
        result.ticket.job !== active || result.text !== text) return false;
    return turn(result.text);
  }
  function gesture(kind: GestureKind, event: unknown) {
    if (typeof event !== 'object' || !event || usedEvents.has(event)) return false;
    try { if (!check(kind, event)) return false; } catch { return false; }
    usedEvents.add(event);
    return true;
  }
  function bound(p: Preview) {
    const j = active;
    return j !== undefined && j === p.job && !required.has(j.id) && jobs.includes(j) && complete(j) && p.action === 'SIMULASI_UNDANGAN' && p.person === j.person && p.day === j.day && p.time === j.time && p.timezone === 'Asia/Jakarta' && p.duration === 30 && p.body === draft(j) && !receipts.has(j.id);
  }
  function allow(event: unknown, token: unknown) {
    const p = preview;
    if (locked || !p || token !== p || grant || !gesture('allow', event) || expire() || preview !== p || !bound(p)) return false;
    const t = time();
    if (t === undefined || t < p.created || t >= p.expires) { revoke('Waktu tidak valid.'); say('Kedaluwarsa', 'Tinjau ulang.'); return false; }
    const id = 'G' + ++serial;
    const fields = binding(p, sessionId, id, t);
    grant = freeze({ id, preview: p, created: t, expires: fields.expiresAtMs, binding: fields });
    note(`${grant.id} untuk ${p.id}, ${p.job.id} v${p.job.version}.`);
    say('Diizinkan', 'Izin simulasi sekali. Gunakan tombol bukti terpisah.');
    return true;
  }
  function commit(event: unknown, token: unknown) {
    const g = grant;
    if (locked || !g || token !== g || !gesture('commit', event) || expire() || grant !== g || preview !== g.preview || !bound(g.preview)
      || !matchesBinding(g.binding, binding(g.preview, sessionId, g.id, g.created)) || g.expires !== g.binding.expiresAtMs) return false;
    locked = true;
    try {
      const p = g.preview;
      const t = time();
      grant = undefined; preview = undefined;
      if (t === undefined || t < g.created || t >= g.expires || t >= p.expires) { say('Kedaluwarsa', 'Izin berakhir. Tinjau ulang.'); return false; }
      let fail = true;
      try { fail = failWrite(); } catch { fail = true; }
      const finalTime = time();
      if (fail || finalTime === undefined || finalTime >= g.expires || finalTime >= p.expires || !bound(p)) {
        note(`Pencatatan ${p.job.id} gagal. Izin habis.`);
        say('Gagal', 'Tidak ada bukti baru. Tinjau ulang dan minta izin baru.'); return false;
      }
      const receipt: Receipt = freeze({ id: `SIM-${++serial}`, actionId: p.job.id, grantId: g.id, preview: p, kind: 'SIMULASI' as const, external: false as const });
      receipts.set(p.job.id, receipt);
      jobs = jobs.filter(j => j !== p.job); active = undefined;
      sequence++; pendingVoice = undefined;
      note(`${receipt.id} SIMULASI ${p.job.id} v${p.job.version}. Nol pengiriman nyata.`);
      say('Tercatat', `${receipt.id} SIMULASI tercatat. Tidak ada undangan nyata.`);
      return true;
    } finally { locked = false; }
  }
  function undo(event: unknown, token: unknown) {
    if (locked || !gesture('undo', event)) return false;
    const r = [...receipts.values()].find(item => item === token);
    if (!r || revoked.has(r.id)) return false;
    interrupt('Pembatalan simulasi.');
    revoked.add(r.id);
    note(`${r.id} SIMULASI dibatalkan. Bukti awal dipertahankan.`);
    say('Simulasi dibatalkan', `${r.id} dibatalkan secara lokal. Bukti awal tetap ada.`);
    return true;
  }
  return { view, turn, start, choose, edit, cancel, review, interrupt, expire, beginVoice, finishVoice, consumeVoice, allow, commit, undo, receiptFor: (id: string) => receipts.get(id) };
}
