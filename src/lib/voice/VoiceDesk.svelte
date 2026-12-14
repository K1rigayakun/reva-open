<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { invoke } from '@tauri-apps/api/core';

  type Settings = { enabledFeatureIds: number[]; grantedPermissions: string[] };
  type Job = 'record' | 'meeting' | 'speak' | 'gemini' | 'deepseek' | 'journal' | 'note';
  type Result = { message: string; text: string | null };
  const scopes = [
    ['network', 'Jaringan', 'Menghubungi penyedia yang kamu pilih.'],
    ['local_model_runtime', 'Model lokal', 'Memisahkan pembicara dengan CPU.'],
    ['microphone', 'Mikrofon', 'Rekam lewat pintasan atau kata panggil.'],
    ['windows_system_control', 'Kontrol Windows', 'Mode aman memeriksa proses aktif.'],
  ] as const;
  const features = [[61, 'Rekam dan transkrip'], [49, 'Tanya AI'], [54, 'Bacakan teks']] as const;
  const errors: Record<string, string> = {
    'dispatch/permission-required': 'Periksa izin sesi.',
    'dispatch/feature-disabled': 'Aktifkan fitur di Izin sesi.',
    'dispatch/safe-mode-blocked': 'Mode aman sedang aktif. Periksa kontrol Windows dan tunggu pemeriksaan selesai.',
    'dispatch/service-unavailable': 'Layanan belum siap. Coba lagi sebentar.',
  };
  let settings = $state<Settings>({ grantedPermissions: [], enabledFeatureIds: [] });
  let configuring = $state(true);
  let changing = $state(false);
  let job = $state<Job | null>(null);
  let language = $state('id');
  let people = $state(2);
  let draft = $state('');
  let output = $state('');
  let message = $state('Pilih izin dan fitur yang kamu butuhkan untuk sesi ini.');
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
    configuring = false;
    cooldown = true;
    message = 'Menunggu pemeriksaan mode aman Windows…';
    timer = setTimeout(() => {
      cooldown = false;
      message = 'Tahan Alt + R + V atau aktifkan Hey Reva.';
    }, 8500);
  }

  onMount(() => {
    void wake('status');
    const current = getCurrentWebviewWindow();
    const listeners = [
      current.listen<string>('voice:state', event => { message = event.payload; }),
      current.listen('voice:wake', () => { void wake('status'); }),
      current.listen<string>('voice:answer', event => { output = event.payload; }),
    ];
    invoke<Settings>('get_settings_snapshot').then(value => {
      settings = value;
      if (features.some(([id]) => ready(id))) {
        configuring = false;
        message = 'Siap membantu.';
      }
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
      const request = { op, lang: language, people,
        text: op === 'note' ? category + ': ' + journalText : op === 'journal' ? journalText :
          op === 'record' || op === 'meeting' ? '' : draft };
      const result = await invoke<Result>('voice_action', { request });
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
  <header>
    <div class="logo" aria-hidden="true">{#each [8,16,23,13,7] as height (height)}<i style:height={height + 'px'}></i>{/each}</div>
    <h1>REVA</h1><span class="tag">Asisten pribadi</span>
    <button class="last" aria-expanded={keyOpen} aria-controls="api-keys" onclick={() => keyOpen = !keyOpen}>Kunci API</button>
    <button onclick={() => configuring = !configuring} aria-expanded={configuring}>
      {configuring ? 'Kembali ke asisten' : 'Izin sesi'}
    </button>
  </header>
  <details id="api-keys" bind:open={keyOpen} ontoggle={event => {
    if (!event.currentTarget.open) { clearTimeout(statusRetry); keyRows = []; keyMessage = ''; }
    else if (keysAllowed) void keys();
  }}>
    <summary>Kunci API · Perangkat ini</summary>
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
  </details>
  <details>
    <summary>Tampilan Dynamic Island</summary>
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
  </details>
  {#if configuring}
    <h2>Izin sesi</h2>
    <p>Izin ini berlaku untuk fitur REVA lain yang memerlukannya, sampai aplikasi ditutup. Mencabut izin menghentikan fitur terkait.</p>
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
      </section>
      <section>
        <h3>Fitur</h3>
        {#each features as [id,name] (id)}
          <label class="row">
            <input type="checkbox" disabled={changing} checked={enabled(id)}
              onchange={(e) => update({kind:'feature-enabled',featureId:id,enabled:e.currentTarget.checked})} />
            <span>{name}<small>{id === 49 ? 'Jaringan dan model lokal' : 'Jaringan, model lokal dan mikrofon'}</small></span>
          </label>
        {/each}
        <p>Kontrol Windows membantu mode aman memeriksa kapan fitur boleh dipakai. Cadangan yang memakai saldo OpenRouter tetap memerlukan izin.</p>
      </section>
    </div>
    <p>Alt + R + V memulai perintah. Audio dikirim ke Groq, teks ke Gemini, lalu jawaban ke Fish. Tidak ada konfirmasi kedua untuk alur ini. Kata panggil dinyalakan terpisah. Jika kamu mengisi kunci OpenRouter gratis, cadangan Fish dapat mengirim naskah dan ID suara lewat OpenRouter saat kuota langsung habis.</p>
    <button class="primary" disabled={changing} onclick={setup}>Izinkan semua di atas untuk sesi ini</button>
    <button disabled={changing} onclick={() => configuring = false}>Pakai pilihan saya</button>
  {:else}
    <h2>Apa yang bisa kubantu?</h2>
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
      <label>Pembicara <select bind:value={people} disabled={!!job}>
        <option value={0}>Tanpa label</option>
        {#each Array.from({length:12},(_,i)=>i+1) as number (number)}
          <option value={number}>{number} orang</option>
        {/each}
      </select></label>
      <button class="last" disabled={!!job || !ready(61)} onclick={() => processInput('record')}>Rekam 6 detik · Groq</button>
      <button class="primary" disabled={!!job || !ready(61)} onclick={() => processInput('meeting')}>Pilih rekaman</button>
    </section>
    <p>Groq mengubah suara menjadi teks. Komputer ini memperkirakan siapa yang bicara. Periksa label sebelum memakai hasilnya.</p>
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
    <p>Fish mencoba dua jalur gratis. Cadangan berbayar lewat OpenRouter perlu persetujuan terpisah. Batas suara 1.200 byte.</p>
    {#if output}
      <section class="editor result">
        <h3>Hasil terakhir</h3>
        <pre>{output}</pre>
        <button disabled={!!job} onclick={() => draft = output}>Ganti naskah dengan hasil</button>
        <button disabled={!!job} onclick={() => output = ''}>Hapus hasil</button>
      </section>
    {/if}
  {/if}
  <footer role="status">
    <span>{message}</span>
    {#if job}<button class="last" onclick={cancel}>Hentikan</button>{/if}
  </footer>
</main>

<style>
  main {height:100%;overflow:auto;padding:23px clamp(22px,4vw,50px);color-scheme:light;
    background:#f5f7f6;color:#15332e;font:14px/1.45 'Segoe UI Variable','Segoe UI',sans-serif}
  header,.controls,footer {display:flex;align-items:center;gap:10px;flex-wrap:wrap}
  header {padding-bottom:17px;border-bottom:1px solid #dce5e1}
  .logo {display:flex;align-items:center;justify-content:center;gap:3px;background:#106956;width:39px;height:39px;border-radius:14px}
  i {width:3px;border-radius:3px;background:#e6fff6}
  h1 {font-size:18px;letter-spacing:1.6px;margin:0}
  .tag,small,p {color:#526c66}
  h2 {margin:22px 0 14px;font-size:26px;font-weight:620;letter-spacing:-.6px}
  h3 {font-size:16px;margin:0 0 10px}
  button,select {font:inherit;font-weight:550;border:1px solid #c7d8d2;color:#1a453e;
    background:#fff;border-radius:10px;padding:9px 13px;cursor:pointer}
  select {padding:7px;margin-left:3px}
  .primary {color:white;background:#116955;border-color:#116955}
  button:hover:enabled {box-shadow:0 2px 6px #14382a22;border-color:#126b59}
  button:disabled {opacity:.52;cursor:default}
  .last {margin-left:auto}
  p {font-size:13px;margin:10px 0 18px}
  .permissions {display:grid;grid-template-columns:1fr 1fr;gap:18px;margin:18px 0}
  .permissions section,.editor {border:1px solid #dce5df;background:white;border-radius:18px;padding:19px}
  .row {display:flex;gap:9px;padding:11px 0;cursor:pointer;font-weight:600}
  input {width:17px;height:17px;accent-color:#116955}
  details {margin:14px 0;padding:14px 16px;background:white;border:1px solid #dce5df;border-radius:16px}
  summary {cursor:pointer;font-weight:600}
  .key-list {display:grid;grid-template-columns:repeat(auto-fit,minmax(225px,1fr));gap:9px;margin-bottom:14px}
  .key-list div {display:grid;grid-template-columns:1fr auto;gap:3px 8px;align-items:center;padding:12px;background:#f3f7f5;border-radius:12px}
  .key-list button {grid-column:2;grid-row:1/3;padding:6px 10px}
  .key-list .stored {color:#0a6852;font-weight:600}
  details[open] summary {margin-bottom:12px}
  .note {flex:1;min-width:160px;border-radius:10px;padding:0 12px;border:1px solid #c7d8d2;height:38px;font:inherit;color:inherit}
  small {display:block;font-size:12px;font-weight:400}
  .editor label {font-size:15px;font-weight:600}
  .editor small {float:right}
  textarea,pre {width:100%;user-select:text;white-space:pre-wrap;overflow-wrap:anywhere;font:15px/1.5 'Segoe UI',sans-serif;color:inherit}
  textarea {border:0;resize:vertical;margin:9px 0;min-height:76px;padding:6px;background:white}
  pre {max-height:210px;overflow:auto}
  footer {position:sticky;bottom:0;background:#e0f0e9;color:#154f40;padding:13px 17px;border-radius:12px;margin:17px 0 0}
  .result button {margin-right:8px}
</style>
