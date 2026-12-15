<script lang="ts">
  import IslandIcon from './IslandIcon.svelte';
  import { transcriptDelay, transcriptDelayKey, transcriptDelays } from './Transcript.svelte';
  import { onMount } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { invoke } from '@tauri-apps/api/core';
  import { schedule, scheduleKey, type Routine } from '../island/routine';

  type Settings = { enabledFeatureIds: number[]; grantedPermissions: string[] };
  type Result = { message: string; text: string | null };
  const scopes = [
    ['network', 'Jaringan', 'Hubungi penyedia pilihanmu.'],
    ['local_model_runtime', 'Model lokal', 'Pisahkan pembicara di laptop.'],
    ['microphone', 'Mikrofon', 'Pintasan dan kata panggil.'],
    ['windows_system_control', 'Kontrol Windows', 'Periksa proses untuk mode aman.'],
  ] as const;
  const features = [[61, 'Rekam dan transkrip'], [49, 'Tanya AI'], [54, 'Bacakan teks']] as const;
  const errors: Record<string, string> = {
    'dispatch/permission-required': 'Periksa izin sesi.',
    'dispatch/feature-disabled': 'Aktifkan fitur di Izin sesi.',
    'dispatch/safe-mode-blocked': 'Mode aman sedang aktif. Periksa kontrol Windows dan tunggu pemeriksaan selesai.',
    'dispatch/service-unavailable': 'Layanan belum siap. Coba lagi sebentar.',
  };
  let settings = $state<Settings>({ grantedPermissions: [], enabledFeatureIds: [] });
  let { startInVoice=false,restore }: { startInVoice?:boolean;restore:()=>void } = $props();
  const pages = [
    ['display','Tampilan','gear'], ['routine','Agenda','today'], ['permissions','Izin sesi','check'], ['keys','Kunci API','key'], ['speech','Suara','mic']
  ] as const;
  type Section = typeof pages[number][0];
  let tab=$state<Section>('display');
  let routine=$state(schedule());
  function setRoutine(change:Partial<Routine>){
    const next={...routine,...change};
    if(next.morning&&next.evening&&next.start>=next.end){
      message='Pilih waktu rekap setelah agenda pagi.';
    }else if(next.quiet&&next.from===next.until){
      message='Pilih waktu mulai dan selesai yang berbeda.';
    }else if(next.morning&&next.start>='12:00'){
      message='Pilih waktu agenda pagi sebelum pukul 12.00.';
    }else if(next.evening&&next.end<'12:00'){
      message='Pilih waktu rekap setelah tengah hari.';
    }else{
      localStorage.setItem(scheduleKey,JSON.stringify(next));routine=next;message='';
      return;
    }
    routine={...routine};
  }
  function setTime(key:'start'|'end'|'from'|'until',field:HTMLInputElement){
    if(field.value)setRoutine({[key]:field.value});
    field.value=routine[key];
  }
  import { applyTheme } from '../island/theme';
  let look=$state(localStorage.getItem('reva.look') || 'glass');
  let tint=$state(localStorage.getItem('reva.tint') || '#352b50');
  const palettes=[['#282934','Grafit'],['#352b50','Ungu'],['#193450','Biru'],['#4b2536','Mawar'],['#4b3826','Karamel']];
  function applyLook(v:string){
    look=v; localStorage.setItem('reva.look',v);applyTheme();
  }
  function select(next:Section) {
    if(tab===next)return;
    message='';
    tab=next;
    keyOpen=next==='keys';
    clearTimeout(statusRetry);keyRows=[];keyMessage='';
    if(keyOpen&&keysAllowed)void keys();
  }
  let changing = $state(false);
  let message = $state('');
  let compactMode = $state(localStorage.getItem('reva.idle') === 'hide' ? 'hide' : 'small');
  let screenCount=$state(0), monitor=$state(Number(localStorage.getItem('reva.monitor')||0));
  let avoidTabs = $state(localStorage.getItem('reva.avoidTabs') !== 'off');
  let transcriptSeconds = $state(transcriptDelay());
  function saveTranscriptDelay(field: HTMLSelectElement) {
    try {
      localStorage.setItem(transcriptDelayKey, field.value);
      transcriptSeconds = transcriptDelay();
      message = '';
    } catch {
      field.value = String(transcriptSeconds);
      message = 'Pengaturan transkrip belum tersimpan. Coba lagi.';
    }
  }
  type KeyRow = [string, boolean];
  let keyRows = $state<KeyRow[]>([]);
  let keyPending = $state(false);
  let keyMessage = $state('');
  let keyOpen = $state(false);
  let statusRetry: ReturnType<typeof setTimeout>;
  let keysAllowed = $derived(settings.enabledFeatureIds.includes(121) &&
    settings.grantedPermissions.includes('local_files_or_storage') &&
    settings.grantedPermissions.includes('network') &&
    settings.grantedPermissions.includes('windows_system_control'));

  // Only provider labels and presence flags cross the webview boundary.
  async function keys(provider?: string, retries = 6) {
    clearTimeout(statusRetry);
    if (changing || keyPending) return;
    keyPending = true;
    keyMessage = provider ? '' : 'Memeriksa penyimpanan Windows…';
    try {
      const request = provider ? {kind:'enter', provider} : {kind:'status'};
      const rows = await invoke<KeyRow[]>('api_keys', { request });
      if (!keyOpen || !keysAllowed) return;
      keyRows = rows;
      keyMessage = provider ? 'Kunci diperbarui.' : '';
    } catch (error) {
      if (!keyOpen) return;
      keyRows = [];
      if (provider || error === 'dispatch/permission-required' || error === 'dispatch/feature-disabled') {
        try {
          settings = await invoke<Settings>('get_settings_snapshot');
          if (provider && keyOpen && keysAllowed) {
            const rows = await invoke<KeyRow[]>('api_keys', { request: {kind:'status'} });
            if (keyOpen && keysAllowed) keyRows = rows;
          }
        }
        catch { keyRows = []; }
        if (!keyOpen) return;
      }
      if (!provider && error === 'dispatch/safe-mode-blocked' && retries > 0) {
        keyMessage = 'Menunggu pemeriksaan Windows…';
        statusRetry = setTimeout(() => {
          if (keyOpen && keysAllowed) void keys(undefined, retries - 1);
        }, 2000);
      } else {
        keyMessage = typeof error === 'string' ? (errors[error] ?? error) : 'Penyimpanan belum dapat diperiksa.';
      }
    } finally { keyPending = false; }
  }

  async function configureKeys(enable: boolean) {
    if (changing || keyPending) return;
    clearTimeout(statusRetry);
    changing = true;
    keyRows = [];
    try {
      if (enable) {
        for (const permission of ['local_files_or_storage', 'network', 'windows_system_control']) {
          if (!permitted(permission)) settings = await invoke<Settings>('update_setting',
            { change: {kind:'permission-consent', permission, granted:true} });
        }
      }
      settings = await invoke<Settings>('update_setting',
        { change: {kind:'feature-enabled', featureId:121, enabled:enable} });
      keyMessage = enable ? 'Tunggu pemeriksaan mode aman Windows, lalu periksa status.' :
        'Pengelola ditutup. Kunci yang tersimpan tetap ada.';
    } catch { keyMessage = 'Periksa pilihan akses di Izin sesi.'; }
    finally { changing = false; }
    if (enable && keysAllowed) await keys();
  }

  const permitted = (key: string) => settings.grantedPermissions.includes(key);
  const enabled = (id: number) => settings.enabledFeatureIds.includes(id);
  function ready(id: number) {
    return enabled(id) && permitted('network') && permitted('local_model_runtime')
      && (id === 49 || permitted('microphone'));
  }

  let wakeEnabled = $state(false);
  let statusSequence = 0;
  let wakeStatus = $state('');
  const access = $derived(features.every(([id])=>ready(id)) && permitted('windows_system_control'));
  const wake = async (op: 'enable' | 'disable' | 'status') => {
    const sequence = ++statusSequence;
    try {
      const state = await invoke<Result>('voice_action', { request: { op, text: '', lang: 'id', people: 0 } });
      if(op!=='status')localStorage.setItem('reva.wake',op==='disable'?'off':'on');
      if (sequence !== statusSequence) return;
      wakeEnabled = state.text === 'true';
      wakeStatus = state.message;
      if(op!=='status')message='';

    } catch { message = 'Status mikrofon belum diketahui.'; }
  };
  async function setup() {
    if(!access)await wake('disable');
    for (const [permission] of scopes) {
      if (!permitted(permission)) await update({kind:'permission-consent', permission, granted:true});
    }
    for (const [featureId] of features) {
      if (!enabled(featureId)) await update({kind:'feature-enabled',featureId,enabled:true});
    }
    if (!features.every(([id]) => ready(id)) || !permitted('windows_system_control')) {
      message = 'Periksa izin yang belum aktif.';
      return;
    }
    select('speech');
    await wake('enable');
  }

  onMount(() => {
    if(startInVoice) tab='speech';
    function onPreference(event: StorageEvent) {
      if (event.key === transcriptDelayKey || event.key === null) transcriptSeconds = transcriptDelay();
    }
    window.addEventListener('storage', onPreference);
    void wake('status');
    const current = getCurrentWebviewWindow();
    const listeners = [
      current.listen<number>('screen:count', event=>{screenCount=event.payload}),
      current.listen('voice:wake', () => { void wake('status'); }),
    ];
    invoke<Settings>('get_settings_snapshot').then(value => {
      settings = value;
      if(!enabled(61)&&localStorage.getItem('reva.wake')==='off')void wake('disable');

    }).catch(() => { message = 'Pengaturan tidak dapat dibaca.'; });
    return () => {
      clearTimeout(statusRetry);
      window.removeEventListener('storage', onPreference);
      for (const item of listeners) void item.then(off => off());
    };
  });

  async function update(change: object) {
    changing = true;
    try {
      settings = await invoke<Settings>('update_setting', { change });
      if(enabled(211)&&enabled(236)&&permitted('local_files_or_storage'))restore();
      message = '';
    } catch {
      message = 'Perubahan belum tersimpan. Periksa izin dan coba lagi.';
    } finally { changing = false; }
  }
