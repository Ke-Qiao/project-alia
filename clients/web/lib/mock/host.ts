import type {
  AuthResponse,
  CompanionPolicy,
  Conversation,
  EffectRecord,
  ErrorCode,
  ErrorReason,
  Message,
  HistoryPart,
  SensorDefinition,
  SensorSummary,
  TokenResponse,
  UserResponse
} from '@/lib/api/generated/types.gen';

import type { MockAccount, MockDataset, MockRecords } from './dataset';

/** Bumped whenever the persisted shape or seed changes, so stale browser state is reseeded. */
const STATE_VERSION = 5;

/** Everything the mock host changes at runtime. Persisted so a page reload keeps sessions valid. */
export interface MockState {
  version: number,
  /** When the records were seeded; every record's timestamps are relative to it. */
  seededAt: number,
  accounts: MockAccount[],
  /** token → user id */
  accessTokens: Record<string, string>,
  refreshTokens: Record<string, string>,
  effects: EffectRecord[],
  /** Keep the original demo account's settings when loading an older browser state. */
  policy: MockRecords['policy'],
  memberPolicies?: Record<string, MockRecords['policy']>,
  sensorRegistry?: Array<{ summary: SensorSummary, definition: SensorDefinition }>,
  deviceUnbound?: boolean,
  deviceOffline?: boolean,
  deployment?: { version: number, conversation: string, [key: string]: unknown },
  chat?: Pick<MockRecords, 'conversations' | 'messages' | 'events'> & {
    requests: Partial<Record<string, { digest: string, replyId: string }>>
  }
}

export interface MockPersistence {
  load: () => MockState | null,
  save: (state: MockState) => void
}

export interface MockHostOptions {
  /** Origin the app believes it is talking to; requests elsewhere are not intercepted. */
  origin: string,
  persistence?: MockPersistence,
  now?: () => number
}

function errorResponse(status: number, code: ErrorCode, message: string, reason?: ErrorReason): Response {
  // Same body shape as AppError::into_response in packages/alia-server/src/error.rs.
  return Response.json({ error: { code, message, ...(reason && { reason }) } }, { status });
}

function historyPage<T extends { id: string }>(request: Request, rows: T[]) {
  const query = new URL(request.url).searchParams;
  const limit = Math.min(5000, Math.max(0, Number(query.get('limit') ?? 1000)));
  const before = query.get('before');
  const end = before ? rows.findIndex(item => item.id === before) : rows.length;
  if (end < 0) return Response.json([]);
  const page = before || query.get('tail') === 'true'
    ? rows.slice(Math.max(0, end - limit), end)
    : rows.slice(0, limit);
  return Response.json(page);
}

function unauthorized(message: string, reason: ErrorReason) {
  return errorResponse(401, 'AUTH_INVALID_CREDENTIALS', message, reason);
}

function invalid(message: string) {
  return errorResponse(400, 'VALIDATION_ERROR', message);
}

function forbidden() {
  return errorResponse(403, 'AUTH_FORBIDDEN', 'forbidden');
}

function notFound(message: string) {
  return errorResponse(404, 'NOT_FOUND', message);
}

function field(body: unknown, name: string): string {
  if (typeof body !== 'object' || body === null) return '';
  const value = (body as Record<string, unknown>)[name];
  return typeof value === 'string' ? value : '';
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

const UUID = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i;

const POLICY_MODES = new Set(['disabled', 'shadow', 'enabled']);

function within(value: unknown, min: number, max: number): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= min && value <= max;
}

const mediaTypes = new Set(['image/jpeg', 'image/png', 'image/webp', 'video/mp4', 'audio/wav', 'audio/mpeg', 'application/pdf']);
const mediaFields = new Set(['type', 'media_id', 'start_ms', 'end_ms', 'start_page', 'end_page', 'audio_track', 'sheet']);
const mediaLimit = 2_359_296;

// Blob contents only live in the running mock. Reloading the page exercises
// unavailable history without persisting private attachments in localStorage.
interface MockUpload {
  conversation: string,
  owner: string,
  bytes: Blob,
  previewOnly: boolean,
  expires: number
}

const invalidParts = () => invalid('invalid parts');

