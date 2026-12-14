import { listen } from '@tauri-apps/api/event';
import { awaitDocumentToken, invokeCommand } from '../services/tauri-client';
import type { InteractiveRegion } from '../layout/compute-island-layout';

// Only settled, visible surfaces are interactive. Submit one measured snapshot at a time.
export function publishRegions(root: HTMLElement) {
  let ready=false, dirty=false, active=false, disposed=false, generation=0;
  let session=0, revision=0, signature='', failures=0;
  let retry: ReturnType<typeof setTimeout>;
  const controller=new AbortController();
  const signal=controller.signal;
  function targets():InteractiveRegion[] {
    if(document.hidden || root.hasAttribute('data-transfer') || root.querySelector('#scene[data-state=hidden]'))return [];
    const boxes:InteractiveRegion[]=[];
    for(const el of root.querySelectorAll<HTMLElement>('.glass')){
      if(el.inert || getComputedStyle(el).visibility==='hidden')continue;
      const r=el.getBoundingClientRect();
      const x=Math.max(0,r.left),y=Math.max(0,r.top);
      const w=Math.min(innerWidth,r.right)-x, h=Math.min(innerHeight,r.bottom)-y;
      if(w>0&&h>0)boxes.push({id:el.classList.contains('main')?'main':'pill-'+boxes.length,x,y,w,h,margin:0});
    }
    return boxes;
  }
  function sync(){
    if(disposed)return;
    dirty=true;
    if(!active)void publish();
  }
  function refresh(){generation++;ready=false;signature='';failures=0;sync()}
  async function publish(){
    active=true;
    try{
      while(dirty&&!disposed){
        dirty=false;
        const epoch=generation;
        if(!session){
          const documentToken=await awaitDocumentToken();
          const boot=await invokeCommand('get_bootstrap_state',{documentToken});
          session=boot.webviewSession;revision=boot.regionRevision;
        }
        if(disposed||epoch!==generation)continue;
        const regions=targets(),dpiScale=devicePixelRatio;
        const key=JSON.stringify([regions,dpiScale,innerWidth,innerHeight]);
        if(key===signature){ready=true;continue}
        ready=false;
        const m=await invokeCommand('measure_interactive_geometry',{webviewSession:session});
        if(disposed||epoch!==generation)continue;
        if(m.webviewSession!==session || Math.abs(m.clientBoundsPhysical.width-innerWidth*dpiScale)>1.5 ||
           Math.abs(m.clientBoundsPhysical.height-innerHeight*dpiScale)>1.5 || dpiScale!==devicePixelRatio)
           throw Error('layout/drift');
        if(JSON.stringify(targets())!==JSON.stringify(regions)){
          clearTimeout(retry);retry=setTimeout(sync,36);break;
        }
        const next=Math.max(revision,m.effective?.revision??0)+1;
        await invokeCommand('update_interactive_regions',{webviewSession:session,revision:next,dpiScale,regions,geometryProof:m.geometryProof});
        revision=next;
        if(epoch!==generation||disposed)continue;
        signature=key;ready=true;failures=0;root.dataset.layout='ready';
      }
    }catch(error){
      ready=false;signature='';session=0;
      root.dataset.layout=(error as {code?:string})?.code??'layout/drift';
      if(!disposed&&++failures<=4){clearTimeout(retry);retry=setTimeout(sync,120*failures)}
    }finally{active=false;if(dirty&&!disposed)sync()}
  }
  const sub=listen('layout:constraints-changed',refresh);
  window.addEventListener('resize',refresh,{signal});
  document.addEventListener('visibilitychange',refresh,{signal});
  window.addEventListener('pagehide',revoke,{signal});
  function revoke(){
    ready=false;generation++;signature='';
    if(session)void invokeCommand('update_interactive_regions',{webviewSession:session,revision:++revision,dpiScale:devicePixelRatio,geometryProof:'',regions:[]}).catch(()=>{});
  }
  return {sync,ready:()=>ready,destroy(){disposed=true;clearTimeout(retry);controller.abort();void sub.then(off=>off());revoke()}};
}
