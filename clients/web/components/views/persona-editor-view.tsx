'use client';

import { SmileIcon, ArrowLeftIcon, CircleAlertIcon } from 'lucide-react';
import { useRouter, useSearchParams } from 'next/navigation';
import { useEffect, useRef, useState } from 'react';

import { Disclosure } from '@/components/alia/diagnostics';
import { PageColumn, PageHeader } from '@/components/alia/page';
import { IconTile } from '@/components/alia/rows';
import { RequestError } from '@/components/request-error';
import { Skeleton } from '@/components/ui/skeleton';
import { usePageCrumb } from '@/components/shell/crumbs';
import { MobilePageHeader } from '@/components/shell/mobile-page-header';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { AlertDialog, AlertDialogClose, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogPopup, AlertDialogTitle } from '@/components/ui/alert-dialog';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { Field, FieldDescription, FieldError, FieldLabel } from '@/components/ui/field';
import { Form } from '@/components/ui/form';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { toastManager } from '@/components/ui/toast';
import { indexBy } from '@/lib/collections';
import { mockEnabled } from '@/lib/mock';
import { describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { usePersonaWorkspace } from '@/lib/console/persona-workspace';
import type { PersonaWorkspace, StoredPersona } from '@/lib/console/persona-workspace';
import type { DraftInput } from '@/lib/preview/store';

const EMPTY: DraftInput = { name: '', summary: '', guidance: '', example: '', greeting: '', voice: '' };

export function PersonaEditorView() {
  const { state, error, retry, retrying } = usePersonaWorkspace();
  const router = useRouter();
  const params = useSearchParams();
  const draftId = params.get('draft') ?? undefined;
  const baseId = params.get('base') ?? undefined;
  const base = baseId ? indexBy(state?.personas.flatMap(persona => persona.versions) ?? [], version => version.id ?? '').get(baseId) : undefined;
  const found = state && draftId ? indexBy(state.personas, item => item.id).get(draftId) : undefined;
  if (state && !state.canAuthor) {
    return <PageColumn><MobilePageHeader onBack={() => router.push('/persona')} title="人格" /><Card className="p-4">只有管理员与维护者可以编写人格草稿。</Card></PageColumn>;
  }
  if (!state || (draftId && !found?.draft) || (baseId && !base)) {
    return (
      <PageColumn>
        <MobilePageHeader onBack={() => router.push('/persona')} title="新建人格" />
        <PageHeader className="max-md:hidden" title="新建人格" />
        {error ? <RequestError error={error} onRetry={() => { void retry(); }} retrying={retrying} title="无法读取草稿" /> : <Card>{state ? <p className="p-4">找不到这份草稿或版本。</p> : <Skeleton className="h-32" />}</Card>}
      </PageColumn>
    );
  }
  const fromVersion = base && { name: base.name ?? '', summary: base.summary ?? '', guidance: base.guidance ?? '', example: base.example ?? '', greeting: base.greeting ?? '', voice: base.voice ?? '' };
  return <DraftForm baseId={found?.baseVersionId ?? baseId} existing={found} fromVersion={fromVersion} key={draftId ?? baseId ?? 'new'} state={state} stale={error !== undefined} />;
}

function DraftForm({ state, existing, baseId, fromVersion, stale }: { state: PersonaWorkspace, existing?: StoredPersona, baseId?: string, fromVersion?: DraftInput, stale: boolean }) {
  const draftIdRef = useRef(existing?.id);
  const router = useRouter();
  const initial: DraftInput = existing?.draft
    ? { name: existing.name, summary: existing.summary, guidance: existing.draft.guidance, example: existing.draft.example ?? '', greeting: existing.draft.greeting, voice: existing.draft.voice }
    : fromVersion ?? EMPTY;
  const [values, setValues] = useState<DraftInput>(initial);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [saving, setSaving] = useState(false);
  const [leaveTo, setLeaveTo] = useState<string | null>(null);
  const [previewOpen, setPreviewOpen] = useState(false);
  const [failure, setFailure] = useState<string>();
  const dirty = (Object.keys(values) as Array<keyof DraftInput>).some(key => values[key] !== initial[key]);
  usePageCrumb(existing ? existing.name : '新建人格');

  // Closing or reloading the tab with unsaved edits asks first.
  useEffect(() => {
    if (!dirty) return;
    const controller = new AbortController();
    window.addEventListener('beforeunload', event => event.preventDefault(), { signal: controller.signal });
    document.addEventListener('click', (event) => {
      if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      const link = event.target instanceof Element ? event.target.closest<HTMLAnchorElement>('a[href]') : null;
      if (!link || link.target === '_blank' || link.origin !== location.origin || link.href === location.href) return;
      event.preventDefault();
      event.stopPropagation();
      setLeaveTo(link.pathname + link.search + link.hash);
    }, { capture: true, signal: controller.signal });
    return () => controller.abort();
  }, [dirty]);

  const set = (key: keyof DraftInput) => (event: React.ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => {
    setValues(previous => ({ ...previous, [key]: event.target.value }));
    if (errors[key]) setErrors(previous => ({ ...previous, [key]: '' }));
  };

  async function save() {
    if (saving) return;
    const name = values.name.trim();
    if (!name || [...name].length > 100) {
      setErrors({ name: name ? '人格名称最多可填 100 个字符。' : '请填写人格名称。' });
      setPreviewOpen(false);
      return;
    }
    setSaving(true);
    setFailure(undefined);
    try {
      draftIdRef.current ??= crypto.randomUUID();
      const id = await state.saveDraft({ ...values, name }, draftIdRef.current, baseId);
      toastManager.add({
        id: `persona-saved-${id}`,
        type: 'success',
        title: '草稿已保存',
        description: state.currentLabel ? `已存入「我的草稿」，当前对话仍使用${state.currentLabel}。` : '已存入「我的草稿」。'
      });
      router.push(`/persona?p=${id}`);
    } catch (error) {
      setFailure(describeApiError(error, aliaApiUrl));
    } finally {
      setSaving(false);
    }
  }

  const back = () => (dirty ? setLeaveTo('/persona') : router.push('/persona'));
  const title = existing ? `编辑「${existing.name}」` : '新建人格';
  const heading = fromVersion ? `为「${fromVersion.name}」编写新版本` : title;

  return (
    <>
      <MobilePageHeader onBack={previewOpen ? () => setPreviewOpen(false) : back} subtitle={previewOpen ? '未保存草稿 · 静态预览' : '保存为私人草稿'} title={previewOpen ? '草稿预览' : heading} />
      <PageColumn className="min-w-0 max-w-[65rem] wrap-anywhere max-md:gap-5 max-md:px-3 max-md:pt-4 max-md:pb-[calc(6rem+env(safe-area-inset-bottom))]">
        <Button className="-ms-2.5 self-start max-md:hidden" onClick={back} variant="ghost"><ArrowLeftIcon />返回人格</Button>
        <PageHeader
          actions={<Button form="persona-form" loading={saving} type="submit">保存草稿</Button>}
          className="max-md:hidden"
          description="保存后将生成私人草稿，发布后其他成员才能看到并选用。"
          title={heading}
        />
        {failure && <Alert variant="error"><CircleAlertIcon /><AlertTitle>保存失败</AlertTitle><AlertDescription>{failure} 已填写的内容仍保留在当前页面。</AlertDescription></Alert>}
        {stale && !failure && <Alert variant="warning"><CircleAlertIcon /><AlertTitle>暂时无法刷新草稿</AlertTitle><AlertDescription>当前内容已保留在页面上，请在恢复连接后再保存。</AlertDescription></Alert>}
        <div className="grid grid-cols-1 items-start gap-5 md:grid-cols-[minmax(0,1.55fr)_minmax(0,1fr)]">
          <Card className={`min-w-0 p-5 max-md:p-4 ${previewOpen ? 'max-md:hidden' : ''}`}>
            <Form className="flex flex-col gap-5" errors={errors} id="persona-form" onFormSubmit={() => { void save(); }}>
              <Field name="name">
                <FieldLabel>人格名称</FieldLabel>
                <Input disabled={saving} onChange={set('name')} value={values.name} />
                <FieldDescription>显示在人格列表与对话顶部。</FieldDescription>
                <FieldError />
              </Field>
              <Field name="summary">
                <FieldLabel>简介（选填）</FieldLabel>
                <Input disabled={saving} onChange={set('summary')} value={values.summary} />
                <FieldDescription className="max-md:hidden">简要说明适用场景，便于成员选择。</FieldDescription>
              </Field>
              <Field name="guidance">
                <FieldLabel>行为指引</FieldLabel>
                <Textarea className="min-h-20" disabled={saving} onChange={set('guidance')} value={values.guidance} />
                <FieldDescription>描述说话语气与处理原则（草稿可暂留空，发布前必填）。</FieldDescription>
              </Field>
              <Disclosure hint={mockEnabled ? '问候语、语音' : '问候语'} label="更多设置">
                <div className="flex flex-col gap-4 pt-2">
                  <Field name="greeting">
                    <FieldLabel>问候语（选填）</FieldLabel>
                    <Input disabled={saving} onChange={set('greeting')} value={values.greeting} />
                  </Field>
                  {mockEnabled && <Field name="voice">
                    <FieldLabel>语音（选填）</FieldLabel>
                    <Input disabled={saving} onChange={set('voice')} placeholder="沿用默认语音" value={values.voice} />
                  </Field>}
                </div>
              </Disclosure>
            </Form>
          </Card>
          <Card className={`min-w-0 gap-3 p-4 ${previewOpen ? '' : 'max-md:hidden'}`}>
            <Badge className="self-start text-muted-foreground" variant="outline">草稿预览</Badge>
            <div className="flex items-start gap-3">
              <IconTile className="max-md:hidden" icon={SmileIcon} />
              <div className="flex min-w-0 flex-col gap-0.5">
                <span className="font-medium">{values.name.trim() || '未命名人格'}</span>
                {values.summary.trim() && <span className="text-muted-foreground text-sm">{values.summary}</span>}
              </div>
            </div>
            <div className="flex flex-col gap-1.5">
              <span className="text-muted-foreground text-xs">示例提问</span>
              <p className="rounded-xl bg-muted px-3 py-2 text-sm md:self-start">{state.question}</p>
            </div>
            <Field name="example">
              <FieldLabel>示例回答（选填）</FieldLabel>
              <Textarea className="min-h-20" disabled={saving} form="persona-form" onChange={set('example')} placeholder="输入针对上方问题的示例回答…" value={values.example} />
              <FieldDescription>针对上方统一问题编写示例，方便与其他人格横向对比。</FieldDescription>
            </Field>
            <p className="text-muted-foreground text-xs">此处仅为静态排版预览，不会实际调用模型。</p>
          </Card>
        </div>
        {previewOpen && <p className="text-muted-foreground text-xs md:hidden">返回编辑不会丢失当前已填写的内容。</p>}
        <div className="fixed inset-x-0 bottom-0 z-10 flex gap-2 border-t bg-card px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:hidden">
          {!previewOpen && <Button className="flex-1" onClick={() => setPreviewOpen(true)} variant="outline">预览和示例</Button>}
          <Button className="flex-1" form="persona-form" loading={saving} type="submit">保存草稿</Button>
        </div>

        <AlertDialog onOpenChange={open => { if (!open) setLeaveTo(null); }} open={leaveTo !== null}>
          <AlertDialogPopup>
            <AlertDialogHeader>
              <AlertDialogTitle>放弃未保存的内容？</AlertDialogTitle>
              <AlertDialogDescription>现在离开将丢失刚刚填写的草稿内容。</AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button onClick={() => leaveTo && router.push(leaveTo)} variant="outline">放弃并离开</Button>
              <AlertDialogClose render={<Button />}>继续编辑</AlertDialogClose>
            </AlertDialogFooter>
          </AlertDialogPopup>
        </AlertDialog>
      </PageColumn>
    </>
  );
}
