import { dayKey, type Note } from './tools';

export const marker='REVA:order:v1';

export function orderRequest(q:string) {
  return /\b(pesanan|permintaan pelanggan|janji pelanggan|serah terima|delegasi tugas|kapasitas tim|tindak lanjut pelanggan)\b/i.test(q)
    && !/\b(file|dokumen|folder|pdf|excel|xlsx|grafik|diagram)\b/i.test(q);
}

export const labels={
  customer:'Pelanggan',item:'Barang atau jasa',quantity:'Jumlah unit',detail:'Spesifikasi',
  source:'Sumber',price:'Harga per unit (Rp)',contact:'Beri kabar',due:'Serahkan hasil',
  stock:'Stok siap (unit)',capacity:'Kapasitas tim hingga tenggat (unit)',checked:'Terakhir diperiksa',
  assignee:'Penanggung jawab',criteria:'Syarat selesai',acceptance:'Bukti penerimaan tugas',
  contacted:'Bukti sudah memberi kabar',receipt:'Bukti penyerahan hasil',
  pending:'Keputusan khusus pemilik'
};
export type Field=keyof typeof labels;
export type Order=Record<Field,string>;
export type Row={note:Note; order:Order};
export const fields=Object.keys(labels) as Field[];
export const groups:{title:string;items:Field[]}[]=[
  {title:'Permintaan',items:['customer','item','quantity','price','detail','source','contact','due']},
  {title:'Ketersediaan',items:['stock','capacity','checked']},
  {title:'Tanggung jawab',items:['assignee','criteria','acceptance','pending']},
  {title:'Tindak lanjut',items:['contacted','receipt']}
];
export const numeric:Field[]=['quantity','price','stock','capacity'];

export function draft(query=''):Order {
  const o=Object.fromEntries(fields.map(k=>[k,''])) as Order;
  if(!query)return o;
  const text=query.replace(/\s+/g,' ').trim();
  o.customer=text.match(/(?:dari|untuk|atas nama|pelanggan)\s+([^,\d;]+?)(?=[,;\d]| (?:sebanyak|minta|pesan|berupa|jumlah)\b|$)/i)?.[1]?.trim()||'';
  const qty=text.match(/(?:^|\s)(\d{1,7})\s*(?:pcs|unit|buah|kotak|paket)\s+([^,;]+)/i);
  if(qty){o.quantity=qty[1];o.item=qty[2]}
  o.source=text.slice(0,400);
  o.detail=text.match(/\b(?:spesifikasi|detail|rincian)\s*[:,-]?\s+(.+)/i)?.[1]||'';
  return o;
}

export function decode(notes:Note[]):Row[] {
  const result:Row[]=[];
  for(const note of notes){
    if(note.link!==marker || note.day) continue;
    try {
      const order=JSON.parse(note.text);
      if(order && fields.every(key=>typeof order[key]==='string')){
        result.push({note,order});
      }
    } catch { /* Never overwrite a malformed record. */ }
  }
  return result;
}

const missing:Partial<Record<Field,string>>={
  customer:'Siapa pemesannya?',item:'Apa yang dipesan?',quantity:'Berapa unit?',detail:'Apa spesifikasinya?',
  source:'Dari mana permintaannya?',contact:'Kapan perlu memberi kabar?',due:'Kapan hasil harus diserahkan?'
};
export function questions(o:Order){
  return fields.flatMap(k=>!o[k].trim()&&missing[k] ? [missing[k]]:[]);
}

export function validate(o:Order){
  if(!o.customer.trim() || !o.item.trim())return 'Lengkapi pelanggan serta barang atau jasa.';
  for(const k of numeric){
    if(o[k] && (!/^\d{1,12}$/.test(o[k]) || (k==='quantity'&&Number(o[k])<1)))
      return labels[k]+' perlu bilangan bulat'+(k==='quantity'?' positif':'')+'.';
  }
  if(o.checked>dayKey(new Date()))return 'Tanggal pemeriksaan belum tiba.';
  if(o.acceptance.trim() && (!o.assignee.trim()||!o.criteria.trim()))return 'Lengkapi penerima tugas dan syarat selesai.';
  if(o.receipt.trim() && questions(o).length)return 'Lengkapi rincian pesanan sebelum mencatat bukti penyerahan.';
  if(JSON.stringify(o).length>16_000)return 'Ringkas isi pesanan sebelum menyimpan.';
  return '';
}

