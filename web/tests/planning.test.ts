import test from 'node:test';
import assert from 'node:assert/strict';
import { deadlineAxis, customers, elapsed, queueState, timesheet, weekOf, workload, csv } from '../src/views/planning/model.ts';

test('a snoozed issue returns at the deadline, other decisions do not expire', () => {
  const resume = '2027-01-01T10:00:00Z';
  const now = Date.parse(resume);
  assert.equal(queueState({decision:'snoozed',resume},now-1),'snoozed');
  assert.equal(queueState({decision:'snoozed',resume},now),'open');
  assert.equal(queueState({decision:'duplicate',resume:null},now),'duplicate');
});

test('first response excludes closed hours, weekends, holidays and paused intervals', () => {
  const plan = { opens:9, closes:17, holidays:['2027-01-04'] };
  const from = '2027-01-01T16:30Z';
  const to = Date.parse('2027-01-05T10:30Z');
  assert.equal(elapsed(from,to,plan,[]),120);
  assert.equal(elapsed(from,to,plan,[['2027-01-01T16:45Z','2027-01-05T09:30Z']]),75);
  assert.equal(elapsed(from,to,plan,[['2027-01-05T10:00Z',null]]),90);
});

test('weeks cross calendar years, group people per project and ignore the following Monday', () => {
  const week = weekOf('2027-01-03');
  assert.equal(week,'2026-12-28');
  const work=['2026-12-28','2027-01-03','2027-01-04'].map(startedAt=>({startedAt,userId:2,minutes:20}));
  const sheet = timesheet(['A','B'].flatMap(projectKey=>work.map(log=>({...log,projectKey,billableMinutes:10}))),week);
  assert.equal(sheet.groups.length,2);
  assert.equal(sheet.groups[0].billable,20);
  assert.deepEqual(sheet.groups[0].minutes,[20,0,0,0,0,0,20]);
  assert.equal(csv([['=X','a"b',12]]), '"\'=X","a""b","12"');
});

test('workload keeps points separate and a repeat request counts once per customer', () => {
  assert.deepEqual(workload([{estimate:null,points:5},{estimate:120,points:3},{estimate:50,points:9,resolvedAt:'today'}]),{minutes:120,points:8,missing:1});
  assert.equal(customers(['ACME','Acme',' B '].map(customer=>({customer}))),2);
});

test('all projects use the same deadline scale, including a single due date', () => {
  assert.equal(deadlineAxis([{ dueDate: null }]), null);
  const first = '2027-01-01', last = '2027-01-11';
  assert.equal(deadlineAxis([{ dueDate: first }]).position(first), 50);
  const axis = deadlineAxis([last, null, first].map(dueDate => ({ dueDate })));
  assert.deepEqual([first, '2027-01-03', last].map(axis.position), [0, 20, 100]);
});

test('a time correction moves a weekly total across a local Monday boundary', () => {
  const log = { startedAt: '2027-01-03T23:30:00Z', userId: 1, minutes: 45 };
  const items = [Object.assign(log, { projectKey: 'WEB', billableMinutes: 0 })];
  const minutes = (zone: string) => timesheet(items, '2027-01-04', zone).groups[0]?.minutes[0] ?? 0;
  assert.equal(minutes('UTC'), 0);
  assert.equal(minutes('Europe/Warsaw'), 45);
  log.minutes = 15;
  assert.equal(minutes('Europe/Warsaw'), 15);
  log.startedAt = '2027-01-03';
  assert.equal(minutes('Europe/Warsaw'), 0);
});
