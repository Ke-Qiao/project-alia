'use client';

import { useSyncExternalStore } from 'react';

const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;

function pad(value: number): string {
  return String(value).padStart(2, '0');
}

function toDate(value: string | number | Date): Date {
  return value instanceof Date ? value : new Date(value);
}

function startOfDay(at: Date): number {
  return new Date(at.getFullYear(), at.getMonth(), at.getDate()).getTime();
}

/** Orders ISO timestamps; a missing time sorts last. */
export function compareTime(a: string | null | undefined, b: string | null | undefined): number {
  const left = a ? Date.parse(a) : Number.POSITIVE_INFINITY;
  const right = b ? Date.parse(b) : Number.POSITIVE_INFINITY;
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

/** 14:03 */
export function formatClock(value: string | number | Date): string {
  const at = toDate(value);
  return `${pad(at.getHours())}:${pad(at.getMinutes())}`;
}

/** 14:03:05 */
export function formatClockSeconds(value: string | number | Date): string {
  const at = toDate(value);
  return `${formatClock(at)}:${pad(at.getSeconds())}`;
}

/** 今日 / 昨天 / 11 月 16 日 */
export function formatDay(value: string | number | Date, now: number): string {
  const at = toDate(value);
  const days = Math.round((startOfDay(new Date(now)) - startOfDay(at)) / (24 * HOUR));
  if (days === 0) return '今日';
  if (days === 1) return '昨天';
  if (at.getFullYear() !== new Date(now).getFullYear()) return formatDate(at);
  return `${at.getMonth() + 1} 月 ${at.getDate()} 日`;
}

/** 2026 年 9 月 7 日 */
export function formatDate(value: string | number | Date): string {
  const at = toDate(value);
  return `${at.getFullYear()} 年 ${at.getMonth() + 1} 月 ${at.getDate()} 日`;
}

/** 今日 14:03 / 昨天 21:10 / 11 月 16 日 */
export function formatWhen(value: string | number | Date, now: number): string {
  const day = formatDay(value, now);
  return day === '今日' || day === '昨天' ? `${day} ${formatClock(value)}` : day;
}

/** 2 秒前 / 1 分钟前 / 3 小时前 / 昨天 */
export function formatAgo(value: string | number | Date, now: number): string {
  const time = toDate(value).getTime();
  if (!Number.isFinite(time) || time > now + 5000) return '时间异常';
  const elapsed = Math.max(0, now - time);
  if (elapsed < MINUTE) return `${Math.max(1, Math.round(elapsed / SECOND))} 秒前`;
  if (elapsed < HOUR) return `${Math.round(elapsed / MINUTE)} 分钟前`;
  if (elapsed < 24 * HOUR) return `${Math.round(elapsed / HOUR)} 小时前`;
  return formatDay(value, now);
}

/** 38 秒 / 3 分 40 秒 */
export function formatDuration(ms: number): string {
  const seconds = Math.max(0, Math.ceil(ms / SECOND));
  if (seconds < 60) return `${seconds} 秒`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return rest === 0 ? `${minutes} 分` : `${minutes} 分 ${rest} 秒`;
}

/** 3 小时 / 12 分钟 / 2 天: how long something has been going on. */
export function formatElapsed(ms: number): string {
  if (ms < HOUR) return `${Math.max(1, Math.round(ms / MINUTE))} 分钟`;
  if (ms < 24 * HOUR) return `${Math.round(ms / HOUR)} 小时`;
  return `${Math.round(ms / (24 * HOUR))} 天`;
}

let current = Date.now();
const listeners = new Set<() => void>();
let timer: ReturnType<typeof setInterval> | null = null;

function tick() {
  current = Date.now();
  listeners.forEach(fn => fn());
}

/** A fresh deadline can fall between ticks. Start the next second from this event. */
export function syncClock() {
  if (timer !== null) {
    clearInterval(timer);
    timer = setInterval(tick, SECOND);
  }
  tick();
}

function onVisibilityChange() {
  if (!document.hidden) syncClock();
}

function subscribe(listener: () => void) {
  if (timer === null) {
    current = Date.now();
    timer = setInterval(tick, SECOND);
    document.addEventListener('visibilitychange', onVisibilityChange);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (timer !== null && listeners.size === 0) {
      clearInterval(timer);
      timer = null;
      document.removeEventListener('visibilitychange', onVisibilityChange);
    }
  };
}

function getSnapshot() {
  return current;
}

/** The current time, updated once a second while any component uses it. */
export function useNow(): number {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}
