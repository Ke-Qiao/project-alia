'use client';

import { ArrowDownIcon, ArrowUpIcon, MicIcon, PaperclipIcon, TextIcon, XIcon } from 'lucide-react';
import Image from 'next/image';
import { useEffect, useRef, useState } from 'react';
import { useSWRConfig } from 'swr';

import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { InputGroup, InputGroupAddon, InputGroupTextarea } from '@/components/ui/input-group';
import { Kbd, KbdGroup } from '@/components/ui/kbd';
import { toastManager } from '@/components/ui/toast';
import { Tooltip, TooltipPopup, TooltipTrigger } from '@/components/ui/tooltip';
import { useIsMobile } from '@/hooks/use-media-query';
import { ApiError, describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { revokeMedia, sendConversationMessage, uploadMedia } from '@/lib/api/generated';
import type { Conversation } from '@/lib/api/generated/types.gen';
import { useSession } from '@/lib/auth/session';
import { attachment, budgetError, draftError, newText, prepareDraft, readDraft, serializeDraft } from '@/lib/console/chat-draft';
import type { Attachment, Draft, Entry } from '@/lib/console/chat-draft';
import type { DeviceSummary } from '@/lib/console/presence';
import { useMutation } from '@/lib/data';
import { usePreview } from '@/lib/preview/store';

// The desktop/mobile shell remounts its children when crossing the breakpoint.
// Keep at most one active draft alive across that remount, scoped to the
// account's private cache. Never put File objects in SWR or browser storage.
const activeDraft = new WeakMap<object, { key: string, draft: Draft }>();

const invalidMediaStatus = new Set([400, 413, 415, 422]);

function AttachmentFields({ entry, disabled, change }: { entry: Attachment, disabled: boolean, change: (entry: Attachment) => void }) {
  const pages = entry.mime === 'application/pdf';
  const timed = entry.mime === 'audio/wav' || entry.mime === 'video/mp4';
  const name = entry.file?.name ?? entry.mime;
  function bound(key: 'start' | 'end', label: string) {
    return (
      <Input
        aria-label={`${name} ${label}`}
        className="w-21"
        disabled={disabled}
        inputMode="numeric"
        onChange={event => change({ ...entry, [key]: event.target.value })}
        placeholder={label}
        size="sm"
        value={entry[key] ?? ''}
      />
    );
  }
  return (
    <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5 text-xs">
      <span className="truncate font-medium" title={name}>{name}</span>
      <span className="text-muted-foreground">{Math.ceil(entry.size / 1024)} KiB · {entry.mediaId ? '已上传' : (entry.file ? '待上传' : '请移除并重新添加')}</span>
      {(pages || timed) && (
        <div className="flex flex-wrap items-center gap-1 text-muted-foreground">
          {bound('start', pages ? '起始页' : '开始 ms')} 至 {bound('end', pages ? '结束页' : '结束 ms')}
          <span>{pages ? '含结束页' : '不含终点'}{entry.mime === 'video/mp4' && ' · 音轨 0'}</span>
        </div>
      )}
    </div>
  );
}

export function ConversationComposer({ conversation, device, onSettled }: { conversation: Conversation, device: DeviceSummary, onSettled: (sent: boolean) => Promise<void> }) {
  const session = useSession();
  const preview = usePreview();
  const mobile = useIsMobile();
  const send = useMutation(sendConversationMessage);
  const upload = useMutation(uploadMedia);
  const revoke = useMutation(revokeMedia);
  const key = `alia.chat.parts.${session?.user.id}.${conversation.id}`;
  const { cache } = useSWRConfig();
  const [draft, setDraft] = useState(() => {
    const active = activeDraft.get(cache);
    return active?.key === key ? active.draft : readDraft(key);
  });
  const [error, setError] = useState('');
  const [sending, setSending] = useState(false);
  const [uploading, setUploading] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const pendingRef = useRef<AbortController | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const deviceName = device.name;
  const voiceHelp = device.online === true
    ? `请直接对${deviceName}说话。网页不会开启麦克风。`
    : (device.online === false ? `${deviceName}已离线，连接后即可使用设备语音输入。` : '尚未确认设备连接，网页不会开启麦克风。');
  const writable = conversation.channel_id === 'web' && conversation.creator_id === session?.user.id;
  const placeholder = writable ? (device.online ? `输入消息，或通过${deviceName}语音输入…` : '输入消息…') : (conversation.channel_id === 'web' ? '仅会话创建者可以发送消息' : '通过设备继续这段语音对话');
  const { entries } = draft;
  const files = entries.filter(entry => entry.type === 'media');
  const uploaded = files.filter(entry => entry.mediaId).length;
  const simple = entries.length === 1 && entries[0].type === 'text';
  const busy = sending || revoke.isMutating;

  useEffect(() => () => pendingRef.current?.abort(), []);

  function saveDraft(next: Draft) {
    setDraft(next);
    if (next.entries.some(item => item.type === 'media' && item.file)) activeDraft.set(cache, { key, draft: next });
    else if (activeDraft.get(cache)?.key === key) activeDraft.delete(cache);
    try {
      if (next.entries.length === 1 && next.entries[0].type === 'text' && !next.entries[0].text) sessionStorage.removeItem(key);
      else sessionStorage.setItem(key, serializeDraft(next));
    } catch {
      // The current tab still keeps the draft in memory.
    }
  }

  // Every edit invalidates the request id. Only an unchanged retry reuses it.
  function edit(next: Entry[]) {
    if (!writable || busy) return;
    const invalid = budgetError(next);
    setError(invalid);
    if (!invalid) saveDraft({ entries: next.length ? next : [newText()] });
  }

  function move(index: number, by: number) {
    const next = [...entries];
    next.splice(index + by, 0, ...next.splice(index, 1));
    edit(next);
  }

  async function remove(entry: Entry) {
    if (entry.type === 'media' && entry.mediaId && !entry.submitted) {
      try {
        await revoke.trigger({ path: { id: conversation.id, media_id: entry.mediaId } });
      } catch (error_) {
        if (!(error_ instanceof ApiError) || error_.status !== 404) {
          setError('撤回未提交的附件失败，请稍后重试。');
          return;
        }
      }
    }
    edit(entries.filter(item => item !== entry));
  }

  async function submit() {
    if (!writable || busy || pendingRef.current) return;
    const invalid = draftError(entries);
    if (invalid) {
      setError(invalid);
      return;
    }
    const controller = new AbortController();
    pendingRef.current = controller;
    const { signal } = controller;
    setSending(true);
    setUploading(uploaded < files.length);
    setError('');
    let sent = false;
    let submitted = false;
    try {
      const path = { id: conversation.id };
      const body = await prepareDraft(draft, async (file, mime) => {
        signal.throwIfAborted();
        const receipt = await upload.trigger({
          path, signal, query: { preview_only: false, history: false }, redirect: 'error', headers: { 'Content-Type': mime }, bodySerializer: null, body: file
        });
        signal.throwIfAborted();
        return receipt;
      }, saveDraft);
      signal.throwIfAborted();
      setUploading(false);
      submitted = true;
      await send.trigger({ path, body, signal, redirect: 'error' });
      signal.throwIfAborted();
      sent = true;
      saveDraft({ entries: [newText()] });
    } catch (error_) {
      if (signal.aborted) setError('上传已取消，已完成的附件可以继续使用。');
      else if (error_ instanceof ApiError && error_.status === 409) setError('请求正在处理或内容冲突，请先查看消息记录，重试将保留原编号。');
      else if (error_ instanceof ApiError && error_.status === 503 && error_.message === 'model deployment unavailable') setError('草稿已保留。请先在模型部署中启用支持本次输入的对话模型，再手动发送。');
      else if (submitted && error_ instanceof ApiError && error_.status === 400 && error_.message.includes('No eligible model for this input')) {
        // This explicit pre-admission rejection has no external effects. A
        // newly enabled destination requires new receipts on the next click.
        // Never do this for a timeout or an unknown outcome.
        saveDraft({ entries: entries.map(entry => (entry.type === 'media'
          ? { ...entry, mediaId: undefined, submitted: undefined }
          : entry)) });
        const action = files.length ? '请启用一个能同时接收全部原件和文字的模型' : '请启用支持文字对话的模型';
        const missing = files.some(entry => !entry.file) ? '请重新添加标记的附件。' : '';
        setError(`草稿已保留。${action}，再手动发送。${missing}不会自动重发。`);
      } else if (files.length && error_ instanceof ApiError && invalidMediaStatus.has(error_.status)) {
        setError('请检查附件、范围和模型支持。MP4 需要画面和音轨，音频选段需要 PCM WAV。');
      } else if (files.length && error_ instanceof ApiError && error_.status === 404) setError('会话或附件已不可用，请检查会话并重新添加文件。');
      else setError(describeApiError(error_, aliaApiUrl));
    } finally {
      setUploading(false);
      try {
        if (submitted && !signal.aborted) await onSettled(sent);
      } finally {
        pendingRef.current = null;
        setSending(false);
        if (!mobile && sent && document.activeElement === document.body) textareaRef.current?.focus({ preventScroll: true });
      }
    }
  }

  const attach = writable && (
    <>
      <Button aria-label="添加附件" disabled={busy || entries.length === 16} onClick={() => fileInputRef.current?.click()} size="icon-sm" title="图片、带音轨的 MP4、音频、PDF、DOCX 或 ODT，合计最多 2.25 MiB" variant="ghost"><PaperclipIcon /></Button>
      <Button aria-label="添加文字段" disabled={busy || entries.length === 16} onClick={() => edit([...entries, newText()])} size="icon-sm" title="添加一段文字" variant="ghost"><TextIcon /></Button>
    </>
  );
  const microphone = (
    <Tooltip>
      <TooltipTrigger aria-label="语音输入说明" render={<Button onClick={() => toastManager.add({ type: 'info', title: '设备语音输入', description: voiceHelp })} size="icon-sm" variant={mobile ? 'ghost' : 'outline'} />}><MicIcon /></TooltipTrigger>
      <TooltipPopup>{voiceHelp}</TooltipPopup>
    </Tooltip>
  );
  const retry = !!draft.requestId || (!!error && files.length > 0);
  const sendButton = <Button aria-label={retry ? '重试发送' : '发送'} className={mobile ? 'rounded-full' : undefined} disabled={!writable || (!files.length && !entries.some(entry => entry.type === 'text' && entry.text.trim())) || busy} loading={sending} size={mobile ? 'icon-sm' : 'sm'} type="submit">{mobile ? <ArrowUpIcon /> : (retry ? '重试发送' : '发送')}</Button>;

  return (
    <form aria-busy={sending} aria-label="撰写消息" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      {error && <p className="mb-2 wrap-anywhere text-destructive-foreground text-sm" role="alert">{error}</p>}
      <input
        accept="image/jpeg, image/png, image/webp, video/mp4, audio/wav, audio/x-wav, audio/mpeg, application/pdf, application/vnd.openxmlformats-officedocument.wordprocessingml.document, application/vnd.oasis.opendocument.text"
        disabled={!writable || busy}
        hidden
        multiple
        onChange={event => {
          const added = Array.from(event.target.files ?? [], attachment);
          const empty = simple && entries[0].type === 'text' && !entries[0].text;
          if (added.length) edit([...(empty ? [] : entries), ...added]);
          event.target.value = '';
        }}
        ref={fileInputRef}
        type="file"
      />
      {!!files.length && (
        <div className="mb-1.5 flex flex-wrap items-center gap-2 text-muted-foreground text-xs" role="status">
          {uploading
            ? <><progress aria-label="上传进度" max={files.length} value={uploaded} />已上传 {uploaded}/{files.length}<Button onClick={() => pendingRef.current?.abort()} size="xs" variant="outline">取消上传</Button></>
            : '发送时将原件上传至 Alia。范围留空表示整份，默认只供本轮理解。'}
        </div>
      )}
      <InputGroup className="flex-col items-stretch rounded-xl bg-card **:data-[slot=textarea]:min-h-10! **:data-[slot=textarea]:max-h-32 max-[800px]:px-1.5 max-[800px]:**:data-[slot=input-group-addon]:px-1! max-[800px]:**:data-[slot=textarea]:px-1! max-[800px]:**:data-[slot=textarea]:py-2.5!">
        <div className="max-h-[33dvh] w-full overflow-y-auto divide-y">
          {entries.map((entry, index) => {
            const change = (next: Entry) => edit(entries.map(item => (item.id === entry.id ? next : item)));
            return (
              <div className={simple ? 'flex' : 'flex items-center gap-1 p-1.5'} key={entry.id}>
                {!simple && <span className="ps-1 text-muted-foreground text-xs">{index + 1}</span>}
                {entry.type === 'text'
                  ? (
                    <InputGroupTextarea
                      aria-keyshortcuts="Control+Enter Meta+Enter"
                      aria-label={simple ? '消息' : `第 ${index + 1} 段文字`}
                      className="min-w-0 flex-1 max-[800px]:text-[13px] max-[800px]:leading-5"
                      disabled={!writable}
                      onChange={event => change({ ...entry, text: event.target.value })}
                      onKeyDown={(event) => {
                        if (event.key !== 'Enter' || (!event.metaKey && !event.ctrlKey) || event.nativeEvent.isComposing) return;
                        event.preventDefault();
                        void submit();
                      }}
                      placeholder={placeholder}
                      readOnly={busy}
                      ref={index === 0 ? textareaRef : undefined}
                      rows={1}
                      value={entry.text}
                    />
                  )
                  : <AttachmentFields change={change} disabled={busy} entry={entry} />}
                {!simple && (
                  <div className="flex shrink-0 items-center">
                    <Button aria-label={`上移第 ${index + 1} 项`} disabled={busy || !index} onClick={() => move(index, -1)} size="icon-sm" variant="ghost"><ArrowUpIcon /></Button>
                    <Button aria-label={`下移第 ${index + 1} 项`} disabled={busy || index === entries.length - 1} onClick={() => move(index, 1)} size="icon-sm" variant="ghost"><ArrowDownIcon /></Button>
                    <Button aria-label={`移除第 ${index + 1} 项`} disabled={busy} onClick={() => { void remove(entry); }} size="icon-sm" variant="ghost"><XIcon /></Button>
                  </div>
                )}
              </div>
            );
          })}
        </div>
        <InputGroupAddon align="block-end">
          {!mobile && device.online !== null && (
            <span className="flex min-w-0 items-center gap-2 text-muted-foreground text-xs">
              <span className="inline-flex size-6 shrink-0 items-center justify-center rounded-full border bg-card shadow-xs">
                <Image alt="" className="dark:hidden" height={19.5} src="/figma/chat/composer-light.svg" unoptimized width={19.5} />
                <Image alt="" className="hidden dark:block" height={19.5} src="/figma/chat/composer-dark.svg" unoptimized width={19.5} />
              </span>
              <span className="truncate">{deviceName} {device.online ? (preview ? '正在聆听' : '已连接') : '已离线'}</span>
            </span>
          )}
          <div className="ms-auto flex items-center gap-2">
            {!mobile && writable && <KbdGroup title="按 Ctrl 或 ⌘ 加回车发送"><Kbd>⌘</Kbd><Kbd>↵</Kbd></KbdGroup>}
            {attach}{microphone}{sendButton}
          </div>
        </InputGroupAddon>
      </InputGroup>
    </form>
  );
}
