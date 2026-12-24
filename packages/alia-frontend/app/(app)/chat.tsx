import { EmptyState } from '@/components/data/empty-state';
import { ToolConfirmationCard } from '@/components/app/tool-confirmation-card';
import { WorkspaceSidePanel } from '@/components/app/workspace-side-panel';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Icon } from '@/components/ui/icon';
import { Text } from '@/components/ui/text';
import { Textarea } from '@/components/ui/textarea';
import { authedRequest, connectConversationStream, normalizeApiPath } from '@/lib/api/client';
import {
  useApproveToolConfirmation,
  useConversationEvents,
  useConversationMessages,
  useConversations,
  useCreateConversation,
  useRejectToolConfirmation,
  useToolConfirmations,
} from '@/lib/api/hooks';
import type {
  Conversation,
  ConversationMessage,
  SendConversationMessageResponse,
  ToolConfirmation,
} from '@/lib/api/types';
import {
  indexTrustedInitiativeMessageSources,
  type InitiativeMessageSource,
} from '@/lib/chat/initiative-message';
import { useSession } from '@/lib/session/provider';
import { useTranslation } from '@/lib/session/use-translation';
import { cn } from '@/lib/utils';
import { useLocalSearchParams } from 'expo-router';
import {
  AlertCircle,
  MessageCircle,
  PanelRightOpen,
  Plus,
  RefreshCw,
  RotateCcw,
  SendHorizontal,
  Square,
} from 'lucide-react-native';
import * as React from 'react';
import {
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  useWindowDimensions,
  View,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { useSWRConfig } from 'swr';

type PendingTurnStatus = 'opening' | 'thinking' | 'streaming' | 'recovering' | 'stopped' | 'error';

type PendingTurn = {
  conversationId: string;
  turnId: string;
  userText: string;
  assistantText: string;
  status: PendingTurnStatus;
  error?: string;
};

type DisplayMessage = {
  id: string;
  role: string;
  content: string;
  pending?: boolean;
  status?: PendingTurnStatus;
  initiativeSource?: InitiativeMessageSource;
};

export default function ChatScreen() {
  const tr = useTranslation();
  const session = useSession();
  const { mutate: mutateCache } = useSWRConfig();
  const params = useLocalSearchParams<{ conversation?: string | string[] }>();
  const { width } = useWindowDimensions();
  const insets = useSafeAreaInsets();
  const desktop = width >= 900;
  const conversations = useConversations(100, 5000);
  const createConversation = useCreateConversation();
  const [selectedId, setSelectedId] = React.useState<string | null>(null);
  const [draftMode, setDraftMode] = React.useState(false);
  const [draft, setDraft] = React.useState('');
  const [mobileWorkspaceOpen, setMobileWorkspaceOpen] = React.useState(false);
  const [pending, setPending] = React.useState<PendingTurn | null>(null);
  const [pageError, setPageError] = React.useState<string | null>(null);
  const [recentConfirmationIds, setRecentConfirmationIds] = React.useState<Set<string>>(
    () => new Set()
  );
  const [workspaceRefreshToken, setWorkspaceRefreshToken] = React.useState(0);
  const messages = useConversationMessages(selectedId, 1000, pending ? 0 : 5000);
  const conversationEvents = useConversationEvents(selectedId, 500, undefined, 5000);
  const confirmations = useToolConfirmations(selectedId, undefined, 'all');
  const approveConfirmation = useApproveToolConfirmation();
  const rejectConfirmation = useRejectToolConfirmation();
  const scrollRef = React.useRef<ScrollView | null>(null);
  const activeTurnRef = React.useRef<string | null>(null);
  const activeSocketRef = React.useRef<WebSocket | null>(null);
  const abortRef = React.useRef<AbortController | null>(null);
  const confirmationBusy = approveConfirmation.isMutating || rejectConfirmation.isMutating;
  const isBusy =
    Boolean(pending && pending.status !== 'error' && pending.status !== 'stopped') ||
    confirmationBusy;
  const selectedConversation = conversations.data?.find((item) => item.id === selectedId) ?? null;
  const requestedConversationId = Array.isArray(params.conversation)
    ? params.conversation[0]
    : params.conversation;
  const chatConfirmations = React.useMemo(
    () =>
      (confirmations.data ?? []).filter(
        (confirmation) =>
          confirmation.source === 'chat' &&
          confirmation.conversation_id === selectedId &&
          (confirmation.status === 'pending' ||
            recentConfirmationIds.has(confirmation.id) ||
            (!!pending?.turnId && confirmation.turn_id === pending.turnId))
      ),
    [confirmations.data, pending?.turnId, recentConfirmationIds, selectedId]
  );

  React.useEffect(() => {
    if (!selectedId && !draftMode && conversations.data?.length) {
      setSelectedId(conversations.data[0].id);
    }
  }, [conversations.data, draftMode, selectedId]);

  React.useEffect(() => {
    if (!requestedConversationId || isBusy || !conversations.data?.length) return;
    const exists = conversations.data.some((item) => item.id === requestedConversationId);
    if (exists && selectedId !== requestedConversationId) {
      setDraftMode(false);
      setSelectedId(requestedConversationId);
      setPending(null);
      setPageError(null);
    }
  }, [conversations.data, isBusy, requestedConversationId, selectedId]);

  const initiativeSources = React.useMemo(
    () => indexTrustedInitiativeMessageSources(conversationEvents.data ?? []),
    [conversationEvents.data]
  );
  const displayMessages = React.useMemo(
    () => buildDisplayMessages(messages.data ?? [], pending, selectedId, tr, initiativeSources),
    [initiativeSources, messages.data, pending, selectedId, tr]
  );

  React.useEffect(() => {
    const timer = setTimeout(() => scrollRef.current?.scrollToEnd({ animated: true }), 30);
    return () => clearTimeout(timer);
  }, [displayMessages.length, pending?.assistantText, selectedId]);

  React.useEffect(() => {
    if (desktop) setMobileWorkspaceOpen(false);
  }, [desktop]);

  React.useEffect(
    () => () => {
      activeTurnRef.current = null;
      abortRef.current?.abort();
      activeSocketRef.current?.close();
    },
    []
  );

  function beginNewChat() {
    if (isBusy) return;
    setDraftMode(true);
    setSelectedId(null);
    setPending(null);
    setRecentConfirmationIds(new Set());
    setPageError(null);
  }

  function selectConversation(id: string) {
    if (isBusy) return;
    setDraftMode(false);
    setSelectedId(id);
    setPending(null);
    setRecentConfirmationIds(new Set());
    setPageError(null);
  }

  async function refreshAgentState(conversationId: string | null | undefined = selectedId) {
    const tasks: Array<Promise<unknown>> = [conversations.mutate(), confirmations.mutate()];
    if (conversationId && session.effectiveBaseUrl && session.accessToken) {
      const messagesPath = normalizeApiPath(`/api/v1/conversations/${conversationId}/messages`, {
        limit: 1000,
      });
      const confirmationsPath = normalizeApiPath('/api/v1/tool-confirmations', {
        conversation_id: conversationId,
        status: 'all',
      });
      const eventsPath = normalizeApiPath(`/api/v1/conversations/${conversationId}/events`, {
        limit: 500,
      });
      tasks.push(mutateCache([session.effectiveBaseUrl, session.accessToken, messagesPath]));
      tasks.push(mutateCache([session.effectiveBaseUrl, session.accessToken, confirmationsPath]));
      tasks.push(mutateCache([session.effectiveBaseUrl, session.accessToken, eventsPath]));
    } else {
      tasks.push(messages.mutate());
    }
    await Promise.all(tasks);
    setWorkspaceRefreshToken((current) => current + 1);
  }

  function rememberConfirmation(id: string) {
    setRecentConfirmationIds((current) => {
      const next = new Set(current);
      next.add(id);
      return next;
    });
  }

  async function ensureConversation(text: string) {
    if (selectedId) return selectedId;

    const created = await createConversation.trigger({
      channel_id: 'web',
      title: titleFromMessage(text, tr('chat.untitled')),
    });
    setDraftMode(false);
    setSelectedId(created.id);
    await conversations.mutate();
    return created.id;
  }

  async function sendMessage(overrideText?: string) {
    const content = (overrideText ?? draft).trim();
    if (!content || isBusy || !session.accessToken) return;

    setPageError(null);
    setDraft('');

    let conversationId: string;
    try {
      conversationId = await ensureConversation(content);
    } catch (error) {
      setPageError(errorMessage(error, tr('chat.error.generic')));
      setDraft(content);
      return;
    }

    const turnId = createTurnId();
    activeTurnRef.current = turnId;
    setPending({
      conversationId,
      turnId,
      userText: content,
      assistantText: '',
      status: 'opening',
    });

    const socketReady = openStream(conversationId, turnId);
    await socketReady;

    if (activeTurnRef.current !== turnId) return;
    setPending((current) =>
      current?.turnId === turnId ? { ...current, status: 'thinking' } : current
    );

    const controller = new AbortController();
    abortRef.current = controller;

    try {
      const response = await authedRequest<SendConversationMessageResponse>(
        session,
        `/api/v1/conversations/${conversationId}/messages`,
        {
          method: 'POST',
          signal: controller.signal,
          body: { content, stream: true, turn_id: turnId },
        }
      );

      if (activeTurnRef.current !== turnId) return;
      setPending((current) =>
        current?.turnId === turnId
          ? { ...current, assistantText: response.assistant.content, status: 'streaming' }
          : current
      );
      await refreshAgentState(conversationId);
      if (activeTurnRef.current === turnId) {
        setPending(null);
      }
    } catch (error) {
      if (activeTurnRef.current !== turnId) return;
      const aborted = isAbortError(error);
      setPending((current) =>
        current?.turnId === turnId
          ? {
              ...current,
              status: aborted ? 'stopped' : 'error',
              error: aborted ? undefined : errorMessage(error, tr('chat.error.generic')),
            }
          : current
      );
    } finally {
      if (activeTurnRef.current === turnId) {
        activeTurnRef.current = null;
      }
      abortRef.current = null;
      activeSocketRef.current?.close();
      activeSocketRef.current = null;
    }
  }

  function openStream(conversationId: string, turnId: string) {
    return new Promise<boolean>((resolve) => {
      if (!session.accessToken) {
        resolve(false);
        return;
      }

      let settled = false;
      let ended = false;
      let socket: WebSocket | null = null;
      const settle = (ready: boolean) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(ready);
      };
      const timer = setTimeout(() => settle(false), 900);

      socket = connectConversationStream({
        baseUrl: session.effectiveBaseUrl,
        token: session.accessToken,
        conversationId,
        turnId,
        onOpen: () => settle(true),
        onChunk: (chunk) => {
          if (activeTurnRef.current !== turnId) return;
          setPending((current) =>
            current?.turnId === turnId
              ? {
                  ...current,
                  assistantText: `${current.assistantText}${chunk}`,
                  status: 'streaming',
                }
              : current
          );
        },
        onEnd: () => {
          ended = true;
          if (activeTurnRef.current === turnId) {
            setPending((current) =>
              current?.turnId === turnId ? { ...current, status: 'thinking' } : current
            );
          }
          socket?.close();
        },
        onError: () => settle(false),
        onClose: () => {
          if (ended || activeTurnRef.current !== turnId) return;
          setPending((current) =>
            current?.turnId === turnId ? { ...current, status: 'recovering' } : current
          );
          void messages.mutate();
        },
      });
      activeSocketRef.current = socket;
    });
  }

  function stopTurn() {
    if (!pending) return;
    activeTurnRef.current = null;
    abortRef.current?.abort();
    abortRef.current = null;
    activeSocketRef.current?.close();
    activeSocketRef.current = null;
    setPending((current) => (current ? { ...current, status: 'stopped' } : current));
  }

  async function approveToolConfirmation(confirmation: ToolConfirmation) {
    setPageError(null);
    rememberConfirmation(confirmation.id);
    try {
      await approveConfirmation.trigger(confirmation.id);
      await refreshAgentState(confirmation.conversation_id ?? selectedId);
      setPending(null);
    } catch (error) {
      setPageError(errorMessage(error, tr('confirmations.error.approve')));
    }
  }

  async function rejectToolConfirmation(confirmation: ToolConfirmation) {
    setPageError(null);
    rememberConfirmation(confirmation.id);
    try {
      await rejectConfirmation.trigger(confirmation.id);
      await refreshAgentState(confirmation.conversation_id ?? selectedId);
      setPending(null);
    } catch (error) {
      setPageError(errorMessage(error, tr('confirmations.error.reject')));
    }
  }

  const contentBottomPadding = (desktop ? 16 : 86) + insets.bottom;

  return (
    <View className="bg-background flex-1">
      <View className="border-border border-b px-4 py-3 md:px-6">
        <View className="gap-3 md:flex-row md:items-start md:justify-between">
          <View className="min-w-0 flex-1 gap-1">
            <Text className="text-2xl font-semibold tracking-normal">{tr('chat.title')}</Text>
            <Text className="text-muted-foreground max-w-3xl text-sm leading-5">
              {tr('chat.description')}
            </Text>
          </View>
          <View className="flex-row flex-wrap gap-2">
            {!desktop ? (
              <Button
                variant="outline"
                size="sm"
                disabled={!selectedId}
                onPress={() => setMobileWorkspaceOpen((current) => !current)}>
                <Icon as={PanelRightOpen} className="size-4" />
                <Text>
                  {mobileWorkspaceOpen ? tr('workspacePanel.close') : tr('workspacePanel.open')}
                </Text>
              </Button>
            ) : null}
            <Button variant="outline" size="sm" onPress={() => refreshAgentState()}>
              <Icon as={RefreshCw} className="size-4" />
              <Text>{tr('chat.refresh')}</Text>
            </Button>
            <Button size="sm" onPress={beginNewChat} disabled={isBusy}>
              <Icon as={Plus} className="size-4" />
              <Text>{tr('chat.new')}</Text>
            </Button>
          </View>
        </View>
      </View>

      <View className={cn('flex-1', desktop ? 'flex-row' : 'flex-col')}>
        <ConversationRail
          conversations={conversations.data ?? []}
          compact={!desktop}
          loading={conversations.isLoading}
          selectedId={selectedId}
          onSelect={selectConversation}
        />

        <View className="min-w-0 flex-1">
          <View className="border-border min-h-14 border-b px-4 py-3 md:px-6">
            <View className="flex-row items-center justify-between gap-3">
              <View className="min-w-0 flex-1">
                <Text className="font-medium" numberOfLines={1}>
                  {selectedConversation?.title ?? tr('chat.untitled')}
                </Text>
                <Text className="text-muted-foreground text-xs" numberOfLines={1}>
                  {statusText(pending, tr)}
                </Text>
              </View>
              <Badge variant="secondary">
                <Text>{statusText(pending, tr)}</Text>
              </Badge>
            </View>
          </View>

          {!desktop && mobileWorkspaceOpen ? (
            <WorkspaceSidePanel
              conversationId={selectedId}
              onRequestClose={() => setMobileWorkspaceOpen(false)}
              refreshToken={workspaceRefreshToken}
              variant="inline"
            />
          ) : null}

          <ScrollView
            ref={scrollRef}
            className="flex-1"
            contentContainerStyle={[
              styles.messages,
              { paddingBottom: displayMessages.length ? 16 : contentBottomPadding },
            ]}>
            {displayMessages.length ? (
              displayMessages.map((message) => <MessageBubble key={message.id} message={message} />)
            ) : (
              <View className="flex-1 justify-center py-10">
                <EmptyState
                  icon={MessageCircle}
                  title={tr('chat.empty.title')}
                  description={tr('chat.empty.description')}
                />
              </View>
            )}
            {pending?.status === 'recovering' ? (
              <InlineNotice text={tr('chat.recovering')} />
            ) : null}
            {pending?.status === 'error' && pending.error ? (
              <InlineNotice destructive text={pending.error} />
            ) : null}
            {chatConfirmations.map((confirmation) => (
              <ToolConfirmationCard
                key={confirmation.id}
                confirmation={confirmation}
                busy={confirmationBusy}
                onApprove={() => approveToolConfirmation(confirmation)}
                onReject={() => rejectToolConfirmation(confirmation)}
              />
            ))}
          </ScrollView>

          <View
            className="border-border bg-background border-t px-4 pt-3 md:px-6"
            style={{ paddingBottom: contentBottomPadding }}>
            {pending?.status === 'error' || pending?.status === 'stopped' ? (
              <View className="mb-2 flex-row justify-end">
                <Button variant="outline" size="sm" onPress={() => sendMessage(pending.userText)}>
                  <Icon as={RotateCcw} className="size-4" />
                  <Text>{tr('chat.retry')}</Text>
                </Button>
              </View>
            ) : null}
            {pageError ? <Text className="text-destructive mb-2 text-sm">{pageError}</Text> : null}
            <View className="flex-row items-end gap-2">
              <Textarea
                value={draft}
                onChangeText={setDraft}
                editable={!isBusy}
                placeholder={tr('chat.composer.placeholder')}
                numberOfLines={Platform.OS === 'web' ? 2 : 3}
                className="max-h-32 flex-1"
              />
              {isBusy ? (
                <Button
                  accessibilityLabel={tr('chat.stop')}
                  size="icon"
                  variant="outline"
                  onPress={stopTurn}>
                  <Icon as={Square} className="size-4" />
                </Button>
              ) : (
                <Button
                  accessibilityLabel={tr('chat.send')}
                  size="icon"
                  onPress={() => sendMessage()}
                  disabled={!draft.trim()}>
                  <Icon as={SendHorizontal} className="size-4" />
                </Button>
              )}
            </View>
          </View>
        </View>
        {desktop ? (
          <WorkspaceSidePanel
            conversationId={selectedId}
            refreshToken={workspaceRefreshToken}
            variant="side"
          />
        ) : null}
      </View>
    </View>
  );
}

