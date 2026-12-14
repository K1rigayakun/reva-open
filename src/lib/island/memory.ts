import type { Note } from './tools';

export const spaces = ['Pribadi','Keluarga','Kerja','Pelanggan'] as const;
export const kinds = ['Preferensi','Keputusan'] as const;
export const relations = ['Terkait','Menggantikan','Berdasarkan','Menunggu'] as const;
export const marker = 'REVA:memory:v1';
export type Space = typeof spaces[number];
export type Edge = { id:string; relation:typeof relations[number] };
export type Data = {
  space:Space; kind:typeof kinds[number]; body:string; topic:string; source:string;
  owner:string; review:string; reason:string; evidence:string; created:number; edges:Edge[]; noteId:string;
};
export type Entry = Data & Pick<Note,'id'|'revision'|'updated'>;

export function memoryRequest(text:string){
  return /\b(?:ingat|ingatan|memori|preferensi|kebiasaan|lupakan|kasus (?:serupa|mirip)|(?:catat|simpan|riwayat|koreksi|ubah|daftar|cari|lihat|lupa|hapus|tampilkan) keputusan|keputusan (?:sebelumnya|terakhir|lama))\b/i.test(text);
}

export function interpret(text:string){
  const q=text.trim().replace(/^(?:(?:tolong|coba|reva|hey|hai|aku mau|saya mau|kamu)[,\s]+)+/i,'');
  const mentioned=spaces.filter(s=>new RegExp('\\b'+s+'\\b','i').test(q));
  const space=mentioned.length===1?mentioned[0]:null;
  const create=q.endsWith('?')?null:q.match(/^(?:ingat(?:\s+(?:ini|bahwa|kalau))?|(?:catat|simpan|tambah|buat)(?:kan)?\s+(?:ingatan|memori|keputusan|preferensi|kebiasaan))\b[\s,:-]*(.*)$/is);
  const body=(create?.[1]||'').replace(/^(?:preferensi|kebiasaan|keputusan)\b\s*[:,-]?\s*/i,'');
  const query=q.replace(/\b(?:apa|yang|kamu|saya|dulu|pernah|buka|daftar|untuk|dari|tentang|terkait|lupakan|lupa|koreksi|ubah|hapus|jelaskan|kenapa|ingat|ingatan|graf|memori|lihat|tampilkan|cari|riwayat|sebelumnya|terakhir|kasus|serupa|mirip|keputusan|lama|preferensi|kebiasaan|pribadi|keluarga|kerja|pelanggan)\b/gi,' ').replace(/[?!,.:]+/g,' ').replace(/\s+/g,' ').trim();
  const decision=/\b(?:keputusan|kasus serupa|kasus mirip)\b/i.test(q);
  return {space,create:!!create,body,decision,query:create?'':query};
}
export function freshMemory(space:Space, decision=false, body=''):Data{
  return {space,kind:decision?'Keputusan':'Preferensi',body,topic:'',source:'Masukan pemilik',
    owner:'',review:'',reason:'',evidence:'',created:Date.now(),edges:[],noteId:''};
}
export function readMemory(row:Note):Entry[]{
  if(row?.link!==marker||row.day)return [];
  try{
    const data=JSON.parse(row.text);
    if(!spaces.includes(data.space)||!kinds.includes(data.kind)
      ||!['topic','body','reason','evidence','owner','review','source'].every(k=>typeof data[k]==='string')
      ||!data.body.trim()||!Number.isSafeInteger(data.created)||!Array.isArray(data.edges)
      ||!data.edges.every((edge:Edge)=>edge && typeof edge.id==='string' && relations.includes(edge.relation)))return [];
    return [{...data,noteId:typeof data.noteId==='string'?data.noteId:'',id:row.id,revision:row.revision,updated:row.updated}];
  }catch{return []}
}
function tokens(text:string){
  return [...new Set(text.toLowerCase().match(/[\p{L}\d]+/gu)||[])].filter(x=>
    !/^(yang|agar|saat|ada|dan|saya|kita|ini|untuk|pada|kasus|seperti|dari|pak|ibu|dengan|sudah|bisa|ingin|baru|kemarin|lalu)$/.test(x));
}
export function rankCases(entries:Entry[],space:Space|null,query:string,decisions:boolean){
  const words=tokens(query);
  const local=entries.filter(n=>n.space===space);
  const replaced=new Set(local.flatMap(n=>n.edges.filter(e=>e.relation==='Menggantikan').map(e=>e.id)));
  return local.filter(n=>!decisions||n.kind==='Keputusan').map(n=>{
    const index=tokens([n.topic,n.body,n.reason,n.evidence,n.owner,n.source].join(' '));
    const common=words.filter(t=>index.includes(t));
    const score=common.length;
    const different=words.filter(t=>!common.includes(t));
    return {n,common,different,score,old:replaced.has(n.id)};
  }).filter(m=>!words.length||m.score>0)
    .sort((a,b)=>Number(a.old)-Number(b.old)||b.score-a.score||b.n.updated-a.n.updated);
}
export function links(entries:Entry[],current:Entry){
  const nodes=entries.filter(n=>n.space===current.space&&n.id!==current.id);
  const direct=current.edges.flatMap(e=>nodes.filter(n=>n.id===e.id)
    .map(n=>({entry:n,relation:e.relation,reverse:false})));
  const back=nodes.flatMap(n=>n.edges.filter(e=>e.id===current.id)
    .map(e=>({entry:n,relation:e.relation,reverse:true})));
  return [...direct,...back];
}
