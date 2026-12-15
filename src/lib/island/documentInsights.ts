import type { Doc } from './tools';
import { colName, coverage, docInfo, numeric, series, textLines, type Row } from './document';

const fmt=new Intl.NumberFormat('id-ID',{maximumFractionDigits:3});
export const amount=(v:number)=>Number.isFinite(v)?fmt.format(v):'—';
const key=(s:string)=>s.trim().toLowerCase().replace(/[_./()-]+/g,' ').replace(/\s+/g,' ').trim();
const number=(cells:string[],i:number)=>cells[i]?.includes('%')?NaN:numeric(cells[i]);
const lower=(cells:string[],i:number)=>key(cells[i]||'');
const cite=(line:number)=>'Baris '+line;
const finite=Number.isFinite;
type Report={title:string;summary:string;headers:string[];results:string[][];notice?:string};
const incomplete=(title:string,fields:string):Report=>({
  title,summary:'Perlu '+fields+'.',headers:[],results:[]
});

function supplierReport(headers:string[],items:Row[]):Report{
  const name=headers.findIndex(s=>/^(nama )?(supplier|vendor|pemasok|penjual)$/.test(s));
  const total=headers.findIndex(s=>/^(harga total|total biaya|total akhir|grand total|biaya total|total)$/.test(s));
  const price=headers.findIndex(s=>/^(harga|harga satuan|harga unit|unit price|price)$/.test(s));
  const qty=headers.findIndex(s=>/^(jumlah|qty|kuantitas|quantity)$/.test(s));
  const delivery=headers.findIndex(s=>/ongkir|biaya kirim|ongkos kirim/.test(s));
  const terms=headers.findIndex(s=>/syarat|ketentuan|termin|terms/.test(s));
  const days=headers.findIndex(s=>/^(estimasi|lama|waktu|jadwal|tanggal) (pengiriman|kirim)|lead time|hari kirim/.test(s));
  const title='Perbandingan pemasok';
  if(name<0||total<0&&(price<0||qty<0||delivery<0))return incomplete(title,'kolom Pemasok dan Total, atau Harga, Qty serta Ongkir');
  const rows=items.map(({cells,line})=>{
    const cost=total>=0?number(cells,total):number(cells,price)*number(cells,qty)+number(cells,delivery);
    return {cost,values:[cells[name]||'Tanpa nama',amount(cost),cells[days]||'—',cells[terms]||'—',cite(line)]};
  }).sort((a,b)=>(finite(a.cost)?a.cost:Infinity)-(finite(b.cost)?b.cost:Infinity));
  return {title,summary:total>=0?'Urutan menurut total yang tertera.':'Subtotal per baris dari harga × jumlah ditambah ongkir.',
    headers:['Pemasok','Biaya','Pengiriman','Syarat','Sumber'],results:rows.map(r=>r.values),
    notice:'Samakan mata uang, jumlah, pajak dan spesifikasi sebelum memilih.'};
}

function invoices(headers:string[],items:Row[]):Report{
  const named=headers.findIndex(h=>/^(no |nomor |id |kode )(tagihan|invoice|faktur)$|^(tagihan|invoice|faktur) (no|id|number)$/.test(h));
  const id=named>=0?named:headers.findIndex(h=>/^(invoice|faktur)$/.test(h));
  const billed=headers.findIndex((h,i)=>i!==id&&/^(total|jumlah|nilai|nominal|amount|tagihan|harga|biaya)( tagihan| invoice| faktur)?$/.test(h));
  const paid=headers.findIndex(h=>/^(pembayaran|dibayar|bayar|paid|sudah dibayar|jumlah dibayar|terbayar|total bayar|nilai bayar)$/.test(h));
  const vendor=headers.findIndex(h=>/^(nama )?(pemasok|vendor|supplier)$/.test(h));
  const title='Pemeriksaan tagihan';
  if(id<0)return incomplete(title,'kolom Nomor faktur atau ID tagihan beserta nilai tagihan');
  const groups=new Map<string,Row[]>();
  const results:string[][]=[];
  for(const item of items){
    const {cells,line}=item;
    const code=cells[id]?.trim();
    if(!code){results.push(['—','Nomor kosong',cite(line)]);continue}
    const k=JSON.stringify([lower(cells,vendor),code.toLowerCase()]);
    if(!groups.has(k))groups.set(k,[]);
    groups.get(k)?.push(item);
    if(paid>=0&&billed>=0&&id!==billed){
      const due=number(cells,billed),received=number(cells,paid);
      const delta=Math.round((received-due)*100)/100;
      if(!finite(delta))results.push([code,'Nilai atau pembayaran belum terbaca',cite(line)]);
      else if(delta!==0)results.push([code,(delta<0?'Kurang ':'Lebih ')+amount(Math.abs(delta)),cite(line)]);
    }
  }
  for(const group of groups.values()){
    if(group.length<2)continue;
    const first=group[0].cells;
    const values=new Set(group.map(r=>number(r.cells,billed)).filter(finite));
    const different=billed>=0&&billed!==id&&values.size>1;
    results.push([first[id]+(first[vendor]?' · '+first[vendor]:''),different?'Nomor sama, nilai berbeda':'Nomor berulang',
      'Baris '+group.map(r=>r.line).join(', ')]);
  }
  return {title,summary:results.length?results.length+' temuan untuk diperiksa.':'Tidak ditemukan selisih pada kolom yang bisa diperiksa.',
    headers:['Tagihan','Temuan','Sumber'],results,notice:paid<0||billed<0||id===billed
      ?'Kecocokan nominal belum diperiksa. Tambahkan kolom Nilai tagihan dan Dibayar.'
      :'Nomor yang sama dapat mewakili beberapa item. Periksa rincian sebelum mengambil keputusan.'};
}

