import { dayKey, type Note } from './tools';

const family = /\b(keluarga|rumah|anak|jemput|sekolah|belanja|ulang tahun|servis|orang tua)\b/i;
const trip = /\b(perjalanan|paket|kurir|tiket|penerbangan|pesawat|hotel|kereta|ekspedisi|resi|keberangkatan|penjemputan|pengambilan)\b/i;
const renewal = /\b(garansi|perpanjang\w*|langganan|masa berlaku|kadaluwarsa|kedaluwarsa|jatuh tempo|batas pembatalan|berakhir)\b/i;
const recap = /\b(rangkuman sore|ringkasan sore|rekap hari|rekap sore|ringkas\w* (?:kegiatan|agenda)|rangkuman hari)\b/i;
const weekdays = ['minggu','senin','selasa','rabu','kamis','jumat','sabtu'];
const months = ['januari','februari','maret','april','mei','juni','juli','agustus','september','oktober','november','desember'];

export function shiftDay(date:Date, offset:number){
  const copy = new Date(date);
  copy.setDate(copy.getDate()+offset);
  return copy;
}

export function agendaRequest(text:string, now=new Date()):Date|null {
  const q = text.toLowerCase().replace("jum'at","jumat");
  if (/\b(buat|ubah|hapus|ingatkan|jadwalkan|tambah|batalkan|kirim|pindah|geser|simpan|masukkan|catat\b)\w*/.test(q)) return null;
  if (!/\b(kalender|agenda|jadwal|cek bentrok|masa berlaku|jatuh tempo|urusan keluarga|daftar perjalanan|daftar paket)\b/.test(q) && !recap.test(q)) return null;
  const explicit = q.match(/\b(\d{1,2})\s+([a-z]+)(?:\s+(\d{4}))?\b/);
  if (explicit && months.includes(explicit[2])) {
    const month = months.indexOf(explicit[2]);
    const d = new Date(Number(explicit[3] || now.getFullYear()),month,Number(explicit[1]));
    return d.getMonth()===month && d.getDate()===Number(explicit[1]) ? d : null;
  }
  if (/\blusa\b/.test(q)) return shiftDay(now,2);
  if (/\bbesok\b/.test(q)) return shiftDay(now,1);
  if (/\bkemarin\b/.test(q)) return shiftDay(now,-1);
  const weekday = q.match(/\b(senin|selasa|rabu|kamis|jumat|sabtu|minggu)(?:\s+(depan|ini|lalu))?\b/);
  if (weekday && !(weekday[1]==='minggu' && weekday[2])) {
    const ahead=(weekdays.indexOf(weekday[1])-now.getDay()+7)%7;
    if (weekday[2]==='lalu') return shiftDay(now,ahead-7);
    return shiftDay(now,weekday[2]==='depan' && !ahead ? 7 : ahead);
  }
  if (/\b(minggu (?:depan|lalu|ini)|bulan|tanggal \d+)\b|\d+[/-]\d+/.test(q)) return null;
  return now;
}

export const views = ['Agenda','Rekap','Keluarga','Perjalanan','Masa berlaku'] as const;
export type View = typeof views[number];
export function viewFor(text:string):View {
  if (recap.test(text)) return 'Rekap';
  if (renewal.test(text)) return 'Masa berlaku';
  if (family.test(text)) return 'Keluarga';
  if (trip.test(text)) return 'Perjalanan';
  return 'Agenda';
}

function localMinutes(h:string,m:string|undefined,period:string|undefined) {
  let hour=Number(h);
  if (hour>23 || (period && (hour>12 || hour===0))) return null;
  if (period && hour===12) hour=period==='malam'?0:12;
  else if (period && period!=='pagi' && hour<12) hour+=12;
  return hour*60+Number(m || 0);
}

// Parse only a stated clock time on the first line. No duration inferred from a title.
export function interval(title:string) {
  const local = title.toLowerCase().split(/\b(?:ingatkan|pengingat)\b/)[0];
  const zone=local.match(/\b(wib|wita|wit|utc|gmt)\b/)?.[0];
  if (zone && -new Date().getTimezoneOffset()!==({wib:420,wita:480,wit:540} as Record<string,number>)[zone]) return null;
  const clocks = local.matchAll(/(?:^|[^\w:.,/])(?:(jam|pukul)\s+)?(\d{1,2})(?:[:.]([0-5]\d))?(?:\s*(pagi|siang|sore|malam))?(?![\w:.,/]\d|\w)/g);
  const words = [...clocks].find(m=>m[1] || m[3] || m[4]);
  if (!words) return null;
  const rest = local.slice((words.index ?? 0)+words[0].length);
  const until = rest.match(/^\s*(?:[-–—]|sampai|hingga|s\.?d\.?)\s*(?:(?:jam|pukul)\s+)?(\d{1,2})(?:[:.]([0-5]\d))?(?:\s*(pagi|siang|sore|malam))?\b/);
  const shared=until && Number(words[2])<Number(until[1]) && Number(until[1])<=12;
  const start = localMinutes(words[2],words[3],words[4] || (shared?until[3]:undefined));
  if (start===null) return null;
  const length = rest.match(/\b(?:selama|durasi)\s+(\d{1,3})\s*(jam|menit)\b/);
  const end = until ? localMinutes(until[1],until[2],until[3] || (shared?words[4]:undefined))
    : length ? start+Number(length[1])*(length[2]==='jam'?60:1) : null;
  const travel = local.match(/\b(?:perjalanan|jeda|tempuh)\s+(\d{1,3})\s*menit\b/);
  const from = Math.max(0,start-Number(travel?.[1] || 0));
  const label=title.slice(0,words.index).trim()+' '+title.slice((words.index??0)+words[0].length+(until?.[0].length??0)).trim();
  return {from,start,end:end!==null && end>start && end<=1440 ? end : null,label:label.trim().replace(/^[-–—·,]\s*/,'') || title};
}

