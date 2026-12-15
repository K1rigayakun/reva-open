import { alarmDue, orderDue, renewalDue, type AlarmEntry, type DueAlarm } from './reminder';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { agendaRows, shiftDay, clock } from './agenda';
import { dayKey, type Note } from './tools';

export type AgendaSettings={enabledFeatureIds:number[];grantedPermissions:string[]};

// island_days requires both note features. A meeting must be readable by the
// reminder routine before the draft can offer to save it.
export function agendaBlock({enabledFeatureIds,grantedPermissions}:AgendaSettings){
  for(const feature of [236,211]){
    if(!enabledFeatureIds.includes(feature))return {feature,error:'dispatch/feature-disabled'};
  }
  if(!grantedPermissions.includes('local_files_or_storage'))return {feature:211,error:'dispatch/permission-required'};
  if(!grantedPermissions.includes('windows_system_control'))return {feature:211,error:'dispatch/safe-mode-blocked'};
  return null;
}

export const scheduleKey='reva.routine.v1';
export const defaults={
  morning:false, start:'07:00', evening:false, end:'17:00',
  quiet:false, from:'21:00', until:'07:00', meetings:true
};
export type Routine=typeof defaults;
const validTime=(value:string)=>/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(value);
export function schedule():Routine{
  try{
    const s=JSON.parse(localStorage.getItem(scheduleKey)||'{}');
    for(const [k,v] of Object.entries(defaults)){
      if(typeof v!==typeof s[k]||typeof v==='string'&&!validTime(s[k]))return {...defaults};
    }
    return s;
  }catch{return {...defaults}}
}

function quiet(t:string,p:Routine){
  if(!p.quiet)return false;
  return p.from<p.until ? t>=p.from&&t<p.until : t>=p.from||t<p.until;
}
function due(p:Routine,now:Date){
  const t=clock(now.getHours()*60+now.getMinutes()).replace('.',':');
  if(quiet(t,p))return '';
  if(p.evening&&p.end<=t)return 'evening';
  if(p.morning&&p.start<=t&&t<(p.evening?p.end:'12:00'))return 'morning';
  return '';
}

type Daily={id:string;heading:string;summary:string};
type Entry=AlarmEntry & Pick<Note,'pinned'>;
function digest(data:Entry[],now:Date,slot:string,avoidMeetings:boolean){
  const entries=data.map(item=>({...item,link:'',color:'',updated:0,revision:''}));
  const today=agendaRows(entries,now);
  const active=today.filter(r=>!r.done);
  const minute=now.getHours()*60+now.getMinutes();
  const underway=active.some(r=>r.timing?.end && r.timing.start<=minute && minute<r.timing.end &&
    /\b(?:rapat|meet(?:ing)?|zoom|panggilan|konferensi)\b/i.test(r.title));
  if(avoidMeetings&&underway)return null;
  const evening=slot==='evening';
  const main=evening?(today.length-active.length)+' selesai · '+active.length+' masih terbuka'
    : active.length+' kegiatan · '+active.filter(r=>r.priority).length+' prioritas';
  const info=[main];
  const clashes=active.filter(r=>r.conflict);
  if(clashes.length)info.push(clashes.length+' kegiatan bentrok');
  const decision=active.find(r=>r.decision);
  if(decision)info.push('Perlu keputusan'+(decision.timing?' pukul '+clock(decision.timing.start):''));
  if(evening){
    const tomorrow=agendaRows(entries,shiftDay(now,1)).filter(r=>!r.done);
    info.push(tomorrow.length+' kegiatan besok');
  }else{
    const upcoming=active.find(r=>r.timing&&r.timing.start>minute);
    if(upcoming?.timing)info.push('Berikutnya pukul '+clock(upcoming.timing.start));
  }
  return {id:dayKey(now)+'-'+slot,heading:evening?'Rekap sore':'Agenda pagi',summary:info.join(' · ')};
}

