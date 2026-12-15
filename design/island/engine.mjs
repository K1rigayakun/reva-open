import { createTimeline } from 'animejs-island';
import { invoke } from '@tauri-apps/api/core';
import { publishRegions } from '../../src/lib/island/regions';
import { glideTone } from '../../src/lib/island/theme';
import water from './water.json';
const icons={
    mic: 'M8 6a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0Z M4 11v1a8 8 0 0 0 16 0v-1 M12 20v2',
    ask: 'M5 18a8 8 0 0 1-2-5V10a7 7 0 0 1 7-7h4a7 7 0 0 1 7 7v2a7 7 0 0 1-7 7h-4l-6 3Z M8 9h8M8 13h5',
    today: 'M5 5h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2Z M7 3v4m10-4v4M3 10h18M7 14h3m-3 3h6',
    notes: 'M4 5q0-2 2-2h12q2 0 2 2v10l-6 6H6q-2 0-2-2ZM14 21v-4q0-2 2-2h4M8 8h8M8 12h5',
    gear: 'M10 2h4l.7 2.6 2.1 1.2 2.5-.7 2 3.5-1.8 1.9v3l1.8 1.9-2 3.5-2.5-.7-2.1 1.2L14 22h-4l-.7-2.6-2.1-1.2-2.5.7-2-3.5 1.8-1.9v-3L2.7 8.6l2-3.5 2.5.7 2.1-1.2ZM15.4 12a3.4 3.4 0 1 1-6.8 0 3.4 3.4 0 0 1 6.8 0',
    send: 'M12 20V4m-7 7 7-7 7 7',
    close: 'm6 6 12 12M6 18 18 6',
    down: 'm5 9 7 7 7-7',
    search: 'M18 10a7.5 7.5 0 1 1-15 0 7.5 7.5 0 0 1 15 0ZM16 16l5 5',
    sound: 'M3 10h4l5-5v14l-5-5H3ZM16 9a4 4 0 0 1 0 6M19 6a8 8 0 0 1 0 12',
    arrow: 'M4 12h15M13 6l6 6-6 6',
    plus: 'M12 4v16M4 12h16'
  };
