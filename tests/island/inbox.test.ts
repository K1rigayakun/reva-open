import {describe,expect,it} from 'vitest';
import {readMailbox,summarizeInbox,draftReply,reviewReply,type Mail,type InboxFilters} from '../../src/lib/island/inbox';

const filters:InboxFilters={
  channel:'all',origin:'',query:'',priority:'',onlyPriority:false,since:'',link:null,
  owner:{whatsapp:'Reva Uji',email:'saya@example.org'}
};
function chat(from:string,body:string,time='07:02:10'):Mail{
  return {from,body,time:'2026-12-15T'+time,source:'WhatsApp',origin:'Tim.txt',subject:'',attachments:[],to:''};
}

describe('Inbox from selected exports',()=>{
  it('keeps a changed meeting, request and question in one source with a single reply',()=>{
    const rows=readMailbox([chat('Reva Uji','Halo','07:01:02'),
      chat('Pak Rio','Rapat dimajukan ke pukul 14.00. Reva Uji, tolong bawa laporan sebelum jam 13.00. Apakah sudah siap?')]);
    const result=summarizeInbox(rows,filters);
    expect(result.digest.map(m=>m.kind)).toEqual(['change','task','question']);
    expect(result.digest.map(m=>m.preview)).toEqual(['Rapat dimajukan ke pukul 14.00.','Reva Uji, tolong bawa laporan sebelum jam 13.00.','Apakah sudah siap?']);
    expect(result.digest.every(m=>m.index===1&&!m.due)).toBe(true);
    expect(result.incoming).toHaveLength(1);
    expect(result.waiting.map(w=>w.status)).toEqual(['mine']);
    expect([...result.assigned]).toEqual([1]);
  });

  it('ignores nested quotes and mentions outside requests',()=>{
    const rows=readMailbox([chat('Andi','Tolong cek angka.\n  > Reva Uji, tolong bayar tagihan hari ini.'),
      chat('Ika','Reva Uji hadir. Rini, tolong bawa berkas.'),
      chat('Lisa','Terima kasih.\nPada Minggu A menulis:\nReva Uji, tolong telepon saya.')]);
    const result=summarizeInbox(rows,filters);
    expect(result.assigned.size).toBe(0);
    expect(result.digest.every(m=>!m.urgent&&!m.due)).toBe(true);
    expect(result.digest.filter(m=>m.kind==='task')).toHaveLength(2);
  });

  it('distinguishes disagreement and pending proposals from decisions',()=>{
    const rows=readMailbox(['Belum disepakati.','Tidak jadi dimajukan.','Tidak sepakat.','Kapan rapat dimajukan?','Kita sepakat memilih gedung B.'].map(s=>chat('Lisa',s)));
    expect(rows.map(m=>m.kind)).toEqual(['update','update','difference','question','decision']);
  });

  it('counts multiple requests from the same message once and retains their text',()=>{
    const rows=readMailbox([chat('Andi','Tolong siapkan salinan. Mohon bawa laptop. Batas besok sore.')]);
    const result=summarizeInbox(rows,filters);
    expect(result.digest).toHaveLength(1);
    expect(result.digest[0].preview).toBe('Tolong siapkan salinan. Mohon bawa laptop.');
    expect(result.digest[0].due).toBe('Batas besok sore.');
  });

  it('recognizes the reply in the same minute even if the filter hides it',()=>{
    const ask=chat('Pak Rio','Apakah nota sudah siap?','07:32:01');
    const reply=chat('Reva Uji','Sudah.','07:32:22');
    expect(summarizeInbox(readMailbox([ask,reply]),{...filters,query:'nota'}).waiting).toHaveLength(0);
    expect(summarizeInbox(readMailbox([ask,{...reply,time:ask.time}]),filters).waiting[0].status).toBe('unclear');
    expect(summarizeInbox(readMailbox([ask,chat('Reva Uji','Bisa dikirim kapan?','07:32:55')]),filters).waiting[0].status).toBe('theirs');
  });

  it('prioritizes only the chosen contact and keeps the draft recipient tied to the original',()=>{
    const rows=readMailbox([chat('Pak Rio','Apakah siap?'),{...chat('Pak Rio','Tolong cek rahasia hari ini.'),origin:'Keluarga.txt'}]);
    const data=summarizeInbox(rows,{...filters,priority:rows[0].priorityId,onlyPriority:true});
    expect(data.digest.map(m=>m.origin)).toEqual(['Tim.txt']);
    const styles=(['team','customer','formal'] as const).map(style=>draftReply(rows[0],style));
    expect(new Set(styles).size).toBe(3);
    const review=reviewReply(rows,rows[0],filters.owner,'Ini rahasia.');
    expect(review.target).toBe('Pak Rio');
    expect(review.alerts.join(' ')).toMatch(/ekspor lain.*informasi pribadi/);
  });
});
