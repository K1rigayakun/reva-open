export type Mail={
  source:'WhatsApp'|'Email';
  from:string;
  to:string;
  subject:string;
  time:string;
  body:string;
  attachments:string[];
  origin:string;
};

export type Owner={whatsapp:string;email:string};
export type Lens='digest'|'waiting'|'originals';
export type Style='formal'|'team'|'customer';
export type Channel=Mail['source']|'all'|'linked';
export type Link={whatsapp:string;email:string;origin:string};
export type Category='task'|'change'|'question'|'difference'|'decision'|'update';
export const categories:Record<Category,string>={
  question:'Pertanyaan',task:'Permintaan',change:'Jadwal berubah',
  difference:'Perbedaan pendapat',decision:'Keputusan',update:'Kabar'
};
const channels=/\b(?:whats\s*app|wa|e-?mail|surel|eml|kotak masuk|inbox|chat grup|grup kerja|(?:pesan|chat) (?:dari )?(?:bos|atasan|masuk|prioritas)|belum (?:di|saya |aku |ku)?balas|menunggu (?:balasan|jawaban))\b/i;
export function inboxRequest(q:string):boolean{
  return channels.test(q)&&!/\b(?:kirim(?:kan)?|teruskan|hapus|lampirkan|unduh|pesan suara|voice note|youtube|internet|di web|buka(?:kan)? (?:aplikasi|chat|whats\s*app|wa))\b/i.test(q);
}

export function requestedView(prompt:string):{lens:Lens;channel:Channel}{
  const whatsapp=/\b(wa|whats\s*app|chat grup|grup kerja)\b/i.test(prompt);
  const email=/\b(e-?mail|surel|eml)\b/i.test(prompt);
  return {
    lens:/belum.*balas|menunggu|tunggu balasan/i.test(prompt)?'waiting':
      /daftar|tampilkan semua|lihat semua|pesan asli|semua pesan/i.test(prompt)?'originals':'digest',
    channel:whatsapp===email?'all':whatsapp?'WhatsApp':'Email'
  };
}

