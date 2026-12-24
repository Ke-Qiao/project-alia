// WebSocket connection manager for GET /api/v1/ws (runtime-neutral, testable with node:test).
//
// Server contract (packages/alia-server/src/ws/handler.rs):
// - auth: `?token=<access JWT>`; currently admin-only diagnostics bus, re-checked every 30 s;
// - client frames: {"action":"subscribe"|"unsubscribe","events":[tag]} and {"action":"ping"};
//   any other frame closes the socket;
// - server frames: ServerEvent JSON `{"type": ..., "payload": ...}` and `{"type":"pong"}`;
// - a lagging consumer is disconnected, so every reconnect may hide a gap: listeners get
//   a `resync` notification and should refetch their state.

export const EVENT_TAGS = [
  'device',
  'plugin',
  'voice',
  'rule',
  'insights',
  'scheduler',
  'stream',
  'other',
] as const;

export type EventTag = (typeof EVENT_TAGS)[number];

export type ServerEventMessage = { type: string; payload?: unknown };

export type RealtimeStatus =
  | 'idle'
  | 'connecting'
  | 'open'
  | 'reconnecting'
  /** Not permitted or no session; waits for `restart()` instead of retrying. */
  | 'unavailable';

/** Mirrors `event_type_tag` in the server handler. */
export function eventTag(type: string): EventTag {
  switch (type) {
    case 'DeviceOnline':
    case 'DeviceOffline':
    case 'DeviceDiscovered':
      return 'device';
    case 'PluginEvent':
      return 'plugin';
    case 'VoiceStateChanged':
      return 'voice';
    case 'RuleTriggered':
      return 'rule';
    case 'ConversationTurnCompleted':
    case 'InsightStarted':
    case 'InsightCompleted':
      return 'insights';
    case 'TaskScheduled':
    case 'TaskTriggered':
    case 'TaskCompleted':
    case 'TaskFailed':
      return 'scheduler';
    case 'StreamChunk':
    case 'StreamEnd':
      return 'stream';
    default:
      return 'other';
  }
}

