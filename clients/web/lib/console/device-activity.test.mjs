import assert from 'node:assert/strict';
import { test } from 'node:test';

import { deviceActivity } from './device-activity.ts';
import { formatSensorValue } from './sensors.ts';

const now = Date.parse('2026-12-21T11:30:00Z');
const mock = {
  device: { id: 'pi-5', online: true },
  loaded: true, pending: [], running: [], unresolved: [], actions: { views: [] }
};

function view(id, tool, status, seconds = 1, device = null) {
  const physical = tool === 'neck';
  return {
    id, title: id, part: physical ? '头部云台' : null, kind: { physical },
    record: {
      status, tool_name: tool, requires_confirmation: true,
      updated_at: new Date(now - seconds * 1000).toISOString(),
      operation: device && { device }
    }
  };
}

test('a day-old operation still needs a receipt, while unrelated and withdrawn requests do not hold a part', () => {
  const unknown = view('turn', 'neck', 'unknown', 90000);
  const other = view('different', 'neck', 'dispatched', 1, 'elsewhere');
  const software = view('external', 'translate', 'dispatched');
  const done = view('success', 'neck', 'succeeded');
  const views = [unknown, other, software, done, view('denied', 'neck', 'cancelled'), view('pending', 'neck', 'proposed')];
  const activity = deviceActivity({ ...mock, actions: { views }, running: [other, software], unresolved: [unknown] }, now);
  assert.deepEqual(activity.recent, [done]);
  assert.equal(activity.recentOutstanding, 0);
  assert.deepEqual(activity.outstanding, [unknown]);
  assert.equal(activity.neck.status, '未确认');
  assert.equal(activity.neck.action, unknown);
  assert.equal(activity.speaker.status, '空闲');
});

test('a lamp uses its gateway and an unreachable device or stale list cannot claim that all parts are idle', () => {
  const light = view('lamp', 'home_assistant_light_control', 'dispatched');
  const context = { ...mock, actions: { views: [light] }, running: [light], device: { id: 'pi-5', online: false } };
  const activity = deviceActivity(context, now);
  assert.equal(activity.lamp.status, '跟进中');
  assert.equal(activity.recentOutstanding, 1);
  assert.equal(activity.neck.status, '未确认');
  assert.equal(deviceActivity({ ...context, unresolved: [light], running: [] }, now).lamp.status, '未确认');
  const stale = deviceActivity({ ...mock, loaded: false }, now);
  assert.equal(stale.lamp.status, '未确认');
  assert.equal(stale.speaker.status, '未确认');
});

const read = (sensor, value, unit = '') => formatSensorValue({ sensor_id: sensor, display_name: sensor, latest_value: value, unit });

test('a boolean reading is not always a person, and a missing measurement is not zero', () => {
  assert.equal(read('desk:presence', false), '无人');
  assert.equal(read('room.occupancy', true), '有人');
  assert.equal(read('门锁已关闭', true), '是');
  assert.equal(read('light', 0, 'lux'), '0 lux');
  assert.equal(read('temperature', null, '°C'), '—');
  assert.equal(read('temperature', NaN, '°C'), '—');
});