function ConversationRail({
  compact,
  conversations,
  loading,
  onSelect,
  selectedId,
}: {
  compact: boolean;
  conversations: Conversation[];
  loading: boolean;
  onSelect: (id: string) => void;
  selectedId: string | null;
}) {
  const tr = useTranslation();

  return (
    <View
      className={cn('border-border bg-sidebar', compact ? 'max-h-32 border-b' : 'w-72 border-r')}>
      <View className="gap-1 px-4 py-3">
        <Text className="text-sm font-medium">{tr('chat.conversations')}</Text>
        <Text className="text-muted-foreground text-xs">{tr('chat.sidebarHint')}</Text>
      </View>
      <ScrollView
        horizontal={compact}
        showsHorizontalScrollIndicator={false}
        showsVerticalScrollIndicator={false}
        contentContainerClassName={cn(compact ? 'gap-2 px-4 pb-3' : 'gap-1 px-2 pb-3')}>
        {conversations.length ? (
          conversations.map((conversation) => (
            <ConversationItem
              key={conversation.id}
              compact={compact}
              conversation={conversation}
              selected={selectedId === conversation.id}
              onPress={() => onSelect(conversation.id)}
            />
          ))
        ) : (
          <Text className="text-muted-foreground px-2 py-3 text-sm">
            {loading ? tr('common.loading') : tr('chat.emptyList')}
          </Text>
        )}
      </ScrollView>
    </View>
  );
}