const units = new Map<string, [string, number]>([
  ['kg',['mass',1000]],['kilogram',['mass',1000]],['g',['mass',1]],['gram',['mass',1]],
  ['mg',['mass',0.001]],['miligram',['mass',0.001]],['ton',['mass',1_000_000]],
  ['l',['volume',1000]],['liter',['volume',1000]],['litre',['volume',1000]],
  ['ml',['volume',1]],['mililiter',['volume',1]],
  ['pcs',['unit',1]],['buah',['unit',1]],['unit',['unit',1]]
]);

function ratio(have:string,use:string) {
  if(!have||!use)return NaN;
  if(have===use)return 1;
  const from=units.get(have),to=units.get(use);
  return from && to && from[0]===to[0]?from[1]/to[1]:NaN;
}

function stock(headers:string[],items:Row[]):Report{
  const title='Ketahanan stok';
  const name=headers.findIndex(h=>/^(nama )?(produk|barang|item|sku)$/.test(h));
  const stock=headers.findIndex(h=>/^(stok|stock|persediaan|sisa stok)( sekarang| tersisa| awal| akhir)?$/.test(h));
  const rate=headers.findIndex(h=>/^(konsumsi|keluar|pemakaian|penggunaan|terjual|penjualan|kebutuhan|permintaan)( rata rata)?( per)? (hari|harian)$/.test(h));
  const lead=headers.findIndex(h=>/^(lead time|pengadaan|waktu pengadaan|hari pengadaan|lama pengiriman|waktu kirim|hari kirim)( hari)?$/.test(h));
  const shared=headers.findIndex(h=>/^(satuan|unit)$/.test(h));
  const supply=headers.findIndex(h=>/^(satuan|unit) (stok|persediaan|stock)$/.test(h));
  const usage=headers.findIndex(h=>/^(satuan|unit) (pemakaian|penggunaan|konsumsi|keluar|penjualan|kebutuhan|permintaan)( harian)?$/.test(h));
  if(stock<0||rate<0)return incomplete(title,'kolom Stok dan Pemakaian harian');
  const hasUnits=shared>=0||supply>=0||usage>=0;
  const results:string[][]=[];
  let critical=0,unresolved=0;
  for(const {cells,line} of items){
    const quantity=number(cells,stock),use=number(cells,rate),wait=number(cells,lead);
    const from=lower(cells,supply<0?shared:supply);
    const to=lower(cells,usage<0?shared:usage).replace(/ (per )?hari$/,'');
    const scale=hasUnits?ratio(from,to):1;
    const days=quantity>=0&&use>0?quantity*scale/use:NaN;
    let action='Periksa input';
    if(!finite(scale))action=from&&to?'Satuan tidak sebanding':'Lengkapi satuan';
    else if(quantity>=0&&use===0)action='Tidak ada pemakaian';
    else if(finite(days)){
      if(!(wait>=0))action='Waktu pengadaan belum jelas';
      else if(days<=wait){action='Perlu dipesan';critical++}
      else action='Jeda '+amount(days-wait)+' hari';
    }
    if(!finite(scale)||!(quantity>=0)||!(use>=0)||use>0&&!(wait>=0))unresolved++;
    const conversion=finite(scale)&&scale!==1?' · '+amount(quantity)+' '+from+' = '+amount(quantity*scale)+' '+to:'';
    results.push([cells[name]||cells[0]||'—',amount(days),action+conversion,cite(line)]);
  }
  results.sort((a,b)=>Number(b[2].startsWith('Perlu dipesan'))-Number(a[2].startsWith('Perlu dipesan')));
  return {title,summary:critical+' baris mencapai batas pengadaan.'+(unresolved?' '+unresolved+' baris perlu diperiksa.':''),
    results,headers:['Barang','Sisa hari','Perkiraan','Sumber'],
    notice:'Pemakaian harian dianggap tetap dan pengiriman tepat waktu.'+(hasUnits?'':' Satuan stok dan pemakaian diasumsikan sama.')};
}

