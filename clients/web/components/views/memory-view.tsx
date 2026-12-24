'use client';

import { ArrowLeftIcon, SearchIcon } from 'lucide-react';
import Link from 'next/link';
import { useEffect, useMemo, useRef, useState } from 'react';

import { Choice } from '@/components/alia/choice';
import { FrameSection } from '@/components/alia/frame-section';
import { PageColumn, PageHeader } from '@/components/alia/page';
import { DetailList } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import { EmptyState, Steps } from '@/components/alia/steps';
import { AlertDialog, AlertDialogClose, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogPopup, AlertDialogTitle } from '@/components/ui/alert-dialog';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { RequestError } from '@/components/request-error';
import { Skeleton } from '@/components/ui/skeleton';
import { Dialog, DialogClose, DialogFooter, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '@/components/ui/dialog';
import { FramePanel } from '@/components/ui/frame';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Textarea } from '@/components/ui/textarea';
import { toastManager } from '@/components/ui/toast';
import { useIsMobile } from '@/hooks/use-media-query';
import { describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { deleteMemory, exportMemories, updateMemory } from '@/lib/api/generated';
import type { MemoryInfo } from '@/lib/api/generated/types.gen';
import { useMutation } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { indexBy } from '@/lib/collections';
import { filterMemories, MEMORY_LIMIT } from '@/lib/console/memory';
import { useMemorySummary } from '@/lib/console/memory-summary';
import { formatDay, formatWhen, useNow } from '@/lib/console/time';
import type { MemoryEntry } from '@/lib/preview/data';
import { CATEGORY_LABELS } from '@/lib/preview/labels';
import { previewActions } from '@/lib/preview/store';
import { cn } from '@/lib/utils';

type MemoryItem = Pick<MemoryEntry, 'id' | 'content' | 'confidence' | 'sensitive' | 'tags'> & Partial<Pick<MemoryEntry, 'inferred' | 'replaced' | 'sourceLine' | 'updatedAt' | 'trigger' | 'history'>> & {
  category: string,
  status?: string,
  visibility?: string
};

const CATEGORIES = new Map<string, string>(Object.entries({ ...CATEGORY_LABELS, relationship: '关系', episodic: '经历', procedural: '程序性', reflection: '反思' }));
const STATUSES = new Map([['active', '生效中'], ['superseded', '已替代'], ['rejected', '已拒绝']]);
const VISIBILITY = new Map([['user_visible', '用户可见'], ['internal', '内部'], ['private_runtime', '运行时私有']]);

function memoryItem(info: MemoryInfo): MemoryItem {
  return {
    id: info.id, content: info.content, category: info.memory_layer, confidence: info.confidence,
    sensitive: info.sensitive, tags: [...new Set([...info.topic_tags, ...info.affect_tags])],
    status: STATUSES.get(info.status) ?? info.status,
    visibility: VISIBILITY.get(info.visibility) ?? info.visibility,
    sourceLine: info.evidence_summary ?? undefined,
    replaced: info.status === 'superseded'
  };
}

function CertaintyBadge({ entry }: { entry: MemoryItem }) {
  if (entry.inferred === undefined) return <Badge variant="outline">{Math.round(entry.confidence * 100)}%</Badge>;
  return entry.inferred ? <StatusBadge tone="proposed">推测</StatusBadge> : <StatusBadge tone="verified">确定</StatusBadge>;
}

function downloadExport(data: unknown) {
  const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = `alia-memories-${new Date().toISOString().slice(0, 10)}.json`;
  link.click();
  URL.revokeObjectURL(url);
}

function MemoryRow({ entry, selected, onSelect, now, mobile }: { entry: MemoryItem, selected: boolean, onSelect: React.MouseEventHandler<HTMLButtonElement>, now: number, mobile: boolean }) {
  return (
    <li>
      <button
        aria-pressed={selected}
        className={cn('grid w-full grid-cols-1 gap-3 px-4 py-3 text-start wrap-anywhere outline-none hover:bg-accent focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring max-md:scroll-mt-16 max-md:scroll-mb-20 md:grid-cols-[minmax(0,1fr)_4.5rem_4.5rem_4.5rem]', selected && !mobile && 'bg-accent')}
        onClick={onSelect}
        type="button"
      >
        <span className="flex min-w-0 flex-col gap-2">
          <span className={cn('text-sm md:font-serif md:text-lg', entry.replaced && 'text-faint')}>{entry.content}</span>
          <span className="flex flex-wrap items-center gap-2 text-muted-foreground text-xs">
            <Badge className="text-muted-foreground" variant="outline">{CATEGORIES.get(entry.category) ?? entry.category}</Badge>
            {entry.sourceLine}{entry.updatedAt && entry.sourceLine?.startsWith('来源') ? ` · ${formatWhen(entry.updatedAt, now)}` : ''}
            {mobile && <StatusBadge className="ms-auto" tone={entry.inferred || entry.sensitive ? 'proposed' : (entry.inferred === undefined ? 'neutral' : 'verified')}>{entry.sensitive ? '敏感' : `${entry.inferred ? '推测 ' : ''}${Math.round(entry.confidence * 100)}%`}</StatusBadge>}
          </span>
        </span>
        <span className="hidden flex-col items-start gap-1 md:flex">
          <CertaintyBadge entry={entry} />
          {entry.inferred !== undefined && <span className="text-faint text-xs tabular-nums">{Math.round(entry.confidence * 100)}%</span>}
        </span>
        <span className="hidden flex-col items-start gap-1 md:flex text-muted-foreground text-sm">
          {entry.sensitive ? <><StatusBadge tone="degraded">敏感</StatusBadge>{entry.visibility === undefined && <span className="text-faint text-xs">被动引用</span>}</> : '—'}
        </span>
        <span className="hidden flex-col items-start gap-1 md:flex text-muted-foreground text-sm">
          {entry.replaced ? <><Badge className="text-muted-foreground" variant="outline">已替代</Badge>{entry.updatedAt && <span className="text-faint text-xs">{formatDay(entry.updatedAt, now)}</span>}</> : (entry.status ?? '生效中')}
        </span>
      </button>
    </li>
  );
}

function EditDialog({ entry, onOpenChange, save }: { entry: MemoryItem | null, onOpenChange: (open: boolean) => void, save: (id: string, content: string) => Promise<void> }) {
  const [content, setContent] = useState(entry?.content ?? '');
  const [busy, setBusy] = useState(false);
  return (
    <Dialog onOpenChange={open => { if (!busy) onOpenChange(open); }} open={entry !== null}>
      <DialogPopup className="max-w-lg">
        <DialogHeader><DialogTitle className="font-medium text-base">编辑记忆</DialogTitle></DialogHeader>
        <DialogPanel>
          <Textarea aria-label="记忆内容" className="font-serif" disabled={busy} onChange={event => setContent(event.target.value)} value={content} />
        </DialogPanel>
        <DialogFooter>
          <DialogClose disabled={busy} render={<Button variant="outline" />}>取消</DialogClose>
          <Button
            disabled={!content.trim() || content.trim() === entry?.content}
            loading={busy}
            onClick={() => {
              if (!entry) return;
              setBusy(true);
              void save(entry.id, content.trim()).then(() => {
                onOpenChange(false);
                toastManager.add({ type: 'success', title: '已更新这条记忆' });
              }).catch((error: unknown) => {
                toastManager.add({ type: 'error', title: '未能保存记忆', description: describeApiError(error, aliaApiUrl) });
              }).finally(() => setBusy(false));
            }}
          >
            保存
          </Button>
        </DialogFooter>
      </DialogPopup>
    </Dialog>
  );
}

export function MemoryView() {
  const { preview: state, records, privacy, mode, limited } = useMemorySummary(true, true);
  const update = useMutation(updateMemory);
  const remove = useMutation(deleteMemory);
  const download = useMutation(exportMemories);
  const now = useNow();
  const mobile = useIsMobile();
  const [expanded, setExpanded] = useState(false);
  const [collapseDuplicates, setCollapseDuplicates] = useState(true);
  const [filter, setFilter] = useState('all');
  const [query, setQuery] = useState('');
  const [searchOpen, setSearchOpen] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const searchButtonRef = useRef<HTMLButtonElement>(null);
  const openedRowRef = useRef<HTMLButtonElement>(null);
  const backRef = useRef<HTMLButtonElement>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [editing, setEditing] = useState<MemoryItem | null>(null);
  const [forgetting, setForgetting] = useState<MemoryItem | null>(null);
  const [busy, setBusy] = useState(false);

  const entries: MemoryItem[] = useMemo(() => state?.memories ?? records.data?.map(memoryItem) ?? [], [state, records.data]);
  const counts = useMemo(() => {
    const totals = new Map<string, number>([['all', entries.length]]);
    entries.forEach(entry => totals.set(entry.category, (totals.get(entry.category) ?? 0) + 1));
    return totals;
  }, [entries]);
  const categories = state ? Object.keys(CATEGORY_LABELS) : [...counts.keys()].filter(key => key !== 'all');
  const category = categories.includes(filter) ? filter : 'all';
  const rows = useMemo(() => filterMemories(entries, category, query, mobile && collapseDuplicates), [entries, category, query, mobile, collapseDuplicates]);
  const visibleRows = mobile && !expanded ? rows.slice(0, 5) : rows;
  const byId = useMemo(() => indexBy(rows, entry => entry.id), [rows]);
  const chosen = selectedId ? byId.get(selectedId) : undefined;
  const detailOpen = mobile && chosen !== undefined;
  const selected = chosen ?? rows.at(0);
  const showSearch = searchOpen || query !== '';
  useEffect(() => {
    if (searchOpen) searchInputRef.current?.focus();
  }, [searchOpen]);

  // Only an explicit mobile selection moves focus between the two panels.
  useEffect(() => {
    const row = openedRowRef.current;
    if (!row) return;
    if (mobile && detailOpen) {
      backRef.current?.focus();
      return;
    }
    openedRowRef.current = null;
    if (mobile) (row.isConnected ? row : searchButtonRef.current)?.focus();
  }, [detailOpen, mobile]);

  async function save(id: string, content: string) {
    if (state) return previewActions.editMemory(id, content);
    const changed = await update.trigger({ path: { id }, body: { content } });
    await records.mutate(current => current?.map(item => (item.id === id ? changed : item)), { revalidate: false });
  }

  async function forget() {
    if (!forgetting) return;
    setBusy(true);
    try {
      if (state) await previewActions.forgetMemory(forgetting.id);
      else {
        await remove.trigger({ path: { id: forgetting.id } });
        await records.mutate(current => current?.filter(item => item.id !== forgetting.id), { revalidate: false });
      }
      setForgetting(null);
      setSelectedId(null);
      toastManager.add({ type: 'success', title: '已删除这条记忆' });
    } catch (error) {
      toastManager.add({ type: 'error', title: '未能删除记忆', description: describeApiError(error, aliaApiUrl) });
    } finally {
      setBusy(false);
    }
  }

  async function downloadAll() {
    try {
      const data = state ? state.memories.filter(item => !item.replaced) : await download.trigger({});
      downloadExport(data);
    } catch (error) {
      toastManager.add({ type: 'error', title: '未能导出记忆', description: describeApiError(error, aliaApiUrl) });
    }
  }

  const exportButton = <Button disabled={mockEnabled && !state} loading={download.isMutating} onClick={() => { void downloadAll(); }} size={mobile ? 'xs' : 'default'} variant={mobile ? 'ghost' : 'outline'}>导出全部</Button>;
  const error = records.error;
  const loading = !state && !records.data && error === undefined;
  return (
    <PageColumn width="wide">
      <PageHeader
        className="max-md:hidden"
        actions={exportButton}
        description="系统自历史会话中提炼的个人偏好与背景记录，支持溯源核对、编辑与删除。"
        title="记忆"
      />
      <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-[minmax(0,1.55fr)_minmax(0,1fr)]">
        <div className={cn('flex min-w-0 flex-col gap-3', detailOpen && 'hidden')}>
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-3">
            <Choice<string>
              aria-label="分类"
              className="max-w-full justify-start overflow-x-auto max-md:w-full max-md:[&>button]:grow max-md:[&>button]:gap-1 max-md:[&>button]:px-1 max-md:[&>button]:text-xs"
              onValueChange={value => { setFilter(value); setExpanded(false); setSelectedId(null); }}
              size={mobile ? 'sm' : 'default'}
              options={['all', ...categories].map(value => ({
                value,
                label: <>{value === 'all' ? '全部' : (CATEGORIES.get(value) ?? value)}<span className="tabular-nums">{counts.get(value) ?? 0}</span></>
              }))}
              value={category}
            />
            <InputGroup className={cn('md:w-56', !showSearch && 'max-md:hidden')}>
              <InputGroupAddon><SearchIcon /></InputGroupAddon>
              <InputGroupInput
                aria-label="搜索记忆"
                id="memory-search"
                onChange={event => { setQuery(event.target.value); setExpanded(false); setSelectedId(null); }}
                placeholder="搜索内容或标签"
                ref={searchInputRef}
                type="search"
                value={query}
              />
            </InputGroup>
            {limited && <p className="w-full text-muted-foreground text-xs">仅在已载入的 {MEMORY_LIMIT} 条记忆中搜索和筛选。</p>}
          </div>
          <FrameSection
            className="max-sm:[&>footer]:flex-wrap max-sm:[&>footer]:gap-x-1.5 max-sm:[&>footer]:gap-y-1 max-sm:[&>footer]:px-2 max-sm:[&>header]:gap-2 max-sm:[&>header]:px-3"
            action={mobile && <div className="flex items-center gap-1">
              <Button
                aria-controls="memory-search"
                aria-expanded={showSearch}
                aria-label={showSearch ? '收起并清除搜索' : '搜索记忆'}
                onClick={() => {
                  setSearchOpen(!showSearch);
                  if (showSearch) setQuery('');
                }}
                ref={searchButtonRef}
                size="icon-sm"
                variant="ghost"
              ><SearchIcon /></Button>
              <Button aria-pressed={collapseDuplicates} onClick={() => setCollapseDuplicates(value => !value)} size="xs" variant="ghost">{collapseDuplicates ? '合并重复项' : '显示重复项'}</Button>
            </div>}
            description={!mobile && state ? '按最近调用时间排序，浅色条目为已被替代的旧记录' : undefined}
            footer={(
              <>
                {visibleRows.length < rows.length
                  ? <Button onClick={() => setExpanded(true)} size="xs" variant="ghost"><span className="max-[370px]:hidden">已显示</span>{visibleRows.length} / {rows.length} 条 · 展开</Button>
                  : <span aria-live="polite" className="max-sm:text-xs">已显示 {visibleRows.length} / {entries.length} 条</span>}
                {mobile && exportButton}
                {mobile && <Button render={<Link href="/settings/memory" />} size="xs" variant="ghost">记忆设置 ›</Button>}
              </>
            )}
            title="记忆列表"
          >
            <FramePanel className="p-0">
              <div aria-hidden className="hidden grid-cols-[minmax(0,1fr)_4.5rem_4.5rem_4.5rem] gap-3 border-b md:grid px-4 py-2 text-faint text-xs">
                <span>内容</span><span>可信度</span><span>隐私级别</span><span>状态</span>
              </div>
              {error !== undefined && <RequestError error={error} onRetry={() => { void records.mutate(); }} retrying={records.isValidating} title="无法读取记忆" />}
              {loading && <Skeleton className="m-3 h-28" />}
              {!loading && error === undefined && rows.length === 0 && <EmptyState compact title={entries.length === 0 ? '还没有记忆' : '没有匹配的记忆'} />}
              <ul className="flex flex-col divide-y">
                {visibleRows.map(entry => (
                  <MemoryRow
                    entry={entry}
                    key={entry.id}
                    mobile={mobile}
                    now={now}
                    onSelect={event => {
                      if (mobile) openedRowRef.current = event.currentTarget;
                      setSelectedId(entry.id);
                    }}
                    selected={entry.id === (mobile ? chosen : selected)?.id}
                  />
                ))}
              </ul>
            </FramePanel>
          </FrameSection>
        </div>

        <div className={cn('flex min-w-0 flex-col gap-4 wrap-anywhere lg:pt-13', mobile && !detailOpen && 'hidden')}>
          {detailOpen && <Button className="scroll-mt-16 self-start" onClick={() => setSelectedId(null)} ref={backRef} size="sm" variant="ghost"><ArrowLeftIcon />记忆列表</Button>}
          {selected && (
            <FrameSection
              className="max-sm:[&>footer]:flex-wrap max-sm:[&>footer]:gap-2"
              action={<CertaintyBadge entry={selected} />}
              description={[CATEGORIES.get(selected.category) ?? selected.category, selected.history && `累计更新 ${Math.max(0, selected.history.length - 1)} 次`].filter(Boolean).join(' · ')}
              footer={(
                <>
                  <span>删除后系统将不再引用该记录，且不会包含于导出数据中。</span>
                  <span className="flex shrink-0 gap-2">
                    <Button onClick={() => setEditing(selected)} size="sm" variant="outline">编辑</Button>
                    <Button onClick={() => setForgetting(selected)} size="sm" variant="destructive-outline">删除</Button>
                  </span>
                </>
              )}
              title="记忆详情"
            >
              <FramePanel className="flex flex-col p-0">
                <div className="flex flex-col gap-4 border-b p-5">
                  <p className="font-serif text-xl">{selected.content}</p>
                  <DetailList items={[
                    { label: '可信度', value: `${Math.round(selected.confidence * 100)}%（系统估计）` },
                    ...(selected.trigger ? [{ label: '触发场景', value: selected.trigger }] : []),
                    ...(selected.visibility ? [{ label: '可见范围', value: selected.visibility }] : []),
                    { label: '关联标签', value: selected.tags.length === 0 ? '—' : <span className="flex flex-wrap gap-1.5">{selected.tags.map(tag => <Badge className="h-auto max-w-full whitespace-normal text-muted-foreground" key={tag} variant="outline">{tag}</Badge>)}</span> },
                    { label: '隐私级别', value: state ? (selected.sensitive ? '敏感（仅在你主动提起时引用）' : '常规（可在对话中自然引用）') : (selected.sensitive ? '敏感' : '常规') },
                    { label: '状态', value: selected.status ?? (selected.replaced ? '已被新记录替代' : '生效中') }
                  ]}
                  />
                </div>
                {selected.history && <div className="flex flex-col gap-3 p-5">
                  <span className="font-medium text-sm">变更溯源</span>
                  <Steps steps={selected.history.map(item => ({ title: item.title, description: item.detail, reference: item.ref, state: 'done', aside: formatDay(item.at, now) }))} />
                </div>}
                {!selected.history && selected.sourceLine && <div className="flex flex-col gap-2 p-5"><span className="font-medium text-sm">依据</span><p className="text-muted-foreground text-sm">{selected.sourceLine}</p></div>}
              </FramePanel>
            </FrameSection>
          )}
          <div className="flex items-center justify-between gap-4 px-1 text-muted-foreground text-sm">
            {mode && <span>当前记录方式：{mode}</span>}
            {privacy.error !== undefined && <span>暂时无法读取记录方式。</span>}
            <Button className="text-foreground" render={<Link href="/settings/memory" />} variant="ghost">记忆设置</Button>
          </div>
        </div>
      </div>

      <EditDialog entry={editing} key={editing?.id} onOpenChange={open => !open && setEditing(null)} save={save} />
      <AlertDialog onOpenChange={open => !open && !busy && setForgetting(null)} open={forgetting !== null}>
        <AlertDialogPopup finalFocus={mobile && !detailOpen ? searchButtonRef : true}>
          <AlertDialogHeader className="min-h-0 overflow-y-auto">
            <AlertDialogTitle>让她忘掉这条记忆？</AlertDialogTitle>
            <AlertDialogDescription>
              <span>删除后无法恢复，Alia 不会再引用这条记忆，导出数据中也不会包含。</span>
              <span className="mt-3 block max-h-[30dvh] overflow-y-auto wrap-anywhere text-foreground">「{forgetting?.content}」</span>
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose disabled={busy} render={<Button variant="ghost" />}>取消</AlertDialogClose>
            <Button loading={busy} onClick={() => { void forget(); }} variant="destructive">删除</Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>
    </PageColumn>
  );
}