function ConversationItem({
  compact,
  conversation,
  onPress,
  selected,
}: {
  compact: boolean;
  conversation: Conversation;
  onPress: () => void;
  selected: boolean;
}) {
  return (
    <Pressable
      onPress={onPress}
      className={cn(
        'rounded-md px-3 py-2',
        compact ? 'w-56' : 'w-full',
        selected ? 'bg-sidebar-accent' : 'web:hover:bg-sidebar-accent/70'
      )}>
      <Text
        className={cn('text-sm', selected ? 'font-medium' : 'text-muted-foreground')}
        numberOfLines={1}>
        {conversation.title}
      </Text>
      <Text className="text-muted-foreground text-xs" numberOfLines={1}>
        {formatDate(conversation.updated_at)}
      </Text>
    </Pressable>
  );
}

function MessageBubble({ message }: { message: DisplayMessage }) {
  const tr = useTranslation();
  const own = message.role === 'user';
  const label = own ? tr('chat.you') : tr('chat.assistant');
  const text =
    message.content ||
    (message.pending && message.status ? pendingMessageText(message.status, tr) : '');

  return (
    <View className={cn('gap-1', own ? 'items-end' : 'items-start')}>
      <View className="flex-row flex-wrap items-center gap-2 px-1">
        <Text className="text-muted-foreground text-xs">{label}</Text>
        {message.initiativeSource ? (
          <Badge variant="outline">
            <Text>{`${tr('chat.initiativeSource')} · Observation #${message.initiativeSource.eventSequence}`}</Text>
          </Badge>
        ) : null}
      </View>
      <View
        className={cn(
          'rounded-lg px-3 py-2',
          own ? 'bg-primary' : 'bg-secondary',
          message.status === 'error' ? 'border-destructive border' : null
        )}
        style={styles.messageBubble}>
        <Text className={cn('text-sm leading-5', own ? 'text-primary-foreground' : null)}>
          {text}
        </Text>
      </View>
    </View>
  );
}