const quantifier=String.raw`(?:rp\.?\s*)?(-?\d[\d.,]*\d|-?\d)\s*(juta|ribu|jt|rb)?`;
function parseQuantity(match:RegExpMatchArray|null){
  return match?numeric(match[1])*(/juta|jt/i.test(match[2])?1e6:/ribu|rb/i.test(match[2])?1e3:1):NaN;
}
function cash(headers:string[],items:Row[],q:string):Report{
  const title='Skenario arus kas';
  const opening=headers.findIndex(h=>/^saldo awal$/.test(h));
  const income=headers.findIndex(h=>/^(kas masuk|piutang|pemasukan|penerimaan|masuk|pendapatan|tagihan pelanggan)$/.test(h));
  const expense=headers.findIndex(h=>/^(kas keluar|biaya|pengeluaran|keluar|pembayaran wajib)$/.test(h));
  const supplied=parseQuantity(q.match(new RegExp('saldo(?: awal)?[ :=]+'+quantifier,'i')));
  const first=items[0];
  const start=finite(supplied)?supplied:first?number(first.cells,opening):NaN;
  if(!finite(start)||income<0||expense<0)return incomplete(title,'saldo awal, kas masuk dan kas keluar. Sebutkan saldo awal dalam permintaan atau baris pertama');
  const results:string[][]=[];
  let punctual=start,late=start;
  for(const {cells,line} of items){
    const add=number(cells,income),out=number(cells,expense);
    if(!finite(add)||!finite(out)||add<0||out<0)return incomplete(title,'nilai masuk dan keluar tidak negatif di baris '+line+' (tulis 0 jika nihil)');
    punctual+=add-out;late-=out;
    if(Math.max(Math.abs(punctual),Math.abs(late))>Number.MAX_SAFE_INTEGER)return incomplete(title,'angka yang lebih kecil agar perkiraan tetap akurat');
    results.push([cite(line),amount(add),amount(out),amount(punctual),amount(late)]);
  }
  return {title,summary:'Saldo awal '+amount(start)+'. Saldo akhir '+amount(punctual)+' bila tepat waktu atau '+amount(late)+' bila terlambat.',
    headers:['Sumber','Masuk','Keluar','Tepat waktu','Terlambat'],results,
    notice:'Mengikuti urutan baris. Skenario terlambat menunda semua penerimaan hingga sesudah periode yang tampil. Pengeluaran tetap.'};
}

function profiles(headers:string[],items:Row[],q:string):Report{
  const title='Profil pelanggan';
  const fields=headers.map((h,index)=>({h,index})).filter(({h})=>/^(status pelanggan|tipe pelanggan|jenis pelanggan|pelanggan baru|segmen|segmen pelanggan|kanal|channel|sumber|kategori pelanggan|pelanggan kembali)$/.test(h));
  const field=fields.find(({h})=>q.includes(h))||fields[0];
  if(!field)return incomplete(title,'kolom Segmen, Kanal atau Status pelanggan');
  const counts=new Map<string,number>();
  for(const item of items){
    const group=lower(item.cells,field.index)||'tidak diketahui';
    counts.set(group,(counts.get(group)||0)+1);
  }
  return {title,summary:'Distribusi '+field.h+' untuk '+items.length+' baris.',
    headers:['Kelompok','Baris','Bagian'],results:[...counts].sort((a,b)=>b[1]-a[1]).map(([group,n])=>[group,String(n),amount(n/items.length*100)+'%']),
    notice:'Dihitung per baris. Satu pelanggan mungkin muncul lebih dari sekali.'};
}