function describeParts(input: unknown[], lookup: (id: string) => MockUpload | undefined): HistoryPart[] | Response {
  if (!input.length || input.length > 16) return invalidParts();
  const parts: HistoryPart[] = [];
  const texts: string[] = [];
  let raw = 0;
  let encoded = 0;
  for (let i = 0, len = input.length; i < len; i++) {
    const part = input[i];
    if (!isRecord(part)) return invalidParts();
    const keys = Object.keys(part);
    const { type, text, media_id, start_ms = null, end_ms = null, start_page = null, end_page = null, audio_track = null } = part;
    if (type === 'text') {
      if (typeof text !== 'string' || keys.length !== 2 || text.includes('\0')) return invalidParts();
      texts.push(text);
      parts.push({ type, text });
      continue;
    }
    if (type !== 'media' || typeof media_id !== 'string' || keys.some(name => !mediaFields.has(name)) || !UUID.test(media_id)) {
      return errorResponse(422, 'VALIDATION_ERROR', 'Expected a media reference');
    }
    const file = lookup(media_id);
    if (!file || file.previewOnly) return forbidden();
    raw += file.bytes.size;
    encoded += Math.ceil(file.bytes.size / 3) * 4;
    if (raw > mediaLimit || encoded > 3 * 1024 * 1024) return invalidParts();
    if (start_ms !== null && !within(start_ms, 0, 4_294_967_295)) return invalidParts();
    if (end_ms !== null && !within(end_ms, (start_ms ?? 0) + 1, 4_294_967_295)) return invalidParts();
    if (start_page !== null && !within(start_page, 1, 4_294_967_295)) return invalidParts();
    if (end_page !== null && !within(end_page, start_page ?? 1, 4_294_967_295)) return invalidParts();
    const mime_type = file.bytes.type;
    if (part.sheet != null || (audio_track !== null && (mime_type !== 'video/mp4' || audio_track !== 0))) return invalidParts();
    const pages = start_page !== null || end_page !== null;
    if (pages && mime_type !== 'application/pdf') return invalidParts();
    const timed = start_ms !== null || end_ms !== null;
    if (timed && mime_type !== 'video/mp4' && mime_type !== 'audio/wav') return invalidParts();
    const common = { media_id, mime_type, available: true, derived: timed || pages };
    if (mime_type === 'video/mp4') parts.push({ ...common, type: 'video', audio_track: 0, start_ms, end_ms });
    else if (mime_type === 'application/pdf') parts.push({ ...common, type: 'document', start_page, end_page });
    else if (mime_type.startsWith('audio/')) parts.push({ ...common, type: 'audio', start_ms, end_ms });
    else parts.push({ ...common, type: 'image' });
  }
  const text = texts.join('\n');
  return (raw || text.trim()) && [...text].length <= 16000 ? parts : invalidParts();
}

function parsePolicy(value: unknown): CompanionPolicy | null {
  if (!isRecord(value)) return null;
  const { mode, quiet, paused, daily_budget, cooldown_seconds, candidate_ttl_seconds, require_response_before_next } = value;
  // Keep the preview within CompanionPolicy::validate's integer bounds.
  if (typeof mode !== 'string' || typeof quiet !== 'boolean'
    || typeof paused !== 'boolean' || typeof require_response_before_next !== 'boolean'
    || !POLICY_MODES.has(mode) || !within(daily_budget, 0, 24) || !within(cooldown_seconds, 30, 86400) || !within(candidate_ttl_seconds, 1, 300)) return null;
  const parsed = { mode: mode as CompanionPolicy['mode'], quiet, paused, daily_budget, cooldown_seconds, candidate_ttl_seconds, require_response_before_next };
  return Object.keys(value).some(key => !Object.hasOwn(parsed, key)) ? null : parsed;
}

/**
 * An in-memory stand-in for alia-server, used as the API client's `fetch`
 * when mock mode is on. It implements only the routes the web app calls and
 * mirrors their status codes and messages (packages/alia-server/src/api/*.rs,
 * auth/middleware.rs). Anything else answers 404.
 */
