import { agendaRequest, agendaRows, clock, interval, shiftDay } from './agenda';
import { decode, next, time } from './orders';
import { numeric, summarize } from './document';
import { dayKey, problem, tool, type Doc, type Note } from './tools';

export type Step = {
  title:string;
  state:'Diperiksa'|'Draf'|'Ditahan'|'Perlu data'|'Gagal'|'Tersimpan'|'Dibatalkan';
  draft?:{day:string;start:number;end:number|null;remind:number;fixed:boolean;kind:string;topic:string};
  detail:string;
};
type Focus={day:Date|null;at:number};
const dateWords=/\b(?:besok|hari ini|lusa|kemarin|senin|selasa|rabu|kamis|jumat|sabtu|minggu|bulan|tanggal|\d{1,2} (?:januari|februari|maret|april|mei|juni|juli|agustus|september|oktober|november|desember))\b/i;
const nextDay=/^(?:(?:kalau|kalo|bagaimana dengan|bagaimana|gimana|terus|lalu|dan|untuk) )?(besoknya|hari berikutnya|sehari setelahnya|hari sebelumnya|lusa|besok|hari ini|kemarin)(?: bagaimana| gimana)?[?.!]*$/i;
const meeting=/^(?:siapkan|buat(?:kan)?|jadwalkan|atur)(?: (?:saya|aku))?(?: draf)? (?:rapat|pertemuan|meeting|google meet|zoom)\b/i;
const orderRead=/^(?:cek |periksa |lihat |tampilkan |rangkum |ringkas )?(?:daftar )?pesanan(?: pelanggan)?(?: aktif| tertunda| yang belum selesai)?$/;
const readMoney=/^(?:cek|periksa|hitung|lihat|tampilkan) (?:total )?(?:biaya|pengeluaran)(?: di dokumen(?: ini| tadi)?| tadi)?$/;
const readDoc=/^(?:rangkum|ringkas)(?:kan)? (?:file|dokumen|berkas)(?: ini| tadi| itu| yang tadi)?$/;
const dayRead=/^(?:(?:cek|periksa|lihat|tampilkan|ringkas|rangkum)(?:kan)? )?(?:jadwal|agenda|kalender|bentrok)(?: (?:untuk )?(?:hari ini|besok|lusa|kemarin|besoknya|hari berikutnya|hari sebelumnya|\d{1,2} [a-z]+(?: \d{4})?))?$/;
const split=/\s*(?:[;,]|\s+(?:lalu|kemudian|terus|dan|setelah itu|serta)\s+)\s*(?=(?:(?:lalu|dan|kemudian|terus|serta|setelah itu)\s+)?(?:cek|lihat|periksa|tampilkan|siapkan|buat|jadwalkan|atur|hitung|ringkas|rangkum|kirim|tambah|hapus|simpan|ubah|teruskan|jangan|tanpa|tidak|ga|nggak|gak|pesanan|agenda|jadwal|kalender|lusa|besok|hari ini|undang|balas|hubungi|bayar)\w*\b)/i;
const noAction=/\b(?:jangan|tanpa|tidak usah|ga usah|gak usah|nggak usah)\b/i;
const strip=(s:string)=>s.trim().toLowerCase().replace(/^(?:(?:hai reva|hey reva|reva|tolong|coba|bantu|lalu|dan|terus|kemudian|setelah itu|serta)[,\s]+)+/,'').replace(/[.!?,;]+$/,'').trim();
const label=(day:Date)=>day.toLocaleDateString('id-ID',{weekday:'long',day:'numeric',month:'long',year:'numeric'});
const need=(title:string,detail:string):Step=>({title,state:'Perlu data',detail});
const checked=(title:string,detail:string):Step=>({title,state:'Diperiksa',detail});

export function followDate(q:string,focus:Focus|null,now:Date):Date|null{
  if(!focus?.day || now.valueOf()-focus.at>15*60_000 || now.valueOf()<focus.at)return null;
  const relative=strip(q).match(nextDay)?.[1];
  if(!relative)return null;
  if(relative==='hari sebelumnya')return shiftDay(focus.day,-1);
  if(['besoknya','hari berikutnya','sehari setelahnya'].includes(relative))return shiftDay(focus.day,1);
  return agendaRequest('agenda '+relative,now);
}

export function clauses(input:string){
  const q=strip(input.replace(/\s+/g,' '));
  if(/^(?:buat|tulis|tambah)\w* (?:catatan|nota|notes)\b/.test(q))return [];
  const parts=q.split(split).map(strip).filter(Boolean);
  if(!parts.some(p=>meeting.test(p)||orderRead.test(p)||dayRead.test(p)||readMoney.test(p)||readDoc.test(p))
      && !(/\b(?:pesanan|jadwal|agenda|dokumen|rapat|kalender|google meet|zoom|catatan|email|whatsapp|biaya)\b/.test(q)&&noAction.test(q)))return [];
  if(parts.length===1 && !meeting.test(q)&&!readMoney.test(q)&&!noAction.test(q))return [];
  return parts;
}

