import { describe,expect,it } from 'vitest';
import { coverage,summarize,textLines } from '../../src/lib/island/document';
import { compareFiles } from '../../src/lib/island/documentInsights';

const first={
  name:'lama.pdf',rows:[],source:'PDF',truncated:false,
  text:'Hal. 1 · Total Rp 200.000.\nHal. 92 · Daftar asli.\nHal. 3 · Pelunasan wajib sebelum 20 Desember.\nButuh persetujuan pimpinan.\nHal. 4 · Lampiran A.',
  details:{pageCount:4,pageLines:[[1,1],[3,3],[5,4]],blankPages:[2]}
};
const second={...first,name:'baru.pdf',
  text:'Hal. 1 · Total Rp 250.000.\nHal. 2 · Pelunasan wajib sebelum 18 Desember.\nButuh persetujuan pimpinan.',
  details:{pageCount:2,pageLines:[[1,1],[2,2]]}};
describe('Document evidence',()=>{
  it('uses real page boundaries even when body text looks like a page number',()=>{
    expect(textLines(first)[1].source).toBe('Hal. 1');
    expect(summarize(first,'halaman 92')).toEqual([]);
    expect(summarize(first,'untuk bos')).toEqual([
      'Hal. 1 · Total Rp 200.000.','Hal. 3 · Pelunasan wajib sebelum 20 Desember.','Hal. 3 · Butuh persetujuan pimpinan.'
    ]);
  });
  it('matches unique numeric changes after a deleted line and reports missing headings',()=>{
    const {results}=compareFiles(first,second,'bandingkan dokumen');
    expect(results).toContainEqual(['Hal. 3 → Hal. 2','Pelunasan wajib sebelum 20 Desember.','Pelunasan wajib sebelum 18 Desember.']);
    expect(results).toContainEqual(['Judul lampiran','Hal. 4 · Lampiran A.','—']);
    expect(results.flat().join(' ')).not.toContain('Butuh persetujuan');
  });
  it('never guesses which repeated price goes with which changed line',()=>{
    const a={...first,text:'Harga 10\nHarga 20'}, b={...first,text:'Harga 30\nHarga 40'};
    const {results}=compareFiles(a,b,'bandingkan dokumen');
    expect(results).toHaveLength(4);
    expect(results.every(row=>row.includes('—'))).toBe(true);
  });
  it('shows actual scope and exact source range for table records',()=>{
    const partial={...first,truncated:true,details:{pageCount:44,pagesScanned:40}};
    expect(coverage(partial)).toBe('40 dari 44 halaman PDF');
    const table={name:'uji.csv',source:'CSV',text:'',truncated:false,rows:[['Produk','Harga','Tenggat'],['Kopi','5000','20 Desember']]};
    expect(summarize(table,'lengkap').join(' ')).toContain('A2:C2 · Produk Kopi · Harga 5000 · Tenggat 20 Desember');
  });
});