export function clock(minutes:number){
  return String(Math.floor(minutes/60)).padStart(2,'0')+'.'+String(minutes%60).padStart(2,'0');
}

// Repeat only a plain recurring instruction in the title. Opening an occurrence
// always resolves to the original note, never a silently-created copy.
function occurrence(note:Note,key:string) {
  if (note.day>=key) return note.day;
  const line=note.text.split('\n')[0].toLowerCase().trim();
  if (/\b(sampai|hingga|kecuali|berakhir|sekali|jangan|tidak)\b/.test(line)) return note.day;
  const repeat=line.match(/\b(?:se)?tiap (hari|minggu|bulan|tahun)[.!]?$|^(?:se)?tiap (hari|minggu|bulan|tahun)(?:\s*[:,·–-])/);
  if (!repeat) return note.day;
  const unit=repeat[1] || repeat[2];
  if (unit==='hari') return key;
  const [year,month,day]=key.split('-').map(Number);
  const [y,m,d]=note.day.split('-').map(Number);
  if (unit==='minggu') {
    const target=new Date(year,month-1,day);
    return dayKey(shiftDay(target,(new Date(y,m-1,d).getDay()-target.getDay()+7)%7));
  }
  // Skip nonexistent dates, including 29 February in non-leap years.
  const yearly=unit==='tahun';
  for (let n=0;n<=8;n++) {
    const candidate=new Date(year+(yearly?n:0),yearly?m-1:month-1+n,d);
    if (candidate.getDate()===d && dayKey(candidate)>=key) return dayKey(candidate);
  }
  return note.day;
}

function entry(note:Note,key:string) {
  const title=note.text.trim().split('\n')[0];
  const done=/^(?:[-*]\s*)?(?:\[x\]|✓|selesai\b|lunas\b|dibatalkan\b)/i.test(title);
  const priority=note.pinned || /\b(penting|prioritas|mendesak|segera)\b/i.test(title);
  const decision=/\b(keputusan|putuskan|setujui|persetujuan|konfirmasi|pilih)\b/i.test(title);
  const timing=interval(title);
  const date=done ? note.day : occurrence(note,key);
  return {note,title,done,priority,decision,timing,conflict:false,date};
}
type Item=ReturnType<typeof entry>;

export function agendaRows(entries:Note[],date:Date) {
  const key=dayKey(date);
  const rows=entries.filter(n=>n.day && n.day<=key).map(n=>entry(n,key)).filter(r=>r.date===key).sort((a,b)=>
    (a.timing?.start??1440)-(b.timing?.start??1440) || Number(b.priority)-Number(a.priority));
  const busy=rows.filter(row=>row.timing && !row.done).sort((a,b)=>a.timing!.from-b.timing!.from);
  let latest:Item|undefined;
  let free=0;
  for (const row of busy){
    const timing=row.timing!;
    const end=timing.end ?? timing.start+1;
    if (latest && timing.from<free) latest.conflict=row.conflict=true;
    if (end>free){latest=row;free=end}
  }
  return rows;
}

export function inCategory(entries:Note[],view:View,date:Date) {
  const key=dayKey(date);
  const pattern=view==='Keluarga'?family:view==='Perjalanan'?trip:renewal;
  return entries.filter(n=>n.day && pattern.test(n.text+' '+n.link))
    .map(n=>entry(n,key)).filter(item=>!item.done && (item.date>=key || view==='Masa berlaku')).sort((a,b)=>a.date.localeCompare(b.date)
      || (a.timing?.start??1440)-(b.timing?.start??1440));
}

// An explicit travel buffer belongs to this event. Leave family time and other
// appointments intact. Unknown end times prevent proposing a guaranteed slot.
export function options(rows:Item[], date:Date, now:Date) {
  const conflict=rows.find(r=>r.conflict && !family.test(r.note.text+' '+r.note.link));
  const timing=conflict?.timing;
  if (!conflict || !timing?.end || dayKey(date)<dayKey(now)) return null;
  const occupied=rows.filter(row=>!row.done && row.timing).map(row=>row.timing!);
  if (rows.some(r=>!r.done && !r.timing?.end)) return null;
  const earliest=dayKey(date)===dayKey(now)?now.getHours()*60+now.getMinutes()+1:0;
  const length=timing.end-timing.from;
  const choices:number[]=[];
  for (let start=8*60;start+length<=18*60 && choices.length<2;start+=15){
    if (start<earliest || occupied.some(t=>t.from<start+length && t.end!>start)) continue;
    choices.push(start+timing.start-timing.from);
    start+=Math.ceil(length/15)*15-15;
  }
  return choices.length ? {title:conflict.title,choices}:null;
}

export function relativeDay(day:string,date:Date){
  const [year,month,d]=day.split('-').map(Number);
  const target=new Date(year,month-1,d);
  const diff=Math.round((target.getTime()-new Date(date.getFullYear(),date.getMonth(),date.getDate()).getTime())/86400000);
  const label=target.toLocaleDateString('id-ID',{day:'numeric',month:'short',year:year!==date.getFullYear()?'numeric':undefined});
  if(diff===0)return 'Hari ini';
  if(diff===1)return 'Besok';
  return label+' · '+ (diff<0 ? Math.abs(diff)+' hari lalu' : diff+' hari lagi');
}
