<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { onEvent } from '../services/event-client';
  import type { AgendaSettings } from './routine';
  import { change, problem } from './tools';
  let { error, feature, retry, read=false }: {error:unknown;feature:number; retry:()=>void; read?:boolean}=$props();
  let notice=$state(''), busy=$state(false);
  const enable=$derived(error==='dispatch/feature-disabled');
  const files=$derived(error==='dispatch/permission-required');
  const notes=$derived(feature===236||feature===211);
  let enabled=$state.raw<number[]>(),checking=$state(true);
  // Both note features guard lists and writes, including orders and memory.
  // Never present a consent button until its label matches the missing feature.
  const target=$derived(notes?enabled&&[236,211].find(id=>!enabled?.includes(id)):feature);
  let granted=$state<boolean|null>(null);
  const blocked=$derived(error==='dispatch/safe-mode-blocked');
  onMount(()=>{
    let dead=false;
    const sub=onEvent('safe-mode:changed',e=>{
      if(blocked&&!dead&&read&&e.mode==='inactive')retry();
    });
    invoke<AgendaSettings>('get_settings_snapshot').then(s=>{
      if(dead)return;
      granted=s.grantedPermissions.includes('windows_system_control');
      enabled=s.enabledFeatureIds;
    }).catch(()=>{
      if(!dead&&enable&&notes)notice='Izin sesi belum dapat diperiksa.';
    }).finally(()=>{if(!dead)checking=false});
    return ()=>{dead=true;void sub.then(off=>off())}
  });
  async function allow(){
    if(busy)return;
    busy=true;
    try{
      if(blocked&&!granted){
        await change({kind:'permission-consent',permission:'windows_system_control',granted:true});
        granted=true;
        return;
      }
      if(enable&&target!==undefined) await change({kind:'feature-enabled',featureId:target,enabled:true});
      else if(files) await change({kind:'permission-consent',permission:'local_files_or_storage',granted:true});
      retry();
    }catch(e){notice=problem(e)}
    finally{busy=false}
  }
</script>
<div role="alert">
  <span>{notice||(blocked?(granted?'Menunggu pemeriksaan Windows…':'Mode aman perlu memeriksa proses aktif.'):problem(error))}</span>
  {#if enable && target===undefined}
    {#if checking}<span>Memeriksa izin…</span>
    {:else}<button onclick={retry}>Periksa lagi</button>{/if}
  {:else if enable || files}
    <button disabled={busy} onclick={allow}>{files?'Izinkan berkas lokal':target===211?'Aktifkan catatan tempel':target===236?'Aktifkan catatan':'Aktifkan berkas'}</button>
  {:else if blocked&&granted===false}
    <button disabled={busy} onclick={allow}>Izinkan pemeriksaan Windows</button>
  {:else if blocked || error==='dispatch/service-unavailable'}
    <button onclick={retry}>Coba lagi</button>
  {/if}
</div>
<style>
 div {display:flex;align-items:center;gap:8px;font-size:13px;color:#ffe5c5}
 button{white-space:nowrap}
</style>
