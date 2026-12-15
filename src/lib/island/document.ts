import type { Doc } from './tools';

export type Format='text'|'summary'|'table'|'excel'|'bars'|'pie'|'diagram'|'line'|'flow'|'timeline'|'compare'|'edit'|'checks'|'note';

export function compareDocument(q:string){
  if(/\b(?:versi|penawaran)\s+lama\s+(?:dan|dengan|vs)\s+(?:yang\s+)?baru|\bcocokkan\b.*\b(?:barang|pesanan|pengiriman|penerimaan)\b/i.test(q))return true;
  return /\b(?:bandingkan|perbedaan|beda(?:nya)?|banding)\b.*\b(?:versi|dokumen|berkas|file|penawaran|lampiran|pesanan|pengiriman)\b/i.test(q)
    &&!/\b(?:antarperiode|pemasok|supplier|periode|kinerja|penjualan|pengeluaran|pendapatan|laba|kanal|stok)\b/i.test(q);
}

function noteDocument(q:string){
  return /(?:kaitkan|tautkan|hubungkan)\s+(?:dokumen|berkas|file)|(?:catat|siapkan|catatkan)\s+pengeluaran\s+(?:dari|berdasarkan)/i.test(q);
}

function editDocument(q:string){
  if(/\b(?:ubah|ganti)\b.*\b(?:jadi|menjadi|ke|sebagai)\s+(?:excel|xlsx|spreadsheet|teks|tabel|diagram|grafik|pie|ringkasan|chart|batang|garis)\b/i.test(q))return false;
  return /\b(?:ubah|ganti|revisi|koreksi|sunting|edit)\s+(?:(?:isi\s+)?sel\s+|[a-z]{1,2}\d+\b|["“]|teks|angka|isi)|\b(?:sunting|edit|revisi|koreksi)\s+dokumen/i.test(q);
}

const analysis=/tagihan|invoice|faktur|ganda|rangkap|duplikat|arus kas|cash ?flow|stok|persediaan|restok|pemasok|supplier|profil pelanggan|segmen|pelanggan baru|pelanggan kembali|kanal|reimburse|penggantian biaya|pribadi|pengeluaran|kuitansi|nota belanja|batas|ambang|melebihi|di atas|di bawah|lebih dari|kurang dari|performa|kinerja|kenaikan|penurunan|pertumbuhan|tren|perubahan|antarperiode|pembayaran|selisih/;
export function contextualDocument(q:string){
  return noteDocument(q)||compareDocument(q)||editDocument(q)||analysis.test(q)||/garis|lini masa|linimasa|kronologi|timeline|halaman|slide|prosedur|sel [a-z]+\d+|tenggat|kewajiban|lampiran/.test(q);
}

export function documentFormat(input:string):Format{
  const q=input.toLowerCase();
  if(noteDocument(q))return 'note';
  if(compareDocument(q))return 'compare';
  if(editDocument(q))return 'edit';
  if(/\b(?:garis waktu|lini ?masa|kronologi|timeline)\b/.test(q))return 'timeline';
  if(/\b(?:alur|prosedur|flowchart)\b/.test(q))return 'flow';
  if(/\b(garis|line chart)\b/.test(q))return 'line';
  if(/\b(?:pie|donat|lingkaran|proporsi|komposisi)\b/.test(q))return 'pie';
  if(/grafik|batang|chart|visualisasi/.test(q))return 'bars';
  if(/diagram|peta konsep/.test(q))return 'diagram';
  if(/ringkas|rangkum|simpul|poin penting|inti(nya)?\b|tenggat|kewajiban/.test(q))return 'summary';
  if(/\b(?:jadikan|ubah|konversi|simpan|buat|ekspor|export|ke|dalam|jadi|sebagai|format)\b.*\b(excel|xlsx|spreadsheet)\b|^(?:tolong )?(excel|xlsx|spreadsheet)[.?! ]*$/.test(q))return 'excel';
  if(/tampilkan tabel|bentuk tabel|sebagai tabel|jadi tabel/.test(q))return 'table';
  if(analysis.test(q)&&!/^\s*(?:tolong )?(buka|tampilkan|lihat|cari)\w* (?:dokumen|file|berkas)\b/.test(q))return 'checks';
  if(/perbandingan/.test(q))return 'bars';
  if(/tabel|\bsel [a-z]{1,2}\d+/.test(q))return 'table';
  return 'text';
}

export function numeric(value=''){
  let v=value.trim().replace(/^rp\.?\s*/i,'').replace(/\s*%$/,'');
  if(/^-?\d{1,3}(?:[ \u00a0]\d{3})+(?:,\d+)?$/.test(v))v=v.replace(/\s/g,'');
  if(/^-?\d{1,3}(\.\d{3})+(,\d+)?$/.test(v))v=v.replaceAll('.','');
  if(/^-?\d{1,3}(,\d{3})+\.\d+$/.test(v))v=v.replaceAll(',','');
  v=v.replace(',','.');
  if(!/^-?\d+(\.\d+)?$/.test(v)||!Number.isFinite(Number(v))||Math.abs(Number(v))>Number.MAX_SAFE_INTEGER)return NaN;
  return Number(v);
}

type Details={readAt?:number;pageCount?:number;pagesScanned?:number;pageLines?:[number,number][];slideCount?:number;sheetCount?:number;blankPages?:number[]};
export function docInfo(doc:Doc):Details{
  return (doc as Doc & { details?:Details }).details||{};
}

export function coverage(doc:Doc){
  const info=docInfo(doc);
  if(info.pageCount)return (info.pagesScanned!==undefined&&info.pagesScanned<info.pageCount?info.pagesScanned+' dari ':'')+info.pageCount+' halaman PDF';
  if(info.slideCount)return (info.slideCount>60?'60 dari ':'')+info.slideCount+' slide';
  if(info.sheetCount)return '1 dari '+info.sheetCount+' lembar · '+doc.rows.length+' baris';
  return doc.rows.length?doc.rows.length+' baris termasuk judul':doc.text.length+' karakter';
}

export function table(doc:Doc){
  if(doc.rows.length)return doc.rows;
  const lines=doc.text.split(/\r?\n/).map(s=>s.trim()).filter(Boolean);
  const pairs=lines.map(s=>s.match(/^(.{1,110}?)\s*[:=]\s*(.+)$/));
  if(lines.length>1&&pairs.every(Boolean))return [['Nama','Nilai'],...pairs.map(p=>[p![1],p![2]])];
  return [['Teks'],...lines.map(s=>[s])];
}

export function colName(col:number):string{
  return (col>=26?colName(Math.floor(col/26)-1):'')+String.fromCharCode(65+col%26);
}

export function metrics(rows:string[][]){
  return (rows[0]||[]).map((key,col)=>({key:key.trim()||colName(col),col}))
    .filter(({col})=>rows.some((r,i)=>i>0&&Number.isFinite(numeric(r[col]))));
}

export type Row={cells:string[];line:number};
export function filterRows(rows:string[][],filter=''):Row[]{
  const q=filter.trim().toLowerCase();
  return rows.slice(1).map((cells,i)=>({cells,line:i+2}))
    .filter(({cells})=>!q||cells.some(cell=>cell.toLowerCase().includes(q)));
}

export function requestedMetric(keys:ReturnType<typeof metrics>,prompt:string){
  const terms=' '+prompt.toLowerCase().replace(/[^\p{L}\d]+/gu,' ')+' ';
  return keys.filter(m=>terms.includes(' '+m.key.toLowerCase().replace(/[^\p{L}\d]+/gu,' ')+' '))
    .sort((a,b)=>b.key.length-a.key.length)[0];
}

export function series(rows:string[][],prompt:string,items=filterRows(rows),column?:number){
  const keys=metrics(rows);
  const named=requestedMetric(keys,prompt);
  const match=keys.find(m=>m.col===column)||named||keys.find(m=>m.col>0&&!/^(no|nomor|id|kode|tahun|bulan|(?:durasi|lama periode|panjang periode|periode|jumlah) (?:dalam )?hari)$/i.test(m.key))||keys[0];
  if(!match)return null;
  const labelCol=match.col===0?1:0;
  const points=items.map(({cells,line})=>({label:cells[labelCol]||'Baris '+line,value:numeric(cells[match.col]),raw:cells[match.col],line}))
    .filter(p=>Number.isFinite(p.value));
  return {key:match.key,col:match.col,points,skipped:items.length-points.length};
}

export function textLines(doc:Doc){
  const details=docInfo(doc);
  const starts=new Map(details.pageLines);
  let page='';
  return doc.text.split(/\r?\n/).map((s,i)=>{
    // Only the reader knows the PDF boundaries. A heading copied into a page
    // or typed in a plain text file must not change subsequent citations.
    const pdf=starts.get(i+1);
    const heading=pdf?'Hal. '+pdf:details.slideCount?'Slide '+(i+1):'';
    const prefix=heading+' · ';
    if(heading)page=heading;
    const line=(heading&&s.startsWith(prefix)?s.slice(prefix.length):s).trim();
    return {line,source:page||'Baris '+(i+1),number:i+1};
  }).filter(item=>item.line);
}

export function summarize(doc:Doc,prompt:string,items=filterRows(doc.rows)){
  const section=prompt.match(/\b(?:halaman|hal\.?|slide)\s*(\d+)\b/i)?.[1];
  const data=section?null:series(doc.rows,prompt,items);
  const notes:string[]=[];
  if(data?.points.length){
    const {key,points,skipped,col}=data;
    const sorted=[...points].sort((a,b)=>a.value-b.value);
    const lo=sorted[0],hi=sorted[sorted.length-1],column=colName(col);
    notes.push(key+' · '+points.length+' nilai terbaca'+(skipped?', '+skipped+' dilewati':'')+'.',
      'Tertinggi di '+hi.label+' ('+hi.raw+', '+column+hi.line+'). Terendah di '+lo.label+' ('+lo.raw+', '+column+lo.line+').');
  }
  const lines=doc.text?textLines(doc)
    .filter(item=>!section||item.source==='Hal. '+section||item.source==='Slide '+section)
    .flatMap(({line,source})=>line.split(/(?<!\b(?:Hal|Rp|No|PT|Jl|dll|Dr|Prof|Sdr|CV|Ltd|Tbk)\.)(?<=[.!?])\s+(?=[A-Z\d])/iu).map(sentence=>({line:sentence,source})))
    :section?[]:items.map(({cells,line})=>({
      source:'A'+line+(cells.length>1?':'+colName(cells.length-1)+line:''),
      line:cells.flatMap((value,i)=>value.trim()?[(doc.rows[0]?.[i]||colName(i))+' '+value]:[]).join(' · ')
    }));
  const terms=(s:string)=>s.toLowerCase().match(/\p{L}{4,}/gu)||[];
  const freq=new Map<string,number>();
  const query=new Set(terms(prompt));
  for(const {line} of lines)for(const term of new Set(terms(line)))freq.set(term,(freq.get(term)||0)+1);
  const ranked=lines.map(({line,source},i)=>{
    const critical=/\b(wajib|harus|jatuh tempo|batas|paling lambat|tenggat|disetujui|keputusan|denda|deadline|pasal|total|rp\.?\s*\d|persetujuan)/i.test(line);
    const decision=/\b(?:butuh|menunggu|perlu|memerlukan|mohon)\s+(?:keputusan|persetujuan|konfirmasi)\b/i.test(line);
    const deadline=/\b(?:sebelum|jatuh tempo|paling lambat|tenggat|batas akhir|deadline)\b/i.test(line);
    const amount=/\b(?:total|harga|biaya)\b.*\d|\brp\.?\s*\d/i.test(line);
    const score=(i===0?1:0)+(critical?4:0)+terms(line).reduce((n,t)=>n+(query.has(t)?5:0)+Math.log(freq.get(t)||1),0)/Math.sqrt(Math.max(1,line.length));
    return {line,source,i,score,decision,deadline,amount};
  });
  const limit=/lengkap|detail|rinci/i.test(prompt)?10:/singkat|bos/i.test(prompt)?3:6;
  ranked.sort((a,b)=>b.score-a.score);
  const selected=new Set<typeof ranked[number]>();
  if(!data?.points.length){
    for(const flag of ['decision','deadline','amount'] as const){
      const match=ranked.find(item=>item[flag]);
      if(match)selected.add(match);
    }
  }
  for(const item of ranked){
    if(selected.size>=limit-notes.length)break;
    selected.add(item);
  }
  notes.push(...[...selected].sort((a,b)=>a.i-b.i)
    .map(({line,source})=>source+' · '+(line.length>380?line.slice(0,377)+'…':line)));
  return notes;
}