export function mountIsland(root){
const stop=new AbortController();
const listen=(target,name,fn,options={})=>target.addEventListener(name,fn,{...options,signal:stop.signal});
const el=id=>root.querySelector('#'+id),scene=el('scene'),outline=el('pieces');
// Prefer software rasterization for these two small, transient surfaces.
// WebView2 otherwise stalls compiling GPU paths mid-way through the first drop.
const surface=id=>el(id).getContext('2d',{willReadFrequently:true});
const ctx=surface('layer'),rings=surface('rings');
let clearRings=false;
function sizeBuffers(scale){
 const ratio=Math.min(2,devicePixelRatio*scale);
 const w=Math.max(1,Math.round(1120*ratio)),h=Math.max(1,Math.round(622*ratio));
 for(const layer of [ctx,rings]){
   if(layer.canvas.width!==w)layer.canvas.width=w;
   if(layer.canvas.height!==h)layer.canvas.height=h;
   layer.setTransform(w/1120,0,0,h/622,0,0);
 }
}
Object.assign(icons,{
 wave:'M2 10v4M6 6v12M10 3v18M14 7v10M18 4v16M22 9v6',video:'M3 5h12v14H3z M15 10l6-4v12l-6-4',
 file:'M5 3h9l5 5v13H5Z M14 3v6h5 M9 13h6M9 17h4',check:'M3 13l6 6L21 5',back:'M20 12H4m6-6-6 6 6 6',chart:'M4 3v17h17M9 16v-5M14 16V5M19 16V8',more:'M3 4h6v6H3zM15 4h6v6h-6zM3 15h6v6H3zM15 15h6v6h-6z',time:'M12 2a10 10 0 1 1-.01 0M12 6v6l4 2'
});
function ico(id,size=19,col=''){return '<i class="'+col+'"><svg aria-hidden="true" width="'+size+'" height="'+size+'" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7"><path d="'+icons[id]+'"/></svg></i>'}
let turn=0,lastSpin=-500;function put(k,x,y,width,height,content,go='',css='',delay=0,label=''){parts.push({k,x,y,width,height,content,go,css,delay,label})}

Object.assign(icons,{
bell:'M6 10a6 6 0 1 1 12 0c0 5 3 5 3 7H3c0-2 3-2 3-7M10 20q2 2 4 0M12 2v1',
shuffle:'M3 6h3c4 0 7 12 11 12h4m-4-4 4 4-4 4M3 18h3q2 0 4-4M14 9q2-3 4-3h3m-4-4 4 4-4 4',
repeat:'M16 3l4 4-4 4M4 12v-1a4 4 0 014-4h12M8 21l-4-4 4-4m12-1v1a4 4 0 01-4 4H4',
pause:'M7 5v14M17 5v14',play:'M6 4l13 8-13 8Z',prev:'M6 5v14m13 0L8 12l11-7Z',next:'M18 5v14M5 5l11 7-11 7Z',stop:'M5 5h14v14H5Z',music:'M9 18V5l11-3v13M9 8l11-3M9 18a3 3 0 1 1-3-3h3ZM20 15a3 3 0 1 1-3-3h3Z'
});
let state='idle',parts=[],start,raf,material='glass',timer,foldTimer,hitTimer;

const date=new Date();
let year=date.getFullYear(),month=date.getMonth(),day=date.getDate(),entries=[],shortReply='',replyTimer,settingsOpen=false,covered=false,voiceStatus='';
const calendarKey=d=>[year,String(month+1).padStart(2,'0'),String(d).padStart(2,'0')].join('-');
const timeString=()=>new Date().toLocaleTimeString('id-ID',{hour:'2-digit',minute:'2-digit'}).replace('.',':');
const escape=s=>String(s).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;');
const nameMonth=['Januari','Februari','Maret','April','Mei','Juni','Juli','Agustus','September','Oktober','November','Desember'];
const dow=['Minggu','Senin','Selasa','Rabu','Kamis','Jumat','Sabtu'];
const make=(to,icon,label,cl='round')=>'<button type="button" data-to="'+to+'" class="'+cl+'" title="'+label+'" aria-label="'+label+'">'+ico(icon,20)+'</button>';
function pane(id,y,height,txt,w=485,delay=0){put(id,560-w/2,y,w,height,txt,'','pane',delay)}
function gear(x,y,delay=20,key='gear',label='Pengaturan',to='appearance',icon='gear'){put(key,x,y,44,44,'<span class="orb">'+ico(icon,23)+'</span><span class="tail">'+label+'</span>',to,'gear',delay,label)}
function voiceMark(size){
 if(!playing)return ico('wave',size,'mark');
 return '<span class="speaking" role="img" aria-label="REVA sedang berbicara">'+
   '<i></i>'.repeat(7)+'</span>'
}
function primary(mode){
 const wide=mode==='wide'||mode==='wheel';
 const wheelOpen=mode==='wheel';
 const w=wheelOpen?354:wide?308:224,y=wheelOpen?128:12,h=wheelOpen?64:wide?54:44;
 const logo=voiceMark(wide?23:20)+'<b class="brand">REVA</b>';
 const center=wide?make('listen','mic','Bicara dengan REVA'):'';
 const data=logo+'<span class="grow"></span>'+center+
   '<button data-to="alerts" class="alerts" aria-label="Notifikasi">'+ico('bell',17)+'</button><span class="edge"></span>'+
   '<button data-to="calendar" class="clock" aria-label="Kalender">'+timeString()+'</button>';
 put('main',560-w/2,y,w,h,data,mode==='wheel'?'idle':'wheel',wide?'main wide':'main compact',0,'REVA');
}
function wheel(){
 primary('wheel');
 put('calendar',222,137,142,46,ico('today',19,'mark')+'Kalender','calendar','iconchip',55);
 const items=[['settings','Pengaturan','gear'],['notes','Catatan','notes'],['ask','Tanya','search'],['today','Hari ini','today'],['voice','Suara','mic']];
 items.forEach((_,i)=>{
   const [to,label,ic]=items[(i+turn+5)%5],a=(i-2)*27*Math.PI/180;
   gear(745+139*Math.cos(a),138+139*Math.sin(a),[415,215,201,450,493][i],'arc'+to,label,to,ic)
 });
}
function calendar(){
 const days=new Date(year,month+1,0).getDate(),first=new Date(year,month,1).getDay(),key=[year,month,day].join('-');
 const names=['Min','Sen','Sel','Rab','Kam','Jum','Sab'].map(d=>'<small>'+d+'</small>').join('');
 const dates=Array.from({length:days},(_,i)=>'<button class="day '+(i+1===day?'on':entries.some(n=>n.day===calendarKey(i+1))?'dotday':'')+'" data-day="'+(i+1)+'">'+(i+1)+'</button>').join('');
 const list=entries.filter(n=>n.day===calendarKey(day)).map(n=>'<button class="task" data-note="'+n.id+'">'+escape(n.text.split('\n')[0].slice(0,50))+'</button>').join('');
 pane('month',86,first+days>35?304:274,'<div class="month"><div><div class="row between">'+make('prevmonth','back','Bulan sebelumnya')+'<h2>'+nameMonth[month]+' '+year+'</h2>'+make('nextmonth','arrow','Bulan berikutnya')+'</div><div class="cells">'+names+'<span></span>'.repeat(first)+dates+'</div></div><div><div class="row between"><h2>'+dow[new Date(year,month,day).getDay()]+', '+day+' '+nameMonth[month]+'</h2>'+make('add','plus','Tambah agenda')+'</div><div class="task-list">'+(list||'<p class="sub">Belum ada agenda.</p>')+'</div></div></div>',554)
}

function drawPage(page){
 parts=[];
 if(page==='alerts')alerts();
 else if(page==='tiny'||page==='hidden')put('main',504,page==='hidden'?-66:12,112,32,ico('wave',18,'mark')+'<b class="brand">REVA</b>','wheel','main tiny',0,'REVA');
 else if(page==='wide')primary('wide');
 else if(page==='wheel')wheel();
 else if(page==='calendar'){primary('idle');calendar()}
 else if(page==='voice'){
 put('main',380,16,360,56,ico('mic',24,'statusmic')+'<span class="act grow">Mendengarkan…</span><span class="vo">'+'<b></b>'.repeat(10)+'</span>'+make('cancel','stop','Hentikan'),'','main');
 }else if(page==='thinking'){
   put('main',392,14,336,54,ico('wave',22,'mark')+'<span class="act grow">Memproses…</span><span class="stream" aria-hidden="true"><i></i><i></i><i></i></span>'+make('cancel','stop','Hentikan proses'),'','main');
 }else if(page==='reply'){
 put('main',302,16,516,56,voiceMark(20)+'<span class="act grow response"></span>'+(playing?make('listen','mic','Bicara sekarang')+make('cancel','stop','Hentikan suara'):''),'ask','main')
 }else primary('idle');
}
const host=publishRegions(root);
listen(root,'pointerover',e=>{if(e.target.closest('.gear'))setTimeout(()=>host.sync(),280)});
listen(root,'pointerout',e=>{if(e.target.closest('.gear'))setTimeout(()=>host.sync(),280)});
const clamp=x=>Math.max(0,Math.min(1,x)),smooth=t=>clamp(t)**2*(3-2*clamp(t));
const mix=(a,b,t)=>a+(b-a)*t;
const reduced=matchMedia('(prefers-reduced-motion:reduce)');
const shell=document.createElement('section'),strip=document.createElement('button');
shell.className='glass main';shell.tabIndex=0;shell.setAttribute('aria-label','REVA');
strip.className='strip';strip.setAttribute('aria-label','Sematkan kapsul');strip.setAttribute('aria-pressed','false');
shell.append(strip);outline.append(shell);
const panes=new Map(),impulses=[],waves=[];
let bodyMotion,face,oldFaces=[],pinned=localStorage.getItem('reva.pinned')==='on',mainBox,revision=0,draws=0,lab=false,manual=false;
const now=()=>performance.now();
function channel(t,i){
 const s=clamp(t)*240,a=Math.min(239,Math.floor(s));return mix(water[a][i],water[a+1][i],s-a)
}
function phaseAt(p,time){
 return reduced.matches?Number(p.open):clamp(p.base+(p.open?1:-1)*Math.max(0,time-p.at)/(p.open?760:620))
}
function geometry(m,t){
 const dt=Math.max(0,t-m.at)/1000;
 if(reduced.matches||dt>.55)return {rect:m.to.slice(),velocity:[0,0,0]};
 const w=14,drag=17,cos=Math.cos(dt*w),sin=Math.sin(dt*w),decay=Math.exp(-drag*dt);
 const rect=[],velocity=[];
 m.from.forEach((n,i)=>{
   const a=n-m.to[i],b=(m.v[i]+drag*a)/w;
   const x=(a*cos+b*sin)*decay;
   rect.push(m.to[i]+x);velocity.push((b*cos-a*sin)*w*decay-drag*x)
 });
 return {rect,velocity}
}
function addFace(a,t,first){
 if(face&&face.markup===a.content&&face.css===a.css){
   // Wheel and hover share buttons, but have different extents.
   face.n.style.width=a.width+'px';face.n.style.height=a.height+'px';
   return;
 }
 if(face){
   face.n.inert=true;face.n.removeAttribute('id');
   face.n.querySelectorAll('[id]').forEach(n=>n.removeAttribute('id'));
   face.n.querySelectorAll('*').forEach(n=>n.style.animation='none');
   oldFaces.push({n:face.n,at:t});face.tl.cancel()
 }
 const n=document.createElement('div');n.className='face '+a.css.replace(/main ?/,'');
 n.style.width=a.width+'px';n.style.height=a.height+'px';n.innerHTML=a.content;shell.insertBefore(n,strip);
 const groups=[...n.querySelectorAll('.topmusic,.seek,.ctrl')];if(!groups.length)groups.push(...n.children);
 const tracks=groups.map(()=>({progress:0})),tl=createTimeline({autoplay:false});
 tracks.forEach((obj,i)=>tl.add(obj,{progress:1,duration:165,ease:'out(2)'},90+Math.min(i,4)*35));
 face={n,tl,tracks,groups,at:first?t-600:t,markup:a.content,css:a.css}
}
function install(p,t,existing){
 const n=existing?.n||document.createElement(p.go?'button':'section');
 if(!existing)outline.append(n);
 if(p.go)n.dataset.to=p.go;
 if(p.label)n.setAttribute('aria-label',p.label);
 n.className='glass '+p.css;
 if(!existing||existing.content!==p.content)n.innerHTML=p.content;
 n.style.width=p.width+'px';n.style.height=p.height+'px';
 if(p.css==='gear'){n.style.setProperty('--wide',(p.label==='Pengaturan'?158:134)+'px');n.classList.remove('focus')}
 const base=existing?phaseAt(existing,t):0;
 const at=existing?.open?existing.at:t+(base>0?0:p.delay);
 const pos=existing?locationAt(existing,t):[p.x,p.y];
 const same=existing?.open&&existing.x===p.x&&existing.y===p.y;
 return {...p,n,at,base:existing?.open?existing.base:base,open:true,
   xy:same?existing.xy:pos,moved:same?existing.moved:t};
}
function locationAt(p,t){
 const f=reduced.matches?1:smooth((t-p.moved)/280);
 const x=mix(p.xy[0],p.x,f),y=mix(p.xy[1],p.y,f);
 if(!p.k.startsWith('arc')||f===1||f===0)return [x,y];
 if(Math.abs(p.xy[1]-p.y)>184)return (f<.5?p.xy:[p.x,p.y]).slice();
 const a=Math.atan2(p.xy[1]-138,p.xy[0]-745),b=Math.atan2(p.y-138,p.x-745);
 return [745+139*Math.cos(mix(a,b,f)),138+139*Math.sin(mix(a,b,f))]
}
function show(next){
 clearTimeout(foldTimer);clearTimeout(timer);timer=undefined;
 const t=now();start=t;revision++;
 const first=!bodyMotion;
 const leavingWheel=state==='wheel'&&next!=='wheel';state=next;drawPage(next);const a=parts[0];
 if(!a)throw Error('Tampilan tidak dikenal '+next);
 const to=[a.y,a.width,a.height],g=first?{rect:to.slice(),velocity:[0,0,0]}:geometry(bodyMotion,t);
 const shrinking=g.rect[1]>a.width+4||g.rect[2]>a.height+3;
 const still=g.velocity.every(v=>Math.abs(v)<2);
 const gather=leavingWheel&&still&&[...panes.values()].some(p=>p.open&&phaseAt(p,t)>.99);
 const hold=gather?362:shrinking&&still?78:0;
 if(first||bodyMotion.to.some((v,i)=>v!==to[i]))bodyMotion={from:g.rect,to,v:g.velocity,at:t+hold};
 addFace(a,t,first);shell.dataset.action=a.go||'';
 updateBadge();
 for(const p of panes.values()){
   if(p.open&&!parts.some(q=>q.k===p.k)){
     p.base=phaseAt(p,t);
     const stagger=gather&&p.base===1?Math.max(0,(500-p.delay)*.54):0;
     p.at=t+stagger;p.open=false;p.n.inert=true;
     p.n.querySelectorAll('[id]').forEach(n=>n.removeAttribute('id'));
     if(p.base>.32)waves.push({k:'main',u:p.x<300?.07:p.x>700?.93:.5,v:.86,at:p.at+620*Math.max(0,p.base-.22),merge:true});
   }
 }
 for(const p of parts.slice(1)){
   const entry=install(p,t,panes.get(p.k));if(gather&&entry.base===0)entry.at+=610;panes.set(p.k,entry);
 }
 if(material==='adaptive'){
   if(next==='hidden')clearTint();
   else if(parts.length>1||now()>nextSample)void tint()
 }
 scene.classList.remove('concealed');
 if(next==='reply')face.n.querySelector('.response').textContent=shortReply;
 scene.dataset.state=next;
 if(next==='hidden')host.sync();
 clearTimeout(hitTimer);
 if(!first&&next!=='hidden'&&!reduced.matches)hitTimer=setTimeout(()=>host.sync(),185);
 cancelAnimationFrame(raf);raf=0;paint(t);
 scheduleFold();
}
function wake(){
 if(!raf&&!manual)raf=requestAnimationFrame(paint)
}
function impact(k,x,y,t=now(),u,v){
 const speed=Math.hypot(x,y);if(speed<520||reduced.matches)return;
 const strength=clamp(.21+.79*(speed-520)/1020);
 impulses.push({at:t,k,u,v,x:x/speed*strength,y:y/speed*strength});wake()
}
function shake(k,time){
 let x=0,y=0,sx=0,sy=0;
 for(const h of impulses){
    const direct=k===h.k;if(!direct&&h.k!=='main')continue;
    const dt=(time-h.at-(direct?0:68))*.001;if(dt<0||dt>=1)continue;
    const pos=channel(dt,7)*(direct?1:.38),s=channel(dt,8)*(direct?1:.38);
    x+=h.x*145*pos;y+=h.y*145*pos;
    sx+=(-Math.abs(h.x)+.54*Math.abs(h.y))*s;sy+=(-Math.abs(h.y)+.75*Math.abs(h.x))*s;
 }
 const mult=Math.min(1,10/(Math.hypot(x,y)||1)),strain=n=>Math.min(1.22,Math.max(.82,1+n));
 return {x:x*mult,y:y*mult,w:strain(sx*(k==='main'?1.45:3.6)),h:strain(sy*4.3)}
}
function pulse(k,u,v){
 if(!reduced.matches){waves.push({k,u,v,at:now()});wake()}
}
function ring(r,hit,t){
 const k=hit.k==='main',s=clamp((t-hit.at)/(hit.merge?610:k?580:780));
 if(!s||s===1||!r)return;
 rings.save();rings.beginPath();rings.roundRect(r.x,r.y,r.w,r.h,Math.min(32,r.h/2));rings.clip();
 const x=r.x+hit.u*r.w,y=r.y+hit.v*r.h,radius=r.w*.925*(1-(1-s)**2);
 const glow=rings.createRadialGradient(x,y,0,x,y,radius+1);
 glow.addColorStop(0,'#e9dfff05');glow.addColorStop(.82,'#c7b4ff00');glow.addColorStop(.97,'#f3f4ff80');glow.addColorStop(1,'#bbc7ff00');
 rings.globalAlpha=(hit.merge?.33:k?.57:.9)*(1-s)**1.6;
 rings.fillStyle=glow;rings.fillRect(r.x,r.y,r.w,r.h);
 for(let i=0;i<2;i++){rings.beginPath();rings.arc(x,y,Math.max(.1,radius-i*14*s),0,Math.PI*2);rings.strokeStyle=i?'#d3c4fa55':'#f5edffbf';rings.lineWidth=1.4-i*.55;rings.stroke()}
 rings.restore()
}


// The neck is continuous cubic geometry. Its tangent follows the rim, then
// narrows to zero at separation. Only the final tiny spray is particulate.
function drop(p,k,main,x,y,body,glints,spots){
 const [pull,travel,rim,taper,rad,bloom,recoil]=[0,1,2,3,4,5,6].map(i=>channel(k,i));
 const tx=x+p.width/2,ty=y+p.height/2;
 const side=p.css==='gear'||p.css==='iconchip';
 const rootR=Math.min(main.h/2,32);
 const cx=side?(tx>560?main.x+main.w-rootR:main.x+rootR):main.x+main.w/2;
 const cy=side?main.y+main.h/2:main.y+main.h-rootR;
 const len=Math.hypot(tx-cx,ty-cy),ang=Math.atan2(ty-cy,tx-cx);
 const lobe=Math.min(side?18:26,len*.22);
 const d0=rootR-8+pull*Math.min(side?39:56,len*.49);
 const d=mix(d0,len,travel)+recoil*4;
 const r=lobe*rad, tip=r*(1.02+.58*taper);
 const cos=Math.cos(ang),sin=Math.sin(ang);
 const m=new DOMMatrix([cos,sin,-sin,cos,cx,cy]);
 const path=new Path2D(),shine=new Path2D();
 if(k<.645&&r>.002){
    const pre=clamp((.645-k)/.125);
    const pinched=k>=.52;
    const edge=(side?rootR*.69:rootR*1.18)*smooth(k/.2);
    const foot=side?rootR*.69:rootR*.94;
    const mid=mix(rootR,d,.47),waist=rim*(side?12:18);
    const elbow=Math.min(tip*.65,(d-mid)*.52);
    const stem=pinched?rootR+(mid-rootR)*pre:mid;
    const curve=new Path2D();
    curve.moveTo(foot,-edge);
    curve.bezierCurveTo(rootR+1*pull,-edge*.79,rootR-3+3*pull,-waist,stem,-waist);
    if(!pinched){
      curve.bezierCurveTo(mix(stem,d,.46),-waist,d-elbow,-r,d,-r);
      curve.lineTo(d,r);
      curve.bezierCurveTo(d-elbow,r,mix(stem,d,.46),waist,stem,waist);
    }else curve.lineTo(stem,waist);
    curve.bezierCurveTo(rootR-3+3*pull,waist,rootR+1*pull,edge*.79,foot,edge);
    curve.closePath();path.addPath(curve);
    if(k>.225&&!pinched){
      shine.moveTo(foot+2,-edge+2);
      shine.bezierCurveTo(rootR+2*pull,-edge*.74,rootR,-waist+1,stem,-waist+1);
      if(!pinched)shine.bezierCurveTo(mix(stem,d,.46),-waist+1,d-elbow,-r+2,d,-r+2)
    }
 }
 if(bloom<=.0001){
   const tail=k<.52?d-.26*r:mix(mix(rootR,d,.47),d-tip,smooth((k-.52)/.035));
   path.moveTo(tail,0);
   path.bezierCurveTo(tail+(d-tail)*.46,0,d-(d-tail)*.5,-r,d,-r);
   path.bezierCurveTo(d+tip*1.33,-r,d+tip*1.33,r,d,r);
   path.bezierCurveTo(d-(d-tail)*.5,r,tail+(d-tail)*.46,0,tail,0);
   path.closePath();
   shine.moveTo(d,-r+2);shine.bezierCurveTo(d+tip*.54,-r+2,d+tip*.86,-r*.57,d+tip*.89,0)
 }else{
   const into=side?mix(ang,ang>Math.PI*.75?Math.PI:ang< -Math.PI*.75?-Math.PI:0,bloom):0;
   const w=mix((side?tip:r)*2,p.width,bloom)+Math.sin(bloom*Math.PI)*Math.min(13,p.width*.12);
   const h=mix((side?r:tip)*2,p.height,bloom)+Math.sin(bloom*Math.PI)*3.5;
   const radius=mix(Math.min(h,w)*.5,Math.min(h/2,w/2,p.css.includes('pane')?28:32),smooth((bloom-.17)/.83));
   const dest=new Path2D();dest.roundRect(-w/2,-h/2,w,h,radius);
   const a=new DOMMatrix().translate(cx+d*cos,cy+d*sin).rotate(into*180/Math.PI);
   body.addPath(dest,a);
   const gleam=new Path2D();gleam.moveTo(-w/2+3,-h/2+radius);
   gleam.quadraticCurveTo(-w/2+2,-h/2+1,-w/2+radius+2,-h/2+1);
   gleam.lineTo(w/2-radius,-h/2+1);
   glints.addPath(gleam,a);
 }
 if(k>.52&&k<.755){
    const u=(k-.52)/.235;
    for(let j=0;j<3;j++){
      const t=clamp((u-.07*j)*1.2);
      const rr=[5.5,7.2,4][j]*Math.sin(t*Math.PI)**1.2*(side?.64:.89);
      if(rr<.2)continue;
      const q=parentSpot(t,j,d,rootR,rr);
      spots.addPath(q,m)
    }
 }
 body.addPath(path,m);glints.addPath(shine,m)
}
function parentSpot(t,j,d,r,v){
 const path=new Path2D();const x=mix(r+3,d-21,Math.min(.88,.12+j*.19+t*.38));
 const y=[-1,1,-.27][j]*Math.sin(Math.PI*t)*(j===2?5:9);
 path.moveTo(x-1.6*v,y);
 path.bezierCurveTo(x-v,y-.36*v,x+.55*v,y-1.5*v,x+v,y);
 path.bezierCurveTo(x+.8*v,y+1.12*v,x-v,y+.63*v,x-1.6*v,y);path.closePath();return path
}

function outlineOf(b,t){
 const path=new Path2D(),r=Math.min(33,b.h/2);
 const hits=impulses.filter(h=>h.k==='main'&&t>h.at&&t-h.at<850);
 if(!hits.length){path.roundRect(b.x,b.y,b.w,b.h,r);return path}
 // Displace only the contact patch and its opposite. The pointer hitbox stays rectangular.
 const patch=hits.map(h=>{
    const u=h.u??(Math.abs(h.x)>Math.abs(h.y)?(h.x>0?0:1):.5);
    const v=h.v??(Math.abs(h.y)>Math.abs(h.x)?(h.y>0?0:1):.5);
    const a=channel((t-h.at)*.0007,8)*610;
    // The impact pushes the contact edge inward while the free side stretches.
    const nx=clamp((Math.abs(u-.5)-.35)*7),ny=clamp((Math.abs(v-.5)-.28)*5);
    return {u,v,dx:h.x*a*(.32+.68*nx),dy:h.y*a*(.32+.68*ny)}
 });
 function point(x,y){
    let dx=0,dy=0;
    for(const q of patch){
      const ax=x-q.u*b.w,ay=y-q.v*b.h;
      const extent=Math.min(26,b.h*.36);
      const pressure=Math.exp(-(ax*ax+ay*ay)/(extent*extent));
      const side=Math.exp(-((x-(1-q.u)*b.w)**2+ay*ay)/(extent*extent*1.8));
      const end=Math.exp(-(ax*ax+(y-(1-q.v)*b.h)**2)/(extent*extent*1.8));
      dx+=q.dx*(pressure+.54*side);dy+=q.dy*(pressure+.54*end)
    }
    const weight=Math.min(1,Math.min(16,b.h*.31)/(Math.hypot(dx,dy)||1));path.lineTo(b.x+x+dx*weight,b.y+y+dy*weight)
 }
 const ends=[[b.w-r,r],[b.w-r,b.h-r],[r,b.h-r],[r,r]];
 ends.forEach(([x,y],i)=>{
   const a=(i-1)*Math.PI/2,[px,py]=ends[(i+3)%4],count=Math.max(1,Math.ceil(Math.hypot(px-x,py-y)/5));
   for(let j=0;j<count;j++)point(mix(px,x,j/count)+r*Math.cos(a),mix(py,y,j/count)+r*Math.sin(a));
   for(let j=0;j<=22;j++){const rad=a+Math.PI*j/44;point(x+r*Math.cos(rad),y+r*Math.sin(rad))}
 });
 path.closePath();return path
}

// A curved meniscus around the actual moving path. The environment is an
// analytic softbox, never a screenshot of the desktop. No idle animation.
let light=.36;
function lens(path,box){
 const {x,y,w,h}=box;
 // Use the same closed contour for every optical layer. Separate semicircles
 // leave visible end caps where the straight edge meets the curve.
 const edge=Math.min(6,h*.12);
 const cx=x+w*light;
 ctx.save();
 ctx.lineJoin='round';
 ctx.clip(path);
 const bevel=ctx.createLinearGradient(x,y,x+w*.12,y+h*1.4);
 bevel.addColorStop(0,'#ffffff36');
 bevel.addColorStop(.35,'#ffffff04');
 bevel.addColorStop(.62,'#1717170b');
 bevel.addColorStop(1,'#ffffff22');
 // Feather the inner boundary instead of ending the bevel at a hard line.
 ctx.strokeStyle=bevel;
 for(const width of [2,1.57,1.15,.76]){
   ctx.lineWidth=edge*width;
   ctx.stroke(path);
 }
 const rim=ctx.createLinearGradient(x,y,x,y+h);
 rim.addColorStop(0,'#ffffff88');
 rim.addColorStop(.18,'#ffffff0a');
 rim.addColorStop(.53,'#ffffff38');
 rim.addColorStop(.82,'#ffffff0a');
 rim.addColorStop(1,'#ffffffaa');
 ctx.strokeStyle=rim;ctx.lineWidth=edge*.52;ctx.stroke(path);
 const glow=ctx.createRadialGradient(cx,y,0,cx,y,Math.max(34,w*.36));
 glow.addColorStop(0,'#ffffffc9');glow.addColorStop(.55,'#ffffff50');glow.addColorStop(1,'#ffffff00');
 ctx.strokeStyle=glow;ctx.lineWidth=2.45;ctx.stroke(path);
 ctx.restore()
}
function paint(time){
 raf=0;draws++;
 const t=reduced.matches?start+4000:time;
 const g=geometry(bodyMotion,t).rect;
 const [top,width,height]=g;
 let active=t<bodyMotion.at+560, recoil=0;
 for(const p of panes.values())recoil+=channel(phaseAt(p,t),6);
 const kick=shake('main',t);const boxes=new Map();
 for(const wave of waves)if(wave.k==='main'&&!reduced.matches){
   const f=clamp((t-wave.at)/580);
   kick.h+=.028*Math.sin(9*Math.PI*f)*(1-f)**2
 }
 const w=width*kick.w+Math.min(6,recoil*4),h=height*kick.h-Math.min(3,recoil*2);
 const box={x:560-w/2+kick.x,y:top+(height-h)/2+kick.y,w,h};
 mainBox=box;boxes.set('main',box);
 Object.assign(shell.style,{left:box.x+'px',top:box.y+'px',width:w+'px',height:h+'px',borderRadius:Math.min(h/2,33)+'px'});
 // Let the labels yield with the glass without moving the native hit region.
 const squeeze=Math.min(.085,Math.max(0,1-kick.w)*1.9+Math.abs(kick.x)*.004);
 face.n.style.transform=impulses.length?'translate('+kick.x*.73+'px,'+kick.y*.48+'px) scale('+(1-squeeze)+','+Math.max(.92,Math.min(1,kick.h))+')':'';
 const elapsed=clamp((t-face.at)/450)*450;
 if(face.elapsed!==elapsed){
   face.elapsed=elapsed;
   face.tl.seek(elapsed);
   face.groups.forEach((n,i)=>{
    const a=face.tracks[i].progress;
    n.style.opacity=a;n.style.transform='translateY('+(1-a)*6+'px)';
   });
 }
 if(elapsed<450)active=true;
 oldFaces=oldFaces.filter(x=>{
    const f=clamp((t-x.at)/78);x.n.style.opacity=1-f;
    if(f>=1)x.n.remove();else active=true;return f<1
 });
 ctx.clearRect(0,0,1120,622);
 if(clearRings)rings.clearRect(0,0,1120,622);
 clearRings=false;
 const body=new Path2D(),shine=new Path2D(),spots=new Path2D();
 const mainShape=outlineOf(box,t);body.addPath(mainShape);
 for(const [key,p] of panes){
   const k=phaseAt(p,t);
   if(!p.open&&k<=0&&!lab){p.n.remove();panes.delete(key);continue}
   if((p.open?k<1:k>0)||t-p.moved<300)active=true;
   const [x0,y0]=locationAt(p,t);
   if(editing&&key==='month')continue;
   const n=p.n,s=shake(key,t);
   const x=x0+s.x,y=y0+s.y;
   const wrap=key.startsWith('arc')&&Math.abs(p.xy[1]-p.y)>184;
   const spinFactor=wrap&&!reduced.matches?Math.abs(2*smooth((t-p.moved)/280)-1):1;
   const show=smooth((k-.866)/.134)*spinFactor;
   if(p.css==='gear'){n.style.left='auto';n.style.right=(1120-x-44)+'px'}else n.style.left=x+'px';n.style.top=y+'px';
   n.style.opacity=show;
   n.style.visibility=show>.001?'visible':'hidden';
   n.inert=!p.open||k<.93;
   const edge=waves.find(h=>h.k===key&&t-h.at<780);const f=edge?clamp((t-edge.at)/780):0;
   const jitter=1+.047*Math.sin(11*Math.PI*f)*(1-f)**2;
   n.style.transform='scale('+s.w*jitter*(.55+.45*spinFactor)+','+s.h*jitter*(.55+.45*spinFactor)+')';
   // Only the ripple needs the live width of a hovered label. Read it after
   // all style changes so each button doesn't force a separate layout pass.
   if(edge)boxes.set(key,{x,y,w:p.width,h:p.height,n});
   if(k>0&&k<.9999)drop(p,k,box,x,y,body,shine,spots);
 }
 const color=ctx.createLinearGradient(0,box.y,0,box.y+Math.max(1,h));
 if(material==='glass'){
   color.addColorStop(0,'#ffffffaa');
   color.addColorStop(.075,'#ffffff42');
   color.addColorStop(.18,'#1818180a');
   color.addColorStop(.5,'#12121206');
   color.addColorStop(.82,'#20202011');
   color.addColorStop(.96,'#ffffff66');
   color.addColorStop(1,'#ffffffc9');
 }
 else {const ink=getComputedStyle(scene).getPropertyValue('--ink');color.addColorStop(0,ink);color.addColorStop(1,ink)}
 ctx.save();ctx.globalAlpha=material==='adaptive'?.86:1;
 ctx.fillStyle=color;
 const pixel=ctx.canvas.width/1120;
 if(material==='glass'){
   // A soft shadow of the rim avoids the dark antialiasing fringe caused
   // by clipping an opaque duplicate of the body against its inverse.
   ctx.save();
   ctx.shadowColor='#00000055';ctx.shadowBlur=5*pixel;ctx.shadowOffsetY=2*pixel;
   ctx.strokeStyle='#ffffff80';ctx.lineWidth=2.6;
   ctx.stroke(mainShape);ctx.restore();
 }else{
   ctx.shadowColor='#26316525';ctx.shadowBlur=7*pixel;ctx.shadowOffsetY=3*pixel;
 }
 ctx.fill(body);ctx.restore();

 if(panes.size){
   ctx.save();ctx.clip(body);ctx.lineWidth=1.45;ctx.strokeStyle='#f7f4ffaa';ctx.stroke(shine);ctx.restore();
 }
 ctx.save();ctx.globalCompositeOperation='destination-over';ctx.fillStyle=material==='glass'?'#ffffff75':'#36384df9';ctx.fill(spots);ctx.restore();
 const attached=[...panes.values()].some(p=>{const k=phaseAt(p,t);return k>.08&&k<.65});
 const gloss=ctx.createLinearGradient(0,box.y,0,box.y+h);
 gloss.addColorStop(0,'#ffffffce');gloss.addColorStop(.45,'#ffffff38');gloss.addColorStop(1,'#ffffff79');
 ctx.strokeStyle=gloss;ctx.lineWidth=1;ctx.beginPath();
 if(material==='glass')lens(body,box);
 if(!attached)ctx.stroke(mainShape);
 for(const b of boxes.values())if(b.n){const width=b.n.offsetWidth;if(b.n.classList.contains('gear'))b.x-=width-b.w;b.w=width}
 for(let i=waves.length-1;i>=0;i--){
   const hit=waves[i];if(t-hit.at>=790){waves.splice(i,1);continue}
   ring(boxes.get(hit.k),hit,t);active=true;clearRings=true
 }
 for(let i=impulses.length-1;i>=0;i--){
   if(t-impulses[i].at>=1070)impulses.splice(i,1);else active=true
 }
 if(!active||reduced.matches){
   if(state==='hidden')scene.classList.add('concealed');
   host.sync()
 }
 if(settle&&!panes.size&&box.y+box.h<=90){
   const done=settle;settle=undefined;done()
 }
 if(active&&!manual&&!reduced.matches)wake();
}



function layout(){
 const s=Math.min(1,innerWidth/1120,innerHeight/414);
 scene.style.transform='translateX(-50%) scale('+s+')';
 sizeBuffers(s);
 if(bodyMotion)wake();
 host.sync()
}
// Keep the edge reachable even though the visible capsule floats below it.
// Windows can report a stationary cursor before WebView2 receives pointerenter.
let zone='far', overStrip=false, coverageTimer,playing=false,parking;
const underPointer=()=>zone!=='far'||overStrip;
function rest(){return pinned?'wide':'idle'}
function folded(){
 return localStorage.getItem('reva.idle')==='hide'||(covered&&localStorage.getItem('reva.avoidTabs')!=='off')?'hidden':'tiny'
}
function scheduleFold(){
 clearTimeout(foldTimer);
 if(state!=='idle'||settingsOpen||pinned||underPointer()||presenting)return;
 foldTimer=setTimeout(()=>{
   if(state==='idle'&&!settingsOpen&&!pinned&&!underPointer()&&!presenting)show(folded())
 },covered?650:2100)
}
function approach(){
 if(pinned||presenting||!['hidden','tiny','idle','wide'].includes(state))return;
 clearTimeout(foldTimer);
 if(state==='hidden'||state==='tiny')show('idle');
 if(state==='idle'&&!timer)timer=setTimeout(()=>{
   timer=undefined;
   if(state==='idle'&&underPointer()&&!presenting)show('wide')
 },130)
}
function depart(){
 if(pinned||underPointer()||presenting)return;
 clearTimeout(timer);timer=undefined;
 if(state==='idle')scheduleFold();
 if(state==='wide'){
   clearTimeout(foldTimer);
   foldTimer=setTimeout(()=>{
     if(!pinned&&!underPointer()&&state==='wide'&&!presenting)show('idle')
   },135)
 }
}
function proximity(p){
 const moved=zone!==p.zone,changed=covered!==p.covered;
 if(changed){
   clearTimeout(coverageTimer);
   covered=p.covered;
   coverageTimer=setTimeout(()=>{
     if(!pinned&&!presenting&&!settingsOpen&&!underPointer()&&state==='tiny'&&folded()==='hidden')show('hidden')
   },covered?90:1250);
 }
 if(!moved)return;
 zone=p.zone;
 if(pinned||presenting)return;
 if(zone==='edge'||(zone==='near'&&state!=='hidden'))approach();
 else if(zone==='far'){
   overStrip=false;
   depart()
 }
}
function pin(){
 pinned=!pinned;
 strip.setAttribute('aria-pressed',String(pinned));
 localStorage.setItem('reva.pinned',pinned?'on':'off');
 if(pinned&&['hidden','idle','tiny'].includes(state))show('wide');
 if(!pinned)depart()
}
const notices=[];
let brief=null,unseen=false,briefUnread=false;
let upcoming=[],alarmUnread=false;
const alarmSeen='reva.routine.alarmSeen';
function memberIds(items){return items.flatMap(item=>item.members??[item.id])}
function alarms(items,fresh,quiet){
 if(!upcoming.length&&!items.length)return;
 if(!fresh&&items.length===upcoming.length&&items.every((item,i)=>item.id===upcoming[i].id&&item.message===upcoming[i].message&&item.members?.join('|')===upcoming[i].members?.join('|')))return;
 upcoming=items;
 const seenIds=new Set((localStorage.getItem(alarmSeen)||'').split('|'));
 alarmUnread=memberIds(items).some(id=>!seenIds.has(id));
 if(state==='alerts')show('alerts');
 else{
  updateBadge();
  if(fresh&&!quiet&&!settingsOpen&&!presenting&&!covered&&!playing&&['idle','wide'].includes(state)){
    respond(items[0].message)
  }
 }
}
function updateBadge(){
 face?.n.querySelector('.alerts')?.classList.toggle('unread',unseen||briefUnread||alarmUnread)
}
function daily(entry,unread){
 if(!brief&&!entry)return;
 brief=entry;briefUnread=unread;
 if(state==='alerts')show('alerts');
 else updateBadge()
}
function notify(message){
 if(!message||notices[0]===message)return;
 notices.unshift(message);notices.length=Math.min(8,notices.length);
 unseen=true;
 if(state==='alerts')show('alerts');
 else updateBadge()
}
function alerts(){
 primary('idle');
 unseen=briefUnread=alarmUnread=false;
 if(upcoming.length)localStorage.setItem(alarmSeen,memberIds(upcoming).join('|'));
 if(brief)localStorage.setItem('reva.routine.seen',brief.id);
 const summary=brief?'<button type="button" data-to="'+(brief.id.endsWith('-evening')?'recap':'today')+'" class="daily"><b>'+escape(brief.heading)+'</b><span>'+escape(brief.summary)+'</span></button>':'';
 const reminders=upcoming.map(item=>'<button type="button" data-to="'+(item.destination==='orders'?'orders':item.destination==='renewals'?'renewals':'today')+'" class="daily"><b>'+escape(item.message)+'</b></button>').join('');
 const contents=reminders+summary+notices.map(msg=>'<p>'+escape(msg)+'</p>').join('');
 pane('alerts',86,Math.min(308,(brief?196:112)+upcoming.length*52+Math.max(0,notices.length-(brief?0:1))*46),
  '<div class="notices"><h2>Notifikasi</h2>'+(contents||'<p>Belum ada notifikasi dari REVA.</p>')+'</div>',390)
}

function respond(text){
 clearTimeout(replyTimer);if(!text){if(['reply','voice','thinking'].includes(state))show(rest());return}
 shortReply=text.length>100||text.includes('\n')?'Transkrip di sisi kanan':text;
 show('reply');if(playing)return;replyTimer=setTimeout(()=>{if(state==='reply')show(rest())},6100)
}
// A workspace is a real native window. Hide it without navigating or
// destroying its editor, then give the same space to the animated island.
let parked=false,presenting=false,transition=0,settle,editing=false;
const expanded=()=>['wheel','calendar','alerts'].includes(state);
const workspace=page=>invoke('open_settings_window',{page});
function cancelTransition(){
 transition++;presenting=false;
 if(settle){const done=settle;settle=undefined;done()}
}
function afterMerge(){
 if(!panes.size&&!expanded()&&(!mainBox||mainBox.y+mainBox.h<=90))return Promise.resolve();
 return new Promise(resolve=>settle=resolve)
}
async function park(){
 if(!settingsOpen)return;
 if(parking)return parking.promise;
 let resolve,reject;
 const promise=new Promise((done,fail)=>{resolve=done;reject=fail});
 const timeout=setTimeout(()=>reject(new Error('close timeout')),1800);
 parking={promise:promise.then(()=>{settingsOpen=false;parked=true}).finally(()=>{clearTimeout(timeout);parking=undefined}),resolve};
 workspace('park').catch(reject);
 return parking.promise
}
async function panel(next){
 const ticket=++transition;
 presenting=true;
 try{
   await park();
   if(ticket!==transition)return;
   show(next);
   if(next==='calendar')void readDay();
   if(next==='alerts')shell.querySelector('.alerts')?.classList.remove('unread')
 }catch{notify('Panel belum bisa dilipat.')}
 finally{if(ticket===transition)presenting=false}
}
async function open(page,meta){
 cancelTransition();
 const ticket=transition;
 presenting=true;
 try{
   if(meta)sessionHint(meta);
   else if(page!=='resume')localStorage.removeItem('reva.note-target');
   const month=meta?.day&&state==='calendar'&&panes.get('month');
   if(month){
     editing=true;
     month.n.inert=true;
     month.n.classList.add('to-editor');
     const from=now(),targetWidth=Math.min(740,innerWidth-16);
     await new Promise(resolve=>{
       function expand(t){
         if(ticket!==transition){resolve();return}
         const progress=reduced.matches?1:clamp((t-from)/440);
         const k=1-(1-progress)**3*Math.cos(progress*3.8);
         const width=mix(month.width,targetWidth,k);
         month.n.style.width=width+'px';
         month.n.style.left=(560-width/2)+'px';
         month.n.style.top=mix(month.y,92,k)+'px';
         month.n.style.height=mix(month.height,Math.min(446,innerHeight-92),k)+'px';
         if(progress<1)requestAnimationFrame(expand);else resolve()
       }
       requestAnimationFrame(expand)
     });
   }else{
     if(state!=='voice')show(rest());
     await afterMerge()
   }
   if(ticket!==transition)return;
   await workspace(page);
   if(ticket!==transition){await workspace('park');parked=false;settingsOpen=false;return}
   settingsOpen=true;parked=false;
   if(month){
     month.n.remove();panes.delete('month');editing=false;show(rest())
   }
 }catch{
   if(ticket===transition){
     editing=false;
     notify('Panel belum tersedia.');respond('Panel belum tersedia.')
   }
 }finally{
   if(ticket===transition){presenting=false;scheduleFold()}
 }
}
function closeSurfaces(outside=false){
 cancelTransition();
 if(editing){panes.get('month')?.n.remove();panes.delete('month');editing=false}
 if(outside){
   parked=false;
   if(settingsOpen)void park().then(()=>{parked=false;scheduleFold()}).catch(()=>notify('Panel belum bisa dilipat.'));
   if(state!=='voice'&&(expanded()||state==='reply'||state==='wide'))show(rest());
   else scheduleFold()
 }else if(parked)void open('resume');
 else if(expanded()||state==='reply')show(rest())
}
function sessionHint(meta){localStorage.setItem('reva.note-target',JSON.stringify(meta))}
async function readDay(){
 try{entries=await invoke('island_days');if(state==='calendar'&&!editing)show('calendar',false)}catch{entries=[]}
}
listen(root,'click',ev=>{
 if(!ev.isTrusted||!host.ready()||presenting||cancelClick){cancelClick=false;return}
 const b=ev.target.closest('button'),to=b?.dataset.to;
 if(b===strip){pin();return}
 if(to==='alerts'||to==='calendar'){
  if(state===to)closeSurfaces();else void panel(to);
  return
 }
 if(b?.dataset.day){day=Number(b.dataset.day);show('calendar');return}
 if(b?.dataset.note){open('notes',{id:b.dataset.note,day:calendarKey(day)});return}
 if(to==='add'){open('notes',{day:calendarKey(day),create:true});return}
 if(['prevmonth','nextmonth'].includes(to)){
  const d=new Date(year,month+(to==='nextmonth'?1:-1),1);
  year=d.getFullYear();month=d.getMonth();day=Math.min(day,new Date(year,month+1,0).getDate());show('calendar');return
 }
 if(to==='listen'||to==='cancel'){invoke('island_microphone',{cancel:to==='cancel'}).catch(()=>respond('Periksa izin mikrofon.'));return}
 if(['ask','settings','notes','voice','today','orders','renewals','recap'].includes(to)){open(to);return}
 if(shell.contains(ev.target)){
   if(expanded())closeSurfaces();
   else void panel('wheel')
 }
});
let last,drag,cancelClick=false;
const piece=n=>n===shell?'main':[...panes.values()].find(p=>p.n===n)?.k;
function spin(dir){
 if(state!=='wheel')return;
 turn=(turn+dir+5)%5;show('wheel',false)
}
listen(document,'pointermove',e=>{
 if(lab)return;
 const x=e.clientX,y=e.clientY,t=e.timeStamp,n=e.target.closest('.glass');
 if(n===shell&&material==='glass'&&!reduced.matches){
   const bounds=shell.getBoundingClientRect();
   const next=.18+.64*clamp((x-bounds.left)/bounds.width);
   if(Math.abs(next-light)>.016){light=next;wake()}
 }
 if(drag&&Math.abs(drag.y-y)>30){spin(Math.sign(drag.y-y));drag.y=y;cancelClick=true}
 if((n!==shell||!window.__TAURI_INTERNALS__)&&last&&n&&n!==last.n&&t-last.t<115&&e.pointerType==='mouse'&&!drag){
   const dt=Math.max(3,t-last.t)/1000;
   const rect=n.getBoundingClientRect();
   if(last.x<rect.left||last.x>rect.right||last.y<rect.top||last.y>rect.bottom)
     impact(piece(n),(x-last.x)/dt,(y-last.y)/dt,now(),clamp((x-rect.left)/rect.width),clamp((y-rect.top)/rect.height))
 }
 last={x,y,t,n}
});
listen(document,'pointerdown',e=>{
 cancelClick=false;
 const n=e.target.closest('.glass');if(!n||lab)return;
 if(n.classList.contains('gear')){drag={y:e.clientY};n.setPointerCapture(e.pointerId)}
 const b=n.getBoundingClientRect();pulse(piece(n),(e.clientX-b.left)/b.width,(e.clientY-b.top)/b.height)
});
for(const type of ['pointerup','pointercancel','blur'])listen(window,type,()=>drag=null);
listen(shell,'pointerenter',e=>{
 if(lab||state==='hidden'||root.hasAttribute('data-transfer')||e.pointerType==='touch')return;
 overStrip=true;approach()
});
listen(shell,'pointerleave',()=>{overStrip=false;depart()});
listen(document,'wheel',e=>{
 if(state!=='wheel'||lab||presenting)return;e.preventDefault();
 if(now()-lastSpin<130||Math.abs(e.deltaY)<1)return;
 lastSpin=now();spin(Math.sign(e.deltaY))
},{passive:false});

listen(window,'resize',layout);
function monitorPreferences(){
 const screen=Number(localStorage.getItem('reva.monitor')||0);
 void invoke('island_display',{screen:Number.isInteger(screen)&&screen>=0?screen:0,avoid:localStorage.getItem('reva.avoidTabs')!=='off'}).catch(()=>{});
}
monitorPreferences();
listen(window,'storage',e=>{
 if(e.key==='reva.monitor'||e.key==='reva.avoidTabs')monitorPreferences();
 if(['reva.look','reva.tint','reva.idle','reva.avoidTabs'].includes(e.key))look();
});
let tintPass=0, sampled=false, nextSample=0, flying, sampling=false;
function transfer(leaving){
 clearTimeout(flying);
 if(leaving){
   root.setAttribute('data-transfer','');
   host.sync();
   return;
 }
 root.removeAttribute('data-transfer');
 layout();
 flying=setTimeout(()=>{host.sync();void tint()},reduced.matches?0:325)
}
function clearTint(){
 sampled=false;tintPass++;glideTone(scene);for(const p of panes.values())glideTone(p.n);
 scene.style.removeProperty('--ink');scene.style.removeProperty('--tone');
 if(material==='adaptive'&&bodyMotion&&state!=='tiny')wake()
}
function look(){
 material=localStorage.getItem('reva.look')||'glass';scene.dataset.look=material;
 clearTint();
 const fixed=localStorage.getItem('reva.tint')||'#352b50';
 if(material==='fixed'&&/^#[0-9a-f]{6}$/i.test(fixed)){
   scene.style.setProperty('--ink',fixed);scene.style.setProperty('--tone',fixed);
 }
 if(!bodyMotion)return;
 if(['tiny','hidden'].includes(state)&&state!==folded())show(folded());
 else if(state!=='hidden'){wake();if(material==='adaptive')void tint()}
}
async function tint(){
 if(sampling||state==='hidden'||material!=='adaptive'||document.hidden||root.hasAttribute('data-transfer'))return;
 sampling=true;
 const pass=++tintPass,layout=state;
 nextSample=now()+950;
 try{
  const colors=await invoke('island_tint',{layout});
  if(pass!==tintPass||layout!==state||material!=='adaptive'||document.hidden||root.hasAttribute('data-transfer'))return;
  if(!Array.isArray(colors?.[0]))throw Error('Warna tidak tersedia');
  glideTone(scene,colors[0],wake);
  // Layout order, not command names, determines the location after wheel rotation.
  parts.slice(1).forEach((part,i)=>{
   const pane=panes.get(part.k);
   if(pane?.open)glideTone(pane.n,colors[i+1])
  });
  sampled=true
 }catch{if(pass===tintPass&&sampled)clearTint()}finally{
   sampling=false;
   if(layout!==state&&pass===tintPass)void tint()
 }
}
strip.setAttribute('aria-pressed',String(pinned));
look();layout();show(rest());
const events={
 'island:transfer':transfer,
 'island:impact':([x,y,u,v])=>{
   if(lab||drag||state==='hidden'||root.hasAttribute('data-transfer'))return;
   if([x,y,u,v].every(Number.isFinite))impact('main',x,y,now(),clamp(u),clamp(v))
 },
 'safe-mode:changed':e=>{if(material==='adaptive'){if(e.mode!=='inactive')clearTint()}},
 'permission:status-changed':e=>{if(e.permission==='screen_capture_or_display_sampling'&&material==='adaptive'&&e.state!=='granted')clearTint()},
 'voice:armed':v=>{scene.classList.toggle('armed',!!v);shell.setAttribute('aria-label',v?'REVA · Hey Reva aktif':'REVA')},
 'voice:warning':notify,
 'island:reveal':()=>{if(!presenting&&!settingsOpen&&['idle','tiny','hidden','wide'].includes(state))void panel('wheel')},
 'voice:state':s=>{
   voiceStatus=s;
   if(/gagal|habis|belum tersedia/i.test(s))notify(s);
   if(s.startsWith('Mendengarkan')){playing=false;show('voice')}
   else if(/^(Menyalin ucapan|Sedang memproses)/.test(s)){if(state!=='thinking')show('thinking')}
   else if(s==='Dibatalkan.'){playing=false;respond('')}
   else if(['voice','thinking'].includes(state)||/izin|gagal|habis|belum/i.test(s))respond(s)
 },
 'voice:playing':v=>{
   if(playing===v)return;
   playing=v;clearTimeout(replyTimer);
   if(state==='reply'){
     show('reply');
     if(!v)replyTimer=setTimeout(()=>{if(state==='reply')show(rest())},4400)
   }else if(shell.querySelector('.speaking')||v&&['idle','wide'].includes(state))show(state)
 },
 'voice:reply':respond,
 'island:escape':()=>{if(expanded()||state==='reply'||presenting)closeSurfaces()},
 'island:outside':()=>{if(expanded()||settingsOpen||presenting||state==='reply')closeSurfaces(true)},
 'voice:proximity':p=>{
   proximity(p);
   if(material==='adaptive'&&state!=='hidden'&&now()>nextSample){
     nextSample=now()+950;void tint()
   }
 },
 'assistant:request':p=>void open(p),
 'notes:changed':()=>{if(state==='calendar')void readDay()},
 'assistant:open':p=>{
   settingsOpen=!!p;parked=false;
   if(!p)parking?.resolve();
   if(settingsOpen&&!presenting&&state!=='voice')show(rest());
   else scheduleFold()
 }
};
const minute=setInterval(()=>{const clock=shell.querySelector('.clock');if(clock&&clock.textContent!==timeString())clock.textContent=timeString()},15000);
return {events,daily,alarms,dispose(){tintPass++;glideTone(scene);for(const p of panes.values())glideTone(p.n);clearTimeout(flying);stop.abort();cancelTransition();clearTimeout(hitTimer);clearTimeout(coverageTimer);host.destroy();clearInterval(minute);clearTimeout(timer);clearTimeout(foldTimer);clearTimeout(replyTimer);cancelAnimationFrame(raf);face?.tl.cancel()}}
}