function expenses(headers:string[],items:Row[]):Report{
  const title='Pengeluaran';
  const category=headers.findIndex(h=>/^(kategori|keperluan|tujuan|jenis|kategori biaya)$/.test(h));
  const account=headers.findIndex(h=>/^(sumber dana|rekening|dibayar oleh|dompet|metode pembayaran|pembayar|sumber pembayaran)$/.test(h));
  const date=headers.findIndex(h=>/^(tanggal|tgl|tanggal transaksi|date)$/.test(h));
  const nominal=headers.findIndex(h=>/^(nominal|total|nilai|biaya|amount|pengeluaran|harga|jumlah)$/.test(h));
  if(nominal<0)return incomplete(title,'kolom Nominal atau Pengeluaran');
  const results=items.map(({cells,line})=>{
    const who=lower(cells,account),use=lower(cells,category);
    const personal=/\b(pribadi|personal)\b/.test(who);
    const business=/\b(usaha|bisnis|kantor|operasional|perusahaan)\b/.test(use);
    const check=!finite(number(cells,nominal))||!cells[date]?'Periksa tanggal dan nominal':
      personal&&business?'Tinjau penggantian':'Periksa kategori';
    return [cells[date]||'—',cells[category]||'—',cells[nominal]||'—',cells[account]||'—',check,cite(line)];
  });
  return {title,summary:'Pengelompokan mengikuti kategori dan sumber dana di berkas.',
    headers:['Tanggal','Kategori','Nominal','Sumber dana','Tinjauan','Asal'],results,
    notice:'Penggantian biaya perlu bukti dan persetujuan pemilik.'};
}

function duration(headers:string[],cells:string[]){
  const days=headers.findIndex(h=>/^(durasi|lama periode|panjang periode|periode|jumlah) (dalam )?hari$/.test(h));
  const start=headers.findIndex(h=>/^(tanggal mulai|awal periode|tanggal awal)$/.test(h));
  const end=headers.findIndex(h=>/^(tanggal selesai|akhir periode|tanggal akhir)$/.test(h));
  const explicit=days>=0?number(cells,days):undefined;
  if(explicit!==undefined&&(!Number.isSafeInteger(explicit)||explicit<=0))return NaN;
  if(start<0&&end<0)return explicit;
  const parse=(s='')=>{
    if(!/^\d{4}-\d{2}-\d{2}$/.test(s))return NaN;
    const utc=Date.parse(s+'T00:00:00Z');
    return finite(utc)&&new Date(utc).toISOString().slice(0,10)===s?utc:NaN;
  };
  const span=(parse(cells[end])-parse(cells[start]))/86_400_000+1;
  return span>0&&(explicit===undefined||explicit===span)?span:NaN;
}

