import { describe, expect, it, vi } from 'vitest';
import { glideTone } from '../../src/lib/island/theme';

function palette() {
  let now = 0, id = 0;
  const frames = new Map<number, FrameRequestCallback>();
  vi.spyOn(performance,'now').mockImplementation(()=>now);
  vi.stubGlobal('requestAnimationFrame', (cb:FrameRequestCallback)=>{
    frames.set(++id,cb);
    return id;
  });
  vi.stubGlobal('cancelAnimationFrame', (key:number)=>frames.delete(key));
  return {
    frames,
    step(ms:number) {
      now += ms;
      const queued = Array.from(frames.values());
      frames.clear();
      queued.forEach(cb=>cb(now));
    },
  };
}

function surface() {
  let color = '';
  const style = {
    setProperty(key:string,value:string) {
      expect(key).toBe('--reva-base');
      color=value;
    },
    removeProperty() {color=''},
  };
  return {node:{style} as unknown as HTMLElement, color:()=>color};
}

describe('Independent Island colours',()=>{
  it('can reverse only one surface from its visible colour, then stop painting',()=>{
    const clock=palette();
    const bar=surface(),gear=surface();
    glideTone(bar.node,[112,32,72]);
    glideTone(gear.node,[50,90,110]);
    clock.step(270);
    expect(bar.color()).toBe('rgb(92,52,72)');
    expect(gear.color()).toBe('rgb(61,81,91)');
    glideTone(bar.node,[21,72,50]);
    expect(bar.color()).toBe('rgb(92,52,72)');
    clock.step(270);
    expect(gear.color()).toBe('rgb(50,90,110)');
    clock.step(270);
    expect(bar.color()).toBe('rgb(21,72,50)');
    expect(clock.frames.size).toBe(0);
    const repaint=vi.fn();
    glideTone(bar.node,[21,72,50],repaint);
    expect(repaint).not.toHaveBeenCalled();
  });
  it('discards the previous colour and queued paint when permission ends',()=>{
    const clock=palette(),bar=surface();
    glideTone(bar.node,[92,82,20]);
    clock.step(150);
    glideTone(bar.node);
    clock.step(1000);
    expect(clock.frames.size).toBe(0);
    expect(bar.color()).toBe('');
  });
  it('honours reduced motion without starting a frame loop',()=>{
    const clock=palette(),bar=surface();
    vi.stubGlobal('matchMedia',()=>({matches:true}));
    glideTone(bar.node,[92,82,20]);
    expect(bar.color()).toBe('rgb(92,82,20)');
    expect(clock.frames.size).toBe(0);
  });
});
