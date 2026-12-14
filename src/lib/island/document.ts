import type { Doc } from './tools';
export type Format='text'|'summary'|'table'|'excel'|'bars'|'pie'|'diagram';

export function documentFormat(q:string):Format{
  if(/\b(excel|xlsx|spreadsheet)\b/.test(q)&&!/(baca|buka|dari) (file )?(excel|xlsx)/.test(q))return 'excel';
  if(/pie|donat|lingkaran|proporsi|komposisi/.test(q))return 'pie';
  if(/grafik|batang|chart|perbandingan|visualisasi/.test(q))return 'bars';
  if(/diagram|alur|peta konsep/.test(q))return 'diagram';
  if(/ringkas|rangkum|simpul|poin penting|inti(nya)?\b/.test(q))return 'summary';
  if(/tabel/.test(q))return 'table';
  return 'text';
}

function numeric(value:string){
  let v=value.trim().replace(/^rp\.?\s*/i,'').replace(/\s/g,'').replace(/%$/,'');
  if(/^-?\d{1,3}(\.\d{3})+(,\d+)?$/.test(v))v=v.replaceAll('.','');
  if(/^-?\d{1,3}(,\d{3})+(\.\d+)?$/.test(v)&&v.includes('.'))v=v.replaceAll(',','');
  v=v.replace(',','.');
  if(!/^-?\d+(\.\d+)?$/.test(v))return NaN;
  return Number(v);
}

export function table(doc:Doc){
  if(doc.rows.length)return doc.rows;
  const lines=doc.text.split(/\r?\n/).map(s=>s.trim()).filter(Boolean);
  const pairs=lines.map(s=>s.match(/^(.{1,110}?)\s*[:=]\s*(.+)$/));
  if(lines.length>1&&pairs.every(Boolean))return [['Nama','Nilai'],...pairs.map(p=>[p![1],p![2]])];
  return [['Teks'],...lines.map(s=>[s])];
}

export function series(rows:string[][],prompt:string){
  const headers=rows[0]||[],data=rows.slice(1);
  const metrics=headers.map((key,col)=>({key,col})).filter(({col})=>col>0&&data.some(r=>Number.isFinite(numeric(r[col]||''))));
  const match=metrics.find(({key})=>key&&prompt.includes(key.toLowerCase()))||metrics[0];
  if(!match)return null;
  const points=data.map((r,i)=>({label:r[0]||'Baris '+(i+2),value:numeric(r[match.col]||''),raw:r[match.col]}))
    .filter(p=>Number.isFinite(p.value));
  return {key:match.key,points,skipped:data.length-points.length};
}

export function summarize(doc:Doc,prompt:string){
  const data=series(doc.rows,prompt);
  if(data){
    const {key,points,skipped}=data;
    const sorted=[...points].sort((a,b)=>a.value-b.value);
    const lo=sorted[0],hi=sorted[sorted.length-1];
    return [key+' · '+points.length+' nilai terbaca'+(skipped?', '+skipped+' dilewati':'')+'.',
      'Tertinggi di '+hi.label+' ('+hi.raw+'). Terendah di '+lo.label+' ('+lo.raw+').'];
  }
  const lines=(doc.text||doc.rows.map(r=>r.join(' · ')).join('\n')).split(/\n+|(?<=[.!?])\s+/u)
    .map(s=>s.trim()).filter(Boolean);
  const terms=(s:string)=>s.toLowerCase().match(/\p{L}{5,}/gu)||[];
  const freq=new Map<string,number>();
  for(const line of lines)for(const term of new Set(terms(line)))freq.set(term,(freq.get(term)||0)+1);
  return lines.map((line,i)=>({line,i,score:(i===0?2:0)+terms(line).reduce((n,t)=>n+Math.log(freq.get(t)||1),0)/Math.sqrt(line.length)}))
    .sort((a,b)=>b.score-a.score).slice(0,4).sort((a,b)=>a.i-b.i).map(({line})=>line.length>380?line.slice(0,377)+'…':line);
}
