import { describe, expect, it } from 'vitest';
import { alarmDue, getReminder, orderDue, reminderPrefix, renewalDue } from '../../src/lib/island/reminder';
import { draft, outdated } from '../../src/lib/island/orders';

const at = (clock: string) => new Date('2026-12-15T' + clock);
const meeting = {
  id: 'sample', day: '2026-12-15', text: '14.00–14.30 Rapat internal',
  reminder: reminderPrefix + 'before:5'
};

describe('Island reminders', () => {
  it('shows renewal reminders in three windows and excludes closed or unrelated entries', () => {
    const examples = [
      ['15','Garansi laptop'],['16','Masa berlaku kontrak'],['22','Langganan berakhir'],
      ['23','Jatuh tempo'],['14','Garansi lampu'],['16','Dibatalkan langganan'],
      ['16','[x] Batas pembatalan'],['17','Jangan ingatkan langganan'],['16','Belanja']
    ].map(([d,text],index)=>({text,id:String(index),day:'2026-12-'+d}));
    const alerts=renewalDue(examples,at('08:00'));
    expect(alerts.map(a=>a.destination)).toEqual(['renewals','renewals','renewals']);
    expect(alerts.map(a=>a.id[0])).toEqual(['0','1','2']);
    expect(renewalDue(examples,new Date('2026-12-16T08:00'))[0].id).not.toBe(alerts[1].id);
  });

  it('follows the meeting unless an absolute time was specified', () => {
    const later = '15.00–15.30 Rapat';
    expect(getReminder(reminderPrefix + '13.00', later)?.time).toBe(780);
    expect(getReminder(reminderPrefix + 'before:10', later)?.time).toBe(890);
    expect(getReminder(reminderPrefix + '13.00', '12.30–13.00 Rapat')).toBeNull();
  });

  it('catches up only between the reminder and the actual start', () => {
    expect(alarmDue(meeting, at('13:54:59'))).toBeNull();
    const bell = alarmDue(meeting, at('13:55:00'));
    expect(bell?.message).toBe('Rapat pukul 14.00 · 5 menit lagi');
    expect(alarmDue(meeting, at('13:59:59'))?.id).toBe(bell?.id);
    expect(alarmDue(meeting, at('14:00'))).toBeNull();
    expect(alarmDue(meeting, new Date('2026-12-16T13:55'))).toBeNull();
  });

  it('skips completed, cancelled and unlinked calendar items', () => {
    for (const prefix of ['[x] ', '✓ ', 'Dibatalkan ']) {
      expect(alarmDue({...meeting, text:prefix + meeting.text}, at('13:55'))).toBeNull();
    }
    expect(alarmDue({...meeting, reminder:''}, at('13:55'))).toBeNull();
  });

  it('keeps customer updates separate from delivery and groups only like deadlines', () => {
    const row = {id:'a', day:'', text:'Hidden name', contact:'2026-12-15T13:30', due:'2026-12-15T14:00'};
    const other = {...row, id:'b', contact:null};
    const group = orderDue([row, other], at('13:30'));
    expect(group.map(g => g.message)).toEqual([
      'Beri kabar · 1 pesanan · sekarang',
      'Serahkan hasil · 2 pesanan · terdekat 30 menit lagi'
    ]);
    expect(group[1].members).toHaveLength(2);
    expect(JSON.stringify(group)).not.toContain('Hidden name');
    expect(orderDue([other], at('13:29:59'))).toEqual([]);
    expect(orderDue([other], at('13:59'))[0].id).not.toBe(orderDue([other], at('14:00'))[0].id);
    expect(orderDue([{...row, due:null, contact:null}], at('14:05'))).toEqual([]);
  });

  it('rejects stale evidence only for the commitments affected by a change', () => {
    const before = {...draft(), contact:'2026-12-15T11:00', quantity:'12', contacted:'a', receipt:'b', acceptance:'c'};
    expect(outdated(before, {...before, quantity:'18'})).toEqual(['acceptance','receipt','contacted']);
    expect(outdated(before, {...before, contact:'2026-12-15T10:00'})).toEqual(['contacted']);
    expect(outdated(before, {...before, assignee:'Tim'})).toEqual(['acceptance']);
  });
});
