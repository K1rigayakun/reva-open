<script lang="ts">
  import { onMount } from 'svelte';
  import { onEvent } from '../services/event-client';
  import { tool } from './tools';

  type Item={title:string;when:string;from?:string;unread?:boolean};
  type Result={items:Item[];more:boolean};
  let {service,settings,busy}:{
    service:'gmail'|'calendar';settings:()=>void;busy:(value:boolean)=>void
  }=$props();

  const mail=$derived(service==='gmail');
  const label=$derived(mail?'Gmail':'Kalender Google');
  const limit=$derived(mail?12:60);
  let ready=$state(false),pending=$state(false),message=$state(''),needsAccess=$state(false);
  let result=$state.raw<Result|null>(null);
  let generation=0,alive=false,activeTicket='';

  const errors=new Map([
    ['Dibatalkan.','Pembacaan dibatalkan.'],
    ['Operasi dibatalkan.','Pembacaan dibatalkan.'],
    ['google/client','Pilih berkas JSON klien OAuth Google untuk aplikasi desktop.'],
    ['google/setup','Periksa setelan klien OAuth Google dan layanan yang diaktifkan.'],
    ['google/consent','Persetujuan Google belum selesai. Coba lagi lewat browser.'],
    ['google/timeout','Waktu untuk memberi izin sudah habis. Coba lagi.'],
    ['google/denied','Google menolak akses baca. Periksa akun dan izin yang dipilih.'],
    ['google/request','Google belum dapat memberikan data. Periksa koneksi lalu coba lagi.'],
    ['google/busy','Permintaan Google lain masih berjalan.'],
    ['dispatch/safe-mode-blocked','Mode aman aktif. Tunggu pemeriksaan Windows selesai.']
  ]);

  function clear(){
    generation++;
    if(activeTicket){
      const ticket=activeTicket;
      activeTicket='';
      void tool('google-cancel',{ticket}).catch(()=>{});
    }
    result=null;
    message='';
    needsAccess=false;
  }
  function revoke(permission:boolean){
    if(!alive)return;
    clear();
    needsAccess=permission;
    message=permission?'Izin sesi berubah. Akses baca dihentikan.':'Mode aman aktif. Akses baca dihentikan.';
  }

  onMount(()=>{
    alive=true;
    const subscriptions=[
      onEvent('safe-mode:changed',event=>{
        if(event.mode!=='inactive')revoke(false);
      }),
      onEvent('permission:status-changed',event=>{
        if(event.state!=='granted' && ['network','local_files_or_storage','windows_system_control'].includes(event.permission)){
          revoke(true);
        }
      })
    ];
    void Promise.all(subscriptions).then(()=>{
      if(alive)ready=true;
    }).catch(()=>{
      if(alive)message='Pemantauan izin belum siap. Buka kembali panel ini.';
    });
    return ()=>{
      alive=false;clear();
      if(pending){pending=false;busy(false)}
      for(const sub of subscriptions)void sub.then(off=>off()).catch(()=>{});
    };
  });

  // Display only bounded text supplied in the response schema. Neither provider
  // errors nor other fields of a response are forwarded to the view.
  function clean(input:unknown,max:number) {
    return typeof input==='string'?input.replace(/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g,' ').trim().slice(0,max):'';
  }

  async function read(){
    if(!ready || !alive || pending)return;
    clear();
    const version=generation,target=service,ticket=crypto.randomUUID();
    activeTicket=ticket;
    pending=true;busy(true);
    try{
      const data=await tool<Result>('google-read',{service:target,ticket});
      if(!alive || generation!==version || target!==service)return;
      if(!Array.isArray(data?.items))throw 'google/request';
      const items=data.items.slice(0,limit).map(item=>({
        title:clean(item.title,360),when:clean(item.when,120),
        from:mail?clean(item.from,220):'',unread:mail && item.unread===true
      }));
      result={items,more:data.more===true||data.items.length>limit};
    }catch(e){
      if(!alive || generation!==version || target!==service)return;
      const code=typeof e==='string'?e:(e as {code?:string})?.code||'';
      needsAccess=code==='dispatch/feature-disabled'||code==='dispatch/permission-required';
      message=needsAccess?'Akses Google belum aktif.':errors.get(code)||'Data belum dapat dibaca. Coba lagi nanti.';
    }finally{
      if(activeTicket===ticket)activeTicket='';
      if(alive){pending=false;busy(false)}
    }
  }
</script>

<section aria-label={label} aria-busy={pending}>
  {#if result}
    <header>
      <div>
        <h2>{mail?'Kotak masuk':'Tujuh hari ke depan'}</h2>
        <small>{label} · {result.items.length} {mail?'email':'acara'}{result.more?' ditampilkan dari hasil yang lebih banyak':''}</small>
      </div>
      <button onclick={clear}>Tutup hasil</button>
    </header>
    <ul>
      {#each result.items as item,index (index)}
        <li>
          <div class="meta">
            {#if item.unread}<strong>Belum dibaca</strong>{/if}
            {#if item.from}<bdi>{item.from}</bdi>{/if}
            <time>{item.when}</time>
          </div>
          <bdi>{item.title || (mail?'Tanpa subjek':'Tanpa judul')}</bdi>
        </li>
      {:else}
        <li>{mail?'Kotak masuk kosong.':'Tidak ada acara dalam tujuh hari ini.'}</li>
      {/each}
    </ul>
  {:else}
    <h2>{mail?'Periksa kotak masuk':'Lihat agenda tujuh hari'}</h2>
    {#if mail}
      <p>REVA hanya membaca subjek, pengirim, waktu, dan status baca hingga 12 email di kotak masuk.</p>
    {:else}
      <p>REVA membaca judul dan waktu hingga 60 acara selama tujuh hari, mulai hari ini menurut waktu lokal.</p>
    {/if}
    <ol>
      <li>Pilih berkas JSON klien OAuth Google milikmu untuk aplikasi desktop di Windows. Kunci Gemini tidak digunakan.</li>
      <li>Pilih akun dan setujui akses baca di browser Google. Kamu tidak perlu menempelkan token.</li>
    </ol>
    <small>Sekali baca. REVA tidak mengirim atau mengubah apa pun.</small>
    {#if message}<p role="status">{message}</p>{/if}
    {#if needsAccess}
      <p>Di Pengaturan › Kunci API, buka pengelola dan periksa izin sesi.</p>
      <button class="accent" disabled={pending} onclick={settings}>Buka pengaturan</button>
    {:else}
      <button class="accent" disabled={!ready||pending} onclick={read}>
        {pending?'Menunggu Google…':'Hubungkan '+label}
      </button>
    {/if}
  {/if}
</section>

<style>
  section{--accent:var(--reva-accent,#e1d9ff);line-height:1.5;overflow-wrap:anywhere;padding:4px 3px}
  header,.meta{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
  header{justify-content:space-between}
  h2{font-size:20px;font-weight:580;letter-spacing:-.3px;margin:0}
  p{margin:8px 0}
  small,.meta{font-size:13px;color:#e5e9f4}
  small{display:block}
  ol{padding:0 0 0 22px;margin:13px 0}
  ol li{padding:3px 0 3px 4px}
  ol li::marker,strong,[role=status]{color:var(--accent);font-weight:600}
  button.accent{margin-top:14px}
  ul{padding:0;margin:12px 0 0;list-style:none}
  ul li{border-top:1px solid #fff2;padding:12px 0 13px;font-size:16px}
  .meta{margin-bottom:3px;gap:4px 10px}
  .meta bdi{min-width:0;flex:1 1 13em}
  time{font-variant-numeric:tabular-nums}
</style>