export function total(o:Order){
  return o.quantity && o.price && /^\d{1,12}$/.test(o.quantity) && /^\d{1,12}$/.test(o.price)
    ? 'Rp'+(BigInt(o.quantity)*BigInt(o.price)).toLocaleString('id-ID') : '';
}

export function localStamp(date:Date) {
  return dayKey(date)+'T'+String(date.getHours()).padStart(2,'0')+':'+String(date.getMinutes()).padStart(2,'0');
}

export function time(value:string) {
  if(!value)return 'Belum dijadwalkan';
  return new Date(value).toLocaleString('id-ID',{day:'numeric',month:'short',year:'numeric',hour:'2-digit',minute:'2-digit'});
}

export function next(o:Order) {
  return [!o.contacted.trim()?o.contact:'',!o.receipt.trim()?o.due:''].filter(Boolean).sort()[0]||'';
}

export function progress(o:Order){
  if(o.receipt.trim())return o.contacted.trim()?'Diserahkan':'Cek kabar';
  if(o.acceptance.trim())return 'Tugas diterima';
  if(o.assignee.trim())return 'Menunggu penerimaan';
  return questions(o).length?'Belum lengkap':'Siap ditinjau';
}

export function assess(o:Order,id:string,rows:Row[],now:Date){
  const warnings:string[]=[];
  if(o.contact && o.due && o.contact>o.due)warnings.push('Waktu memberi kabar melewati penyerahan.');
  if(o.contact && !o.contacted.trim() && o.contact<=localStamp(now))warnings.push('Sudah waktunya memberi kabar.');
  if(o.due && !o.receipt.trim() && o.due<=localStamp(now))warnings.push('Tenggat terlewat tanpa bukti penyerahan.');
  const active=rows.filter(r=>r.note.id!==id&&!r.order.receipt.trim());
  const norm=(s:string)=>s.trim().toLowerCase();
  const related=active.map(r=>r.order).filter(r=>norm(o.item)&&norm(o.item)===norm(r.item));
  const other=related.filter(r=>!r.due||!o.due||r.due<=o.due);
  if (other.length) warnings.push('Pekerjaan lain hingga tenggat untuk barang yang sama · '+other.map(r=>r.customer).join(', ')+'.');
  if(o.assignee.trim() && o.due && active.some(r=>norm(r.order.assignee)===norm(o.assignee)&&r.order.due===o.due))
    warnings.push('Penanggung jawab juga punya tenggat lain di waktu yang sama.');
  if(!o.stock && !o.capacity)return warnings;
  if(!o.checked || o.checked<dayKey(now))warnings.push('Periksa ulang stok dan kapasitas untuk hari ini.');
  if(!o.quantity || !o.due || !o.stock || !o.capacity || other.some(r=>!r.quantity || !r.due)) {
    warnings.push('Jumlah, tenggat, stok atau kapasitas belum lengkap.');
  }else if([...other,o].every(r=>/^\d{1,12}$/.test(r.quantity)) && /^\d{1,12}$/.test(o.stock) && /^\d{1,12}$/.test(o.capacity)){
    const demand=other.reduce((sum,r)=>sum+Number(r.quantity),Number(o.quantity));
    const available=Number(o.stock)+Number(o.capacity);
    warnings.push(demand+' unit diminta hingga tenggat, '+available+' dari stok dan produksi. '+
      (available<demand?'Kurang '+(demand-available)+' unit.':'Perkiraan sisa '+(available-demand)+' unit.'));
  }
  return warnings;
}

// Preserve historical evidence by refusing a silent transfer to a changed task.
export function outdated(before:Order,after:Order) {
  const changed=(keys:Field[])=>keys.some(k=>before[k]!==after[k]);
  const core=changed(['customer','item','detail','quantity','price','due','criteria']);
  const checks:Field[]=[];
  if(core || changed(['assignee']))checks.push('acceptance');
  if(core)checks.push('receipt');
  if(core || changed(['contact']))checks.push('contacted');
  return checks.filter(key=>before[key].trim()&&before[key]===after[key]);
}
