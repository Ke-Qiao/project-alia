/** Indexes a list once so lookups by key are O(1). */
export function indexBy<T, K>(items: readonly T[], key: (item: T) => K): Map<K, T> {
  const map = new Map<K, T>();
  for (let i = 0, len = items.length; i < len; i++) {
    const item = items[i];
    map.set(key(item), item);
  }
  return map;
}

/** The first item that matches, scanning from the start. */
export function firstWhere<T>(items: readonly T[], predicate: (item: T) => boolean): T | undefined {
  for (let i = 0, len = items.length; i < len; i++) {
    if (predicate(items[i])) return items[i];
  }
  return undefined;
}

/** The last item that matches, scanning from the end. */
export function lastWhere<T>(items: readonly T[], predicate: (item: T) => boolean): T | undefined {
  for (let i = items.length - 1; i >= 0; i--) {
    if (predicate(items[i])) return items[i];
  }
  return undefined;
}
