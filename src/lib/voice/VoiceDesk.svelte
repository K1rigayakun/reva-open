<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';

  type Settings = { enabledFeatureIds: number[]; grantedPermissions: string[] };
  type Job = 'record' | 'meeting' | 'speak' | 'gemini' | 'deepseek';
  type Result = { message: string; text: string | null };
  const scopes = [
    ['network', 'Jaringan', 'Menghubungi penyedia yang kamu pilih.'],
    ['local_model_runtime', 'Model lokal', 'Memisahkan pembicara dengan CPU.'],
    ['microphone', 'Mikrofon', 'Rekaman dimulai setelah konfirmasi.'],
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

  const permitted = (key: string) => settings.grantedPermissions.includes(key);
  const enabled = (id: number) => settings.enabledFeatureIds.includes(id);
  function ready(id: number) {
    return enabled(id) && permitted('network') && permitted('local_model_runtime')
      && (id === 49 || permitted('microphone'));
  }

  onMount(() => {
    invoke<Settings>('get_settings_snapshot').then(value => {
      settings = value;
      if (features.some(([id]) => ready(id))) {
        configuring = false;
        message = 'Siap membantu.';
      }
    }).catch(() => { message = 'Pengaturan tidak dapat dibaca.'; });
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
    message = 'Periksa jendela konfirmasi REVA. Tunggu hingga hasil tersedia.';
    try {
      const request = { op, lang: language, people,
        text: op === 'record' || op === 'meeting' ? '' : draft };
      const result = await invoke<Result>('voice_action', { request });
      message = result.message;
      if (result.text) output = result.text;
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
    <div class="logo" aria-hidden="true">{#each [8,16,23,13,7] as height}<i style:height={height + 'px'}></i>{/each}</div>
    <h1>REVA</h1><span class="tag">Asisten pribadi</span>
    <button class="last" onclick={() => configuring = !configuring} aria-expanded={configuring}>
      {configuring ? 'Kembali ke asisten' : 'Izin sesi'}
    </button>
  </header>
  {#if configuring}
    <h2>Izin sesi</h2>
    <p>Izin ini berlaku untuk fitur REVA lain yang memerlukannya, sampai aplikasi ditutup. Mencabut izin menghentikan fitur terkait.</p>
    <div class="permissions">
      <section>
        <h3>Akses perangkat</h3>
        {#each scopes as [key,label,description]}
          <label class="row">
            <input type="checkbox" disabled={changing} checked={permitted(key)}
              onchange={(e) => update({kind:'permission-consent',permission:key,granted:e.currentTarget.checked})} />
            <span>{label}<small>{description}</small></span>
          </label>
        {/each}
      </section>
      <section>
        <h3>Fitur</h3>
        {#each features as [id,name]}
          <label class="row">
            <input type="checkbox" disabled={changing} checked={enabled(id)}
              onchange={(e) => update({kind:'feature-enabled',featureId:id,enabled:e.currentTarget.checked})} />
            <span>{name}<small>{id === 49 ? 'Jaringan dan model lokal' : 'Jaringan, model lokal dan mikrofon'}</small></span>
          </label>
        {/each}
        <p>Kontrol Windows membantu mode aman memeriksa kapan fitur boleh dipakai. REVA selalu meminta persetujuan sebelum mengirim data.</p>
      </section>
    </div>
    <button class="primary" disabled={changing} onclick={() => configuring = false}>Buka ruang kerja</button>
  {:else}
    <h2>Apa yang bisa kubantu?</h2>
    <section class="controls">
      <label>Bahasa <select bind:value={language} disabled={!!job}>
        <option value="id">Indonesia</option><option value="en">Inggris</option></select></label>
      <label>Pembicara <select bind:value={people} disabled={!!job}>
        <option value={0}>Tanpa label</option>
        {#each Array.from({length:12},(_,i)=>i+1) as number}
          <option value={number}>{number} orang</option>
        {/each}
      </select></label>
      <button class="last" disabled={!!job || !ready(61)} onclick={() => processInput('record')}>Rekam 6 detik</button>
      <button class="primary" disabled={!!job || !ready(61)} onclick={() => processInput('meeting')}>Pilih rekaman</button>
    </section>
    <p>Groq mengubah suara menjadi teks. Komputer ini memperkirakan siapa yang bicara. Periksa label sebelum memakai hasilnya.</p>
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
  small {display:block;font-size:12px;font-weight:400}
  .editor label {font-size:15px;font-weight:600}
  .editor small {float:right}
  textarea,pre {width:100%;user-select:text;white-space:pre-wrap;overflow-wrap:anywhere;font:15px/1.5 'Segoe UI',sans-serif;color:inherit}
  textarea {border:0;resize:vertical;margin:9px 0;min-height:76px;padding:6px;background:white}
  pre {max-height:210px;overflow:auto}
  footer {position:sticky;bottom:0;background:#e0f0e9;color:#154f40;padding:13px 17px;border-radius:12px;margin:17px 0 0}
  .result button {margin-right:8px}
</style>