/** ws(s) URL for the event bus. An empty base URL means same origin (server-hosted web). */
export function realtimeUrl(
  baseUrl: string | null,
  token: string,
  location?: { protocol: string; host: string } | null
): string | null {
  let origin: string;
  if (baseUrl) {
    origin = baseUrl.replace(/\/+$/, '');
  } else if (location?.host) {
    origin = `${location.protocol}//${location.host}`;
  } else {
    return null;
  }
  const wsOrigin = origin.replace(/^http(s?):\/\//i, (_match, secure: string) =>
    secure ? 'wss://' : 'ws://'
  );
  if (!/^wss?:\/\//i.test(wsOrigin)) return null;
  return `${wsOrigin}/api/v1/ws?token=${encodeURIComponent(token)}`;
}

type SocketLike = {
  readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((event: unknown) => void) | null;
  onclose: ((event: unknown) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
};

export type SocketFactory = (url: string) => SocketLike;

type Timer = ReturnType<typeof setTimeout>;

export type RealtimeClientOptions = {
  /** Resolve a URL with a fresh token, or null when realtime is not permitted. */
  resolveUrl: () => Promise<string | null>;
  createSocket?: SocketFactory;
  initialBackoffMs?: number;
  maxBackoffMs?: number;
  heartbeatMs?: number;
  /** Reconnect when nothing (not even a pong) arrived for this long. */
  staleMs?: number;
  /** Close an idle connection this long after the last listener left. */
  idleCloseMs?: number;
  random?: () => number;
  now?: () => number;
  setTimer?: (callback: () => void, ms: number) => Timer;
  clearTimer?: (timer: Timer) => void;
};

type EventListener = (event: ServerEventMessage) => void;

const OPEN = 1;

export class RealtimeClient {
  private readonly options: Required<Omit<RealtimeClientOptions, 'createSocket'>> & {
    createSocket: SocketFactory;
  };
  private socket: SocketLike | null = null;
  /** A URL (and possibly a token refresh) is being resolved for the current generation. */
  private resolving = false;
  private generation = 0;
  private attempts = 0;
  private hasOpened = false;
  private lastSeen = 0;
  private reconnectTimer: Timer | null = null;
  private heartbeatTimer: Timer | null = null;
  private idleTimer: Timer | null = null;
  private enabled = false;
  private currentStatus: RealtimeStatus = 'idle';
  private readonly listeners = new Map<EventTag, Set<EventListener>>();
  private readonly statusListeners = new Set<(status: RealtimeStatus) => void>();
  private readonly resyncListeners = new Set<() => void>();

  constructor(options: RealtimeClientOptions) {
    const createSocket =
      options.createSocket ??
      ((url: string) => {
        const Impl = (globalThis as { WebSocket?: new (url: string) => SocketLike }).WebSocket;
        if (!Impl) throw new Error('WebSocket is not available in this runtime.');
        return new Impl(url);
      });
    this.options = {
      initialBackoffMs: 1_000,
      maxBackoffMs: 30_000,
      heartbeatMs: 25_000,
      staleMs: 60_000,
      idleCloseMs: 5_000,
      random: Math.random,
      now: () => Date.now(),
      setTimer: (callback, ms) => setTimeout(callback, ms),
      clearTimer: (timer) => clearTimeout(timer),
      ...options,
      createSocket,
    };
  }

  get status(): RealtimeStatus {
    return this.currentStatus;
  }

  /** Allow connecting (when listeners exist). Call again after a session change. */
  start() {
    this.enabled = true;
    this.restart();
  }

  /** Disconnect and stay disconnected until `start()`. */
  stop() {
    this.enabled = false;
    this.teardown();
    this.setStatus('idle');
  }

  /** Drop the current connection (e.g. new credentials) and reconnect if wanted. */
  restart() {
    this.teardown();
    this.attempts = 0;
    this.hasOpened = false;
    this.setStatus('idle');
    this.ensureConnection();
  }

  subscribe(tags: readonly EventTag[], listener: EventListener): () => void {
    const added: EventTag[] = [];
    for (const tag of new Set(tags)) {
      let set = this.listeners.get(tag);
      if (!set) {
        set = new Set();
        this.listeners.set(tag, set);
        added.push(tag);
      }
      set.add(listener);
    }
    if (added.length) this.send({ action: 'subscribe', events: added });
    this.ensureConnection();

    return () => {
      const removed: EventTag[] = [];
      for (const tag of new Set(tags)) {
        const set = this.listeners.get(tag);
        if (!set?.delete(listener)) continue;
        if (!set.size) {
          this.listeners.delete(tag);
          removed.push(tag);
        }
      }
      // An empty filter would still be valid, but closing is cheaper than idling.
      if (removed.length && this.listeners.size) {
        this.send({ action: 'unsubscribe', events: removed });
      }
      if (!this.listeners.size) this.scheduleIdleClose();
    };
  }

  onStatus(listener: (status: RealtimeStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => this.statusListeners.delete(listener);
  }

  /** Fired after a reconnect: events may have been missed while disconnected. */
  onResync(listener: () => void): () => void {
    this.resyncListeners.add(listener);
    return () => this.resyncListeners.delete(listener);
  }

  private setStatus(status: RealtimeStatus) {
    if (status === this.currentStatus) return;
    this.currentStatus = status;
    for (const listener of [...this.statusListeners]) listener(status);
  }

  private send(message: { action: string; events?: EventTag[] }) {
    if (this.socket?.readyState === OPEN) this.socket.send(JSON.stringify(message));
  }

  private clear(timer: Timer | null) {
    if (timer !== null) this.options.clearTimer(timer);
  }

  private scheduleIdleClose() {
    this.clear(this.idleTimer);
    this.idleTimer = this.options.setTimer(() => {
      this.idleTimer = null;
      if (!this.listeners.size) {
        this.teardown();
        this.attempts = 0;
        this.hasOpened = false;
        this.setStatus('idle');
      }
    }, this.options.idleCloseMs);
  }

  private teardown() {
    this.generation += 1;
    this.resolving = false;
    this.clear(this.reconnectTimer);
    this.clear(this.heartbeatTimer);
    this.clear(this.idleTimer);
    this.reconnectTimer = this.heartbeatTimer = this.idleTimer = null;
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      socket.onopen = socket.onclose = socket.onerror = socket.onmessage = null;
      try {
        socket.close(1000, 'client closed');
      } catch {
        // Already closed.
      }
    }
  }

  private ensureConnection() {
    if (!this.enabled || !this.listeners.size) return;
    this.clear(this.idleTimer);
    this.idleTimer = null;
    if (this.socket || this.resolving || this.reconnectTimer !== null) return;
    if (this.currentStatus === 'unavailable') return;
    void this.connect();
  }

  private async connect() {
    const generation = ++this.generation;
    this.setStatus(this.hasOpened || this.attempts ? 'reconnecting' : 'connecting');
    let url: string | null;
    this.resolving = true;
    try {
      url = await this.options.resolveUrl();
    } catch {
      if (generation === this.generation) {
        this.resolving = false;
        this.scheduleReconnect();
      }
      return;
    }
    if (generation !== this.generation) return;
    this.resolving = false;
    if (!url) {
      this.setStatus('unavailable');
      return;
    }

    let socket: SocketLike;
    try {
      socket = this.options.createSocket(url);
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.socket = socket;

    socket.onopen = () => {
      if (generation !== this.generation) return;
      const reconnected = this.hasOpened;
      this.hasOpened = true;
      this.attempts = 0;
      this.lastSeen = this.options.now();
      this.setStatus('open');
      const tags = [...this.listeners.keys()];
      if (tags.length) this.send({ action: 'subscribe', events: tags });
      this.startHeartbeat(generation);
      if (reconnected) for (const listener of [...this.resyncListeners]) listener();
    };
    socket.onmessage = (event) => {
      if (generation !== this.generation) return;
      this.lastSeen = this.options.now();
      const message = parseMessage(event.data);
      if (!message || message.type === 'pong') return;
      const set = this.listeners.get(eventTag(message.type));
      if (!set) return;
      for (const listener of [...set]) {
        try {
          listener(message);
        } catch (error) {
          console.error('[realtime] listener failed', error);
        }
      }
    };
    socket.onerror = () => {
      // onclose follows; reconnect is scheduled there.
    };
    socket.onclose = () => {
      if (generation !== this.generation) return;
      this.socket = null;
      this.clear(this.heartbeatTimer);
      this.heartbeatTimer = null;
      if (this.enabled && this.listeners.size) this.scheduleReconnect();
      else this.setStatus('idle');
    };
  }

  private startHeartbeat(generation: number) {
    this.clear(this.heartbeatTimer);
    this.heartbeatTimer = this.options.setTimer(() => {
      if (generation !== this.generation || !this.socket) return;
      if (this.options.now() - this.lastSeen > this.options.staleMs) {
        // Half-open connection: force a reconnect.
        this.teardown();
        this.scheduleReconnect();
        return;
      }
      this.send({ action: 'ping' });
      this.startHeartbeat(generation);
    }, this.options.heartbeatMs);
  }

  private scheduleReconnect() {
    this.clear(this.reconnectTimer);
    this.setStatus('reconnecting');
    const exponential = this.options.initialBackoffMs * 2 ** this.attempts;
    const capped = Math.min(this.options.maxBackoffMs, exponential);
    const delay = Math.round(capped * (0.5 + this.options.random() * 0.5));
    this.attempts += 1;
    this.reconnectTimer = this.options.setTimer(() => {
      this.reconnectTimer = null;
      if (this.enabled && this.listeners.size && !this.socket) void this.connect();
    }, delay);
  }
}

function parseMessage(data: unknown): ServerEventMessage | null {
  if (typeof data !== 'string') return null;
  try {
    const value = JSON.parse(data) as unknown;
    if (value && typeof value === 'object' && typeof (value as { type?: unknown }).type === 'string') {
      return value as ServerEventMessage;
    }
  } catch {
    // Ignore malformed frames; the server only sends JSON text.
  }
  return null;
}
