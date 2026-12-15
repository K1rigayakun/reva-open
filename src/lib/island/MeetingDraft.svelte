<script module lang="ts">
  // Several proposed meetings can share one reply. Serialise their final
  // calendar reads and writes so two confirmations cannot reserve one slot.
  let reserving=false;
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import Access from './Access.svelte';
  import { agendaRows, clock } from './agenda';
  import { reminderPrefix } from './reminder';
  import { agendaBlock, type AgendaSettings } from './routine';
  import { dayKey, problem, tool, type Note } from './tools';

  type Draft={
    day:string; start:number; end:number|null; remind:number; kind:string; topic:string; fixed?:boolean
  };
  let { draft,saved,busy,cancelled }:{draft:Draft; saved:(when:Date)=>void; busy:(value:boolean)=>void;cancelled:()=>void}=$props();
  const id=crypto.randomUUID();
  let day=$state(''),topic=$state(''),begin=$state(''),finish=$state(''),alarm=$state('');
  let offset=$state<number|undefined>(5),fixed=$state(false),suggested=$state(false);
  let rows=$state.raw<Note[]>([]),phase=$state<'loading'|'ready'|'saving'|'saved'|'cancelled'>('loading');
  let error=$state(''),loaded=$state(false),actual=$state('');
  let blocked=$state<ReturnType<typeof agendaBlock>>(null);
  const kind=$derived(['Google Meet','Zoom'].includes(draft.kind)?draft.kind:'Rapat');
  const start=$derived(minutes(begin)),end=$derived(minutes(finish));
  const remind=$derived(fixed?minutes(alarm):start-(offset??NaN));
  const date=$derived(new Date(day+'T12:00:00'));
  const validDay=$derived(Number.isFinite(date.valueOf())&&dayKey(date)===day);
  const times=$derived(validDay&&Number.isInteger(start)&&Number.isInteger(end)&&end>start);
  const validAlarm=$derived(Number.isInteger(remind)&&remind>=0&&remind<start);
  const title=$derived([clock(start)+'–'+clock(end),kind,topic.trim()].filter(Boolean).join(' '));
  const dateLabel=$derived(validDay?date.toLocaleString('id-ID',{weekday:'long',day:'numeric',month:'long',year:'numeric'}):'');
  const check=$derived(inspect(rows));
  const ready=$derived(phase==='ready' && loaded && !check.block);

  function minutes(value:string){
    return /^([01]\d|2[0-3]):[0-5]\d$/.test(value)?Number(value.slice(0,2))*60+Number(value.slice(3)):NaN;
  }
  function time(n:number){
    return Number.isInteger(n)&&n>=0&&n<1440?clock(n).replace('.',':'):'';
  }
  function inspect(notes:Note[]){
    if(!times)return {block:'Pilih tanggal dan waktu selesai setelah mulai pada hari yang sama.'};
    if(!validAlarm)return {block:'Pilih pengingat sebelum rapat pada hari yang sama.'};
    const when=new Date(day+'T'+time(remind));
    if(!Number.isFinite(when.valueOf()) || when.valueOf()<=Date.now())
      return {block:'Waktu pengingat sudah lewat. Pilih waktu yang akan datang.'};
    const agenda=agendaRows(notes,date);
    if(agenda.some(row=>row.title.trim().toLowerCase()===title.toLowerCase()))
      return {block:'Rapat ini sudah ada di kalender.'};
    const occupied=agenda.filter(row=>!row.done);
    const clash=occupied.find(({timing:t})=>t&&t.from<end&&(t.end??t.start+1)>start);
    if(clash)return {block:'Bentrok dengan “'+clash.title.slice(0,110)+'” di kalender lokal. Geser jam rapat.'};
    const incomplete=occupied.some(row=>!row.timing?.end);
    return {block:'',incomplete};
  }
  function reschedule(value:string){
    const duration=end-start;
    if(duration>0)finish=time(minutes(value)+duration);
    begin=value;error='';
  }
  function switchReminder(mode:string){
    if(validAlarm){
      if(mode==='fixed')alarm=time(remind);
      else offset=start-remind;
    }
    fixed=mode==='fixed';error='';
  }

  async function readAgenda(){
    loaded=false;rows=[];blocked=null;
    blocked=agendaBlock(await invoke<AgendaSettings>('get_settings_snapshot'));
    if(blocked)return;
    rows=await tool<Note[]>('list');
    loaded=true;
  }
  function failed(e:unknown){
    loaded=false;rows=[];
    if(e==='dispatch/safe-mode-blocked'||e==='dispatch/permission-required')blocked={feature:211,error:e};
    else error=problem(e);
  }
  async function refresh(){
    phase='loading';error='';
    try{await readAgenda()}
    catch(e){failed(e)}
    finally{phase='ready'}
  }
  function retry(){
    if(phase==='ready')void refresh();
  }
  onMount(()=>{
    day=draft.day;
    topic=draft.topic.replace(/\s+/g,' ').trim();
    begin=time(draft.start);
    finish=time(draft.end??draft.start+30);
    suggested=draft.end===null;
    fixed=draft.fixed===true;
    const reminder=Number.isFinite(draft.remind)?draft.remind:draft.start-5;
    alarm=time(reminder);
    offset=draft.start-reminder;
    void refresh();
  });

  async function confirm(){
    if(!ready)return;
    if(reserving){error='Tunggu sampai agenda sebelumnya tersimpan.';return}
    reserving=true;busy(true);phase='saving';error='';
    const oldCheck=check;
    try{
      await readAgenda();
      if(!loaded)return;
      const latest=inspect(rows);
      if(latest.block)return;
      if(!oldCheck.incomplete && latest.incomplete){
        error='Agenda berubah selama pemeriksaan. Tinjau kembali.';return;
      }
      actual=dateLabel+' · '+title+' · Pengingat '+clock(remind);
      const link=reminderPrefix+(fixed?clock(remind):'before:'+(start-remind));
      await tool<Note>('save-meeting',{id,revision:'',day,text:title,link,color:'lilac',pinned:false});
      phase='saved';
    }catch(e){failed(e)}
    finally{
      reserving=false;
      if(phase==='saving')phase='ready';
      busy(false);
    }
    if(phase==='saved')saved(date);
  }
