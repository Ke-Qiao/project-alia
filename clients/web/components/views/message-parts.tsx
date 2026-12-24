import Image from 'next/image';
import { useEffect, useRef, useState } from 'react';

import { Button } from '@/components/ui/button';
import { previewMedia, revokeMedia } from '@/lib/api/generated';
import type { Conversation, Message } from '@/lib/api/generated/types.gen';
import { useSession } from '@/lib/auth/session';
import { fileTypes, maxBytes } from '@/lib/console/chat-draft';
import { mediaLabel } from '@/lib/console/chat-timeline';
import type { HistoryMedia } from '@/lib/console/chat-timeline';
import { useMutation } from '@/lib/data';

function Original({ part, conversationId, onRevoked }: { part: HistoryMedia, conversationId: string, onRevoked: () => void }) {
  const preview = useMutation(previewMedia);
  const revoke = useMutation(revokeMedia);
  const [url, setUrl] = useState('');
  const [confirming, setConfirming] = useState(false);
  const [revoked, setRevoked] = useState(false);
  const [error, setError] = useState('');
  const pendingRef = useRef<AbortController | null>(null);
  const path = { id: conversationId, media_id: part.media_id };
  const busy = revoke.isMutating || preview.isMutating;

  useEffect(() => () => pendingRef.current?.abort(), []);
  useEffect(() => () => {
    if (url) URL.revokeObjectURL(url);
  }, [url]);

  async function togglePreview() {
    if (url) {
      setUrl('');
      return;
    }
    const controller = new AbortController();
    pendingRef.current = controller;
    setError('');
    try {
      const bytes = await preview.trigger({ path, signal: controller.signal, cache: 'no-store', parseAs: 'blob', redirect: 'error' });
      controller.signal.throwIfAborted();
      if (!(bytes instanceof Blob) || !bytes.size || bytes.size > maxBytes || !fileTypes.has(bytes.type) || bytes.type !== part.mime_type) {
        throw new Error('不支持的文件');
      }
      setUrl(URL.createObjectURL(bytes));
    } catch {
      if (!controller.signal.aborted) setError('原件暂时不可用，请刷新记录。');
    } finally {
      pendingRef.current = null;
    }
  }

  async function withdraw() {
    setError('');
    try {
      await revoke.trigger({ path, redirect: 'error' });
      setUrl('');
      setRevoked(true);
      onRevoked();
    } catch {
      setError('未能确认撤回，请刷新记录后重试。');
    }
  }

  if (revoked) return <span>{mediaLabel({ ...part, available: false })}</span>;
  return (
    <div className="my-1 flex max-w-full flex-wrap items-center gap-1 text-sm">
      <span>{mediaLabel(part)}</span>
      {confirming
        ? (
          <>
            <span className="basis-full">撤回后将无法再预览或使用此原件。</span>
            <Button disabled={busy} onClick={() => { void withdraw(); }} size="xs" variant="destructive-outline">确认撤回</Button>
            <Button disabled={busy} onClick={() => setConfirming(false)} size="xs" variant="ghost">取消</Button>
          </>
        )
        : (
          <>
            <Button disabled={busy} onClick={() => { void togglePreview(); }} size="xs" variant="outline">{url ? '收起' : '预览原件'}</Button>
            <Button disabled={busy} onClick={() => setConfirming(true)} size="xs" variant="ghost">撤回原件</Button>
          </>
        )}
      {url && (
        <div className="w-full">
          {part.type === 'image' && <Image alt="图片原件" className="h-auto max-h-64 w-auto max-w-full object-contain" height={256} src={url} unoptimized width={256} />}
          {part.type === 'audio' && <audio className="max-w-full" controls src={url} />}
          {part.type === 'video' && <video className="max-h-64 max-w-full" controls playsInline src={url} />}
          {part.type === 'document' && <a className="underline" download={part.mime_type.includes('wordprocessingml') ? '原件.docx' : (part.mime_type.includes('opendocument') ? '原件.odt' : '原件.pdf')} href={url}>下载文档原件查看</a>}
        </div>
      )}
      {error && <span className="basis-full text-destructive-foreground" role="alert">{error}</span>}
    </div>
  );
}

export function MessageParts({ message, conversation, onRevoked }: { message: Message, conversation?: Conversation, onRevoked?: () => void }) {
  const session = useSession();
  const owner = conversation?.channel_id === 'web' && conversation.creator_id === session?.user.id;
  return (
    <div className="min-w-0" data-role={message.role}>
      {message.parts.map((part, index) => {
        // A committed message is immutable. Repeated references and identical text
        // have distinct positions, so their keys also include the ordinal.
        const key = `${message.id}.${index}`;
        if (part.type === 'text') return <div data-part="text" key={key}>{part.text}</div>;
        return (
          <div data-part={part.type} key={key}>
            {owner && onRevoked && part.available
              ? <Original conversationId={conversation.id} onRevoked={onRevoked} part={part} />
              : <span>{mediaLabel(part)}</span>}
          </div>
        );
      })}
    </div>
  );
}