// Match only explicit addresses. A display name is never enough to link accounts.
const addressPattern=/[a-z0-9.!#$%&'*+/=?^_{}|~-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+/ig;
const addresses=(s:string)=>[...new Set((s.match(addressPattern)??[]).map(m=>m.toLowerCase()))];
const normalized=(s:string)=>s.replace(/\s+/g,' ').trim().toLowerCase();
const untrustedDirection=/[\u202a-\u202e\u2066-\u2069]/;
const plain=(s:string)=>s.replace(/[\u202a-\u202e\u2066-\u2069]/g,'�');
const shorten=(s:string,n=160)=>s.length>n?s.slice(0,n-1)+'…':s;

export function stamp(time:string){
  if(!time)return 'Waktu tidak tercatat';
  const date=new Date(time);
  return Number.isFinite(date.getTime())?date.toLocaleString('id-ID',{
    day:'numeric',month:'short',year:'numeric',hour:'2-digit',minute:'2-digit'
  }):'Waktu belum terbaca';
}

export function sincePrompt(prompt:string){
  const day=prompt.match(/\b(?:sejak\s+)?(hari ini|kemarin)\b/i)?.[1]?.toLowerCase();
  const time=prompt.match(/\b(?:sejak|mulai|setelah)\s+(?:jam|pukul)\s+([01]?\d|2[0-3])(?:[.:]([0-5]\d))?\b/i);
  if(!day&&!time)return '';
  const d=new Date();
  if(day==='kemarin')d.setDate(d.getDate()-1);
  const hour=time?.[1]||'0',minute=time?.[2]||'0';
  const pad=(n:string|number)=>String(n).padStart(2,'0');
  return d.getFullYear()+'-'+pad(d.getMonth()+1)+'-'+pad(d.getDate())+'T'+pad(hour)+':'+pad(minute);
}

function category(line:string):Category{
  if(/\b(?:tidak setuju|kurang setuju|tidak sepakat|menolak|ditolak|sanggah|keberatan|berbeda pendapat|disagree)\b/i.test(line))return 'difference';
  if(/\b(?:mohon|tolong|harus|ditunggu|butuh konfirmasi|perlu konfirmasi|minta|harap|bantu|please|need your|jangan lupa)\b/i.test(line))return 'task';
  if(/\?|\b(?:apakah|bagaimana|gimana|berapa|kapan|bolehkah|bisakah|adakah|siapa)\b/i.test(line))return 'question';
  if(/\b(?:belum|tidak|batal|jangan|tanpa)\s+(?:jadi\s+)?(?:disetujui|disepakati|diputuskan|dikonfirmasi|diundur|dimajukan|ditunda|dipindah|digeser|dibatalkan|sepakat|setuju)\b/i.test(line))return 'update';
  if(/\b(?:diundur|dimajukan|reschedule|dijadwalkan ulang|dipindah|digeser|jadwal berubah|dibatalkan|ditunda|ganti jadwal)\b/i.test(line))return 'change';
  if(/\b(?:setuju|disetujui|disepakati|sepakat|diputuskan|keputusannya|dikonfirmasi|approved|confirmed)\b/i.test(line))return 'decision';
  return 'update';
}

function extract(body:string){
  // Do not use quoted replies as new requests from the current sender.
  const fresh=body.split(/^(?:On .{1,300} wrote:|Pada .{1,300} menulis:|[- ]+Original Message[- ]+)\s*$/im,1)[0]
    .replace(/^[ \t]*>.*$/gm,'').trim();
  const lines=fresh.split(/\n+|(?<=[?!;.])\s+/).map(line=>line.trim()).filter(Boolean);
  const items=lines.map(line=>({line,kind:category(line)}));
  const due=lines.find(line=>/\b(?:maksimal|paling lambat|batas|tenggat|deadline|sebelum|besok|hari ini|lusa|jatuh tempo|pukul|jam|due by)\b|\b\d{1,2}[:.]\d{2}\s*(?:wib|wita|wit)\b/i.test(line))||'';
  const selected=items.find(t=>t.kind==='task'||t.kind==='question')
    ||items.find(t=>t.kind!=='update')||items[0];
  const kind=selected?.kind||'update';
  const preview=shorten(selected?.line||due||'');
  const requests=items.filter(t=>t.kind==='question'||t.kind==='task');
  const highlights=new Map<Category,string>();
  for(const {line,kind} of items){
    if(kind==='update')continue;
    const previous=highlights.get(kind);
    highlights.set(kind,shorten(previous?previous+' '+line:line));
  }
  return {kind,preview,due:shorten(due),asks:requests.length>0,
    requestText:requests.map(t=>t.line).join('\n'),highlights,
    urgent:/\b(?:mendesak|darurat|urgent|hari ini|segera|asap)\b/i.test(fresh)};
}

function prepare(item:Mail,index:number){
  const mail={...item,from:plain(item.from),to:plain(item.to),subject:plain(item.subject),
    body:plain(item.body),attachments:item.attachments.map(plain),origin:plain(item.origin)};
  const isMail=mail.source==='Email';
  const senders=isMail?addresses(mail.from):[mail.from.trim()].filter(Boolean);
  const recipients=isMail?addresses(mail.to):[];
  const participants=[...new Set([...senders,...recipients])].sort();
  const subject=normalized(mail.subject.replace(/^(?:(?:re|aw|balas)\s*:\s*)+/i,''));
  const timestamp=mail.time?Date.parse(mail.time):NaN;
  // Grouping is a local approximation. Never merge separate WA exports by name.
  const thread=isMail?subject&&senders.length===1&&recipients.length
    ?JSON.stringify(['Email',participants,subject]):'unthreaded:'+index
    :JSON.stringify(['WhatsApp',mail.origin||index]);
  const analysis=extract(mail.body);
  return {...mail,...analysis,index,thread,participants,recipients,
    fromId:senders.length===1?senders[0]:'',
    priorityId:senders.length===1?JSON.stringify([mail.source,senders[0],isMail?'':mail.origin]):'',
    unsafeName:untrustedDirection.test(item.from+item.to),
    timestamp:Number.isFinite(timestamp)?timestamp:undefined};
}
export type Message=ReturnType<typeof prepare>;
export function readMailbox(rows:Mail[]){
  return rows.map(prepare);
}
export const isOwn=(m:Message,owner:Owner)=>!!m.fromId&&m.fromId===(m.source==='Email'?owner.email:owner.whatsapp);

export function contacts(rows:Message[]){
  const whatsapp=new Set<string>(),email=new Set<string>(),priority=new Map<string,string>();
  const chats=new Map<string,Set<string>>();
  for(const row of rows){
    if(row.source==='WhatsApp'){
      if(row.fromId)whatsapp.add(row.fromId);
      if(!chats.has(row.origin))chats.set(row.origin,new Set());
      if(row.fromId)chats.get(row.origin)?.add(row.fromId);
    }else{
      row.participants.forEach(address=>email.add(address));
    }
    if(row.priorityId)priority.set(row.priorityId,row.fromId+' · '+(row.source==='Email'?'Email':row.origin));
  }
  const sorted=(s:Set<string>)=>[...s].sort((a,b)=>a.localeCompare(b,'id-ID'));
  return {whatsapp:sorted(whatsapp),email:sorted(email),priority:[...priority],chats};
}

export type InboxFilters={
  channel:Channel;
  query:string;
  since:string;
  priority:string;
  onlyPriority:boolean;
  origin:string;
  owner:Owner;
  link:Link|null;
};
export type WaitKind='mine'|'theirs'|'unclear';

export function summarizeInbox(rows:Message[],filters:InboxFilters){
  const {owner,priority,channel,link,query,onlyPriority}=filters;
  const since=Date.parse(filters.since);
  const needle=normalized(query);
  const scoped=rows.filter(m=>{
    if(filters.origin&&m.origin!==filters.origin)return false;
    if(channel==='linked'){
      if(!link)return false;
      if(m.source==='Email'?!m.participants.includes(link.email):m.fromId!==link.whatsapp||m.origin!==link.origin)return false;
    }else if(channel!=='all'&&m.source!==channel)return false;
    if(onlyPriority&&priority&&m.priorityId!==priority)return false;
    return !needle||normalized([m.from,m.to,m.subject,m.body,m.origin,...m.attachments].join(' ')).includes(needle);
  });
  const undated=scoped.filter(m=>m.timestamp===undefined).length;
  const visible=scoped.filter(m=>!Number.isFinite(since)||m.timestamp!==undefined&&m.timestamp>=since)
    .sort((a,b)=>(b.timestamp??0)-(a.timestamp??0)||b.index-a.index);
  const included=new Set(visible.map(m=>m.index));
  const incoming=visible.filter(m=>!isOwn(m,owner));
  const assigned=new Set(incoming.filter(m=>{
    if(!m.asks)return false;
    if(m.source==='Email')return !!owner.email&&m.recipients.length===1&&m.recipients[0]===owner.email;
    if(!owner.whatsapp)return false;
    const body=' '+normalized(m.requestText).replace(/[^\p{L}\p{N}]+/gu,' ')+' ';
    const name=normalized(owner.whatsapp).replace(/[^\p{L}\p{N}]+/gu,' ').trim();
    return name.length>1&&body.includes(' '+name+' ');
  }).map(m=>m.index));
  const ranking=(m:Message)=>(priority&&m.priorityId===priority?32:0)+(assigned.has(m.index)?16:0)+(m.urgent?8:0)+(m.asks?4:0)+(m.due?2:0)+(m.kind!=='update'?1:0);
  // Keep counts, waiting state and drafts on the original message. Only the digest
  // can show the same source in more than one section.
  const digest=[...incoming].sort((a,b)=>ranking(b)-ranking(a)).flatMap(m=>{
    if(!m.highlights.size)return [m];
    const entries=[...m.highlights];
    const separateDue=m.due&&!entries.some(([,text])=>text.includes(m.due));
    return entries.map(([kind,preview])=>({...m,kind,preview,
      due:separateDue&&kind===m.kind?m.due:''}));
  });
  const waiting:{mail:Message;status:WaitKind;reason:string}[]=[];
  const threads=new Map<string,Message[]>();
  // Use the full thread for reply detection, even when a filter hides the answer.
  for(const m of rows){
    if(!threads.has(m.thread))threads.set(m.thread,[]);
    threads.get(m.thread)?.push(m);
  }
  for(const thread of threads.values()){
    const count=new Set(thread.flatMap(m=>m.participants)).size;
    const group=count>2;
    const hasUnknown=thread.some(m=>m.timestamp===undefined||!m.fromId);
    const profile=thread[0].source==='Email'?owner.email:owner.whatsapp;
    const identityKnown=profile&&thread.some(m=>m.participants.includes(profile));
    if(group||count<2||hasUnknown||!identityKnown||thread[0].thread.startsWith('unthreaded:')){
      for(const m of thread){
        if(!m.asks||!included.has(m.index))continue;
        const reason=group?'Beberapa peserta':hasUnknown?'Identitas atau waktu tidak lengkap':
          !identityKnown?'Pilih identitasmu di percakapan ini':count<2?'Hanya satu pengirim diketahui':'Utas email belum teridentifikasi';
        waiting.push({mail:m,status:'unclear',reason});
      }
      continue;
    }
    thread.sort((a,b)=>(b.timestamp??0)-(a.timestamp??0)||b.index-a.index);
    const last=thread[0],mine=isOwn(last,owner);
    const request=thread.find(m=>isOwn(m,owner)!==mine||m.asks);
    if(!request?.asks||!included.has(request.index))continue;
    if(isOwn(request,owner)!==mine&&request.timestamp!==last.timestamp)continue;
    const tied=thread.some(m=>m.timestamp===request.timestamp&&isOwn(m,owner)!==isOwn(request,owner));
    waiting.push({mail:request,status:tied?'unclear':mine?'theirs':'mine',
      reason:tied?'Waktu pesan sama':'Belum terlihat balasan dari pihak lain'});
  }
  waiting.sort((a,b)=>(b.mail.timestamp??0)-(a.mail.timestamp??0));
  return {visible,incoming,digest,undated,waiting,assigned,threads: new Set(visible.map(m=>m.thread)).size};
}

export function draftReply(mail:Message,style:Style){
  const question=mail.asks;
  const topic=mail.kind==='change'?'perubahan jadwal':mail.kind==='decision'?'keputusan tersebut':mail.kind==='difference'?'masukannya':'pesannya';
  if(style==='formal')return question?'Baik, Bapak/Ibu. Mohon waktu untuk memeriksa rinciannya sebelum saya memberi kepastian.':
    'Terima kasih, Bapak/Ibu. Saya sudah menerima informasi ini.';
  if(style==='team')return question?'Terima kasih. Aku cek rinciannya dulu, ya.':
    'Terima kasih atas '+topic+'.';
  return question?'Terima kasih sudah menghubungi kami. Mohon waktu untuk memeriksa detail permintaan Anda.':
    'Terima kasih atas '+topic+'. Informasinya sudah kami terima.';
}

export function reviewReply(rows:Message[],mail:Message,owner:Owner,body:string){
  const alerts:string[]=[];
  const route=mail.source==='Email'?'Email':'WhatsApp';
  if(!mail.fromId||mail.unsafeName)alerts.push('Identitas pengirim perlu diperiksa.');
  if(isOwn(mail,owner))alerts.push('Pesan asal dikirim olehmu. Periksa tujuan balasan.');
  if(!body.trim())alerts.push('Draf kosong.');
  if(mail.source==='Email'){
    if(!owner.email)alerts.push('Pilih alamat emailmu untuk membandingkan domain.');
    else if(owner.email.split('@')[1]!==mail.fromId.split('@')[1])alerts.push('Domain penerima berbeda dari alamatmu.');
    if(mail.recipients.length>1)alerts.push('Email asal diterima beberapa orang. Periksa siapa yang perlu menerima balasan.');
  }else{
    const people=new Set(rows.filter(m=>m.thread===mail.thread).map(m=>m.fromId));
    if(rows.some(m=>m.source==='WhatsApp'&&m.fromId===mail.fromId&&m.origin!==mail.origin))alerts.push('Nama WhatsApp ini juga muncul pada ekspor lain. Periksa nomor penerima di aplikasi asal.');
    if(people.size>2)alerts.push('Percakapan berisi beberapa orang. Periksa apakah balasan untuk grup atau pribadi.');
  }
  const contactName=(m:Message)=>normalized(m.from.split('<')[0]).replace(/["']/g,'');
  const same=contactName(mail);
  if(same&&rows.some(m=>m.source===mail.source&&m.fromId!==mail.fromId&&contactName(m)===same)){
    alerts.push('Ada nama tampilan yang sama dengan identitas lain.');
  }else if(same.length>=4&&rows.some(m=>m.source===mail.source&&m.fromId!==mail.fromId&&
    contactName(m).split(' ')[0]===same.split(' ')[0])){
    alerts.push('Nama depan mirip pengirim lain. Cocokkan alamat atau nomor penerima.');
  }
  if(mail.attachments.length||/\b(terlampir|lampiran|attached)\b/i.test(body))alerts.push('Tidak ada file yang dilampirkan. Periksa versi sebelum berbagi.');
  if(/\b(?:otp|pin|password|token|rekening|rahasia|gaji|ktp|privat|pribadi|nik|sandi)\b|\d{10,}/i.test(body)){
    alerts.push('Mungkin ada informasi pribadi dalam draf.');
  }
  if(rows.some(m=>m.thread===mail.thread&&isOwn(m,owner)&&normalized(m.body)===normalized(body))){
    alerts.push('Draf serupa dengan pesanmu yang sudah ada di utas ini.');
  }
  return {route,target:mail.fromId||'Belum dikenali',alerts};
}