</script>

{#if phase==='saved'}
  <p role="status">Tersimpan di kalender lokal. {actual}.</p>
{:else if phase==='cancelled'}
  <p role="status">Draf dibatalkan.</p>
{:else}
  <fieldset disabled={phase!=='ready'} aria-label="Rencana rapat lokal">
    <div class="schedule">
      <label>Topik
        <input maxlength="180" placeholder="Nama rapat" bind:value={topic} oninput={()=>error=''}/>
      </label>
      <label>Tanggal
        <input type="date" bind:value={day} oninput={()=>error=''}/>
      </label>
      <label>Mulai
        <input type="time" value={begin} oninput={e=>reschedule(e.currentTarget.value)}/>
      </label>
      <label>Selesai
        <input type="time" bind:value={finish} oninput={()=>{suggested=false;error=''}}/>
      </label>
    </div>
    <div class="alarm">
      <label>Pengingat rapat ini
        <select value={fixed?'fixed':'relative'} onchange={e=>switchReminder(e.currentTarget.value)}>
          <option value="relative">Menit sebelumnya</option>
          <option value="fixed">Jam tetap</option>
        </select>
      </label>
      {#if fixed}
        <label>Pukul<input type="time" bind:value={alarm} oninput={()=>error=''}/></label>
      {:else}
        <label>Menit<input type="number" min="1" max="1439" step="1" bind:value={offset} oninput={()=>error=''}/></label>
      {/if}
      {#if suggested}<small>Usulan durasi 30 menit</small>{/if}
    </div>
    {#if phase==='loading'}
      <p>Memeriksa agenda…</p>
    {:else}
      {#if times && validAlarm}
        <strong>{dateLabel} · {clock(start)}–{clock(end)} · Ingatkan {clock(remind)}</strong>
        <p>{kind} {topic.trim()}</p>
      {/if}
      {#if error}<p role="alert">{error}</p>{/if}
      {#if blocked}
        <p>Pengingat rapat perlu akses ke kalender lokal selama sesi ini.</p>
        <Access feature={blocked.feature} error={blocked.error} read {retry}/>
      {:else if !loaded && phase==='ready'}
        <button onclick={retry}>Periksa lagi</button>
      {:else if !loaded}
        <p>Memeriksa agenda…</p>
      {:else if check.block}
        <p role="alert">{check.block}</p>
      {:else if check.incomplete}
        <p>Ada agenda lokal tanpa jam lengkap. Waktu luang belum pasti.</p>
      {:else}
        <p>Tidak ada bentrok di kalender lokal.</p>
      {/if}
      {#if loaded && times && validAlarm}
        <small>Kalender Google belum diperiksa.</small>
      {/if}
      <div class="actions">
        <small>Tanpa tautan atau undangan.</small>
        <button onclick={()=>{phase='cancelled';cancelled()}}>Batal</button>
        <button class="accent" disabled={!ready} onclick={confirm}>{phase==='saving'?'Menyimpan…':'Simpan di kalender'}</button>
      </div>
    {/if}
  </fieldset>
{/if}

<style>
  fieldset{min-width:0;padding:0;margin:9px 0 0;border:0;color:inherit;container-type:inline-size}
  .schedule,.alarm{display:grid;gap:9px;align-items:end;margin-bottom:10px}
  .schedule{grid-template-columns:1.4fr 1.2fr 1fr 1fr}
  .alarm{grid-template-columns:1.6fr 1fr 2fr}
  label{display:grid;gap:4px;color:#e9ecf6;font-size:13px;min-width:0}
  label :is(input,select){width:100%;min-width:0;box-sizing:border-box;color-scheme:dark;padding:7px 9px}
  strong{font-size:14px;color:var(--reva-accent,#e6ddf9)}
  p,small{font-size:13px;color:#e4e8ef;margin:4px 0}
  [role=alert]{color:#ffe2bf}
  .actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-top:9px}
  .actions small{margin-right:auto}
  @container (max-width:570px){
    .schedule{grid-template-columns:repeat(2,minmax(0,1fr))}
    .alarm{grid-template-columns:minmax(0,1.6fr) minmax(0,1fr)}
    .actions small,.alarm small{grid-column:1/-1;flex-basis:100%}
  }
  @container (max-width:300px){.schedule,.alarm{grid-template-columns:1fr}}
</style>
