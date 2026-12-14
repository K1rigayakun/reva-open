<script lang="ts">
  import IslandIcon from './IslandIcon.svelte';
  import { onMount } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { invoke } from '@tauri-apps/api/core';

  type Settings = { enabledFeatureIds: number[]; grantedPermissions: string[] };
  type Job = 'record' | 'meeting' | 'speak' | 'gemini' | 'deepseek' | 'journal' | 'note';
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
  let { startInVoice=false }: { startInVoice?:boolean } = $props();
  const pages = [
    ['display','Tampilan','gear'], ['permissions','Izin sesi','check'], ['keys','Kunci API','key'], ['speech','Suara','mic']
  ] as const;
  type Section = typeof pages[number][0];
  let tab=$state<Section>('display');
  let look=$state(localStorage.getItem('reva.look') || 'glass');
  let tint=$state(localStorage.getItem('reva.tint') || '#352b50');
  const palettes=[['#282934','Grafit'],['#352b50','Ungu'],['#193450','Biru'],['#4b2536','Mawar'],['#4b3826','Karamel']];
  function applyLook(v:string){
    look=v; localStorage.setItem('reva.look',v);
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
  let job = $state<Job | null>(null);
  let language = $state('id');
  let people = $state(-1);
  let draft = $state('');
  let output = $state('');
  let message = $state('');
  let bytes = $derived(new TextEncoder().encode(draft).length);
  let compactMode = $state(localStorage.getItem('reva.idle') === 'hide' ? 'hide' : 'small');
  let avoidTabs = $state(localStorage.getItem('reva.avoidTabs') !== 'off');
  let journalText = $state('');
  let journalResult = $state('');
  let category = $state('Catatan');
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
    if (changing || keyPending || job) return;
    keyPending = true;
    keyMessage = provider ? 'Gunakan kolom rahasia REVA.' : 'Memeriksa penyimpanan Windows…';
    try {
      const request = provider ? {kind:'enter', provider} : {kind:'status'};
      const rows = await invoke<KeyRow[]>('api_keys', { request });
      if (!keyOpen || !keysAllowed) return;
      keyRows = rows;
      keyMessage = provider ? 'Kunci ' + provider + ' disimpan dan diperiksa di Windows.' :
        'Status penyimpanan lokal. Koneksi ke penyedia belum diuji.';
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
    if (changing || keyPending || job) return;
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
  let cooldown = $state(false);
  let timer: ReturnType<typeof setTimeout>;
  const wake = async (op: 'enable' | 'disable' | 'status') => {
    const sequence = ++statusSequence;
    try {
      const state = await invoke<Result>('voice_action', { request: { op, text: '', lang: 'id', people: 0 } });
      if (sequence !== statusSequence) return;
      wakeEnabled = state.text === 'true';
      if (op !== 'status') message = state.message;
    } catch { message = 'Status mikrofon belum diketahui.'; }
  };
  async function setup() {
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
    cooldown = true;
    message = 'Menunggu pemeriksaan mode aman Windows…';
    timer = setTimeout(() => {
      cooldown = false;
      message = 'Tahan Alt + R + V atau aktifkan Hey Reva.';
    }, 8500);
  }

  onMount(() => {
    if(startInVoice) tab='speech';
    void wake('status');
    const current = getCurrentWebviewWindow();
    const listeners = [
      current.listen<string>('voice:state', event => { message = event.payload; }),
      current.listen('voice:wake', () => { void wake('status'); }),
      current.listen<string>('voice:answer', event => { output = event.payload; }),
    ];
    invoke<Settings>('get_settings_snapshot').then(value => {
      settings = value;

    }).catch(() => { message = 'Pengaturan tidak dapat dibaca.'; });
    return () => { clearTimeout(timer); clearTimeout(statusRetry); for (const item of listeners) void item.then(off => off()); };
  });

  async function update(change: object) {
    changing = true;
    try {
      settings = await invoke<Settings>('update_setting', { change });
      message = 'Pengaturan sesi diperbarui.';
    } catch {
      message = 'Perubahan belum tersimpan. Periksa izin dan coba lagi.';
    } finally { changing = false; }
  }
  async function processInput(op: Job) {
    if (job || changing) return;
    job = op;
    message = op === 'record' ? 'Membuka mikrofon…' : 'Sedang memproses…';
    try {
      const request = { op, lang: language, people: op === 'meeting' ? people : 0,
        text: op === 'note' ? category + ': ' + journalText : op === 'journal' ? journalText :
          op === 'record' || op === 'meeting' ? '' : draft };
      const result = await invoke<Result>('voice_action', { request });
      if (op === 'meeting' && result.text) people = -1;
      message = result.message;
      if (op === 'note' && result.message.endsWith('tersimpan di laptop.')) journalText = '';
      if (op === 'journal' || result.message === 'Catatan lokal') journalResult = result.text ?? '';
      else if (result.text) output = result.text;
    } catch (error) {
      message = typeof error === 'string' ? (errors[error] ?? error) : 'Layanan tidak tersedia.';
    } finally { job = null; }
  }
  async function cancel() {
    try {
      await invoke('voice_action', { request: { op: 'cancel', text: '', lang: language, people: 0 } });
    } catch { message = 'Belum dapat memastikan proses berhenti.'; }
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
    <p>Kunci yang sudah disimpan di akun Windows ini tetap bisa dipakai. REVA tidak menampilkan atau menyalin kembali kunci. Tempel kunci hanya di kolom rahasia, jangan di percakapan.</p>
    {#if !keysAllowed}
      <p>Pengelola perlu izin penyimpanan lokal, jaringan dan kontrol Windows. Izin berlaku untuk fitur terkait selama sesi. Menyimpan kunci tidak menghubungi penyedia.</p>
      <button class="primary" disabled={changing || keyPending || !!job} onclick={() => configureKeys(true)}>Izinkan dan buka pengelola</button>
    {:else}
      <div class="key-list">
        {#each keyRows as [provider, present] (provider)}
          <div>
            <strong>{provider}</strong>
            <small class:stored={present}>{present ? 'Tersimpan' : 'Belum diisi'}</small>
            <button aria-label={(present ? 'Ganti kunci ' : 'Isi kunci ') + provider}
              disabled={keyPending || changing || !!job} onclick={() => keys(provider)}>
              {present ? 'Ganti' : 'Isi kunci'}
            </button>
          </div>
        {/each}
      </div>
      <div class="controls">
        <button disabled={keyPending || changing || !!job} onclick={() => keys()}>Periksa status</button>
        <button disabled={keyPending || changing || !!job} onclick={() => configureKeys(false)}>Nonaktifkan pengelola</button>
      </div>
    {/if}
    {#if permitted('local_files_or_storage')}
      <button disabled={changing || keyPending || !!job} onclick={async () => {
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
          <button title={label} aria-label={label} aria-pressed={tint===hex} style:background={hex} onclick={()=>{tint=hex;localStorage.setItem('reva.tint',hex)}}></button>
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
        <span>Izinkan sampel warna layar<small>Hanya saat kapsul dibuka. Tanpa izin, REVA memakai warna tema.</small></span>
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
      }}/>Otomatis hindari baris tab</label>
    </div>
    <small>Arahkan kursor ke tengah tepi atas untuk membuka bilah. REVA memperkirakan posisi tab dari jenis dan letak jendela aktif.</small>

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
          <input type="checkbox" disabled={changing} checked={enabled(211)} onchange={e=>update({kind:'feature-enabled',featureId:211,enabled:e.currentTarget.checked})}/>
          <span>Catatan tempel<small>Perlu berkas lokal.</small></span>
        </label>
      </section>
    </div>

    <p>Akses suara mencakup jaringan, model lokal, mikrofon dan kontrol Windows. Hey Reva diaktifkan terpisah.</p>
    <button class="primary" disabled={changing} onclick={setup}>Izinkan akses suara untuk sesi ini</button>
  {:else}
    <h2>Suara dan transkrip</h2>
    <div class="controls">
      <strong>Alt + R + V</strong>
      <span>Perintah suara · Indonesia</span>
      <button class="last" disabled={!wakeEnabled && (cooldown || !!job || !features.every(([id]) => ready(id)))}
        onclick={() => wake(wakeEnabled ? 'disable' : 'enable')}>
        {wakeEnabled ? 'Matikan Hey Reva' : 'Aktifkan Hey Reva'}
      </button>
    </div>
    <p>{wakeEnabled ? 'Mikrofon aktif meski panel ditutup. ' : ''}Kata panggil dideteksi di laptop. Setelah panggilan, Groq menyalin ucapan, Gemini menjawab dan Fish membacakannya. Menjalankan tugas manual mematikan kata panggil.</p>
    <section class="controls">
      <label>Bahasa <select bind:value={language} disabled={!!job}>
        <option value="id">Indonesia</option><option value="en">Inggris</option></select></label>
      <button class="last" disabled={!!job || !ready(61)} onclick={() => processInput('record')}>Rekam 6 detik · Groq</button>
      <button class="primary" disabled={!!job || !ready(61)} onclick={() => processInput('meeting')}>Pilih rekaman rapat</button>
    </section>
    <p>Groq membuat transkrip. REVA membedakan suara secara otomatis di laptop. Label pembicara merupakan perkiraan.</p>
    <details>
      <summary>{people === -1 ? 'Koreksi pemisahan suara' : people === 0 ? 'Rekaman berikutnya tanpa label' : `Rekaman berikutnya · ${people} pembicara`}</summary>
      <label>Untuk satu rekaman rapat
        <select bind:value={people} disabled={!!job}>
          <option value={-1}>Deteksi otomatis</option>
          <option value={0}>Tanpa label</option>
          {#each Array.from({ length: 12 }, (_, i) => i + 1) as number (number)}
            <option value={number}>{number} pembicara</option>
          {/each}
        </select>
      </label>
    </details>
    <details open={!!journalResult}>
      <summary>Catatan pribadi</summary>
      <p>Disimpan di akun Windows ini. Gunakan #topik untuk menghubungkan entri. Pencarian juga menerima “keputusan hari ini” atau “kemarin”.</p>
      <div class="controls">
        <select aria-label="Jenis catatan" bind:value={category} disabled={!!job}>
          <option>Catatan</option><option>Keputusan</option><option>Kegiatan</option>
        </select>
        <input class="note" aria-label="Isi atau pencarian catatan" placeholder="Tulis catatan atau cari topik" bind:value={journalText} maxlength="490" disabled={!!job} />
        <button disabled={!!job} onclick={() => processInput('journal')}>{journalText.trim() ? 'Cari' : 'Lihat semua'}</button>
        <button class="primary" disabled={!!job || !journalText.trim()} onclick={() => processInput('note')}>Simpan</button>
      </div>
      {#if journalResult}<pre>{journalResult}</pre><button onclick={() => journalResult = ''}>Tutup hasil</button>{/if}
    </details>
    <section class="editor">
      <label for="draft">Pertanyaan atau naskah</label><small>{bytes.toLocaleString('id-ID')} byte</small>
      <textarea id="draft" bind:value={draft} rows="4" spellcheck="false" disabled={!!job}
        placeholder="Contoh: Rangkum keputusan rapat ini dan buat daftar tindak lanjut."></textarea>
      <div class="controls">
        <button class="primary" disabled={!!job || !ready(49) || !draft.trim() || bytes>24000}
          onclick={() => processInput('gemini')}>Tanya Gemini</button>
        <button disabled={!!job || !ready(49) || !draft.trim() || bytes>24000}
          onclick={() => processInput('deepseek')}>Tanya DeepSeek</button>
        <button class="last" disabled={!!job || !ready(54) || !draft.trim() || bytes>1200}
          onclick={() => processInput('speak')}>Bacakan · Fish</button>
      </div>
    </section>
    <p>Fish digunakan lebih dulu. Cadangan gratis lewat OpenRouter perlu izin berbagi naskah dan ID suara. Biaya tambahan selalu perlu persetujuan terpisah. Batas suara 1.200 byte.</p>
    {#if output}
      <section class="editor result">
        <h3>Hasil terakhir</h3>
        <pre>{output}</pre>
        <button disabled={!!job} onclick={() => draft = output}>Ganti naskah dengan hasil</button>
        <button disabled={!!job} onclick={() => output = ''}>Hapus hasil</button>
      </section>
    {/if}
  {/if}

  </div>
  {/key}
  {#if message||job}
    <footer role="status">
      <span>{message}</span>
      {#if job}<button class="last" onclick={cancel}>Hentikan</button>{/if}
    </footer>
  {/if}
</main>
<style>
  main{height:100%;display:grid;grid-template-columns:165px minmax(0,1fr);grid-template-rows:minmax(0,1fr) auto;gap:0 18px;color:#f9f8ff;line-height:1.42}
  nav{grid-area:1/1;min-height:0;overflow-y:auto;scrollbar-width:thin;display:flex;flex-direction:column;gap:5px;border-right:1px solid #ffffff24;padding:2px 15px 0 0}
  nav button{gap:11px;justify-content:flex-start;text-align:left;color:#d6d6e3;min-height:42px;background:none;font-size:14px}
  nav button[aria-current=page]{background:#d7b7ff2b;color:#ecd9ff;font-weight:600}
  .scroll{grid-area:1/2;min-width:0;min-height:0;overflow:auto;overflow-wrap:anywhere;scrollbar-width:thin;padding:4px 12px 16px 0;scrollbar-color:#ffffff40 transparent}
  h2,h3{font-weight:600;letter-spacing:-.35px;margin:0 0 10px}
  h2{font-size:19px}
  h3{font-size:15px}
  p{color:#d0d0dc;font-size:13px;margin:6px 0 15px}
  small{display:block;font-size:12px;font-weight:400;color:#c9c9d6}
  .looks{display:grid;grid-template-columns:repeat(3,1fr);gap:10px;margin:10px 0 20px}
  .looks button{font-size:13px;gap:10px;flex-direction:column;border:1px solid #ffffff1c;padding:18px 4px 12px}
  .looks button[aria-pressed=true]{border-color:#d7b7ffad;background:#d7b7ff20;color:#efdfff}
  .sample{height:28px;display:grid;place-items:center;width:92px;border:1px solid #ffffff80;box-shadow:inset 0 2px 5px #fff3,0 4px 10px #0003;border-radius:18px}
  .sample i{width:22px;height:3px;border-radius:3px;background:#eee9ffb0}
  .glass{background:linear-gradient(160deg,#81849199,#32333ec9 48%,#17191e9e)}
  .adaptive{background:linear-gradient(135deg,#624f88,#315575)}
  .fixed{background:var(--ink)}
  .palette{margin:-6px 5px 16px}
  .palette button{width:26px;height:26px;padding:0;border:1px solid #ffffff55;border-radius:50%}
  .palette button[aria-pressed=true]{outline:2px solid #eddcff;outline-offset:2px}
  .controls,footer{display:flex;align-items:center;gap:10px;flex-wrap:wrap}
  footer{grid-area:2/1/3/-1;align-items:flex-start;align-content:flex-start;max-height:80px;overflow:auto;background:#3a3948;color:#eedfff;padding:9px 14px;border-radius:12px;margin-top:10px;font-size:13px}
  footer span,.row span{flex:1;min-width:0;overflow-wrap:anywhere}
  footer button{flex-shrink:0}
  .primary{background:#d7b7ff;color:#20182e;font-weight:600}
  .last{margin-left:auto}
  .row{display:flex;gap:9px;cursor:pointer;font-weight:540;padding:9px 0;align-items:flex-start}
  .row input{width:16px;height:16px;flex-shrink:0;accent-color:#d5b5ff;margin:2px 0 0}
  select{font-size:13px;margin-left:6px}
  option{background:#292a33}
  .permissions{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:12px;margin:12px 0}
  .permissions section,.editor,details{background:#ffffff08;border:1px solid #ffffff17;padding:15px;border-radius:17px}
  details{margin:12px 0} summary{cursor:pointer}
  .key-list{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px;margin:14px 0}
  .key-list div{display:grid;grid-template-columns:1fr auto;gap:4px;background:#ffffff10;border-radius:12px;padding:10px}
  .key-list button{grid-column:2;grid-row:1/3;font-size:12px}
  .stored{color:#d6b2ff}
  .note{min-width:120px;flex:1}
  .editor small{float:right}
  pre,textarea{width:100%;font:14px/1.45 'Segoe UI';user-select:text;white-space:pre-wrap;overflow-wrap:anywhere;resize:vertical}
  textarea{margin:8px 0}
  pre{max-height:155px;overflow:auto}
  details[open] summary{margin-bottom:9px}
  .result button{margin-right:8px}
  .permissions .row{padding:6px 0;line-height:1.32}
  .permissions section{padding:12px 13px}
  .permissions h3{font-size:14px;color:#dfc6ff;margin:0 0 6px}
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
