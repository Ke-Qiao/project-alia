'use client';

import { ChevronRightIcon, CircleAlertIcon, PlusIcon, SmileIcon } from 'lucide-react';
import Link from 'next/link';
import { useRouter, useSearchParams } from 'next/navigation';
import { useState } from 'react';

import { Diagnostics } from '@/components/alia/diagnostics';
import { FrameSection, RowList } from '@/components/alia/frame-section';
import { PageColumn, PageHeader } from '@/components/alia/page';
import { DetailList, IconTile, ListRow } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { MobilePageHeader } from '@/components/shell/mobile-page-header';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { Dialog, DialogClose, DialogDescription, DialogFooter, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '@/components/ui/dialog';
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from '@/components/ui/empty';
import { Field, FieldLabel } from '@/components/ui/field';
import { FramePanel } from '@/components/ui/frame';
import { Label } from '@/components/ui/label';
import { Radio, RadioGroup } from '@/components/ui/radio-group';
import { Textarea } from '@/components/ui/textarea';
import { toastManager } from '@/components/ui/toast';
import { Skeleton } from '@/components/ui/skeleton';
import { RequestError } from '@/components/request-error';
import { useIsMobile } from '@/hooks/use-media-query';
import { indexBy } from '@/lib/collections';
import { mockEnabled } from '@/lib/mock';
import { describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { formatDay, useNow } from '@/lib/console/time';
import { usePersonaWorkspace } from '@/lib/console/persona-workspace';
import type { StoredPersona, PersonaWorkspace } from '@/lib/console/persona-workspace';
import type { PersonaScope } from '@/lib/preview/data';
import { cn } from '@/lib/utils';

function personaLabel(persona: StoredPersona, version: number | null): string {
  const name = persona.versions.find(item => item.version === version)?.name ?? persona.name;
  return version === null ? `「${name}」草稿` : `「${name}」v${version}`;
}

function PersonaList({ state, selectedId }: { state: PersonaWorkspace, selectedId: string }) {
  const published = state.personas.filter(item => !item.draft);
  const drafts = state.personas.filter(item => item.draft);
  const row = (persona: StoredPersona) => (
    <li key={persona.id}>
      <Link
        aria-current={persona.id === selectedId ? 'page' : undefined}
        className={cn('flex items-center gap-3 rounded-lg px-3 py-3 outline-none hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring', persona.id === selectedId && 'md:bg-accent')}
        href={`/persona?p=${persona.id}`}
        scroll={false}
      >
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="truncate font-medium text-sm">{persona.name}</span>
          <span className="truncate text-muted-foreground text-sm">{persona.summary}</span>
        </span>
        {persona.id === state.current.personaId && <StatusBadge tone="verified">正在使用</StatusBadge>}
        {persona.draft && <Badge className="text-muted-foreground" variant="outline">草稿</Badge>}
        <ChevronRightIcon aria-hidden className="size-4 shrink-0 md:hidden" />
      </Link>
    </li>
  );
  return (
    <Card className="min-w-0 gap-0.5 p-1">
      <span className="px-3 pt-2 pb-1 text-muted-foreground text-xs">可用人格</span>
      <ul className="flex flex-col gap-0.5">{published.map(row)}</ul>
      {state.canAuthor && (
        <>
          <span className="px-3 pt-2 pb-1 text-muted-foreground text-xs md:pt-4">我的草稿</span>
          {drafts.length > 0
            ? <ul className="flex flex-col gap-0.5">{drafts.map(row)}</ul>
            : (
              <Empty className="gap-2 rounded-lg border border-dashed bg-muted px-4 py-[18px] md:py-[18px]">
                <div className="grid size-8 place-items-center rounded-md border bg-card shadow-xs">
                  <img alt="" height="16" src="/alia/persona-empty.svg" width="16" />
                </div>
                <EmptyHeader>
                  <EmptyTitle className="font-medium text-sm">暂无私人草稿</EmptyTitle>
                  <EmptyDescription className="text-xs">
                    <span className="md:hidden">点击下方按钮新建草稿，发布前仅自己可见。</span>
                    <span className="max-md:hidden">新建草稿仅自己可见，确认无误后再发布。</span>
                  </EmptyDescription>
                </EmptyHeader>
              </Empty>
            )}
        </>
      )}
    </Card>
  );
}

function SwitchDialog({ state, persona, version, open, onOpenChange }: { state: PersonaWorkspace, persona: StoredPersona, version: number, open: boolean, onOpenChange: (open: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string>();
  const current = indexBy(state.personas, item => item.id).get(state.current.personaId);
  async function confirm() {
    setBusy(true);
    setFailure(undefined);
    try {
      await state.switchPersona(persona.id, version);
      toastManager.add({ type: 'success', title: `已切换为${personaLabel(persona, version)}`, description: '从 Alia 的下一条回复起生效。' });
      onOpenChange(false);
    } catch (error) {
      setFailure(describeApiError(error, aliaApiUrl));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog onOpenChange={value => { if (!busy) onOpenChange(value); }} open={open}>
      <DialogPopup className="max-w-lg wrap-anywhere" showCloseButton={false}>
        <DialogHeader>
          <DialogTitle className="font-medium text-base">确认切换人格</DialogTitle>
          <DialogDescription className="sr-only">切换后从下一条回复起生效</DialogDescription>
        </DialogHeader>
        <DialogPanel className="flex flex-col gap-3">
          {failure && (
            <Alert variant="error"><CircleAlertIcon /><AlertTitle>切换失败</AlertTitle>
              <AlertDescription>{failure} 当前仍保持{current ? personaLabel(current, state.current.version) : '原来的人格'}。</AlertDescription>
            </Alert>
          )}
          <DetailList items={[
            { label: '当前人格', value: current ? personaLabel(current, state.current.version) : '—' },
            { label: '目标人格', value: personaLabel(persona, version) },
            { label: '生效范围', value: '个人名下全部会话（含进行中的对话）' },
            { label: '生效时机', value: '从下一条回复起生效，历史消息保持不变' }
          ]}
          />
        </DialogPanel>
        <DialogFooter>
          <DialogClose disabled={busy} render={<Button variant="outline" />}>取消</DialogClose>
          <Button loading={busy} onClick={() => { void confirm(); }}>{failure ? '重试' : '确认切换'}</Button>
        </DialogFooter>
      </DialogPopup>
    </Dialog>
  );
}

const SCOPE_LABELS: Record<PersonaScope, { title: string, description: string, action: string }> = {
  all: { title: '全体成员', description: '所有成员均可在人格列表中查看并选用', action: '向全体成员发布' },
  staff: { title: '仅管理员与维护者', description: '适合在正式开放前内部试用', action: '向管理员和维护者发布' }
};

function PublishDialog({ state, persona, open, onOpenChange }: { state: PersonaWorkspace, persona: StoredPersona, open: boolean, onOpenChange: (open: boolean) => void }) {
  const router = useRouter();
  const [scope, setScope] = useState<PersonaScope | null>(null);
  const [changeNote, setChangeNote] = useState('');
  const [busy, setBusy] = useState(false);
  async function publish() {
    if (busy || !scope) return;
    setBusy(true);
    try {
      const result = await state.publishDraft(persona.id, scope, changeNote.trim() || undefined);
      router.replace(`/persona?p=${result.id}&v=${result.version}`);
      onOpenChange(false);
      toastManager.add({ id: `persona-published-${result.id}`, type: 'success', title: `${persona.name} v${result.version} 已发布`, description: `已向${SCOPE_LABELS[scope].title}开放选用。${result.current ? `你仍在用${result.current}。` : ''}` });
    } catch (error) {
      toastManager.add({ type: 'error', title: '发布失败', description: describeApiError(error, aliaApiUrl) });
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog onOpenChange={value => { if (!busy) onOpenChange(value); }} open={open}>
      <DialogPopup className="max-w-lg wrap-anywhere" showCloseButton={false}>
        <DialogHeader>
          <DialogTitle className="line-clamp-2 font-medium text-base">发布「{persona.name}」v{persona.proposedVersion ?? 1}</DialogTitle>
          <DialogDescription>选择可见范围</DialogDescription>
        </DialogHeader>
        <DialogPanel className="flex flex-col gap-3">
          <RadioGroup aria-label="可见范围" disabled={busy} onValueChange={value => setScope(value as PersonaScope)} value={scope}>
            {(['all', 'staff'] as const).map(item => (
              <Label className={cn('flex items-start gap-3 rounded-xl border p-3.5 font-normal', scope === item && 'border-foreground')} key={item}>
                <Radio className="mt-0.5" value={item} />
                <span className="flex flex-col gap-0.5">
                  <span className="font-medium">{SCOPE_LABELS[item].title}</span>
                  <span className="text-muted-foreground">{SCOPE_LABELS[item].description}</span>
                </span>
              </Label>
            ))}
          </RadioGroup>
          <Field name="changeNote">
            <FieldLabel>变更说明（选填）</FieldLabel>
            <Textarea disabled={busy} onChange={event => setChangeNote(event.target.value)} placeholder="在版本历史中告诉成员改了什么" value={changeNote} />
          </Field>
          <p className="text-muted-foreground text-xs">发布后不会自动切换你或其他成员当前正在使用的人格。</p>
        </DialogPanel>
        <DialogFooter>
          <DialogClose disabled={busy} render={<Button variant="outline" />}>取消</DialogClose>
          <Button disabled={!scope} loading={busy} onClick={() => { void publish(); }}>{scope ? SCOPE_LABELS[scope].action : '发布'}</Button>
        </DialogFooter>
      </DialogPopup>
    </Dialog>
  );
}

function Preview({ state, persona, version }: { state: PersonaWorkspace, persona: StoredPersona, version: number | null }) {
  const router = useRouter();
  const [switching, setSwitching] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const entry = version === null ? undefined : indexBy(persona.versions, item => item.version).get(version);
  const example = persona.draft ? persona.draft.example : entry?.example ?? null;
  const inUse = state.current.personaId === persona.id && state.current.version === version;
  const current = indexBy(state.personas, item => item.id).get(state.current.personaId);
  const canPublish = state.canAuthor;

  return (
    <Card className="min-w-0 gap-0 p-0 wrap-anywhere">
      <div className="flex gap-3 p-4">
        <IconTile className="max-md:hidden" icon={SmileIcon} />
        <div className="flex min-w-0 flex-1 flex-col gap-3">
          <div className="flex flex-col gap-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-medium text-sm">{entry?.name ?? persona.name}</span>
              <Badge className="text-muted-foreground" variant="outline">{version === null ? '草稿' : `v${version}`}</Badge>
              {inUse && <StatusBadge tone="verified">正在使用</StatusBadge>}
            </div>
            <span className="text-muted-foreground text-sm max-md:hidden">{entry?.summary ?? persona.description}</span>
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-muted-foreground text-xs">示例提问</span>
            <p className="rounded-xl bg-muted px-3 py-2 text-sm md:self-start">{state.question}</p>
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-muted-foreground text-xs">示例回答（{entry?.name ?? persona.name} {version === null ? '草稿' : `v${version}`}）</span>
            {example ? <p className="whitespace-pre-wrap text-sm">{example}</p> : <p className="text-muted-foreground text-sm">这个版本没有示例回答。</p>}
            {example && version !== null && <span className="text-muted-foreground text-xs max-md:hidden">以上为默认风格示例，实际对话仍会结合你的个人偏好微调。</span>}
          </div>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-3 border-t px-4 py-3 max-md:fixed max-md:inset-x-0 max-md:bottom-0 max-md:z-10 max-md:bg-card max-md:pb-[max(0.75rem,env(safe-area-inset-bottom))]">
        {!mockEnabled && canPublish && !persona.draft && entry?.id && entry.version === persona.versions[0]?.version && (
          <Button render={<Link href={`/persona/new?base=${entry.id}`} />} variant="outline">编写新版本</Button>
        )}
        {persona.draft && (
          <>
            <div className="flex min-w-0 flex-1 flex-col max-md:basis-full">
              <span className="font-medium text-sm">私人草稿，尚未发布</span>
              <span className="text-muted-foreground text-xs">{persona.draft.guidance.trim() ? '发布后成员即可选用，不会自动改动任何人的当前设置。' : '发布前请先填写行为指引。'}</span>
            </div>
            <Button
              className="max-md:flex-1"
              disabled={!canPublish || !persona.draft.guidance.trim()}
              onClick={() => {
                toastManager.close(`persona-saved-${persona.id}`);
                setPublishing(true);
              }}
              title={canPublish ? undefined : '仅管理员与维护者可以发布'}
              variant="outline"
            >发布…</Button>
            <Button className="max-md:flex-1" onClick={() => router.push(`/persona/new?draft=${persona.id}`)}>继续编辑</Button>
            {publishing && <PublishDialog onOpenChange={setPublishing} open persona={persona} state={state} />}
          </>
        )}
        {!persona.draft && inUse && (
          <div className="flex flex-col">
            <span className="font-medium text-sm">当前正在使用该版本</span>
            <span className="text-muted-foreground text-xs">已应用于你的全部对话</span>
          </div>
        )}
        {!persona.draft && !inUse && version !== null && (
          <>
            <div className="flex min-w-0 flex-1 flex-col">
              <span className="font-medium text-sm max-md:hidden">切换后将应用于所有对话的后续回复</span>
              <span className="truncate text-muted-foreground text-xs">当前使用{current ? personaLabel(current, state.current.version) : '—'}</span>
            </div>
            <Button
              className="min-w-0 max-w-full max-md:w-full"
              onClick={() => {
                toastManager.close(`persona-published-${persona.id}`);
                setSwitching(true);
              }}
            ><span className="truncate">切换至{personaLabel(persona, version)}</span></Button>
            {switching && <SwitchDialog onOpenChange={setSwitching} open persona={persona} state={state} version={version} />}
          </>
        )}
      </div>
    </Card>
  );
}

export function PersonaView() {
  const { state, error, retry, retrying } = usePersonaWorkspace();
  const params = useSearchParams();
  const now = useNow();
  const mobile = useIsMobile();
  const router = useRouter();

  if (!state) {
    return (
      <PageColumn>
        <MobilePageHeader onBack={() => router.push('/')} title="人格" />
        <PageHeader className="max-md:hidden" title="人格" />
        {error ? <RequestError error={error} onRetry={() => { void retry(); }} retrying={retrying} title="无法读取人格" /> : <Skeleton className="h-40" />}
      </PageColumn>
    );
  }

  const personas = indexBy(state.personas, item => item.id);
  const current = personas.get(state.current.personaId);
  const selected = personas.get(params.get('p') ?? '') ?? current ?? state.personas.at(0);
  if (!selected) {
    return <PageColumn><MobilePageHeader onBack={() => router.push('/')} title="人格" /><PageHeader className="max-md:hidden" title="人格" /><EmptyState action={state.canAuthor && <Button render={<Link href="/persona/new" />}>新建人格草稿</Button>} title="暂无可用人格" /></PageColumn>;
  }
  const latest = selected.versions.at(0)?.version ?? null;
  const requested = Number(params.get('v'));
  const defaultVersion = selected.id === state.current.personaId ? state.current.version : latest;
  const version = selected.versions.some(item => item.version === requested) ? requested : defaultVersion;
  const detail = personas.has(params.get('p') ?? '');
  const entry = version === null ? undefined : indexBy(selected.versions, item => item.version).get(version);
  const using = current && `当前使用${personaLabel(current, state.current.version)}`;
  const history = selected.draft
    ? <EmptyState description="当前为私人草稿，发布后可在对应人格中查看版本记录。" title="暂无已发布版本" />
    : (
      <RowList>
        {selected.versions.map(item => (
          <ListRow
            description={(
              <>
                发布于 {formatDay(item.publishedAt, now)}
                {(item.visibility ?? selected.scope) === 'staff' && ' · 仅管理员与维护者'}
                {(item.visibility ?? selected.scope) === 'all' && ' · 全体成员'}
                {item.changeNote && <p className="mt-1 whitespace-pre-wrap wrap-anywhere text-foreground">{item.changeNote}</p>}
              </>
            )}
            href={`/persona?p=${selected.id}&v=${item.version}`}
            key={item.version}
            selected={item.version === version}
            title={`v${item.version}`}
            trailing={item.version === latest && <Badge className="text-muted-foreground" variant="outline">最新</Badge>}
          />
        ))}
      </RowList>
    );

  return (
    <>
      <MobilePageHeader onBack={() => router.push(detail ? '/persona' : '/')} subtitle={detail ? entry?.summary ?? selected.summary : using} title={detail ? entry?.name ?? selected.name : '人格'} />
      <PageColumn className="min-w-0 max-w-[65rem] wrap-anywhere max-md:gap-5 max-md:px-3 max-md:pt-4 max-md:pb-[calc(10rem+env(safe-area-inset-bottom))]">
        <PageHeader
          actions={state.canAuthor && <Button render={<Link href="/persona/new" />} variant="outline"><PlusIcon />新建人格</Button>}
          className="max-md:hidden"
          description={using && `${using}。切换后将从下一条回复起对所有对话生效。`}
          title="人格"
        />
        {error !== undefined && <RequestError error={error} onRetry={() => { void retry(); }} retrying={retrying} title="暂时无法刷新，当前显示上次读取的人格" />}
        <div className="grid grid-cols-1 items-start gap-5 md:grid-cols-[minmax(12rem,0.46fr)_minmax(0,1fr)]">
          {(!mobile || !detail) && <PersonaList selectedId={selected.id} state={state} />}
          {(!mobile || detail) && <div className="flex min-w-0 flex-col gap-4 max-md:gap-5">
            <Preview key={`${selected.id}:${version}`} persona={selected} state={state} version={version} />
            {mobile
              ? (
                <Card className="gap-1 p-1">
                  <h2 className="px-3 pt-2.5 text-muted-foreground text-xs">版本历史</h2>
                  {history}
                </Card>
              )
              : (
                <FrameSection
                  description={selected.draft ? undefined : '选择任意版本可预览其回答风格与变更说明'}
                  footer={!selected.draft && <Diagnostics hint="人格与版本标识" items={[['人格', selected.id], ['版本', String(version)], ['版本 ID', entry?.id], ['语音', entry?.voice]]} />}
                  title="版本历史"
                >
                  <FramePanel className="p-0">{history}</FramePanel>
                </FrameSection>
              )}
          </div>}
        </div>
        {mobile && !detail && (
          <>
            <p className="text-muted-foreground text-xs">点击任意人格可查看详情与示例回答。</p>
            {state.canAuthor && <div className="fixed inset-x-0 bottom-0 z-10 border-t bg-card px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))]">
              <Button className="w-full" render={<Link href="/persona/new" />} variant="outline"><PlusIcon />新建人格草稿</Button>
            </div>}
          </>
        )}
      </PageColumn>
    </>
  );
}