function performance(rows:string[][],items:Row[],q:string,column?:number):Report{
  const title='Perubahan kinerja';
  const data=series(rows,q,items,column);
  if(!data?.points.length)return incomplete(title,'kolom angka yang dapat dibandingkan');
  const {key:metric,points,skipped,col}=data;
  const headers=rows[0].map(key);
  const unit=headers.findIndex(h=>/^(satuan|unit|satuan metrik)$/.test(h));
  const unitSet=new Set(items.map(row=>lower(row.cells,unit)));
  if(unit>=0&&(unitSet.has('')||unitSet.size!==1))
    return incomplete(title,'satu satuan yang konsisten untuk metrik ini');
  if(new Set(points.map(p=>p.raw.includes('%'))).size>1)
    return incomplete(title,'angka dengan format seragam, persentase dan nominal tidak dapat dicampur');
  const comparator=q.match(/(?:di atas|melebihi|lebih dari|di bawah|kurang dari|ambang(?: batas)?|batas|[<>])/i)?.[0];
  const results:string[][]=[];
  const location=(line:number)=>colName(col)+line;
  if(comparator){
    const suffix=q.slice(q.indexOf(comparator)+comparator.length).trim();
    const limit=suffix.match(new RegExp('^'+quantifier,'i'));
    const threshold=parseQuantity(limit);
    if(!finite(threshold))return incomplete('Periksa batas','angka sesudah “di atas” atau “di bawah”');
    if(/^\s*%/.test(suffix.slice(limit?.[0].length))&&!points[0].raw.includes('%')&&!unitSet.has('%'))
      return incomplete('Periksa batas','kolom persentase untuk batas ini');
    const smaller=/bawah|kurang|</.test(comparator);
    for(const p of points){
      if(smaller?p.value<threshold:p.value>threshold){
        results.push([p.label,p.raw,amount(Math.abs(p.value-threshold)),location(p.line)]);
      }
    }
    return {title:'Periksa batas',summary:metric+' '+(smaller?'di bawah ':'di atas ')+amount(threshold)+' · '+results.length+' temuan.',
      headers:['Label','Nilai','Jarak ke batas','Sel'],results,notice:(skipped?skipped+' baris tanpa angka dilewati. ':'')+
        (results.length?'Periksa sel sumber dan bandingkan dengan periode sebelumnya sebelum menindaklanjuti.':'')};
  }
  if(points.length<2)return incomplete(title,'minimal dua baris dengan angka');
  const lengths=new Map(items.map(row=>[row.line,duration(headers,row.cells)]));
  let skippedPairs=0;
  for(const [i,p] of points.entries()){
    if(!i)continue;
    const previous=points[i-1],delta=p.value-previous.value;
    const a=lengths.get(previous.line),b=lengths.get(p.line);
    if(a!==b||Number.isNaN(a)||Number.isNaN(b)){
      const reason=Number.isNaN(a)||Number.isNaN(b)?'Periksa durasi':a+' dan '+b+' hari';
      results.push([previous.label+' → '+p.label,'—',reason,location(previous.line)+' → '+location(p.line)]);
      skippedPairs++;
      continue;
    }
    results.push([previous.label+' → '+p.label,amount(delta),previous.value>0?amount(100*delta/previous.value)+'%':'—',
      location(previous.line)+' → '+location(p.line)]);
  }
  return {title,summary:metric+' menurut urutan data yang terbaca.'+(skipped?' '+skipped+' baris dilewati.':''),
    headers:['Antarbaris','Selisih','Perubahan','Sel'],results,
    notice:(skippedPairs?skippedPairs+' pasangan tidak dibandingkan karena durasi berbeda atau tidak jelas. ':'')+
      (lengths.get(points[0].line)===undefined?'Durasi belum tersedia. Periksa kesetaraan periode. ':'')+
      'Persentase hanya dihitung jika nilai awal positif.'};
}

export function inspectRows(rows:string[][],items:Row[],prompt:string,column?:number):Report{
  const q=prompt.toLowerCase();
  const headers=rows[0].map(key);
  const currencies=headers.findIndex(h=>/^(mata uang|currency|kode mata uang)$/.test(h));
  const mixed=currencies>=0&&new Set(items.map(r=>lower(r.cells,currencies))).size>1;
  if(mixed&&!/profil pelanggan|segmen|pelanggan baru|pelanggan kembali|kanal|stok|persediaan|restok/.test(q)){
    return incomplete('Mata uang berbeda','filter satu mata uang sebelum membandingkan nilai');
  }
  if(!items.length)return incomplete('Analisis','baris yang cocok dengan filter');
  if(/pemasok|supplier|vendor/.test(q))return supplierReport(headers,items);
  if(/invoice|faktur|tagihan|ganda|rangkap|duplikat|pembayaran/.test(q)&&!/arus kas|cash ?flow/.test(q))return invoices(headers,items);
  if(/stok|persediaan|restok/.test(q))return stock(headers,items);
  if(/arus kas|cash ?flow/.test(q))return cash(headers,items,q);
  if(/profil pelanggan|segmen|pelanggan baru|pelanggan kembali|kanal/.test(q))return profiles(headers,items,q);
  if(!/kinerja|perubahan|kenaikan|penurunan|tren|pertumbuhan|selisih|di atas|di bawah|lebih dari|kurang dari|ambang|batas|melebihi/.test(q)
      &&/pengeluaran|reimburse|penggantian biaya|pribadi|kuitansi|nota belanja/.test(q))return expenses(headers,items);
  return performance(rows,items,q,column);
}