function InlineNotice({ destructive, text }: { destructive?: boolean; text: string }) {
  return (
    <View className="items-center py-1">
      <View
        className={cn(
          'flex-row items-center gap-2 rounded-full px-3 py-1',
          destructive ? 'bg-destructive/10' : 'bg-secondary'
        )}>
        {destructive ? <Icon as={AlertCircle} className="text-destructive size-3.5" /> : null}
        <Text className={cn('text-xs', destructive ? 'text-destructive' : 'text-muted-foreground')}>
          {text}
        </Text>
      </View>
    </View>
  );
}

function buildDisplayMessages(
  messages: ConversationMessage[],
  pending: PendingTurn | null,
  selectedId: string | null,
  tr: (key: string) => string,
  initiativeSources: ReadonlyMap<string, InitiativeMessageSource>
): DisplayMessage[] {
  const display: DisplayMessage[] = messages.map((message) => ({
    id: message.id,
    role: message.role,
    content: message.content,
    initiativeSource:
      message.role === 'assistant' ? initiativeSources.get(message.id) : undefined,
  }));

  if (pending && pending.conversationId === selectedId) {
    display.push({
      id: `${pending.turnId}:user`,
      role: 'user',
      content: pending.userText,
      pending: true,
    });
    display.push({
      id: `${pending.turnId}:assistant`,
      role: 'assistant',
      content:
        pending.status === 'error'
          ? pending.error || tr('chat.error.generic')
          : pending.assistantText,
      pending: true,
      status: pending.status,
    });
  }

  return display;
}