function expense(doc:Doc):Step{
  const header=doc.rows[0]||[];
  const cols=header.map((s,i)=>/^(biaya|pengeluaran)(?: \(?rp\)?)?$/i.test(s.trim())?i:-1).filter(i=>i>=0);
  if(cols.length!==1 || doc.rows.length<2 || doc.truncated)
    return need('Biaya','Pilih satu tabel lengkap dengan satu kolom Biaya atau Pengeluaran.');
  const col=cols[0], rows=doc.rows.slice(1);
  const values=rows.map(row=>numeric(row[col]||''));
  if(values.some(v=>!Number.isFinite(v))||rows.some(row=>row.some(v=>/^(?:grand )?(?:sub ?total|total|jumlah)(?:\s|$)/i.test(v.trim()))||row[col].includes('%')))
    return need('Biaya','Periksa kolom nominal, nilai kosong atau baris total agar tidak terhitung dua kali.');
  const total=values.reduce((s,n)=>s+n,0);
  if(!Number.isFinite(total)||Math.abs(total)>Number.MAX_SAFE_INTEGER)return need('Biaya','Nilai di luar rentang perhitungan.');
  return checked(header[col]+' · '+doc.name,total.toLocaleString('id-ID',{maximumFractionDigits:3})+' dari baris 2–'+doc.rows.length+'.');
}

function dateFor(p:string,previous:Date|null,now:Date){
  if(/\b(?:besoknya|hari berikutnya|hari sebelumnya)\b/.test(p))return previous?shiftDay(previous,p.includes('sebelumnya')?-1:1):null;
  if(/\d+[/-]\d+|\b(?:pekan|minggu|bulan) (?:ini|depan|lalu)\b/.test(p))return null;
  if(dateWords.test(p)){
    return agendaRequest('agenda '+p.replace(meeting,'').replace(/\bingatkan\b.*/,'').trim(),now);
  }
  return previous||(!meeting.test(p)?now:null);
}

function reminder(p:string,start:number){
  const spec=p.match(/\b(?:ingatkan|pengingat)\b(.*)$/)?.[1];
  if(spec===undefined)return start-5;
  const offset=spec.match(/(\d+)\s*(menit|jam)\s*sebelum/);
  if(offset)return start-Number(offset[1])*(offset[2]==='jam'?60:1);
  const stamp=interval(spec);
  if(!stamp)return null;
  let minute=stamp.start;
  if(minute<720&&minute+720<start&&!/\b(pagi|siang|sore|malam)\b/.test(spec)&&/\b(?:jam|pukul) [1-9]\b(?![:.])/.test(spec))minute+=720;
  return minute;
}

function calendar(p:string,day:Date,notes:Note[]|undefined,now:Date):Step{
  const rows=agendaRows(notes??[],day).filter(r=>!r.done);
  const title=label(day);
  if(!meeting.test(p)){
    const lines=rows.slice(0,5).map(row=>(row.conflict?'Bentrok · ':'')+row.title.slice(0,125));
    if(rows.length>5)lines.push('+'+(rows.length-5)+' kegiatan lagi');
    return checked(title,lines.join('\n')||'Belum ada kegiatan aktif di kalender lokal.');
  }
  const kind=p.includes('google meet')?'Google Meet':p.includes('zoom')?'Zoom':'Rapat';
  const timing=interval(p);
  if(!timing || /\b(?:jam|pukul)\s+(?:[1-9]|1[012])\b(?![.:]\d|\s+(?:pagi|siang|sore|malam)\b)/.test(p.split(/ingatkan|pengingat/)[0]))
    return need(kind+' · '+title,'Sebutkan waktu yang jelas, misalnya jam 2 siang atau 14.00.');
  const {start,end}=timing;
  const remind=reminder(p,start);
  const begins=new Date(day);begins.setHours(Math.floor(start/60),start%60,0,0);
  if(begins<=now)return need(kind+' · '+title,'Waktu ini sudah berlalu.');
  if(remind===null||remind<0||remind>=start)return need(kind+' · '+title,'Perjelas waktu pengingat sebelum rapat.');
  const hits=rows.filter(r=>r.timing&&r.timing.from<(end??start+1)&&(r.timing.end??r.timing.start+1)>start);
  const unavailable=rows.some(r=>!r.timing?.end);
  const check=!notes?'Bentrok belum diperiksa.':hits.length?'Bentrok dengan '+hits.map(r=>r.title.slice(0,85)).slice(0,3).join(', ')+'.'
    :!end?'Sebutkan durasi untuk memeriksa seluruh rentang.':unavailable?'Ada agenda tanpa jam lengkap. Waktu luang belum pasti.':'Tidak bentrok di kalender lokal.';
  const spec=p.match(/\b(?:ingatkan|pengingat)\b(.*)$/)?.[1];
  const fixed=spec!==undefined&&!/\b(?:menit|jam)\s+sebelum/.test(spec);
  const topic=p.match(/\b(?:bahas|membahas|tentang|topik|berjudul|dengan)\s+(.+?)(?=,|;|\s+(?:besok|lusa|hari ini|jam|pukul|selama|ingatkan|pengingat|tanggal)\b|$)/)?.[1]?.trim().slice(0,180)||'';
  return {title:kind,state:'Draf',draft:{day:dayKey(day),start,end,remind,fixed,kind,topic},
    detail:clock(start)+(end?'–'+clock(end):'')+' · Usulan pengingat '+clock(remind)+'.\n'+check+'\nRapat dan pengingat belum dibuat.'};
}