</script>

<main>
  <nav aria-label="Bagian pengaturan">
    {#each pages as [id,title,icon] (id)}
      <button aria-current={tab===id?'page':undefined} onclick={()=>select(id)}>
        <IslandIcon name={icon} size={18}/>{title}
      </button>
    {/each}
  </nav>
  {#key tab}
  <div class="scroll">
  {#if tab==='keys'}
    <h2>Kunci API</h2>
    {#if !keysAllowed}
      <p>Perlu izin penyimpanan lokal, jaringan dan kontrol Windows untuk sesi ini.</p>
      <button class="primary" disabled={changing || keyPending} onclick={() => configureKeys(true)}>Izinkan dan buka pengelola</button>
    {:else}
      <div class="key-list">
        {#each keyRows as [provider, present] (provider)}
          {#if provider==='OpenRouter gratis'}
            <div class="router-title"><strong>OpenRouter</strong><small>Jalur berbayar selalu meminta konfirmasi.</small></div>
          {/if}
          <div class="provider">
            <strong>{provider==='OpenRouter gratis'?'Gratis':provider==='OpenRouter berbayar'?'Berbayar':provider}</strong>
            <small class:stored={present}>{present ? 'Tersimpan' : 'Belum diisi'}</small>
            <button aria-label={(present ? 'Ganti kunci ' : 'Isi kunci ') + provider}
              disabled={keyPending || changing} onclick={() => keys(provider)}>
              {present ? 'Ganti' : 'Isi kunci'}
            </button>
          </div>
        {/each}
      </div>
      <div class="controls key-actions">
        <button disabled={keyPending || changing} onclick={() => keys()}>Periksa status</button>
        <button disabled={keyPending || changing} onclick={() => configureKeys(false)}>Nonaktifkan pengelola</button>
      </div>
    {/if}
    {#if permitted('local_files_or_storage')}
      <button class="revoke" disabled={changing || keyPending} onclick={async () => {
        clearTimeout(statusRetry);
        await update({kind:'permission-consent', permission:'local_files_or_storage', granted:false});
        keyRows = [];
        keyMessage = permitted('local_files_or_storage') ? 'Izin belum dapat dicabut.' : 'Izin dicabut. Kunci tetap tersimpan.';
      }}>Cabut izin penyimpanan lokal</button>
    {/if}
    {#if keyMessage}<p role="status">{keyMessage}</p>{/if}

  {:else if tab==='display'}
    <h2>Tampilan</h2>
    <div class="looks">
      {#each [['glass','Kaca'],['adaptive','Bunglon'],['fixed','Warna tetap']] as [id,label] (id)}
        <button aria-pressed={look===id} onclick={()=>applyLook(id)}>
          <span class="sample {id}" style:--ink={tint}><i></i></span>{label}
        </button>
      {/each}
    </div>
    {#if look==='fixed'}
      <div class="controls palette">
        {#each palettes as [hex,label] (hex)}
          <button title={label} aria-label={label} aria-pressed={tint===hex} style:background={hex} onclick={()=>{tint=hex;localStorage.setItem('reva.tint',hex);applyTheme()}}></button>
        {/each}
      </div>
    {:else if look==='adaptive'}
      <label class="row"><input type="checkbox" disabled={changing}
        checked={enabled(219)&&permitted('screen_capture_or_display_sampling')}
        onchange={async e=>{
          const allow=e.currentTarget.checked;
          if(allow&&!enabled(219))await update({kind:'feature-enabled',featureId:219,enabled:true});
          await update({kind:'permission-consent',permission:'screen_capture_or_display_sampling',granted:allow});
        }}/>
        <span>Izinkan sampel warna layar<small>Saat kapsul terlihat, warnanya mengikuti latar layar. Tanpa izin, REVA memakai warna netral.</small></span>
      </label>
    {/if}
    <h3>Perilaku kapsul</h3>
    <div class="controls">
      <label>Saat diam
        <select value={compactMode} onchange={e => {
          compactMode = e.currentTarget.value; localStorage.setItem('reva.idle', compactMode);
        }}>
          <option value="small">Mengecil</option>
          <option value="hide">Sembunyi ke atas</option>
        </select>
      </label>
      <label class="row"><input type="checkbox" checked={avoidTabs} onchange={e => {
        avoidTabs = e.currentTarget.checked; localStorage.setItem('reva.avoidTabs', avoidTabs ? 'on' : 'off');
      }}/>Hindari tab, tombol dan kolom input</label>
    </div>
    <div class="setting">
      <span>Layar <small>{screenCount?screenCount+' layar terdeteksi':'Mendeteksi layar…'}</small></span>
      <select aria-label="Posisi REVA" value={monitor<=screenCount?monitor:0}
        onchange={e=>{monitor=Number(e.currentTarget.value);localStorage.setItem('reva.monitor',String(monitor))}}>
        <option value={0}>Ikuti kursor</option>
        {#each Array.from({length:screenCount},(_,i)=>i+1) as id (id)}
          <option value={id}>Layar {id}</option>
        {/each}
      </select>
    </div>

    <div class="setting transcript">
      <label for="transcript-delay">Transkrip jawaban</label>
      <select id="transcript-delay" value={transcriptSeconds} aria-describedby="transcript-help"
        onchange={event => saveTranscriptDelay(event.currentTarget)}>
        {#each transcriptDelays as [seconds, label] (seconds)}
          <option value={seconds}>{label}</option>
        {/each}
      </select>
      <small id="transcript-help">
        {#if transcriptSeconds}
          Hitungan dimulai lagi setelah REVA selesai bicara atau kamu selesai membaca, menggulir, dan memilih teks.
        {:else}
          Transkrip tetap terbuka sampai kamu menutupnya atau jawaban baru menggantikannya.
        {/if}
      </small>
    </div>

  {:else if tab==='routine'}
    <h2>Ringkasan harian</h2>
    <p>Masuk ke lonceng saat REVA berjalan. Waktu mengikuti laptop.</p>
    <div class="setting">
      <label class="row"><input type="checkbox" checked={routine.morning} onchange={e=>setRoutine({morning:e.currentTarget.checked})}/>Agenda pagi</label>
      <input type="time" aria-label="Jam agenda pagi" value={routine.start} onchange={e=>setTime('start',e.currentTarget)}/>
    </div>
    <div class="setting">
      <label class="row"><input type="checkbox" checked={routine.evening} onchange={e=>setRoutine({evening:e.currentTarget.checked})}/>Rekap sore</label>
      <input type="time" aria-label="Jam rekap sore" value={routine.end} onchange={e=>setTime('end',e.currentTarget)}/>
    </div>
    <div class="setting">
      <label class="row"><input type="checkbox" checked={routine.quiet} onchange={e=>setRoutine({quiet:e.currentTarget.checked})}/>Waktu tenang</label>
      <div class="controls">
        <input type="time" aria-label="Mulai waktu tenang" value={routine.from} onchange={e=>setTime('from',e.currentTarget)}/>
        <span>sampai</span>
        <input type="time" aria-label="Akhir waktu tenang" value={routine.until} onchange={e=>setTime('until',e.currentTarget)}/>
      </div>
    </div>
    <label class="row"><input type="checkbox" checked={routine.meetings} onchange={e=>setRoutine({meetings:e.currentTarget.checked})}/>Tunda ringkasan selama rapat yang terjadwal</label>
    {#if (routine.morning||routine.evening)&&(!enabled(236)||!permitted('local_files_or_storage')||!permitted('windows_system_control'))}
      <small>Periksa akses catatan, Berkas lokal dan Kontrol Windows di Izin sesi.</small>
    {/if}
  {:else if tab==='permissions'}
    <h2>Izin sesi</h2>
    <p>Berlaku sampai REVA ditutup. Mematikan izin menghentikan fitur terkait.</p>
    <div class="permissions">
      <section>
        <h3>Akses perangkat</h3>
        {#each scopes as [key,label,description] (key)}
          <label class="row">
            <input type="checkbox" disabled={changing} checked={permitted(key)}
              onchange={(e) => update({kind:'permission-consent',permission:key,granted:e.currentTarget.checked})} />
            <span>{label}<small>{description}</small></span>
          </label>
        {/each}
        <label class="row">
          <input type="checkbox" disabled={changing} checked={permitted('local_files_or_storage')} onchange={e=>update({kind:'permission-consent',permission:'local_files_or_storage',granted:e.currentTarget.checked})}/>
          <span>Berkas lokal<small>Dokumen dan catatan tempel.</small></span>
        </label>
      </section>
      <section>
        <h3>Fitur</h3>
        {#each features as [id,name] (id)}
          <label class="row">
            <input type="checkbox" disabled={changing} checked={enabled(id)}
              onchange={(e) => update({kind:'feature-enabled',featureId:id,enabled:e.currentTarget.checked})} />
            <span>{name}<small>{id === 49 ? 'Jaringan dan model lokal' : 'Jaringan, model lokal, mikrofon'}</small></span>
          </label>
        {/each}
        <label class="row">
          <input type="checkbox" disabled={changing} checked={enabled(211)} onchange={async e=>{
            const enable=e.currentTarget.checked;
            if(enable&&!enabled(236))await update({kind:'feature-enabled',featureId:236,enabled:true});
            await update({kind:'feature-enabled',featureId:211,enabled:enable})
          }}/>
          <span>Catatan tempel<small>Perlu berkas lokal.</small></span>
        </label>
      </section>
    </div>

    <p>Suara menggunakan mikrofon, jaringan, model lokal dan kontrol Windows. Hey Reva akan aktif.</p>
    <button class="primary" disabled={changing} onclick={setup}>Izinkan akses suara untuk sesi ini</button>
  {:else}
    <h2>Suara</h2>
    <section class="speech">
      <div class="setting">
        <div><strong>Hey Reva</strong>
          <small role="status">{!access?'Menunggu izin suara':wakeEnabled?wakeStatus:'Nonaktif'}</small>
        </div>
        <button class="switch" role="switch" aria-label="Hey Reva" aria-checked={access&&wakeEnabled}
          disabled={changing} onclick={()=>access?wake(wakeEnabled?'disable':'enable'):setup()}><i></i></button>
      </div>
      {#if !access}
        <p>Izinkan mikrofon, jaringan, model lokal dan kontrol Windows untuk sesi ini. Hanya perintah setelah panggilan yang dikirim untuk disalin.</p>
        <button class="primary" disabled={changing} onclick={setup}>Izinkan dan aktifkan Hey Reva</button>
      {:else if wakeEnabled}
        <p>Panggilan dikenali di perangkat ini, termasuk saat panel ditutup.</p>
      {/if}
    </section>
    <div class="setting"><span>Mulai bicara</span><kbd>Alt + R + V</kbd></div>
    <div class="setting"><span>Hentikan suara</span><kbd>Esc</kbd></div>
  {/if}
  </div>
  {/key}
  {#if message}<footer role="status"><span>{message}</span></footer>{/if}
</main>
<style>
  main{height:100%;display:grid;grid-template-columns:165px minmax(0,1fr);grid-template-rows:minmax(0,1fr) auto;gap:0 18px;color:#f9f8ff;line-height:1.42}
  nav{grid-area:1/1;min-height:0;overflow-y:auto;scrollbar-width:thin;display:flex;flex-direction:column;gap:5px;border-right:1px solid #ffffff24;padding:2px 15px 0 0}
  nav button{gap:11px;justify-content:flex-start;text-align:left;color:#d6d6e3;min-height:42px;background:none;font-size:14px}
  nav button[aria-current=page]{background:color-mix(in srgb,var(--reva-accent,#d7b7ff) 16%,transparent);color:var(--reva-accent,#ecd9ff);font-weight:600}
  .scroll{grid-area:1/2;min-width:0;min-height:0;overflow:auto;overflow-wrap:anywhere;scrollbar-width:thin;padding:4px 12px 16px 0;scrollbar-color:#ffffff40 transparent}
  h2,h3{font-weight:600;letter-spacing:-.35px;margin:0 0 10px}
  h2{font-size:19px}
  h3{font-size:15px}
  p{color:#d0d0dc;font-size:13px;margin:6px 0 15px}
  small{display:block;font-size:12px;font-weight:400;color:#c9c9d6}
  .looks{display:grid;grid-template-columns:repeat(3,1fr);gap:10px;margin:10px 0 20px}
  .looks button{font-size:13px;gap:10px;flex-direction:column;border:1px solid #ffffff1c;padding:18px 4px 12px}
  .looks button[aria-pressed=true]{border-color:color-mix(in srgb,var(--reva-accent,#d7b7ff) 68%,transparent);background:color-mix(in srgb,var(--reva-accent,#d7b7ff) 16%,transparent);color:var(--reva-accent,#efdfff)}
  .sample{height:28px;display:grid;place-items:center;width:92px;border:1px solid #ffffff80;box-shadow:inset 0 2px 5px #fff3,0 4px 10px #0003;border-radius:18px}
  .sample i{width:22px;height:3px;border-radius:3px;background:#eee9ffb0}
  .sample.glass{position:relative;isolation:isolate;border-color:transparent;box-shadow:none}
  .sample.glass::before{
    content:'';position:absolute;inset:-7px -3px;z-index:-2;border-radius:12px;
    background:linear-gradient(122deg,transparent 17%,#abe7ffd9 18%,#c7e5ff 36%,#ffe3bd 62%,transparent 63%);
  }
  .sample.glass::after{
    content:'';position:absolute;inset:-1px;z-index:-1;border-radius:inherit;
    border:1px solid #ffffffb8;background:var(--reva-glass,linear-gradient(155deg,#ffffff57,#ebeff51c));
    backdrop-filter:blur(3px) saturate(120%);
    box-shadow:inset 0 1px 2px #fffd,inset 0 -2px 3px #fff6,0 3px 6px #0002;
  }
  .sample.glass i{background:#fff;box-shadow:0 1px 2px #0004}
  .adaptive{background:linear-gradient(135deg,#624f88,#315575)}
  .fixed{background:var(--ink)}
  .palette{margin:-6px 5px 16px}
  .palette button{width:26px;height:26px;padding:0;border:1px solid #ffffff55;border-radius:50%}
  .palette button[aria-pressed=true]{outline:2px solid #eddcff;outline-offset:2px}
  .controls,footer{display:flex;align-items:center;gap:10px;flex-wrap:wrap}
  footer{grid-area:2/1/3/-1;align-items:flex-start;align-content:flex-start;max-height:80px;overflow:auto;background:#3a3948;color:var(--reva-accent,#eedfff);padding:9px 14px;border-radius:12px;margin-top:10px;font-size:13px}
  footer span,.row span{flex:1;min-width:0;overflow-wrap:anywhere}
  .primary{background:var(--reva-accent,#d7b7ff);color:#20182e;font-weight:600}
  .row{display:flex;gap:9px;cursor:pointer;font-weight:540;padding:9px 0;align-items:flex-start}
  .row input{width:16px;height:16px;flex-shrink:0;accent-color:var(--reva-accent,#d5b5ff);margin:2px 0 0}
  select{font-size:13px;margin-left:6px}
  input[type=time]{width:104px;min-width:0;padding:7px 6px;color-scheme:dark;font:inherit;font-size:14px;font-variant-numeric:tabular-nums}
  option{background:#292a33}
  .permissions{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:12px;margin:12px 0}
  .permissions section,.speech{background:#ffffff08;border:1px solid #ffffff17;padding:15px;border-radius:17px}
  .setting{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:14px 2px;border-bottom:1px solid #ffffff19}
  .transcript{flex-wrap:wrap;row-gap:6px}
  .transcript small{flex-basis:100%}
  .transcript select:focus-visible{outline:2px solid var(--reva-accent,#d7b7ff);outline-offset:3px}
  .speech .setting{border:0;padding:1px 0 6px}
  .speech small{margin-top:4px}
  .speech p{margin:7px 0}
  .speech .primary{margin-top:5px}
  kbd{font:600 13px 'Segoe UI';background:#ffffff0e;padding:4px 9px;border-radius:8px;border:1px solid #ffffff26}
  button.switch{border-radius:18px;padding:4px;width:46px;flex:none;background:#ffffff2b;justify-content:flex-start}
  .switch i{background:white;border-radius:50%;width:19px;height:19px;transition:transform .18s}
  .switch[aria-checked=true]{background:var(--reva-accent,#d7b7ff)}
  .switch[aria-checked=true] i{background:#22232e;transform:translateX(19px)}
  .key-list{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(202px,100%),1fr));gap:9px;margin:14px 0;min-width:0}
  .key-list .provider{display:grid;grid-template-columns:minmax(0,1fr) auto;align-items:center;gap:2px 6px;background:#ffffff0c;border-radius:14px;padding:10px 12px;min-width:0}
  .provider strong{font-size:13px;font-weight:600}
  .key-list button{grid-column:2;grid-row:1/3;min-width:68px;font-size:12px;padding:8px 9px}
  .router-title{grid-column:1/-1;margin-top:6px;display:flex;flex-wrap:wrap;gap:3px 12px;align-items:baseline}
  .key-actions{border-top:1px solid #ffffff19;padding-top:12px;gap:8px}
  .key-actions button,.revoke{font-size:12px}
  button.revoke{background:none;color:#ffcbc4;margin:6px 0;padding-left:0}
  .stored{color:var(--reva-accent,#d6b2ff)}
  .permissions .row{padding:6px 0;line-height:1.32}
  .permissions section{padding:12px 13px}
  .permissions h3{font-size:14px;color:var(--reva-accent,#dfc6ff);margin:0 0 6px}
  .scroll button,.scroll select{max-width:100%}
  @media(max-width:655px){
    main{grid-template-columns:130px minmax(0,1fr);gap:0 12px}
    nav{padding-right:8px}
    nav button{padding:8px;gap:6px}
    .permissions,.key-list{grid-template-columns:1fr}
    .looks{gap:6px}
    .sample{width:72px}
    .looks button{min-width:0;padding:12px 2px;font-size:12px}
  }
  @media(max-width:500px){
    main{grid-template-columns:1fr;grid-template-rows:auto minmax(0,1fr) auto}
    nav{flex-direction:row;overflow:auto;border:0;padding:0;gap:2px}
    nav button{font-size:12px;flex-shrink:0;min-height:30px}
    nav :global(svg){display:none}
    .scroll{grid-area:2/1;padding-top:10px}
    footer{grid-area:3/1}
  }
</style>
