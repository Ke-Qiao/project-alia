import type { SensorSummary } from '@/lib/api/generated/types.gen';

const PRESENCE_SENSOR = /(?:^|[:._-])(?:presence|occupancy)(?:$|[:._-])|人体|有人|在场/i;

/** Only presence sensors translate true/false to 有人/无人. */
export function formatSensorValue(sensor: SensorSummary): string {
  const value = sensor.latest_value;
  if (typeof value === 'boolean') {
    if (PRESENCE_SENSOR.test(sensor.sensor_id) || PRESENCE_SENSOR.test(sensor.display_name)) return value ? '有人' : '无人';
    return value ? '是' : '否';
  }
  if (typeof value === 'number' && !Number.isFinite(value)) return '—';
  if (typeof value === 'number' || typeof value === 'string') return sensor.unit ? `${value} ${sensor.unit}` : String(value);
  if (value == null) return '—';
  return JSON.stringify(value);
}