function shipments(order:Doc,delivery:Doc):Report{
  const title='Pencocokan barang masuk';
  function index(rows:string[][]){
    const headers=(rows[0]??[]).map(key);
    const id=headers.findIndex(h=>/^(sku|kode barang|kode produk|id produk|item code)$/.test(h));
    const qty=headers.findIndex(h=>/^(qty|jumlah|kuantitas|quantity)( dipesan| diterima| barang)?$/.test(h));
    if(id<0||qty<0)return null;
    const entries=new Map<string,{total:number;lines:number[]}>();
    const invalid:number[]=[];
    rows.slice(1).forEach((row,i)=>{
      const code=row[id]?.trim(),count=number(row,qty);
      if(!code||!finite(count)||count<0){invalid.push(i+2);return}
      const entry=entries.get(code)??{total:0,lines:[]};
      entry.total+=count;
      entry.lines.push(i+2);
      entries.set(code,entry);
    });
    return {entries,invalid};
  }
  const purchase=index(order.rows),actual=index(delivery.rows);
  if(!purchase||!actual)return incomplete(title,'kolom SKU dan Jumlah pada pesanan (berkas pertama) serta penerimaan (berkas kedua)');
  if(order.truncated||delivery.truncated)return incomplete(title,'dua tabel lengkap yang tidak terpotong');
  if(purchase.invalid.length||actual.invalid.length){
    const missing=[purchase.invalid.length?'pesanan baris '+purchase.invalid.join(', '):'',actual.invalid.length?'penerimaan baris '+actual.invalid.join(', '):''];
    return incomplete(title,'SKU dan jumlah nonnegatif pada '+missing.filter(Boolean).join(' dan '));
  }
  const codes=new Set([...purchase.entries.keys(),...actual.entries.keys()]);
  const results:string[][]=[];
  for(const id of codes){
    const a=purchase.entries.get(id),b=actual.entries.get(id);
    const difference=(b?.total??0)-(a?.total??0);
    const status=!a?'Di luar pesanan':!b?'Belum tercatat':Math.abs(difference)<1e-9?'Sesuai':(difference<0?'Kurang ':'Lebih ')+amount(Math.abs(difference));
    results.push([id,amount(a?.total??0),amount(b?.total??0),status,(a?.lines.join(', ')||'—')+' / '+(b?.lines.join(', ')||'—')]);
  }
  return {title,summary:order.name+' (pesanan) dan '+delivery.name+' (diterima).',
    headers:['SKU','Dipesan','Diterima','Hasil','Baris asal'],results,
    notice:'Jumlah dijumlahkan per SKU persis. Pastikan satuan sama dan versi pesanan sudah disetujui.'};
}