export async function inspectSteps(parts:string[],doc:Doc|null,focus:Focus|null,now:Date){
  const steps:Step[]=[];
  let day:Date|null=null,notes:Note[]|undefined;
  if(parts.length>6)return {steps:[need('Permintaan','Pisahkan menjadi maksimal enam langkah. Belum ada tindakan.')],day};
  const forbidden=parts.filter(p=>noAction.test(p));
  const cancelRead=forbidden.some(p=>!/^(?:jangan|tanpa|tidak usah|ga usah|gak usah|nggak usah) (?:di)?(?:kirim|mengirim|undang|simpan|ubah|bagikan|teruskan|bayar|hapus)/.test(p));
  if(cancelRead)return {steps:[{title:'Permintaan ditahan',state:'Ditahan',detail:'Bagian mana yang boleh diperiksa? Belum ada tindakan.'} as Step],day};
  for(const p of parts){
    try{
      if(noAction.test(p)||/\b(?:kirim|bayar|simpan|ubah|hapus|hubungi|undang|balas|teruskan|bagikan)\w*/.test(p)){
        steps.push({title:'Tindakan ditahan',state:'Ditahan',detail:'Tidak ada data yang diubah atau dikirim.'});
      }else if(dayRead.test(p)||meeting.test(p)||nextDay.test(p)){
        const reference=day || (focus?.day&&now.valueOf()-focus.at>=0&&now.valueOf()-focus.at<900000?focus.day:null);
        const chosen=dateFor(p,meeting.test(p)||nextDay.test(p)||p.endsWith('besoknya')?reference:null,now);
        if(!chosen){steps.push(need('Jadwal','Sebutkan hari atau tanggal yang dimaksud.'));continue}
        // The editable draft checks access and conflicts itself. A read-only
        // preview still needs the calendar here because it has no draft UI.
        const preview=forbidden.some(f=>/\b(?:di)?(?:simpan|ubah|buat|tambah|jadwalkan)\w*/.test(f));
        if(!meeting.test(p)||preview)notes??=await tool<Note[]>('list');
        const step=calendar(p,chosen,notes,now);
        if(preview)delete step.draft;
        steps.push(step);day=chosen;
      }else if(orderRead.test(p)){
        const active=decode(await tool<Note[]>('list',{scope:'order'})).filter(r=>!r.order.contacted.trim()||!r.order.receipt.trim());
        active.sort((a,b)=>(next(a.order)||'~').localeCompare(next(b.order)||'~'));
        const lines=active.slice(0,5).map(r=>(r.order.customer||'Tanpa nama')+' · '+(r.order.item||'Detail belum lengkap')+' · '+time(next(r.order)));
        steps.push(checked('Pesanan aktif · '+active.length,lines.join('\n')||'Tidak ada tindak lanjut tertunda di buku pesanan.'));
      }else if(readDoc.test(p)||readMoney.test(p)){
        if(!doc)steps.push(need('Dokumen','Buka berkas yang ingin diperiksa dahulu.'));
        else steps.push(readMoney.test(p)?expense(doc):checked(doc.name,summarize(doc,'singkat').join('\n')||'Belum ada teks yang terbaca.'));
      }else steps.push(need('Langkah belum dikenali','Perjelas permintaan ini. Tidak ada perubahan.'));
    }catch(e){steps.push({title:'Belum bisa diperiksa',state:'Gagal',detail:problem(e)})}
  }
  return {steps,day};
}
