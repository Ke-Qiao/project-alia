import type { InputPart, UploadedMedia } from '@/lib/api/generated/types.gen';

export const fileTypes = new Set(['image/jpeg', 'image/png', 'image/webp', 'video/mp4', 'audio/wav', 'audio/mpeg', 'application/pdf', 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', 'application/vnd.oasis.opendocument.text']);
export const maxBytes = 2_359_296;
const RE_BOUND = /^\d+$/;

interface TextEntry {
  id: string,
  type: 'text',
  text: string
}
export interface Attachment {
  id: string,
  type: 'media',
  file?: File,
  size: number,
  mime: string,
  mediaId?: string,
  submitted?: boolean,
  start?: string,
  end?: string
}
export type Entry = TextEntry | Attachment;
export interface Draft {
  entries: Entry[],
  requestId?: string
}

export function newText(): TextEntry {
  return { id: crypto.randomUUID(), type: 'text', text: '' };
}

export function attachment(file: File): Attachment {
  return { id: crypto.randomUUID(), type: 'media', file, size: file.size, mime: file.type === 'audio/x-wav' ? 'audio/wav' : file.type };
}

export function serializeDraft(draft: Draft) {
  // sessionStorage cannot restore a File. Keep unresolved entries visible so a
  // reload cannot silently turn a mixed draft into a text-only message.
  return JSON.stringify(draft, (key, value) => (key === 'file' ? undefined : value));
}

export function readDraft(key: string): Draft {
  try {
    const draft = JSON.parse(sessionStorage.getItem(key) ?? 'null') as { entries: Array<Partial<Omit<Attachment, 'type'>> & { type?: string, text?: string }> } | null;
    if (Array.isArray(draft?.entries) && draft.entries.length && draft.entries.length <= 16
      && draft.entries.every(entry => typeof entry.id === 'string' && (entry.type === 'text'
        ? typeof entry.text === 'string'
        : entry.type === 'media' && !entry.file && !!entry.mime && fileTypes.has(entry.mime) && Number.isSafeInteger(entry.size)))) return draft as Draft;
  } catch {
    // Tab storage can be disabled.
  }
  return { entries: [newText()] };
}

export function rangeError({ mime, start, end }: Attachment) {
  const pages = mime === 'application/pdf';
  const minimum = pages ? 1 : 0;
  const valid = (value: string | undefined) => !value || (RE_BOUND.test(value) && Number(value) >= minimum && Number(value) <= 4_294_967_295);
  const from = start ? Number(start) : minimum;
  if (!valid(start) || !valid(end) || (end && (pages ? Number(end) < from : Number(end) <= from))) {
    return pages ? '页码从 1 开始，结束页不能早于起始页。' : '时间请填非负整数毫秒，结束时间必须晚于开始时间。';
  }
  return '';
}

export function budgetError(entries: Entry[]) {
  if (entries.length > 16) return '一条消息最多包含 16 个部件，每段文字也算一个。';
  const files = entries.filter(entry => entry.type === 'media');
  if (files.some(entry => !fileTypes.has(entry.mime) || entry.size <= 0)) return '请添加非空的 JPEG、PNG、WebP、带音轨的 MP4、WAV、MP3、PDF、DOCX 或 ODT 文件。';
  if (files.reduce((sum, item) => sum + item.size, 0) > maxBytes
    || files.reduce((sum, item) => sum + Math.ceil(item.size / 3) * 4, 0) > 3 * 1024 * 1024) return '每条消息的附件合计最多 2.25 MiB，编码后最多 3 MiB。';
  return '';
}

export function draftError(entries: Entry[]) {
  const limit = budgetError(entries);
  if (limit) return limit;
  const text = entries.flatMap(entry => (entry.type === 'text' ? [entry.text] : [])).join('\n');
  if (text.includes('\0') || [...text].length > 16000) return '每条消息最多 16,000 个字符，不能包含空字符。';
  const files = entries.filter(entry => entry.type === 'media');
  if (!files.length && !text.trim()) return '请添加文字或附件。';
  if (files.some(entry => !entry.mediaId && !entry.file)) return '草稿中有文件尚未上传。请移除标记的部件并重新添加文件。';
  return files.map(rangeError).find(Boolean) ?? '';
}

export function messagePart(entry: Entry): InputPart {
  if (entry.type === 'text') return { type: 'text', text: entry.text };
  if (!entry.mediaId) throw new Error('附件尚未上传');
  const media = { type: 'media' as const, media_id: entry.mediaId };
  const start = entry.start ? Number(entry.start) : undefined;
  const end = entry.end ? Number(entry.end) : undefined;
  if (entry.mime === 'application/pdf') return { ...media, start_page: start, end_page: end };
  if (entry.mime === 'video/mp4') return { ...media, audio_track: 0, start_ms: start, end_ms: end };
  if (entry.mime === 'audio/wav') return { ...media, start_ms: start, end_ms: end };
  return media;
}

/** Persist every acknowledgement before the next upload. An interrupted
 * submission can then reuse all confirmed references, including after reload. */
export async function prepareDraft(
  draft: Draft,
  upload: (file: File, mime: string) => Promise<UploadedMedia>,
  save: (next: Draft) => void
) {
  const error = draftError(draft.entries);
  if (error) throw new Error(error);
  const entries = [...draft.entries];
  for (let i = 0, len = entries.length; i < len; i++) {
    const entry = entries[i];
    if (entry.type === 'text' || entry.mediaId) continue;
    if (!entry.file) throw new Error('附件尚未上传');
    // eslint-disable-next-line no-await-in-loop -- save each acknowledgement before starting the next upload
    const receipt = await upload(entry.file, entry.mime);
    if (!receipt.media_id || receipt.mime_type !== entry.mime || receipt.size !== entry.size) throw new Error('上传回执与文件不符。');
    entries[i] = { ...entry, mediaId: receipt.media_id };
    save({ entries: [...entries] });
  }
  const requestId = draft.requestId ?? crypto.randomUUID();
  // A lost response can hide a committed turn. Removing a reference from a
  // later draft must never revoke a possibly committed attachment.
  save({ requestId, entries: entries.map(entry => (entry.type === 'media' ? { ...entry, submitted: true } : entry)) });
  return { request_id: requestId, parts: entries.map(messagePart) };
}