export function compareFiles(left:Doc,right:Doc,prompt:string):Report{
  if(/cocokkan\b.*\b(?:barang|pesanan|pengiriman|penerimaan)\b/i.test(prompt))return shipments(left,right);
  const title='Perbandingan dokumen',results:string[][]=[];
  let different=0;
  const record=(ref:string,a:string,b:string)=>{
    if(a!==b){
      different++;
      if(results.length<160)results.push([ref,a||'—',b||'—']);
    }
  };
  const aInfo=docInfo(left),bInfo=docInfo(right);
  for(const [label,a,b] of [
    ['Jumlah halaman',aInfo.pageCount,bInfo.pageCount],
    ['Jumlah slide',aInfo.slideCount,bInfo.slideCount],
    ['Jumlah lembar',aInfo.sheetCount,bInfo.sheetCount],
    ['Halaman tanpa teks',aInfo.blankPages?.join(', '),bInfo.blankPages?.join(', ')]
  ] as const){
    if(a!==undefined||b!==undefined)record(label,String(a??''),String(b??''));
  }
  const a=textLines(left),b=textLines(right);
  const attachments=(lines:typeof a)=>lines.filter(t=>/^(?:lampiran|annex|appendix)(?:\s+[\dA-Z.-]+)?\s*(?:[.:\-–]|$)/i.test(t.line))
    .map(t=>t.source+' · '+t.line.slice(0,100)).join(', ');
  record('Judul lampiran',attachments(a),attachments(b));
  const first=left.rows,second=right.rows;
  for(let i=0;i<Math.max(first.length,second.length);i++){
    const x=first[i]||[],y=second[i]||[];
    for(let j=0;j<Math.max(x.length,y.length);j++)record(colName(j)+(i+1),x[j]||'',y[j]||'');
  }
  // Remove equal lines first, including moved and repeated ones. Pair numbers
  // only when both sides have exactly one remaining line for that wording.
  const exact=new Map<string,number[]>(),used=new Set<number>();
  for(let i=b.length-1;i>=0;i--){
    const indices=exact.get(b[i].line)??[];
    indices.push(i);exact.set(b[i].line,indices);
  }
  const unmatched=a.filter(({line})=>{
    const index=exact.get(line)?.pop();
    if(index===undefined)return true;
    used.add(index);return false;
  });
  const pattern=(s:string)=>s.replace(/\d+(?:[.,]\d+)*/g,'#');
  const unique=(lines:typeof a,exclude?:Set<number>)=>{
    const indexed=new Map<string,number>();
    lines.forEach(({line},i)=>{
      if(exclude?.has(i)||!/\p{L}/u.test(line)||!/\d/.test(line))return;
      const k=pattern(line);
      indexed.set(k,indexed.has(k)?-1:i);
    });
    return indexed;
  };
  const oldIndex=unique(unmatched),newIndex=unique(b,used);
  for(const prev of unmatched){
    const k=pattern(prev.line);
    const index=oldIndex.get(k)===-1?undefined:newIndex.get(k);
    if(index===undefined||index<0){record(prev.source,prev.line,'');continue}
    const next=b[index];
    used.add(index);
    record(prev.source===next.source?prev.source:prev.source+' → '+next.source,prev.line,next.line);
  }
  b.forEach((next,i)=>{if(!used.has(i))record(next.source,'',next.line)});
  const scope=(doc:Doc)=>{
    const at=docInfo(doc).readAt;
    return doc.name+' · '+coverage(doc)+(at?' · dibuka '+new Date(at).toLocaleString('id-ID',{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'}):'');
  };
  return {title,summary:different+' perbedaan pada cakupan, posisi sel dan isi terbaca.'+(different>results.length?' Menampilkan 160 pertama.':'')+' '+scope(left)+' / '+scope(right)+'.',
    headers:['Sumber',left.name,right.name],results,
    notice:(left.truncated||right.truncated?'Ada bagian yang terpotong. ':'')+'Teks sama yang berpindah dilewati. Periksa urutan, berkas lampiran dan tata letak pada aslinya.'};
}

export function previewEdit(doc:Doc,prompt:string){
  const cell=prompt.match(/\b(?:sel\s+)?([A-Z]{1,2})([1-9]\d{0,3})\s*(?:menjadi|jadi|dengan|ke|=)\s*(.+)$/i);
  if(cell&&doc.rows.length){
    const col=[...cell[1].toUpperCase()].reduce((n,x)=>26*n+x.charCodeAt(0)-64,0)-1;
    const line=Number(cell[2])-1;
    if(line>=doc.rows.length||col>=Math.max(...doc.rows.map(row=>row.length)))return null;
    const copy=doc.rows.map(row=>row.slice());
    const before=copy[line][col]||'';
    while(copy[line].length<=col)copy[line].push('');
    copy[line][col]=cell[3];
    return {location:colName(col)+(line+1),before,after:cell[3],copy,text:''};
  }
  const match=prompt.match(/["“]([^"”]+)["”]\s*(?:menjadi|jadi|dengan|ke|=)\s*["“]([^"”]+)["”]/i);
  if(match&&doc.text&&doc.text.includes(match[1])){
    const [before,after]=match.slice(1);
    return {location:'Kemunculan pertama',before,after,copy:null,text:doc.text.replace(before,()=>after)};
  }
  return null;
}

export function extractSteps(doc:Doc,timeline:boolean,items:Row[]){
  const lines=doc.text?textLines(doc):items.map(({cells,line})=>({source:cite(line),line:cells.join(' · ')}));
  const date=/\b(?:\d{1,4}[-/.]\d{1,2}[-/.]\d{1,4}|\d{1,2}\s+(?:jan|feb|mar|apr|mei|jun|jul|agu|sep|okt|nov|des)[a-z]*(?:\s+\d{4})?|(?:jan|feb|mar|apr|mei|jun|jul|agu|sep|okt|nov|des)[a-z]*\s+\d{4}|(?:[01]?\d|2[0-3])[:.][0-5]\d(?:\s*(?:wib|wita|wit))?)\b/i;
  const step=/^(?:\d+[.)]|[-•]|langkah|tahap|pertama|kedua|ketiga|selanjutnya|kemudian|terakhir)/i;
  const selected=lines.filter(({line})=>(timeline?date:step).test(line));
  return (timeline||selected.length?selected:lines).slice(0,80);
}
