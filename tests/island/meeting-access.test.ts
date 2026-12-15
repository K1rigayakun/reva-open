import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { agendaBlock, runRoutine } from '../../src/lib/island/routine';
import { reminderPrefix } from '../../src/lib/island/reminder';
import { clauses, inspectSteps } from '../../src/lib/island/steps';

vi.mock('@tauri-apps/api/core',()=>({invoke:vi.fn()}));
vi.mock('@tauri-apps/api/event',()=>({listen:async()=>()=>{}}));

const now=new Date('2026-12-15T08:00:00');
const ask=(text:string)=>inspectSteps(clauses(text),null,null,now);
const request='buat rapat besok pukul 14.00 selama 30 menit';

describe('Local meeting prerequisites',()=>{
  beforeEach(()=>{vi.mocked(invoke).mockReset()});

  it('requires both note features, local storage and Windows control for reminders',()=>{
    const features=[236,211];
    const permissions=['local_files_or_storage','windows_system_control'];
    const check=(enabledFeatureIds=features,grantedPermissions=permissions)=>
      agendaBlock({enabledFeatureIds,grantedPermissions});
    expect(check()).toBeNull();
    expect(check([236])).toEqual({feature:211,error:'dispatch/feature-disabled'});
    expect(check([211])).toEqual({feature:236,error:'dispatch/feature-disabled'});
    expect(check(features,['windows_system_control'])).toEqual({feature:211,error:'dispatch/permission-required'});
    expect(check(features,['local_files_or_storage'])).toEqual({feature:211,error:'dispatch/safe-mode-blocked'});
  });

  it('prepares a draft before reading the calendar and keeps reminder overrides local',async()=>{
    const {steps}=await ask(request+' ingatkan 10 menit sebelumnya lalu '+request);
    expect(steps.map(s=>s.draft?.remind)).toEqual([830,835]);
    expect(steps[0].detail).toContain('Bentrok belum diperiksa');
    expect(invoke).not.toHaveBeenCalled();
  });

  it('keeps explicit read-only previews free of save controls and checks for conflicts',async()=>{
    vi.mocked(invoke).mockResolvedValue([{day:'2026-12-16',text:'14.10–14.40 Rapat lain'}]);
    const {steps}=await ask(request+', jangan simpan');
    expect(steps[0].draft).toBeUndefined();
    expect(steps[0].detail).toContain('Bentrok dengan');
    expect(invoke).toHaveBeenCalledExactlyOnceWith('island_tool',{request:{op:'list'}});
  });

  it('leaves a draft accessible when a separate agenda lookup is denied',async()=>{
    vi.mocked(invoke).mockRejectedValue('dispatch/feature-disabled');
    const {steps}=await ask('cek agenda besok lalu '+request);
    expect(steps.map(s=>s.state)).toEqual(['Gagal','Draf']);
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it('clears cached alarms after 211 is disabled and reloads them when enabled',async()=>{
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-12-15T13:55:00'));
    vi.stubGlobal('window',new EventTarget());
    vi.stubGlobal('localStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
    const flags={enabledFeatureIds:[211,236],grantedPermissions:['local_files_or_storage','windows_system_control']};
    const row={id:'first',day:'2026-12-15',text:'14.00–14.30 Rapat',reminder:reminderPrefix+'before:5'};
    vi.mocked(invoke)
      .mockResolvedValueOnce(flags).mockResolvedValueOnce([row])
      .mockResolvedValueOnce({...flags,enabledFeatureIds:[236]})
      .mockResolvedValueOnce(flags).mockResolvedValueOnce([{...row,id:'new'}]);
    const alerts=vi.fn();
    const stop=runRoutine(vi.fn(),alerts);
    try{
      await vi.advanceTimersByTimeAsync(0);
      expect(alerts.mock.lastCall?.[0][0]?.id).toContain('first:');
      await vi.advanceTimersByTimeAsync(60_050);
      expect(alerts).toHaveBeenLastCalledWith([],false,true);
      expect(invoke).toHaveBeenCalledTimes(3);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(alerts.mock.lastCall?.[0][0]?.id).toContain('new:');
      expect(invoke).toHaveBeenLastCalledWith('island_days');
    }finally{
      stop();
      vi.useRealTimers();
    }
  });
});