function statusText(pending: PendingTurn | null, tr: (key: string) => string) {
  if (!pending) return tr('chat.status.ready');
  return tr(`chat.status.${pending.status}`);
}

function pendingMessageText(status: PendingTurnStatus, tr: (key: string) => string) {
  if (status === 'thinking') return tr('chat.draftFallback');
  return tr(`chat.status.${status}`);
}

function titleFromMessage(text: string, fallback: string) {
  const collapsed = text.replace(/\s+/g, ' ').trim();
  if (!collapsed) return fallback;
  return collapsed.length > 80 ? `${collapsed.slice(0, 77)}...` : collapsed;
}

function formatDate(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

function createTurnId() {
  const randomUUID = globalThis.crypto?.randomUUID?.bind(globalThis.crypto);
  if (randomUUID) return randomUUID();
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (char) => {
    const value = Math.floor(Math.random() * 16);
    const nibble = char === 'x' ? value : (value & 0x3) | 0x8;
    return nibble.toString(16);
  });
}

function errorMessage(error: unknown, fallback: string) {
  if (error instanceof Error && error.message) return error.message;
  return fallback;
}

function isAbortError(error: unknown) {
  return error instanceof Error && error.name === 'AbortError';
}

const styles = StyleSheet.create({
  messages: {
    flexGrow: 1,
    gap: 14,
    paddingHorizontal: 24,
    paddingTop: 18,
  },
  messageBubble: {
    maxWidth: Platform.OS === 'web' ? 720 : '88%',
  },
});