export function createMockHost(dataset: MockDataset, options: MockHostOptions) {
  const { origin, persistence } = options;
  const now = options.now ?? Date.now;

  function seed(): MockState {
    const seededAt = now();
    const records = dataset.createRecords(seededAt);
    return {
      version: STATE_VERSION,
      seededAt,
      accounts: structuredClone(dataset.accounts),
      accessTokens: {},
      refreshTokens: {},
      effects: records.effects,
      policy: records.policy
    };
  }

  const loaded = persistence?.load();
  let state: MockState = loaded?.version === STATE_VERSION ? loaded : seed();
  // Read-only records are rebuilt on every page load, on the same clock as the persisted ones.
  let records = dataset.createRecords(state.seededAt);
  let offline = false;
  const uploads = new Map<string, MockUpload>();

  function chatRecords() {
    state.chat ??= { conversations: records.conversations, messages: records.messages, events: records.events, requests: {} };
    return state.chat;
  }

  function save() {
    persistence?.save(state);
  }

  function issueTokens(userId: string): TokenResponse {
    const tokens = {
      access_token: `mock-access-${crypto.randomUUID()}`,
      refresh_token: `mock-refresh-${crypto.randomUUID()}`
    };
    state.accessTokens[tokens.access_token] = userId;
    state.refreshTokens[tokens.refresh_token] = userId;
    return tokens;
  }

  function authResponse(user: UserResponse): AuthResponse {
    const { id, email, name, role, status } = user;
    return { ...issueTokens(id), user: { id, email, name, role, status } };
  }

  function login(body: unknown): Response {
    const email = field(body, 'email').trim().toLowerCase();
    if (!email.includes('@')) return invalid('invalid email address');
    const account = state.accounts.find(item => item.user.email === email && item.user.status === 'active');
    if (account?.password !== field(body, 'password')) return unauthorized('invalid email or password', 'invalid_credentials');
    account.user.last_login_at = new Date(now()).toISOString();
    return Response.json(authResponse(account.user));
  }

  function register(body: unknown): Response {
    const email = field(body, 'email').trim().toLowerCase();
    if (email.length > 254 || !email.includes('@')) return invalid('invalid email address');
    const name = field(body, 'name').trim();
    if (name.length === 0 || name.length > 120) return invalid('name must be between 1 and 120 characters');
    const password = field(body, 'password');
    if (password.length < 8) return invalid('password must be at least 8 characters');
    if (state.accounts.some(item => item.user.email === email)) return errorResponse(409, 'ALREADY_EXISTS', 'email already registered', 'email_already_registered');

    const at = new Date(now()).toISOString();
    const account: MockAccount = {
      password,
      user: {
        id: crypto.randomUUID(),
        email,
        name,
        role: state.accounts.length === 0 ? 'admin' : 'user',
        status: 'active',
        created_at: at,
        updated_at: at,
        last_login_at: at
      }
    };
    state.accounts.push(account);
    return Response.json(authResponse(account.user));
  }

  function refresh(body: unknown): Response {
    const token = field(body, 'refresh_token').trim();
    // The server revokes a refresh token when it is used.
    const { [token]: userId, ...remaining } = state.refreshTokens;
    state.refreshTokens = remaining;
    const account = state.accounts.find(item => item.user.id === userId);
    if (!account) return unauthorized('invalid refresh token', 'refresh_token_invalid');
    if (account.user.status !== 'active') return unauthorized('account does not exist or is not active', 'account_inactive');
    return Response.json(issueTokens(account.user.id));
  }

  function logout(body: unknown): Response {
    const token = field(body, 'refresh_token').trim();
    Reflect.deleteProperty(state.refreshTokens, token);
    return Response.json({ success: true });
  }

  /** The signed-in account, or the 401 the auth middleware would send. */
  function authenticate(request: Request): MockAccount | Response {
    const header = request.headers.get('Authorization');
    if (!header?.startsWith('Bearer ')) return unauthorized('missing or malformed authorization header', 'token_missing');
    const userId = state.accessTokens[header.slice('Bearer '.length)];
    if (!userId) return unauthorized('invalid or expired token', 'token_invalid');
    const account = state.accounts.find(item => item.user.id === userId);
    if (account?.user.status !== 'active') return unauthorized('account does not exist or is not active', 'account_inactive');
    return account;
  }

  function updateUser(target: MockAccount, body: unknown, allowAdminFields: boolean): Response {
    const name = field(body, 'name');
    if (name && (name.trim().length === 0 || name.trim().length > 120)) return invalid('name must be between 1 and 120 characters');
    const role = field(body, 'role');
    const status = field(body, 'status');
    if (!allowAdminFields && (role || status)) return forbidden();
    // packages/alia-server/src/api/users.rs accepts these values only.
    if (role && role !== 'admin' && role !== 'maintainer' && role !== 'user') return invalid('invalid user role');
    if (status && status !== 'active' && status !== 'disabled' && status !== 'deleted') return invalid('invalid user status');
    if (name) target.user.name = name.trim();
    if (role) target.user.role = role;
    if (status) target.user.status = status;
    target.user.updated_at = new Date(now()).toISOString();
    return Response.json(target.user);
  }

  function users(request: Request, account: MockAccount, path: string[], body: unknown): Response {
    if (path.length === 1 && path[0] === 'me') {
      if (request.method === 'GET') return Response.json(account.user);
      if (request.method === 'PATCH') return updateUser(account, body, false);
    }
    if (account.user.role !== 'admin') return forbidden();
    if (path.length === 0 && request.method === 'GET') return Response.json(state.accounts.map(item => item.user));
    const target = state.accounts.find(item => item.user.id === path[0]);
    if (!target || path.length !== 1) return notFound('user not found');
    if (request.method === 'GET') return Response.json(target.user);
    if (request.method === 'PATCH') return updateUser(target, body, true);
    if (request.method === 'DELETE') {
      if (target === account) return invalid('cannot delete the currently authenticated user');
      if (target.user.status === 'deleted') return notFound('user not found');
      // users.rs soft-deletes: the row stays with status "deleted".
      target.user.status = 'deleted';
      target.user.updated_at = new Date(now()).toISOString();
      return Response.json({ success: true });
    }
    return notFound('route not found');
  }

  function effects(request: Request, account: MockAccount, path: string[], body: unknown): Response {
    const mine = state.effects.filter(item => item.key.user_id === account.user.id);
    if (path.length === 0 && request.method === 'GET') {
      const query = new URL(request.url).searchParams;
      const limit = Number(query.get('limit') ?? 25);
      if (!Number.isSafeInteger(limit) || limit <= 0) return invalid('limit must be positive');
      const requestId = query.get('request_id');
      const before = query.get('before');
      const rows = mine.filter(item => !requestId || item.key.request_id === requestId);
      rows.sort((a, b) => {
        const byTime = Date.parse(b.created_at) - Date.parse(a.created_at);
        if (byTime || a.effect_id === b.effect_id) return byTime;
        return a.effect_id < b.effect_id ? 1 : -1;
      });
      const start = before ? rows.findIndex(item => item.effect_id === before) + 1 : 0;
      if (before && !start) return Response.json([]);
      return Response.json(rows.slice(start, start + Math.min(100, limit)));
    }
    const target = mine.find(item => item.effect_id === path[0]);
    if (!target) return notFound('effect not found');
    if (path.length === 1 && request.method === 'GET') return Response.json(target);

    const at = new Date(now()).toISOString();
    const expired = target.approval_expires_at != null && Date.parse(target.approval_expires_at) <= now();
    if (path[1] === 'confirm' && request.method === 'POST') {
      if (target.status !== 'proposed') return errorResponse(409, 'VERSION_CONFLICT', 'effect is not awaiting confirmation');
      if (expired) return errorResponse(409, 'VERSION_CONFLICT', 'approval window expired');
      if (target.tool_name === 'embodiment_neck_start' && (state.deviceUnbound || state.deviceOffline)) {
        return errorResponse(409, 'VERSION_CONFLICT', 'preview device is unavailable');
      }
      if (field(body, 'intent_digest') !== target.intent_digest) return errorResponse(409, 'VERSION_CONFLICT', 'intent digest does not match');
      Object.assign(target, { status: 'dispatched', approved_at: at, approved_by: account.user.id, approval_kind: 'explicit', updated_at: at });
      return Response.json(target);
    }
    if (path[1] === 'cancel' && request.method === 'POST') {
      if (target.status !== 'proposed') return errorResponse(409, 'VERSION_CONFLICT', 'effect already dispatched');
      Object.assign(target, { status: 'cancelled', updated_at: at });
      return Response.json(target);
    }
    return notFound('route not found');
  }

  async function conversations(request: Request, account: MockAccount, path: string[], body: unknown): Promise<Response> {
    const chat = chatRecords();
    const at = new Date(now()).toISOString();
    const read = request.method === 'GET';
    if (path.length === 0) {
      if (read) return Response.json(chat.conversations.filter(item => account.user.role === 'admin' || item.creator_id === account.user.id));
      if (request.method !== 'POST' || !isRecord(body)) return invalid('invalid conversation');
      const title = body.title === undefined ? '新对话' : field(body, 'title').trim();
      if (!title || [...title].length > 120) return invalid('invalid title');
      const item: Conversation = { id: crypto.randomUUID(), channel_id: 'web', creator_id: account.user.id, title, created_at: at, updated_at: at };
      chat.conversations = [item, ...chat.conversations];
      return Response.json(item, { status: 201 });
    }
    const conversation = chat.conversations.find(item => item.id === path[0]);
    if (!conversation) return notFound('conversation not found');
    const owner = conversation.creator_id === account.user.id;
    if (!owner && account.user.role !== 'admin') return forbidden();
    if (read && path.length === 1) return Response.json(conversation);
    const lookup = (id: string) => {
      const file = uploads.get(id);
      return file?.owner === account.user.id && file.conversation === conversation.id && now() < file.expires ? file : undefined;
    };
    if (path[1] === 'media') {
      if (!owner || conversation.channel_id !== 'web') return forbidden();
      if (path.length === 2 && request.method === 'POST') {
        const query = new URL(request.url).searchParams;
        const previewOnly = query.get('preview_only') === 'true';
        if (previewOnly && query.get('history') === 'true') return invalid('invalid permissions');
        if (request.headers.has('Content-Range') || request.headers.has('Content-Encoding')) return invalid('invalid framing');
        const bytes = await request.blob();
        if (!bytes.size || !mediaTypes.has(bytes.type)) return invalid('invalid media');
        if (bytes.size > mediaLimit) return new Response(null, { status: 413 });
        const media_id = crypto.randomUUID();
        uploads.set(media_id, { bytes, previewOnly, conversation: conversation.id, owner: account.user.id, expires: now() + 900000 });
        return Response.json({ media_id, mime_type: bytes.type, size: bytes.size }, { status: 201 });
      }
      const file = lookup(path[2]);
      if (path.length !== 3) return notFound('route not found');
      if (read && file) return new Response(file.bytes, { headers: { 'Cache-Control': 'private, no-store' } });
      if (request.method === 'DELETE') {
        if (file) uploads.delete(path[2]);
        return new Response(null, { status: 204 });
      }
      return forbidden();
    }
    if (path[1] === 'messages') {
      const messages = chat.messages[conversation.id] ?? [];
      if (read) {
        return historyPage(request, messages.map(message => ({
          ...message,
          parts: message.parts.map(part => (part.type === 'text' ? part : { ...part, available: !!lookup(part.media_id) }))
        })));
      }
      if (request.method !== 'POST') return notFound('route not found');
      if (!owner) return forbidden();
      if (conversation.channel_id !== 'web') return invalid('Only web conversations accept messages');
      const requestId = field(body, 'request_id').toLowerCase();
      if (!isRecord(body) || !Array.isArray(body.parts) || !UUID.test(requestId) || Object.keys(body).some(name => name !== 'parts' && name !== 'request_id')) {
        return errorResponse(422, 'VALIDATION_ERROR', 'Expected request_id and parts');
      }
      const parts = describeParts(body.parts, lookup);
      if (parts instanceof Response) return parts;
      if (requestId === '00000000-0000-0000-0000-000000000000') return invalid('invalid parts or request id');
      const key = JSON.stringify([account.user.id, conversation.id, requestId]);
      const bytes = new TextEncoder().encode(JSON.stringify(body.parts, ['type', 'text', ...mediaFields]));
      const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)).join('-');
      const previous = chat.requests[key];
      if (previous) {
        const committed = chat.messages[conversation.id].find(message => message.id === previous.replyId);
        if (!committed || previous.digest !== digest) return errorResponse(409, 'VERSION_CONFLICT', 'request id already used');
        return Response.json(committed);
      }
      const turnId = crypto.randomUUID();
      const input: Message = {
        id: turnId, role: 'user', user_id: account.user.id, request_id: requestId, turn_id: turnId, created_at: at,
        parts
      };
      const reply: Message = {
        id: crypto.randomUUID(), role: 'assistant', request_id: requestId, turn_id: turnId, source_event_id: turnId,
        parts: [{ type: 'text', text: '已收到这条模拟消息。' }], created_at: at
      };
      (chat.messages[conversation.id] ??= []).push(input, reply);
      conversation.updated_at = at;
      const events = chat.events[conversation.id] ?? [];
      events.push({ id: crypto.randomUUID(), actor: 'delivery', turn_id: turnId, sequence: 1, event_type: 'text.delivered', summary: '模拟文字回复已送达', payload: { message_id: reply.id }, created_at: at });
      chat.events[conversation.id] = events;
      chat.requests[key] = { digest, replyId: reply.id };
      return Response.json(reply);
    }
    if (read && path[1] === 'events') return historyPage(request, chat.events[conversation.id] ?? []);
    if (read && path[1] === 'expression-traces') return Response.json([]);
    return notFound('route not found');
  }

  function sensors(request: Request, account: MockAccount, path: string[], body: unknown): Response {
    state.sensorRegistry ??= records.sensors.map(summary => ({
      summary,
      definition: {
        sensor_id: summary.sensor_id, display_name: summary.display_name, unit: summary.unit, source: 'component:pi-5',
        value_type: typeof summary.latest_value === 'boolean' ? 'boolean' : 'float', metadata: {},
        registered_at: new Date(state.seededAt).toISOString(), last_seen_at: summary.latest_timestamp
      }
    }));
    const registry = state.sensorRegistry;
    if (request.method === 'GET' && path.length === 0) return Response.json(registry.map(entry => entry.summary));
    if (request.method === 'GET' && path.length === 1) return Response.json(registry.find(entry => entry.summary.sensor_id === decodeURIComponent(path[0]))?.definition ?? null);
    if (account.user.role !== 'admin') return forbidden();
    if (request.method === 'POST' && path.length === 0) {
      const id = field(body, 'sensor_id');
      if (!id.trim() || new TextEncoder().encode(id).length > 200) return invalid('invalid sensor ID');
      const displayName = field(body, 'display_name');
      const unit = field(body, 'unit');
      const old = registry.find(entry => entry.summary.sensor_id === id);
      const definition: SensorDefinition = {
        sensor_id: id, display_name: displayName, unit, value_type: field(body, 'value_type') || 'float', source: field(body, 'source').trim() || 'unknown',
        metadata: isRecord(body) ? body.metadata ?? null : null, registered_at: new Date(now()).toISOString(), last_seen_at: old?.summary.latest_timestamp
      };
      if (old) {
        old.definition = definition;
        old.summary = { ...old.summary, display_name: displayName, unit };
      } else {
        registry.push({ definition, summary: { sensor_id: id, display_name: displayName, unit, online: false, reading_count: 0 } });
      }
      return Response.json(definition);
    }
    if (request.method === 'DELETE' && path.length === 1) {
      const id = decodeURIComponent(path[0]);
      const index = registry.findIndex(entry => entry.summary.sensor_id === id);
      if (index >= 0) registry.splice(index, 1);
      return Response.json({ removed: index >= 0 });
    }
    return notFound('route not found');
  }

  function device(request: Request, account: MockAccount, path: string[]): Response {
    if (account.user.role !== 'admin' && account.user.id !== dataset.accounts[0].user.id) return notFound('no accessible embedded channel registered');
    if (request.method === 'GET' && path.length === 0) {
      return Response.json(state.deviceUnbound
        ? null
        : {
          device_id: 'pi-5', device_name: '书桌 Pi-5', status: 'bound', bind_required: false, provisioning_mode: false
        });
    }
    if (request.method === 'GET' && path[0] === 'status') {
      if (state.deviceUnbound) return notFound('no accessible embedded channel registered');
      return Response.json({
        device_id: 'pi-5', online: !state.deviceOffline, temperature_c: state.deviceOffline ? null : 45.2
      });
    }
    if (request.method === 'POST' && path[0] === 'unbind') {
      state.deviceUnbound = true;
      return Response.json({ success: true, message: '设备已解除绑定' });
    }
    return notFound('route not found');
  }

  const demoOwner = dataset.accounts[0]?.user.id;
  let policyOwner = demoOwner;

  function policyFor(userId: string): MockRecords['policy'] {
    if (userId === demoOwner) return state.policy;
    return state.memberPolicies?.[userId] ?? { ...records.policy, revision: 1 };
  }

  function setPolicy(userId: string, snapshot: MockRecords['policy']) {
    if (userId === demoOwner) state.policy = snapshot;
    else (state.memberPolicies ??= {})[userId] = snapshot;
  }

  function policy(request: Request, userId: string, body: unknown): Response {
    policyOwner = userId;
    const current = policyFor(userId);
    if (request.method === 'GET') return Response.json(current);
    if (request.method !== 'PUT' || !isRecord(body) || !within(body.expected_revision, 1, Number.MAX_SAFE_INTEGER)
      || Object.keys(body).some(key => key !== 'policy' && key !== 'expected_revision')) return invalid('invalid policy request');
    const next = parsePolicy(body.policy);
    if (!next) return invalid('invalid companion policy');
    if (body.expected_revision !== current.revision) {
      return errorResponse(409, 'VERSION_CONFLICT', 'companion policy revision changed');
    }
    const saved = { policy: next, revision: current.revision + 1 };
    setPolicy(userId, saved);
    return Response.json(saved);
  }

  async function route(request: Request): Promise<Response> {
    const { pathname } = new URL(request.url);
    const key = `${request.method} ${pathname}`;
    const binary = pathname.endsWith('/media') && request.method === 'POST';
    const body: unknown = binary || request.method === 'GET' || request.method === 'DELETE' ? null : await request.json().catch(() => null);

    switch (key) {
      case 'GET /health': return Response.json(dataset.health);
      case 'POST /api/v1/auth/login': return login(body);
      case 'POST /api/v1/auth/register': return register(body);
      case 'POST /api/v1/auth/refresh': return refresh(body);
      case 'POST /api/v1/auth/logout': return logout(body);
      default: break;
    }

    const [, api, version, resource, ...rest] = pathname.split('/');
    if (api !== 'api' || version !== 'v1') return notFound(`mock host does not implement ${key}`);
    const account = authenticate(request);
    if (account instanceof Response) return account;

    switch (resource) {
      case 'deployment': {
        if (account.user.role !== 'admin') return forbidden();
        state.deployment ??= {
          version: 1, conversation: 'chat',
          profiles: { chat: { provider: 'local', model: 'demo', kind: 'chat', combinations: ['text'] } },
          providers: { local: { type: 'openai', base_url: 'http://127.0.0.1:1234/v1', credential_env: '' } }
        };
        if (request.method === 'PUT') {
          if (!isRecord(body) || !isRecord(body.deployment)) return invalid('invalid deployment');
          const next = body.deployment;
          if ((body.expected_version === state.deployment.version - 1 || body.expected_version === state.deployment.version)
            && JSON.stringify(next) === JSON.stringify(state.deployment)) {
            return Response.json({ deployment: state.deployment, active_version: state.deployment.version, committed_version: state.deployment.version });
          }
          if (body.expected_version !== state.deployment.version) return errorResponse(409, 'VERSION_CONFLICT', 'deployment changed');
          if (next.version !== state.deployment.version + 1 || typeof next.conversation !== 'string' || !isRecord(next.profiles)
            || !isRecord(next.profiles[next.conversation]) || !field(next.profiles[next.conversation], 'model').trim()) return invalid('invalid conversation profile');
          state.deployment = { ...next, version: state.deployment.version + 1, conversation: next.conversation };
        } else if (request.method !== 'GET') return notFound('route not found');
        return Response.json({ deployment: state.deployment, active_version: state.deployment.version, committed_version: state.deployment.version });
      }
      case 'users': return users(request, account, rest, body);
      case 'effects': return effects(request, account, rest, body);
      case 'conversations': return conversations(request, account, rest, body);
      case 'sensors': return sensors(request, account, rest, body);
      case 'device': return device(request, account, rest);
      case 'skills': {
        if (rest.length === 0) return Response.json(records.skills);
        const skill = records.skills.find(item => item.name === rest[0]);
        return skill ? Response.json(skill) : notFound('skill not found');
      }
      case 'companion': return rest[0] === 'policy' ? policy(request, account.user.id, body) : notFound(`mock host does not implement ${key}`);
      default: return notFound(`mock host does not implement ${key}`);
    }
  }

  const mockFetch: typeof fetch = async (input, init) => {
    const request = new Request(input, init);
    if (new URL(request.url).origin !== origin) return fetch(request);

    if (offline) throw new TypeError('Failed to fetch (mock host offline)');

    const response = await route(request);
    // Background polling must not overwrite a login or modification in another tab.
    if (request.method !== 'GET') save();
    return response;
  };

  return {
    fetch: mockFetch,
    reload() {
      const fresh = persistence?.load();
      if (fresh?.version !== STATE_VERSION) return;
      if (fresh.seededAt !== state.seededAt) records = dataset.createRecords(fresh.seededAt);
      state = fresh;
    },
    /** Scenario switches for debugging; exposed in the browser as `window.aliaMock`. */
    controls: {
      /** Every issued access token stops working; refresh tokens stay valid. */
      expireAccessTokens() {
        state.accessTokens = {};
        save();
      },
      /** Access and refresh tokens stop working, as when the session is revoked server-side. */
      revokeSessions() {
        state.accessTokens = {};
        state.refreshTokens = {};
        save();
      },
      /** Requests fail as if the server were unreachable. */
      setOffline(value: boolean) {
        offline = value;
      },
      isOffline() {
        return offline;
      },
      /** Stop only the simulated device heartbeat; the server remains reachable. */
      setDeviceOnline(value: boolean) {
        state.deviceOffline = !value;
        save();
      },
      deviceState() {
        if (state.deviceUnbound) return 'unbound';
        return state.deviceOffline ? 'offline' : 'online';
      },
      /** Replay only the two sample proposals. Keep accounts, chats, preferences and other actions. */
      replayApprovals() {
        const at = now();
        const proposals = dataset.createRecords(at).effects;
        const samples = dataset.approvalExamples.flatMap(({ id, windowSeconds }) => {
          const item = proposals.find(record => record.effect_id === id);
          return item ? [{ ...item, approval_expires_at: new Date(at + windowSeconds * 1000).toISOString() }] : [];
        });
        state.effects = [...samples, ...state.effects.filter(item => !samples.some(sample => sample.effect_id === item.effect_id))];
        save();
      },
      expireApproval(effectId: string) {
        const target = state.effects.find(item => item.effect_id === effectId);
        if (target?.status !== 'proposed' || !target.requires_confirmation) return;
        target.approval_expires_at = new Date(now()).toISOString();
        save();
      },
      timeoutEffect(effectId: string) {
        const target = state.effects.find(item => item.effect_id === effectId);
        if (target?.status !== 'dispatched') return;
        Object.assign(target, { status: 'unknown', completion: { status: 'unknown', reason: '执行回执超时，未收到最终结果' }, updated_at: new Date(now()).toISOString() });
        save();
      },
      /** The device reports a dispatched effect as finished. */
      completeEffect(effectId: string) {
        const target = state.effects.find(item => item.effect_id === effectId);
        if (!target || (target.status !== 'dispatched' && target.status !== 'unknown')) return;
        if (target.tool_name === 'embodiment_neck_start' && (state.deviceUnbound || state.deviceOffline)) return;
        const summary = dataset.approvalExamples.find(example => example.id === effectId)?.receipt ?? '执行结果已确认';
        Object.assign(target, { status: 'succeeded', completion: { status: 'succeeded', receipt: { summary } }, updated_at: new Date(now()).toISOString() });
        save();
      },
      /** Another session saves the companion policy, so the next save conflicts. */
      bumpPolicyRevision(userId = policyOwner) {
        const snapshot = policyFor(userId);
        setPolicy(userId, { ...snapshot, revision: snapshot.revision + 1 });
        save();
      },
      /** Back to the seed dataset. */
      reset() {
        Object.assign(state, seed());
        delete state.memberPolicies;
        policyOwner = demoOwner;
        delete state.chat;
        uploads.clear();
        delete state.deployment;
        delete state.sensorRegistry;
        delete state.deviceUnbound;
        delete state.deviceOffline;
        records = dataset.createRecords(state.seededAt);
        save();
      }
    }
  };
}

export type MockHost = ReturnType<typeof createMockHost>;
