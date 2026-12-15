import {clock,interval} from './agenda';
import {dayKey} from './tools';

export const reminderPrefix='REVA:reminder:v1:';
export type AlarmEntry={id:string;day:string;text:string;reminder?:string;contact?:string|null;due?:string|null};
export type DueAlarm={id:string;message:string;orders?:boolean;members?:string[]};

// Group multiple customers on the bell. Their identities and proof text never
// leave the order book. Each milestone becomes urgent independently.
export function orderDue(entries:AlarmEntry[],now:Date):DueAlarm[]{
  const result:DueAlarm[]=[];
  const minute=Math.floor(now.valueOf()/60000),day=dayKey(now);
  for(const field of ['contact','due'] as const){
    const label=field==='contact'?'Beri kabar':'Serahkan hasil';
    const tasks:{id:string;left:number}[]=[];
    for(const entry of entries){
      const stamp=entry[field];
      if(!stamp)continue;
      const left=Date.parse(stamp)/60000-minute;
      if(!Number.isInteger(left)||left>30)continue;
      const phase=left>0?'soon':'now';
      tasks.push({id:[entry.id,day,field,stamp,phase].join(':'),left});
    }
    tasks.sort((a,b)=>a.left-b.left);
    for(const group of [tasks.filter(t=>t.left<=0),tasks.filter(t=>t.left>0)]){
      if(!group.length)continue;
      const at=group[0].left;
      const hint=at<0?'lewat waktu':at===0?'sekarang':at+' menit lagi';
      result.push({id:group[0].id,orders:true,members:group.map(t=>t.id),
        message:label+' · '+group.length+' pesanan · '+(group.length>1&&at>0?'terdekat ':'')+hint});
    }
  }
  return result;
}

export function getReminder(link:string,title:string){
  if(!link.startsWith(reminderPrefix))return null;
  const spec=link.slice(reminderPrefix.length), range=interval(title.split('\n')[0]);
  const relative=spec.match(/^before:([1-9]\d{0,3})$/);
  const fixed=spec.match(/^([01]\d|2[0-3])\.([0-5]\d)$/);
  if(!range||(!fixed&&!relative))return null;
  const time=fixed?Number(fixed[1])*60+Number(fixed[2]):range.start-Number(relative?.[1]);
  if(!Number.isInteger(time)||time<0||time>=range.start)return null;
  return {time,start:range.start,detail:fixed?'Pengingat tetap pukul '+clock(time):
    'Pengingat '+(range.start-time)+' menit sebelumnya · '+clock(time)};
}

export function alarmDue(entry:AlarmEntry,now:Date):DueAlarm|null{
  if(!entry.reminder || entry.day!==dayKey(now)||/^(?:[-*]\s*)?(?:\[x\]|✓|selesai\b|lunas\b|dibatalkan\b)/i.test(entry.text.trim()))return null;
  const alarm=getReminder(entry.reminder,entry.text);
  if(!alarm)return null;
  const minute=now.getHours()*60+now.getMinutes();
  if(minute<alarm.time||minute>=alarm.start)return null;
  const id=[entry.id,entry.day,alarm.start,alarm.time].join(':');
  return {id,message:'Rapat pukul '+clock(alarm.start)+' · '+(alarm.start-minute)+' menit lagi'};
}
