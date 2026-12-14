<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { onEvent } from '../services/event-client';
  import { change, problem } from './tools';
  let { error, feature, retry, read=false }: {error:unknown;feature:number; retry:()=>void; read?:boolean}=$props();
  let notice=$state(''), busy=$state(false);
  const enable=$derived(error==='dispatch/feature-disabled');
  const files=$derived(error==='dispatch/permission-required');
  let granted=$state<boolean|null>(null);
  const blocked=$derived(error==='dispatch/safe-mode-blocked');
  onMount(()=>{
    let dead=false;
    const sub=onEvent('safe-mode:changed',e=>{
      if(blocked&&!dead&&read&&e.mode==='inactive')retry();
    });
    invoke<{grantedPermissions:string[]}>('get_settings_snapshot').then(s=>{
      if(!dead)granted=s.grantedPermissions.includes('windows_system_control');
    }).catch(()=>{});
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
      if(enable) await change({kind:'feature-enabled',featureId:feature,enabled:true});
      else if(files) await change({kind:'permission-consent',permission:'local_files_or_storage',granted:true});
      retry();
    }catch(e){notice=problem(e)}
    finally{busy=false}
  }
</script>
<div role="alert">
  <span>{notice||(blocked?(granted?'Menunggu pemeriksaan Windows…':'Mode aman perlu memeriksa proses aktif.'):problem(error))}</span>
  {#if enable || files}
    <button disabled={busy} onclick={allow}>{files?'Izinkan berkas lokal':feature===211?'Aktifkan catatan tempel':feature===236?'Aktifkan catatan':'Aktifkan berkas'}</button>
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
