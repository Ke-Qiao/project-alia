import assert from 'node:assert/strict';
import { test } from 'node:test';

import { RealtimeClient, eventTag, realtimeUrl } from './client.ts';

class FakeSocket {
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.sent = [];
    this.closed = false;
    this.onopen = this.onclose = this.onerror = this.onmessage = null;
  }
  open() {
    this.readyState = 1;
    this.onopen?.({});
  }
  receive(value) {
    this.onmessage?.({ data: typeof value === 'string' ? value : JSON.stringify(value) });
  }
  drop() {
    this.readyState = 3;
    this.onclose?.({});
  }
  send(data) {
    this.sent.push(JSON.parse(data));
  }
  close() {
    this.closed = true;
    this.readyState = 3;
  }
}

function harness({ url = 'ws://alia/api/v1/ws?token=t' } = {}) {
  let clock = 0;
  const timers = new Map();
  let nextId = 1;
  const sockets = [];
  const urls = { value: url, resolved: 0 };
  const client = new RealtimeClient({
    resolveUrl: async () => {
      urls.resolved += 1;
      return urls.value;
    },
    createSocket: (target) => {
      const socket = new FakeSocket(target);
      sockets.push(socket);
      return socket;
    },
    random: () => 1,
    now: () => clock,
    setTimer: (callback, ms) => {
      const id = nextId++;
      timers.set(id, { at: clock + ms, callback });
      return id;
    },
    clearTimer: (id) => timers.delete(id),
  });
  async function advance(ms) {
    const target = clock + ms;
    while (true) {
      const due = [...timers.entries()].filter(([, t]) => t.at <= target).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      timers.delete(due[0]);
      clock = due[1].at;
      due[1].callback();
      await flush();
    }
    clock = target;
  }
  return { client, sockets, urls, advance, timers };
}

const flush = () => new Promise((resolve) => setImmediate(resolve));

test('maps server event types to the server-side tags', () => {
  assert.equal(eventTag('DeviceDiscovered'), 'device');
  assert.equal(eventTag('StreamChunk'), 'stream');
  assert.equal(eventTag('ConversationTurnCompleted'), 'insights');
  assert.equal(eventTag('SensorDataIngested'), 'other');
  assert.equal(eventTag('SomethingNew'), 'other');
});

test('builds same-origin and explicit ws URLs with an encoded token', () => {
  assert.equal(
    realtimeUrl('', 'a b', { protocol: 'https:', host: 'alia.local' }),
    'wss://alia.local/api/v1/ws?token=a%20b'
  );
  assert.equal(realtimeUrl('http://10.0.0.2:3000/', 't'), 'ws://10.0.0.2:3000/api/v1/ws?token=t');
  assert.equal(realtimeUrl(null, 't', null), null);
  assert.equal(realtimeUrl('ftp://x', 't'), null);
});

test('connects lazily, subscribes by tag and dispatches only matching events', async () => {
  const { client, sockets } = harness();
  client.start();
  await flush();
  assert.equal(sockets.length, 0, 'no listeners, no connection');

  const device = [];
  const other = [];
  client.subscribe(['device'], (event) => device.push(event.type));
  await flush();
  assert.equal(sockets.length, 1);
  sockets[0].open();
  assert.equal(client.status, 'open');
  assert.deepEqual(sockets[0].sent, [{ action: 'subscribe', events: ['device'] }]);

  client.subscribe(['other'], (event) => other.push(event.type));
  assert.deepEqual(sockets[0].sent.at(-1), { action: 'subscribe', events: ['other'] });

  sockets[0].receive({ type: 'DeviceOnline', payload: { device_id: 'd' } });
  sockets[0].receive({ type: 'SensorDataIngested', payload: {} });
  sockets[0].receive({ type: 'StreamChunk', payload: {} });
  sockets[0].receive({ type: 'pong' });
  sockets[0].receive('not json');
  assert.deepEqual(device, ['DeviceOnline']);
  assert.deepEqual(other, ['SensorDataIngested']);
});

test('reconnects with backoff, resubscribes and signals resync', async () => {
  const { client, sockets, advance } = harness();
  let resyncs = 0;
  client.onResync(() => {
    resyncs += 1;
  });
  client.start();
  client.subscribe(['device', 'stream'], () => {});
  await flush();
  sockets[0].open();
  assert.equal(resyncs, 0);

  sockets[0].drop();
  assert.equal(client.status, 'reconnecting');
  await advance(999);
  assert.equal(sockets.length, 1);
  await advance(1);
  assert.equal(sockets.length, 2);
  sockets[1].drop();
  await advance(1999);
  assert.equal(sockets.length, 2, 'second delay doubles');
  await advance(1);
  assert.equal(sockets.length, 3);
  sockets[2].open();
  assert.deepEqual(sockets[2].sent, [{ action: 'subscribe', events: ['device', 'stream'] }]);
  assert.equal(resyncs, 1);
});

test('heartbeat pings and replaces a silent connection', async () => {
  const { client, sockets, advance } = harness();
  client.start();
  client.subscribe(['voice'], () => {});
  await flush();
  sockets[0].open();
  await advance(25_000);
  assert.deepEqual(sockets[0].sent.at(-1), { action: 'ping' });
  sockets[0].receive({ type: 'pong' });
  await advance(25_000);
  await advance(25_000);
  assert.equal(sockets[0].closed, false);
  await advance(25_000);
  assert.equal(sockets[0].closed, true, 'no traffic for over 60s');
  await advance(1_000);
  assert.equal(sockets.length, 2);
});

test('unavailable sessions do not retry until restarted', async () => {
  const { client, sockets, urls, advance } = harness({ url: null });
  client.start();
  client.subscribe(['device'], () => {});
  await flush();
  assert.equal(client.status, 'unavailable');
  await advance(120_000);
  assert.equal(urls.resolved, 1);
  assert.equal(sockets.length, 0);

  urls.value = 'ws://alia/api/v1/ws?token=new';
  client.restart();
  await flush();
  assert.equal(sockets.length, 1);
  assert.equal(sockets[0].url, 'ws://alia/api/v1/ws?token=new');
});

test('last unsubscribe closes after the idle delay; stop prevents reconnects', async () => {
  const { client, sockets, advance } = harness();
  client.start();
  const off = client.subscribe(['rule'], () => {});
  await flush();
  sockets[0].open();
  off();
  await advance(4_999);
  assert.equal(sockets[0].closed, false);
  await advance(1);
  assert.equal(sockets[0].closed, true);
  assert.equal(client.status, 'idle');

  client.subscribe(['rule'], () => {});
  await flush();
  sockets[1].open();
  client.stop();
  assert.equal(sockets[1].closed, true);
  await advance(60_000);
  assert.equal(sockets.length, 2);
});
