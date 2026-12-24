'use client';

import { ArrowRightIcon, ChevronDownIcon, ChevronRightIcon, ListIcon, PlusIcon, SearchIcon } from 'lucide-react';
import Link from 'next/link';
import { usePathname, useRouter, useSearchParams } from 'next/navigation';
import { useEffect, useMemo, useRef, useState } from 'react';

import { AliaMark } from '@/components/alia/dot-field';
import { IconTile } from '@/components/alia/rows';
import { PulseButton } from '@/components/alia/pulse-button';
import { KindBadge, StopButton } from '@/components/console/action-panels';
import { MobileDrawerTrigger, MobilePageHeader } from '@/components/shell/mobile';
import { MessageParts } from '@/components/views/message-parts';
import { ConversationComposer } from '@/components/views/conversation-composer';
import { StatusBadge } from '@/components/alia/status-badge';
import { EmptyState, Steps } from '@/components/alia/steps';
import type { Step } from '@/components/alia/steps';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Dialog, DialogClose, DialogFooter, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Sheet, SheetHeader, SheetPanel, SheetPopup, SheetTitle } from '@/components/ui/sheet';
import { Skeleton } from '@/components/ui/skeleton';
import { Tabs, TabsList, TabsPanel, TabsTab } from '@/components/ui/tabs';
import { useIsMobile, useMediaQuery } from '@/hooks/use-media-query';
import { describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { createConversation, getConversation, listConversationEvents, listConversationMessages, listConversations } from '@/lib/api/generated';
import type { AgentEvent, Conversation } from '@/lib/api/generated/types.gen';
import { accessLost, actionPhase, expiryLabel, outcomeLine, progressSteps, RUNNING_PHASES, useActionDecision, useActions, useRevalidateAll, withExpiry } from '@/lib/console/actions';
import type { ActionView } from '@/lib/console/actions';
import { firstWhere, indexBy, lastWhere } from '@/lib/collections';
import { useDevice } from '@/lib/console/presence';
import { compareTime, formatClock, formatClockSeconds, formatDay, formatWhen, useNow } from '@/lib/console/time';
import { useData, useInfinite, useMutation } from '@/lib/data';
import { conversationTimeline, inspectedTurn, payloadField } from '@/lib/console/chat-timeline';
import { useActivePersonaLabel } from '@/lib/console/persona';
import { cn } from '@/lib/utils';

function channelLabel(channelId: string): string {
  return channelId.startsWith('web') ? '网页' : '语音';
}

function ConversationList({ conversations, activeId, now, inSheet = false, onSelect }: { conversations: Conversation[], activeId: string | null, now: number, inSheet?: boolean, onSelect?: () => void }) {
  const [query, setQuery] = useState('');
  const path = usePathname();
  const search = query.trim().toLowerCase();
  const filtered = conversations.filter(item => item.title.toLowerCase().includes(search));
  const today = filtered.filter(item => formatDay(item.updated_at, now) === '今日');
  const earlier = filtered.filter(item => formatDay(item.updated_at, now) !== '今日');

  const group = (label: string, items: Conversation[]) => items.length > 0 && (
    <div className="flex flex-col gap-1">
      <span className="px-2 py-1 text-faint text-xs">{label}</span>
      {items.map(item => (
        <Link
          aria-current={item.id === activeId ? 'page' : undefined}
          className={cn('flex flex-col gap-0.5 rounded-lg border border-transparent px-2.5 py-2 text-sm outline-none hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring', item.id === activeId && 'border-border bg-card shadow-xs/5')}
          href={`/conversations/${item.id}`}
          key={item.id}
          onClick={onSelect}
          replace={inSheet}
        >
          <span className="flex items-baseline justify-between gap-2">
            <span className="truncate font-medium">{item.title}</span>
            <span className="shrink-0 text-faint text-xs">{formatDay(item.updated_at, now) === '今日' ? formatClock(item.updated_at) : formatDay(item.updated_at, now)}</span>
          </span>
          <span className="text-muted-foreground text-xs">{channelLabel(item.channel_id)}</span>
        </Link>
      ))}
    </div>
  );

  return (
    <aside className={cn('flex min-h-0 flex-col gap-2.5 px-3 py-3.5', inSheet ? 'h-full' : 'w-66 shrink-0 border-e max-lg:hidden')}>
      <div className={cn('flex items-center justify-between ps-1', inSheet && 'pe-11')}>
        <h2 className="font-medium text-sm">对话</h2>
        <Button aria-label="新建对话" onClick={onSelect} render={<Link href={`${path}?new=1`} replace={inSheet} />} size="icon-sm" variant="outline"><PlusIcon /></Button>
      </div>
      <InputGroup>
        <InputGroupAddon><SearchIcon /></InputGroupAddon>
        <InputGroupInput aria-label="搜索对话" onChange={event => setQuery(event.target.value)} placeholder="搜索对话" value={query} />
      </InputGroup>
      <nav aria-label="对话列表" className="flex flex-col gap-3 overflow-y-auto">
        {group('今天', today)}
        {group('更早', earlier)}
        {filtered.length === 0 && <p className="px-2 text-muted-foreground text-sm">没有匹配的对话</p>}
      </nav>
    </aside>
  );
}

/** A request Alia raised in this conversation, shown under her message. */
function InlineAction({ view, now }: { view: ActionView, now: number }) {
  const mobile = useIsMobile();
  const decision = useActionDecision(view);
  const phase = actionPhase(view.record, now);
  const waiting = phase === 'pending';
  if (mobile && waiting && view.kind.physical && !view.stale && !decision.restriction) {
    return (
      <div className="flex flex-col gap-2 wrap-anywhere rounded-xl border border-dashed border-warning bg-card px-3 py-2.5">
        <div className="flex flex-wrap items-center gap-1.5 text-sm"><KindBadge view={view} /><Link className="font-medium hover:underline" href={`/actions/${view.id}`}>{view.title}</Link><span className="ms-auto text-warning-foreground text-xs">{expiryLabel(view.record, now)}</span></div>
        <p className="text-muted-foreground text-xs">{view.summary}</p>
        <div className="flex items-center gap-2"><span className="me-auto text-faint text-xs">单次参数有效</span>
          <Button disabled={decision.approving || decision.rejecting} loading={decision.rejecting} onClick={() => { void decision.reject(); }} size="sm" variant="outline">拒绝</Button>
          <PulseButton disabled={decision.approving || decision.rejecting} loading={decision.approving} onClick={() => { void decision.approve(); }} size="sm">批准</PulseButton>
        </div>
      </div>
    );
  }
  return (
    <div className={cn('flex items-center gap-3 wrap-anywhere rounded-xl border bg-card p-3', waiting && 'border-dashed border-warning')}>
      {!mobile && <IconTile icon={view.icon} />}
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="font-medium text-sm">{view.title}</span>
        <span className={cn('text-sm', waiting ? 'text-warning-foreground' : 'text-muted-foreground')}>
          {waiting ? [view.kind.physical ? view.kind.label : '待审批', expiryLabel(view.record, now)].filter(Boolean).join(' · ') : outcomeLine(view, phase)}
        </span>
      </div>
      <Button render={<Link href={`/actions/${view.id}`} />} size="sm" variant="outline">{waiting ? '前往审批' : (RUNNING_PHASES.has(phase) ? '查看进度' : '查看结果')}</Button>
    </div>
  );
}

const EVENT_TITLES = new Map([
  ['turn_started', '开始处理'],
  ['turn_completed', '生成回复'],
  ['turn_interrupted', '本轮中断'],
  ['route_decision', '选择处理方式'],
  ['route_execution', '执行处理方案'],
  ['cache_hit', '复用已有回复'],
  ['cache_miss', '未命中缓存'],
  ['cache_ignored', '跳过缓存'],
  ['cache_write_scheduled', '准备写入缓存'],
  ['cache_write_skipped', '跳过缓存写入'],
  ['llm_call', '请求模型'],
  ['llm_result', '模型返回结果'],
  ['tool_selection', '选择工具'],
  ['tool_result', '工具返回结果'],
  ['skill_resolved', '选择技能'],
  ['memory_capture', '处理记忆'],
  ['pipeline_error_notified', '处理出错'],
  ['post_speech_skipped', '未确认语音播放完成'],
  ['sentence_expression_checked', '检查语音表达'],
  ['appraisal', '意图评估'],
  ['plan', '执行规划'],
  ['text', '文字回复'],
  ['voice', '语音播报'],
  ['effect', '动作请求']
]);

function eventTitle(event: AgentEvent): string {
  const separator = event.event_type.indexOf('.');
  const name = separator < 0 ? event.event_type : event.event_type.slice(0, separator);
  return EVENT_TITLES.get(name) ?? event.event_type;
}

function deliveryChips(events: AgentEvent[], compact?: 'text' | 'voice') {
  const text = events.some(event => event.event_type === 'text.delivered');
  const voice = events.some(event => event.event_type === 'voice.played');
  return (
    <>
      {text && (compact !== 'voice' || !voice) && <StatusBadge tone="verified">文字已送达</StatusBadge>}
      {voice && (compact !== 'text' || !text) && <StatusBadge tone="verified">语音已播报</StatusBadge>}
    </>
  );
}

function TurnDetail({ turn, now }: { turn: ReturnType<typeof inspectedTurn>, now: number }) {
  const { events, reply, actions } = turn;
  const linked = new Map(actions.map(view => [view.id, view]));
  const steps = events.flatMap((event): Step[] => {
    const elapsed = payloadField(event, 'elapsed_ms');
    const effectId = payloadField(event, 'effect_id');
    const action = typeof effectId === 'string' ? linked.get(effectId) : undefined;
    if (action) linked.delete(action.id);
    const phase = action && actionPhase(action.record, now);
    if (action && phase && action.record.approved_at) return progressSteps(action, phase).map(step => ({ ...step, aside: step.time }));
    const waiting = phase === 'pending';
    const ref = payloadField(event, 'ref');
    const failed = event.event_type === 'turn_interrupted' || event.event_type === 'pipeline_error_notified' || payloadField(event, 'success') === false || phase === 'failed';
    return [{
      title: eventTitle(event),
      description: action && phase ? (waiting ? withExpiry(event.summary ?? action.title, action.record, now) : outcomeLine(action, phase)) : event.summary,
      reference: typeof ref === 'string' ? ref : undefined,
      state: waiting ? 'pending' : (failed ? 'failed' : 'done'),
      aside: waiting ? '待审批动作' : (typeof elapsed === 'number' ? `${(elapsed / 1000).toFixed(2)} 秒` : formatClock(event.created_at))
    }];
  });
  // Real tool events may omit effect_id. A matching request ID still links the action to its reply.
  linked.forEach(action => {
    const phase = actionPhase(action.record, now);
    if (action.record.approved_at) {
      progressSteps(action, phase).forEach(step => steps.push({ ...step, aside: step.time }));
    } else {
      steps.push({
        title: action.title,
        description: phase === 'pending' ? withExpiry(action.summary, action.record, now) : outcomeLine(action, phase),
        state: phase === 'pending' ? 'pending' : (phase === 'failed' ? 'failed' : 'done'),
        aside: phase === 'pending' ? '待审批动作' : formatClock(action.record.updated_at)
      });
    }
  });

  return (
    <Tabs className="min-w-0 gap-4 wrap-anywhere" defaultValue="trace">
      <TabsList className="w-full">
        <TabsTab value="trace">过程</TabsTab>
        <TabsTab value="events">事件</TabsTab>
        <TabsTab value="reply">回复</TabsTab>
      </TabsList>
      <TabsPanel value="trace">
        {steps.length > 0 ? <Steps steps={steps} /> : <p className="text-muted-foreground text-sm">这一轮没有记录处理过程。</p>}
      </TabsPanel>
      <TabsPanel value="events">
        {events.length === 0 && <p className="text-muted-foreground text-sm">这一轮没有可显示的事件。</p>}
        <ol className="flex flex-col gap-2 text-sm">
          {events.map(event => (
            <li className="flex items-baseline justify-between gap-3" key={event.id}>
              <span className="font-mono text-xs">{event.event_type}</span>
              <span className="shrink-0 text-faint text-xs">{formatClock(event.created_at)}</span>
            </li>
          ))}
        </ol>
      </TabsPanel>
      <TabsPanel value="reply">
        {reply ? <div className="whitespace-pre-wrap text-sm"><MessageParts message={reply} /></div> : <p className="text-muted-foreground text-sm">这组事件尚未关联到已保存的回复。</p>}
        <div className="mt-2 flex flex-wrap gap-1.5">{deliveryChips(events)}</div>
      </TabsPanel>
    </Tabs>
  );
}

function Thread({ conversation, device, now, openList }: { conversation: Conversation, device: ReturnType<typeof useDevice>, now: number, openList: () => void }) {
  const mobile = useIsMobile();
  const hasAside = useMediaQuery('xl');
  const [inspect, setInspect] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const revalidate = useRevalidateAll();
  const messages = useInfinite(listConversationMessages, (page, previous) => {
    if (page > 0 && (!previous || previous.length < 100)) return null;
    return { path: { id: conversation.id }, query: { limit: 100, tail: true, before: previous?.[0]?.id } };
  }, { refreshInterval: 10000 });
  const followTailRef = useRef(true);
  const scrollAnchorRef = useRef<{ top: number, height: number, first: string } | null>(null);
  const events = useData(listConversationEvents, { path: { id: conversation.id }, query: { limit: 5000, tail: true } }, { refreshInterval: 10000 });
  const actions = useActions();
  const persona = useActivePersonaLabel();
  usePageCrumb(conversation.title);

  const ordered = useMemo(() => (accessLost(messages.error) ? [] : [...(messages.data ?? [])].reverse().flat()), [messages.data, messages.error]);
  const related = useMemo(() => actions.views.filter(view => view.conversationId === conversation.id), [actions.views, conversation.id]);
  const timeline = useMemo(() => conversationTimeline(ordered, accessLost(events.error) ? [] : events.data ?? [], related), [related, ordered, events.data, events.error]);
  const turn = useMemo(() => inspectedTurn(timeline, selected), [timeline, selected]);
  const { latestTurn, latestReply } = timeline;
  const lastAssistant = lastWhere(ordered, message => message.role === 'assistant') ?? null;
  const sourceTurn = firstWhere(turn.actions, action => action.sourceTurn !== undefined)?.sourceTurn;
  const pendingHere = firstWhere(turn.actions, view => actionPhase(view.record, now) === 'pending');
  const traceAction = firstWhere(turn.actions, view => RUNNING_PHASES.has(actionPhase(view.record, now)));
  const canLoadEarlier = !accessLost(messages.error) && messages.data?.at(-1)?.length === 100;

  useEffect(() => {
    const scroller = scrollerRef.current;
    if (!scroller || ordered.length === 0) return;
    if (scrollAnchorRef.current && ordered[0].id !== scrollAnchorRef.current.first) {
      scroller.scrollTop = scrollAnchorRef.current.top + scroller.scrollHeight - scrollAnchorRef.current.height;
      scrollAnchorRef.current = null;
    } else if (followTailRef.current) {
      scroller.scrollTop = scroller.scrollHeight;
    }
  }, [ordered]);

  function inspectReply(id: string | null) {
    setSelected(id);
    setInspect(!hasAside);
  }

  const personaChip = persona && <Badge className="max-w-[48%] shrink-0 text-muted-foreground" render={<Link href="/persona" />} size={mobile ? 'default' : 'lg'} variant="outline"><span className="truncate">{persona}</span>{mobile && <ChevronDownIcon className="size-3" />}</Badge>;
  const path = usePathname();
  const newButton = <Button aria-label="新建对话" render={<Link href={`${path}?new=1`} />} size="icon-sm" variant="ghost"><PlusIcon /></Button>;
  const detail = (
    <>
      {events.error !== undefined && <RequestError error={events.error} onRetry={() => { void events.mutate(); }} retrying={events.isValidating} title={events.data ? '无法更新处理详情' : '无法读取处理详情'} />}
      {events.data && !accessLost(events.error) && <TurnDetail now={now} turn={turn} />}
      {!events.data && events.error === undefined && <Skeleton className="h-36" />}
    </>
  );

  return (
    <>
      <section className="flex min-w-0 flex-1 flex-col">
        {mobile && <MobilePageHeader action={newButton} leading={<MobileDrawerTrigger online={device.online} />} title={<span className="flex h-11 min-w-0 items-center gap-1.5"><button aria-label="切换对话" className="h-full min-w-11 truncate text-start" onClick={openList} type="button">{conversation.title}</button>{personaChip}</span>} />}
        <div className={cn('flex items-center justify-between gap-3 px-10 pt-7 pb-5', mobile && 'justify-center px-3 pt-2.5 pb-3.5')}>
          <div className="flex min-w-0 flex-col gap-0.5">
            {!mobile && <h1 className="flex min-w-0 items-center gap-1 font-medium text-sm"><Button aria-label="切换对话" className="lg:hidden" onClick={openList} size="icon-xs" variant="ghost"><ListIcon /></Button><span className="truncate" title={conversation.title}>{conversation.title}</span></h1>}
            <span className={cn('text-muted-foreground text-sm', mobile && 'text-faint text-xs')}>{channelLabel(conversation.channel_id)}端会话 · 开始于{formatWhen(conversation.created_at, now)}</span>
          </div>
          {!latestReply && (latestTurn.length > 0 || events.error !== undefined) && <Button className="xl:hidden" onClick={() => inspectReply(null)} size="xs" variant="ghost">最近一轮详情</Button>}
          {!mobile && personaChip}
        </div>
        <div
          aria-label="对话消息"
          className="flex min-h-0 flex-1 flex-col gap-5.5 overflow-y-auto px-10 pb-6 max-[800px]:gap-3.5 max-[800px]:px-3.5"
          onScroll={event => {
            const element = event.currentTarget;
            followTailRef.current = element.scrollHeight - element.scrollTop - element.clientHeight < 48;
          }}
          ref={scrollerRef}
        >
          {messages.error !== undefined && (
            <RequestError error={messages.error} onRetry={() => { void messages.mutate(); }} retrying={messages.isValidating} title={ordered.length ? '无法更新消息，以下是已加载的内容' : '无法读取消息'} />
          )}
          {!messages.data && messages.error === undefined && <Skeleton className="h-64" />}
          {canLoadEarlier && <Button
            className="self-center"
            disabled={messages.isValidating}
            onClick={() => {
              const scroller = scrollerRef.current;
              if (scroller && ordered[0]) scrollAnchorRef.current = { first: ordered[0].id, top: scroller.scrollTop, height: scroller.scrollHeight };
              void messages.setSize(size => size + 1);
            }}
            size="sm"
            variant="ghost"
          >加载更早的消息</Button>}
          {messages.data && !messages.error && ordered.length === 0 && <EmptyState compact title="这段对话还没有消息" />}
          {ordered.map((message) => {
            if (message.role === 'user') {
              return <div className="max-w-[min(80%,28rem)] self-end whitespace-pre-wrap wrap-anywhere rounded-2xl bg-muted px-4 py-2.5 text-[15px] leading-[26px] max-[800px]:max-w-[min(80%,17.5rem)] max-[800px]:px-3 max-[800px]:py-2" key={message.id}><MessageParts conversation={conversation} message={message} onRevoked={() => { void messages.mutate(); }} /></div>;
            }
            if (message.role !== 'assistant') return <div className="whitespace-pre-wrap wrap-anywhere text-muted-foreground text-sm" key={message.id}>{message.role === 'tool' ? '工具结果' : message.role} · <MessageParts message={message} /></div>;
            const inline = timeline.actionsByMessage.get(message.id) ?? [];
            const latest = message.id === lastAssistant?.id;
            const messageEvents = timeline.eventsByMessage.get(message.id) ?? [];
            return (
              <div className={cn('flex gap-3 rounded-2xl p-3', !mobile && (turn.reply ? turn.reply.id === message.id : latest) && 'bg-muted/72', mobile && 'p-0')} key={message.id}>
                {!mobile && <AliaMark className="size-8" />}
                <div className="flex min-w-0 flex-1 flex-col gap-2">
                  <span className="flex items-baseline gap-2 text-sm">
                    <span className="font-medium">Alia</span>
                    {!mobile && <span className="text-faint text-xs">{formatClock(message.created_at)}</span>}
                    {mobile && messageEvents.length > 0 && deliveryChips(messageEvents, latest ? 'text' : 'voice')}
                    {(messageEvents.length > 0 || inline.length > 0) && (
                      <Button
                        aria-pressed={hasAside ? turn.reply?.id === message.id : undefined}
                        className={cn('ms-auto', turn.reply?.id === message.id && 'xl:hidden')}
                        onClick={() => inspectReply(message.id)}
                        size="xs"
                        variant="ghost"
                      >
                        {message.id === latestReply?.id ? '本轮详情' : '查看详情'}<ChevronRightIcon />
                      </Button>
                    )}
                  </span>
                  <div className="whitespace-pre-wrap wrap-anywhere text-[15px] leading-[26px]"><MessageParts message={message} /></div>
                  {!mobile && messageEvents.length > 0 && <div className="flex flex-wrap gap-1.5">{deliveryChips(messageEvents)}</div>}
                  {inline.map(view => <InlineAction key={view.id} now={now} view={view} />)}
                </div>
              </div>
            );
          })}
          {timeline.unlinked.length > 0 && <section aria-label="此对话的动作" className="grid gap-2">
            <h2 className="text-muted-foreground text-xs">此对话的动作</h2>
            {timeline.unlinked.map(view => <InlineAction key={view.id} now={now} view={view} />)}
          </section>}
          {traceAction?.record.approved_at && !turn.historical && <p className="text-center text-faint text-xs">{formatClockSeconds(traceAction.record.approved_at)} 已批准动作「{traceAction.title}」</p>}
        </div>
        <div className="shrink-0 px-10 pb-6 max-[800px]:border-t max-[800px]:px-3 max-[800px]:py-2">
          {!accessLost(messages.error) && <ConversationComposer
            conversation={conversation}
            device={device}
            onSettled={async (sent) => {
              if (sent) followTailRef.current = true;
              if (sent) setSelected(null);
              await Promise.all([messages.mutate(), revalidate()]);
              if (sent) scrollerRef.current?.scrollTo({ top: scrollerRef.current.scrollHeight });
            }}
          />}
        </div>
      </section>
      <aside className="flex w-90 shrink-0 flex-col gap-3.5 overflow-y-auto border-s p-4.5 max-xl:hidden">
        <div className="flex flex-col gap-0.5">
          <h2 className="font-medium text-sm">本轮处理详情</h2>
          {turn.historical
            ? <Button className="self-start" onClick={() => setSelected(null)} size="xs" variant="ghost">返回最近一轮</Button>
            : <p className="text-muted-foreground text-sm">{sourceTurn ? `第 ${sourceTurn} 轮回复的处理过程与执行结果` : '最近一轮回复的处理过程与执行结果'}</p>}
        </div>
        {detail}
        {traceAction && <Card className="mt-auto gap-2 bg-muted p-3.5 text-sm shadow-none"><p>{outcomeLine(traceAction, actionPhase(traceAction.record, now))}</p><div><StopButton size="sm" view={traceAction} /></div></Card>}
        {!traceAction && pendingHere && (
          <Card className="mt-auto gap-2 bg-muted/72 p-3.5 text-sm shadow-none">
            <p className="text-muted-foreground">本次动作须经审批后才能执行。</p>
            <Button className="self-start" render={<Link href={`/actions/${pendingHere.id}`} />} size="sm" variant="outline">前往审批<ArrowRightIcon /></Button>
          </Card>
        )}
      </aside>
      <Sheet onOpenChange={open => { setInspect(open); if (!open) setSelected(null); }} open={inspect && !hasAside}>
        <SheetPopup closeProps={{ 'aria-label': '关闭本轮详情' }} side="bottom">
          <SheetHeader><SheetTitle>本轮处理详情</SheetTitle></SheetHeader>
          <SheetPanel>{detail}</SheetPanel>
        </SheetPopup>
      </Sheet>
    </>
  );
}

function NewConversation({ onClose, onCreated }: { onClose: () => void, onCreated: (conversation: Conversation) => void }) {
  const create = useMutation(createConversation);
  const [title, setTitle] = useState('');
  const [error, setError] = useState('');
  const pendingRef = useRef(false);
  async function submit() {
    if (pendingRef.current) return;
    pendingRef.current = true;
    try {
      const conversation = await create.trigger({ body: title.trim() ? { title: title.trim() } : {} });
      onCreated(conversation);
    } catch (error_) {
      setError(describeApiError(error_, aliaApiUrl));
    } finally {
      pendingRef.current = false;
    }
  }
  return (
    <Dialog onOpenChange={open => !open && !pendingRef.current && onClose()} open>
      <DialogPopup closeProps={{ 'aria-label': '关闭' }} render={<form onSubmit={(event) => { event.preventDefault(); void submit(); }} />}>
        <DialogHeader><DialogTitle>新建对话</DialogTitle></DialogHeader>
        <DialogPanel className="grid gap-2"><label className="text-sm" htmlFor="conversation-title">对话名称（可选）</label><Input id="conversation-title" maxLength={120} onChange={event => setTitle(event.target.value)} placeholder="新对话" value={title} />
          {error && <p className="text-destructive-foreground text-sm" role="alert">{error}</p>}
        </DialogPanel>
        <DialogFooter><DialogClose render={<Button disabled={create.isMutating} type="button" variant="outline" />}>取消</DialogClose><Button loading={create.isMutating} type="submit">创建</Button></DialogFooter>
      </DialogPopup>
    </Dialog>
  );
}

export function ConversationsView({ id }: { id?: string }) {
  const now = useNow();
  const router = useRouter();
  const path = usePathname();
  const params = useSearchParams();
  const mobile = useIsMobile();
  const device = useDevice();
  const conversations = useData(listConversations, { query: { limit: 500 } });
  const list = useMemo(() => (accessLost(conversations.error) ? [] : [...(conversations.data ?? [])].sort((a, b) => compareTime(b.updated_at, a.updated_at))), [conversations.data, conversations.error]);
  const byId = useMemo(() => indexBy(list, item => item.id), [list]);
  const listed = id ? byId.get(id) : list[0];
  const requested = useData(getConversation, id && !listed ? { path: { id } } : null);
  const active = listed ?? (accessLost(requested.error) ? undefined : requested.data);
  const showList = params.get('list') === '1';
  const openList = () => router.push(`${path}?list=1`);
  const close = () => router.replace(path);
  const source = id && !listed ? requested : conversations;
  const newButton = <Button aria-label="新建对话" render={<Link href="/conversations?new=1" />} size="icon-sm" variant="ghost"><PlusIcon /></Button>;

  return (
    <div className="flex min-h-0 flex-1">
      <ConversationList activeId={active?.id ?? null} conversations={list} now={now} />
      <div className="contents">
        {active
          ? <Thread conversation={active} device={device} key={active.id} now={now} openList={openList} />
          : (
            <section className="flex min-w-0 flex-1 flex-col">
              {mobile && <MobilePageHeader action={newButton} leading={<MobileDrawerTrigger online={device.online} />} title="对话" />}
              <div className="flex flex-1 flex-col justify-center p-6">
                {source.error !== undefined && <RequestError error={source.error} onRetry={() => { void source.mutate(); }} retrying={source.isValidating} title="无法读取对话" />}
                {!source.data && source.error === undefined && <Skeleton className="h-64" />}
                {source.data && source.error === undefined && <EmptyState action={<Button render={<Link href="/conversations?new=1" />}>新建对话</Button>} title="还没有对话" />}
              </div>
            </section>
          )}
      </div>
      <Sheet onOpenChange={open => !open && close()} open={showList}>
        <SheetPopup closeProps={{ 'aria-label': '关闭对话列表' }} side="left">
          <SheetTitle className="sr-only">对话列表</SheetTitle>
          <ConversationList activeId={active?.id ?? null} conversations={list} inSheet now={now} />
        </SheetPopup>
      </Sheet>
      {params.get('new') === '1' && <NewConversation
        onClose={close}
        onCreated={(item) => {
          void conversations.mutate([item, ...list.filter(existing => existing.id !== item.id)], { revalidate: false });
          router.replace(`/conversations/${item.id}`);
        }}
      />}
    </div>
  );
}
