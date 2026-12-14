import { invoke } from '@tauri-apps/api/core';

export type Note = { id:string; text:string; day:string; link:string; color:string; revision:string; updated:number; pinned:boolean };
export type Doc = { name:string; text:string; source:string; rows:string[][]; truncated:boolean };
export type Target = { id?:string; day?:string; create?:boolean; text?:string };

export const tool = <T>(op:string, fields:object={}) => invoke<T>('island_tool',{request:{...fields,op}});
export const paper = (id:string,action:string) => invoke<void>('note_window',{id,action});
export const change = (change:object)=>invoke('update_setting',{change});
export function dayKey(d:Date){
  return [d.getFullYear(),String(d.getMonth()+1).padStart(2,'0'),String(d.getDate()).padStart(2,'0')].join('-');
}
export function problem(e:unknown){
  const s=typeof e==='string'?e:(e as {code?:string})?.code;
  switch(s){
    case 'dispatch/safe-mode-blocked': return 'Mode aman aktif. Periksa izin Kontrol Windows di Pengaturan.';
    case 'dispatch/permission-required': return 'Akses berkas lokal belum diizinkan.';
    case 'dispatch/feature-disabled': return 'Fitur ini belum aktif.';
    case 'dispatch/service-unavailable':return 'Layanan Windows belum siap. Coba lagi sebentar.';
    default:return s && !s.includes('plugin') && s.length<130 ? s : 'Operasi belum berhasil. Coba lagi.';
  }
}
