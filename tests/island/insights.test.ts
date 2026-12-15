import { describe, expect, it } from 'vitest';
import { filterRows } from '../../src/lib/island/document';
import { inspectRows } from '../../src/lib/island/documentInsights';

const inspect=(q:string, rows:string[][]) => inspectRows(rows, filterRows(rows), q);

describe('business table checks', () => {
  it('uses stock and daily demand in compatible units before comparing lead times', () => {
    const report=inspect('cek stok', [
      ['Produk','Stok','Satuan stok','Pemakaian harian','Satuan pemakaian','Waktu pengadaan'],
      ['Gula','15','kg','5','gram','2'],
      ['Kopi','8','kg','4','kg','3'],
      ['Susu','2','liter','500','ml','4'],
      ['Minyak','2','kg','100','ml','1'],
      ['Teh','20','kotak','2','','2']
    ]);
    expect(report.results.map(r=>r[0])).toEqual(['Kopi','Susu','Gula','Minyak','Teh']);
    expect(report.results[1][1]).toBe('4');
    expect(report.results[2][1]).toBe('3.000');
    expect(report.results[2][3]).toBe('Baris 2');
    expect(report.results[3][2]).toBe('Satuan tidak sebanding');
    expect(report.results[4][2]).toBe('Lengkapi satuan');
    expect(report.summary).toContain('2 baris mencapai');
  });

  it('distinguishes missing data from zero demand', () => {
    const r=inspect('cek stok',[
      ['Barang','Stok','Pemakaian harian','Waktu pengadaan'],
      ['Teh','20','0','1'],['Kopi','3','1',''],['Gula','','2','3']
    ]);
    expect(r.results.map(x=>x[2])).toEqual(['Tidak ada pemakaian','Waktu pengadaan belum jelas','Periksa input']);
    expect(r.notice).toContain('diasumsikan sama');
  });

  it('does not compute growth for unequal spans but keeps comparable pairs', () => {
    const r=inspect('perubahan kinerja',[
      ['Periode','Durasi hari','Pendapatan'],['A','7','350000'],['B','30','600000'],['C','30','800000']
    ]);
    expect(r.results[0]).toEqual(['A → B','—','7 dan 30 hari','C2 → C3']);
    expect(r.results[1][2]).toBe('33,333%');
  });

  it('checks dates across leap days and rejects impossible dates', () => {
    const r=inspect('kinerja laba',[
      ['Periode','Tanggal mulai','Tanggal selesai','Laba'],
      ['A','2024-02-01','2024-02-29','100'],
      ['B','2025-02-01','2025-02-28','120'],
      ['C','2025-02-01','2025-02-29','140']
    ]);
    expect(r.results.map(x=>x[2])).toEqual(['29 dan 28 hari','Periksa durasi']);
  });

  it('does not treat unlike units as a growth rate or a percentage limit as cash', () => {
    const rows=[['Periode','Hasil','Satuan'],['A','20','kg'],['B','40','g']];
    expect(inspect('perubahan hasil',rows).results).toEqual([]);
    expect(inspect('pendapatan di atas 5%',[['Periode','Pendapatan'],['A','200000']]).results).toEqual([]);
  });

  it('keeps the source cell when checking an owner-defined threshold', () => {
    const rows=[['Periode','Laba'],['A','450000'],['B','500000'],['C','645000']];
    expect(inspect('laba di atas 500 ribu',rows).results).toEqual([['C','645000','145.000','B4']]);
  });

  it('flags missing expenses rather than reporting a balance', () => {
    const rows=[['Saldo awal','Kas masuk','Kas keluar'],['300','100','150'],['','40','']];
    const report=inspect('arus kas',rows);
    expect(report.results).toEqual([]);
    expect(report.summary).toContain('baris 3');
  });
});