// Load calendar entries only on changes, wake-up and date changes.
// Announcements never include titles. Persist just the identifiers seen today.
export function runRoutine(
  publish:(entry:Daily|null,unread:boolean)=>void,
  alerts:(items:DueAlarm[],fresh:boolean,quiet:boolean)=>void
){
  let timer:ReturnType<typeof setTimeout>|undefined;
  let revision=0,disposed=false,delivered='',loadedDay='',lastTick=0;
  let cache:Entry[]|undefined;
  let renewals:DueAlarm[]=[];
  const seen='reva.routine.seen',history='reva.routine.alarms';
  function clear(){
    cache=undefined;renewals=[];delivered='';publish(null,false);alerts([],false,true);
  }
  function notify(rows:Entry[],now:Date,p:Routine){
    const dueNow=rows.map(r=>alarmDue(r,now)).filter((r):r is DueAlarm=>!!r);
    dueNow.push(...orderDue(rows,now),...renewals);
    const t=clock(now.getHours()*60+now.getMinutes()).replace('.',':');
    const prior=localStorage.getItem(history)||'';
    const old=new Set(prior.split('|'));
    const fresh=(r:DueAlarm)=>(r.members??[r.id]).some(id=>!old.has(id));
    const first=dueNow.findIndex(fresh);
    if(first>0)dueNow.unshift(...dueNow.splice(first,1));
    const current=dueNow.flatMap(r=>r.members??[r.id]).join('|');
    if(!current&&prior)localStorage.removeItem(history);
    else if(current!==prior)localStorage.setItem(history,current);
    alerts(dueNow,first>=0,quiet(t,p));
    const slot=due(p,now);
    if(!slot){
      if(delivered){delivered='';publish(null,false)}
      return;
    }
    const id=dayKey(now)+'-'+slot;
    if(id===delivered)return;
    const item=digest(rows,now,slot,p.meetings);
    delivered=item?.id||'';
    publish(item,!!item&&localStorage.getItem(seen)!==item.id);
  }
  async function run(){
    clearTimeout(timer);
    if(disposed)return;
    const token=++revision;
    const now=new Date();
    if(now.valueOf()-lastTick>100_000||now.valueOf()<lastTick||loadedDay!==dayKey(now))clear();
    lastTick=now.valueOf();
    timer=setTimeout(run,60_000-(now.getSeconds()*1000+now.getMilliseconds())+50);
    try{
      const flags=await invoke<AgendaSettings>('get_settings_snapshot');
      if(token!==revision||disposed)return;
      if(agendaBlock(flags)){clear();return}
      const rows=cache??await invoke<Entry[]>('island_days');
      if(token!==revision||disposed)return;
      const readyAt=new Date();
      if(!cache||loadedDay!==dayKey(readyAt))renewals=renewalDue(rows,readyAt);
      cache=rows;loadedDay=dayKey(readyAt);
      notify(rows,readyAt,schedule());
    }catch{
      if(token===revision)clear();
    }
  }
  function reset(){
    revision++;clear();
    clearTimeout(timer);
    if(!disposed)timer=setTimeout(run,400);
  }
  function storage(e:StorageEvent){if(!e.key||e.key===scheduleKey)reset()}
  const hooks=[
    listen('notes:changed',reset),
    listen('agenda:changed',reset),
    listen('safe-mode:changed',reset),
    listen<{permission:string;sourceFeatureId?:number;state:string}>('permission:status-changed',e=>{
      if(e.payload.sourceFeatureId!=null&&e.payload.state==='granted')return;
      if(['local_files_or_storage','windows_system_control'].includes(e.payload.permission))reset();
    })
  ];
  window.addEventListener('storage',storage);
  void run();
  return ()=>{
    disposed=true;revision++;clearTimeout(timer);
    window.removeEventListener('storage',storage);
    for(const sub of hooks)void sub.then(stop=>stop());
  };
}
