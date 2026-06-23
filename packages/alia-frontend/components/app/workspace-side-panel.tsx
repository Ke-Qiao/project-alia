import { ToolConfirmationCard } from '@/components/app/tool-confirmation-card';
import { FriendlyRecord, formatFriendlyValue } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Field } from '@/components/forms/field';
import { Button } from '@/components/ui/button';
import { Icon } from '@/components/ui/icon';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { Text } from '@/components/ui/text';
import { Textarea } from '@/components/ui/textarea';
import {
  useApproveToolConfirmation,
  useConversationEvents,
  useExecuteTool,
  useRejectToolConfirmation,
  useSandboxFiles,
  useToolConfirmations,
} from '@/lib/api/hooks';
import type { AgentEvent, JsonValue, ToolConfirmation, ToolResult } from '@/lib/api/types';
import { useTranslation } from '@/lib/session/use-translation';
import { cn } from '@/lib/utils';
import {
  Activity,
  ChevronLeft,
  ChevronRight,
  Eye,
  FileText,
  Play,
  RefreshCw,
  Save,
  Terminal,
  Wrench,
  X,
} from 'lucide-react-native';
import * as React from 'react';
import { ScrollView, View } from 'react-native';

type WorkspaceSidePanelProps = {
  conversationId?: string | null;
  onRequestClose?: () => void;
  refreshToken?: number;
  variant?: 'side' | 'inline';
};

type WorkspaceTab = 'files' | 'commands' | 'tools' | 'trace';

type SandboxEntry = {
  path: string;
  kind: string;
  size: number;
};

type CommandRecord = {
  id: string;
  title: string;
  status?: string;
  stdout?: string;
  stderr?: string;
  display?: string;
};

type SandboxCommandDraft = {
  program: string;
  args: string;
  cwd: string;
};

type SandboxWriteDraft = {
  path: string;
  content: string;
  append: boolean;
};

const tabs: Array<{ id: WorkspaceTab; icon: typeof FileText; labelKey: string }> = [
  { id: 'files', icon: FileText, labelKey: 'workspacePanel.files' },
  { id: 'commands', icon: Terminal, labelKey: 'workspacePanel.commands' },
  { id: 'tools', icon: Wrench, labelKey: 'workspacePanel.tools' },
  { id: 'trace', icon: Activity, labelKey: 'workspacePanel.trace' },
];

export function WorkspaceSidePanel({
  conversationId,
  onRequestClose,
  refreshToken = 0,
  variant = 'side',
}: WorkspaceSidePanelProps) {
  const tr = useTranslation();
  const [open, setOpen] = React.useState(true);
  const [activeTab, setActiveTab] = React.useState<WorkspaceTab>('files');
  const [commandError, setCommandError] = React.useState<string | null>(null);
  const [commandResult, setCommandResult] = React.useState<ToolResult | null>(null);
  const [filePreviewError, setFilePreviewError] = React.useState<string | null>(null);
  const [filePreviewResult, setFilePreviewResult] = React.useState<ToolResult | null>(null);
  const [fileWriteError, setFileWriteError] = React.useState<string | null>(null);
  const [fileWriteResult, setFileWriteResult] = React.useState<ToolResult | null>(null);
  const events = useConversationEvents(conversationId, 500);
  const confirmations = useToolConfirmations(conversationId, undefined, 'all');
  const visible = variant === 'inline' || open;
  const side = variant === 'side';
  const sandboxFiles = useSandboxFiles(visible && activeTab === 'files');
  const executeTool = useExecuteTool();
  const approveConfirmation = useApproveToolConfirmation();
  const rejectConfirmation = useRejectToolConfirmation();

  const fileEntries = React.useMemo(() => parseSandboxEntries(sandboxFiles.data?.output), [sandboxFiles.data]);
  const sandboxPath = React.useMemo(() => parseSandboxPath(sandboxFiles.data?.output), [sandboxFiles.data]);
  const commandRecords = React.useMemo(
    () => buildCommandRecords(events.data ?? [], confirmations.data ?? []),
    [confirmations.data, events.data]
  );
  const pendingCommandConfirmations = React.useMemo(
    () =>
      (confirmations.data ?? []).filter(
        (confirmation) =>
          confirmation.tool_name === 'sandbox_run_command' && confirmation.status === 'pending'
      ),
    [confirmations.data]
  );
  const pendingWriteConfirmations = React.useMemo(
    () =>
      (confirmations.data ?? []).filter(
        (confirmation) =>
          confirmation.tool_name === 'sandbox_write_file' && confirmation.status === 'pending'
      ),
    [confirmations.data]
  );
  const toolEvents = React.useMemo(
    () => (events.data ?? []).filter((event) => event.event_type.includes('tool')),
    [events.data]
  );
  const traceEvents = events.data ?? [];
  const commandBusy =
    executeTool.isMutating || approveConfirmation.isMutating || rejectConfirmation.isMutating;
  const fileActionBusy =
    activeTab === 'files' &&
    (executeTool.isMutating || approveConfirmation.isMutating || rejectConfirmation.isMutating);
  const CloseIcon = side ? ChevronRight : X;
  const closeLabel = side ? tr('workspacePanel.collapse') : tr('workspacePanel.close');

  async function refreshWorkspaceData() {
    await Promise.all([confirmations.mutate(), events.mutate(), sandboxFiles.mutate()]);
  }

  React.useEffect(() => {
    if (!refreshToken) return;
    void refreshWorkspaceData();
  }, [refreshToken]);

  async function readSandboxFile(entry: SandboxEntry) {
    if (entry.kind !== 'file') return;
    setFilePreviewError(null);
    setFilePreviewResult(null);
    try {
      const result = await executeTool.trigger({
        tool_name: 'sandbox_read_file',
        conversation_id: conversationId ?? undefined,
        arguments: {
          path: entry.path,
          max_bytes: 65536,
        },
      });
      setFilePreviewResult(result);
    } catch (error) {
      setFilePreviewError(errorMessage(error, tr('workspacePanel.filePreviewError')));
    }
  }

  async function writeSandboxFile(draft: SandboxWriteDraft) {
    setFileWriteError(null);
    setFileWriteResult(null);
    const path = draft.path.trim();
    if (!path) {
      setFileWriteError(tr('workspacePanel.writePathRequired'));
      return;
    }
    if (!draft.content.length) {
      setFileWriteError(tr('workspacePanel.writeContentRequired'));
      return;
    }

    try {
      const result = await executeTool.trigger({
        tool_name: 'sandbox_write_file',
        conversation_id: conversationId ?? undefined,
        arguments: {
          path,
          content: draft.content,
          append: draft.append,
        },
      });
      if (!isConfirmationResult(result)) {
        setFileWriteResult(result);
      }
      await refreshWorkspaceData();
    } catch (error) {
      setFileWriteError(errorMessage(error, tr('workspacePanel.fileWriteError')));
    }
  }

  async function approveWriteConfirmation(confirmation: ToolConfirmation) {
    setFileWriteError(null);
    try {
      const response = await approveConfirmation.trigger(confirmation.id);
      setFileWriteResult(response.result ?? null);
      await refreshWorkspaceData();
    } catch (error) {
      setFileWriteError(errorMessage(error, tr('confirmations.error.approve')));
    }
  }

  async function rejectWriteConfirmation(confirmation: ToolConfirmation) {
    setFileWriteError(null);
    try {
      await rejectConfirmation.trigger(confirmation.id);
      await refreshWorkspaceData();
    } catch (error) {
      setFileWriteError(errorMessage(error, tr('confirmations.error.reject')));
    }
  }

  async function runSandboxCommand(draft: SandboxCommandDraft) {
    setCommandError(null);
    setCommandResult(null);
    const program = draft.program.trim();
    if (!program) {
      setCommandError(tr('workspacePanel.commandProgramRequired'));
      return;
    }

    let args: string[];
    try {
      args = parseCommandArgs(draft.args);
    } catch (error) {
      setCommandError(tr('workspacePanel.commandArgsInvalid'));
      return;
    }

    try {
      const result = await executeTool.trigger({
        tool_name: 'sandbox_run_command',
        conversation_id: conversationId ?? undefined,
        arguments: {
          program,
          args,
          cwd: draft.cwd.trim() || undefined,
        },
      });
      if (!isConfirmationResult(result)) {
        setCommandResult(result);
      }
      await refreshWorkspaceData();
    } catch (error) {
      setCommandError(errorMessage(error, tr('workspacePanel.commandExecuteFailed')));
    }
  }

  async function approveCommandConfirmation(confirmation: ToolConfirmation) {
    setCommandError(null);
    try {
      const response = await approveConfirmation.trigger(confirmation.id);
      setCommandResult(response.result ?? null);
      await refreshWorkspaceData();
    } catch (error) {
      setCommandError(errorMessage(error, tr('confirmations.error.approve')));
    }
  }

  async function rejectCommandConfirmation(confirmation: ToolConfirmation) {
    setCommandError(null);
    try {
      await rejectConfirmation.trigger(confirmation.id);
      await refreshWorkspaceData();
    } catch (error) {
      setCommandError(errorMessage(error, tr('confirmations.error.reject')));
    }
  }

  if (side && !open) {
    return (
      <View className="border-border bg-background w-14 border-l">
        <View className="items-center gap-2 p-2">
          <Button
            accessibilityLabel={tr('workspacePanel.expand')}
            size="icon"
            variant="ghost"
            onPress={() => setOpen(true)}>
            <Icon as={ChevronLeft} className="size-4" />
          </Button>
          <Icon as={Activity} className="text-muted-foreground size-4" />
        </View>
      </View>
    );
  }

  return (
    <View
      className={cn(
        'border-border bg-background',
        side ? 'w-96 max-w-[34vw] border-l' : 'h-96 w-full border-b'
      )}>
      <View className="border-border gap-3 border-b p-3">
        <View className="flex-row items-center justify-between gap-2">
          <View className="min-w-0 flex-1">
            <Text className="font-medium">{tr('workspacePanel.title')}</Text>
            <Text className="text-muted-foreground text-xs" numberOfLines={1}>
              {conversationId ? tr('workspacePanel.description') : tr('workspacePanel.noConversation')}
            </Text>
          </View>
          <Button
            accessibilityLabel={closeLabel}
            size="icon"
            variant="ghost"
            onPress={() => {
              if (side) {
                setOpen(false);
              } else {
                onRequestClose?.();
              }
            }}>
            <Icon as={CloseIcon} className="size-4" />
          </Button>
        </View>
        <View className="flex-row flex-wrap gap-1">
          {tabs.map((tab) => (
            <Button
              key={tab.id}
              size="sm"
              variant={activeTab === tab.id ? 'secondary' : 'ghost'}
              onPress={() => setActiveTab(tab.id)}>
              <Icon as={tab.icon} className="size-4" />
              <Text>{tr(tab.labelKey)}</Text>
            </Button>
          ))}
        </View>
      </View>

      <ScrollView className="flex-1" contentContainerClassName="gap-3 p-3">
        {activeTab === 'files' ? (
          <FilesPanel
            entries={fileEntries}
            currentPath={sandboxPath}
            loading={sandboxFiles.isLoading}
            error={sandboxFiles.error?.message}
            preview={filePreviewResult}
            previewError={filePreviewError}
            writeConfirmations={pendingWriteConfirmations}
            writeError={fileWriteError}
            writeResult={fileWriteResult}
            busy={fileActionBusy}
            onApproveWrite={approveWriteConfirmation}
            onOpenFile={readSandboxFile}
            onRejectWrite={rejectWriteConfirmation}
            onRefresh={() => sandboxFiles.mutate()}
            onWriteFile={writeSandboxFile}
          />
        ) : null}
        {activeTab === 'commands' ? (
          <CommandsPanel
            busy={commandBusy}
            confirmations={pendingCommandConfirmations}
            error={commandError}
            records={commandRecords}
            result={commandResult}
            onApprove={approveCommandConfirmation}
            onReject={rejectCommandConfirmation}
            onRun={runSandboxCommand}
          />
        ) : null}
        {activeTab === 'tools' ? (
          <ToolEventsPanel events={toolEvents} confirmations={confirmations.data ?? []} />
        ) : null}
        {activeTab === 'trace' ? <TracePanel events={traceEvents} loading={events.isLoading} /> : null}
      </ScrollView>
    </View>
  );
}

function FilesPanel({
  currentPath,
  entries,
  error,
  loading,
  preview,
  previewError,
  writeConfirmations,
  writeError,
  writeResult,
  busy,
  onApproveWrite,
  onOpenFile,
  onRejectWrite,
  onRefresh,
  onWriteFile,
}: {
  currentPath: string;
  entries: SandboxEntry[];
  error?: string;
  loading: boolean;
  preview?: ToolResult | null;
  previewError?: string | null;
  writeConfirmations: ToolConfirmation[];
  writeError?: string | null;
  writeResult?: ToolResult | null;
  busy: boolean;
  onApproveWrite: (confirmation: ToolConfirmation) => void;
  onOpenFile: (entry: SandboxEntry) => void;
  onRejectWrite: (confirmation: ToolConfirmation) => void;
  onRefresh: () => void;
  onWriteFile: (draft: SandboxWriteDraft) => void;
}) {
  const tr = useTranslation();
  return (
    <View className="gap-3">
      <View className="border-border gap-2 rounded-md border p-3">
        <View className="flex-row items-center justify-between gap-2">
          <Text className="text-sm font-medium">{tr('workspacePanel.activeWorkspace')}</Text>
          <StatusBadge status="active" />
        </View>
        <Text className="text-muted-foreground text-xs">
          {tr('workspacePanel.currentPath')}: {currentPath}
        </Text>
      </View>
      <FileWriteForm
        busy={busy}
        confirmations={writeConfirmations}
        error={writeError}
        result={writeResult}
        onApprove={onApproveWrite}
        onReject={onRejectWrite}
        onWrite={onWriteFile}
      />
      {preview ? <FilePreviewCard result={preview} /> : null}
      {previewError ? <Text className="text-destructive text-sm">{previewError}</Text> : null}
      <View className="flex-row items-center justify-between gap-2">
        <Text className="text-sm font-medium">{tr('workspacePanel.files')}</Text>
        <Button size="sm" variant="outline" onPress={onRefresh}>
          <Icon as={RefreshCw} className="size-4" />
          <Text>{tr('common.refresh')}</Text>
        </Button>
      </View>
      {error ? <Text className="text-destructive text-sm">{error}</Text> : null}
      {!entries.length ? (
        <Text className="text-muted-foreground text-sm">
          {loading ? tr('common.loading') : tr('workspacePanel.emptyFiles')}
        </Text>
      ) : (
        entries.map((entry) => (
          <View key={`${entry.kind}:${entry.path}`} className="border-border rounded-md border p-2">
            <View className="flex-row items-center justify-between gap-2">
              <Text className="min-w-0 flex-1 text-sm" numberOfLines={1}>
                {entry.path}
              </Text>
              <View className="flex-row items-center gap-2">
                <StatusBadge status={entry.kind} />
                {entry.kind === 'file' ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={busy}
                    onPress={() => onOpenFile(entry)}>
                    <Icon as={Eye} className="size-4" />
                    <Text>
                      {busy ? tr('workspacePanel.openingFile') : tr('workspacePanel.openFile')}
                    </Text>
                  </Button>
                ) : null}
              </View>
            </View>
            <Text className="text-muted-foreground text-xs">{entry.size} B</Text>
          </View>
        ))
      )}
    </View>
  );
}

function FileWriteForm({
  busy,
  confirmations,
  error,
  result,
  onApprove,
  onReject,
  onWrite,
}: {
  busy: boolean;
  confirmations: ToolConfirmation[];
  error?: string | null;
  result?: ToolResult | null;
  onApprove: (confirmation: ToolConfirmation) => void;
  onReject: (confirmation: ToolConfirmation) => void;
  onWrite: (draft: SandboxWriteDraft) => void;
}) {
  const tr = useTranslation();
  const [draft, setDraft] = React.useState<SandboxWriteDraft>({
    path: '',
    content: '',
    append: false,
  });

  return (
    <View className="border-border gap-3 rounded-md border p-3">
      <View className="gap-1">
        <Text className="text-sm font-medium">{tr('workspacePanel.writeFile')}</Text>
        <Text className="text-muted-foreground text-xs leading-4">
          {tr('workspacePanel.writeFileDescription')}
        </Text>
      </View>
      <Field label={tr('workspacePanel.filePath')}>
        <Input
          autoCapitalize="none"
          autoCorrect={false}
          value={draft.path}
          onChangeText={(path) => setDraft((current) => ({ ...current, path }))}
          placeholder="notes/today.txt"
        />
      </Field>
      <Field label={tr('workspacePanel.fileContent')}>
        <Textarea
          autoCapitalize="none"
          autoCorrect={false}
          className="min-h-28 font-mono"
          value={draft.content}
          onChangeText={(content) => setDraft((current) => ({ ...current, content }))}
        />
      </Field>
      <View className="flex-row items-center justify-between gap-3">
        <View className="min-w-0 flex-1">
          <Text className="text-sm font-medium">{tr('workspacePanel.appendFile')}</Text>
          <Text className="text-muted-foreground text-xs leading-4">
            {tr('workspacePanel.appendFileDescription')}
          </Text>
        </View>
        <Switch
          checked={draft.append}
          disabled={busy}
          onCheckedChange={(append) => setDraft((current) => ({ ...current, append }))}
        />
      </View>
      <Button disabled={busy || !draft.path.trim() || !draft.content.length} onPress={() => onWrite(draft)}>
        <Icon as={Save} className="size-4" />
        <Text>{busy ? tr('workspacePanel.writeRequesting') : tr('workspacePanel.writeRequest')}</Text>
      </Button>
      {error ? <Text className="text-destructive text-sm">{error}</Text> : null}
      {confirmations.length ? (
        <View className="gap-3">
          <Text className="text-sm font-medium">{tr('confirmations.pendingTitle')}</Text>
          {confirmations.map((confirmation) => (
            <ToolConfirmationCard
              key={confirmation.id}
              confirmation={confirmation}
              result={confirmation.result ? result : null}
              busy={busy}
              onApprove={() => onApprove(confirmation)}
              onReject={() => onReject(confirmation)}
            />
          ))}
        </View>
      ) : null}
      {result ? <FileWriteResultCard result={result} /> : null}
    </View>
  );
}

function FilePreviewCard({ result }: { result: ToolResult }) {
  const tr = useTranslation();
  const output = jsonObject(result.output);
  const path = stringValue(output?.path) ?? tr('workspacePanel.filePreview');
  const text = stringValue(output?.text) ?? '';
  const bytesRead = numberValue(output?.bytes_read);
  const truncated = output?.truncated === true;

  return (
    <View className="border-border gap-2 rounded-md border p-3">
      <View className="flex-row items-start justify-between gap-2">
        <View className="min-w-0 flex-1">
          <Text className="text-sm font-medium">{tr('workspacePanel.filePreview')}</Text>
          <Text className="text-muted-foreground text-xs" numberOfLines={1}>
            {path}
          </Text>
        </View>
        <StatusBadge status={truncated ? 'truncated' : 'read'} />
      </View>
      {bytesRead !== undefined ? (
        <Text className="text-muted-foreground text-xs">
          {tr('workspacePanel.bytesRead')}: {bytesRead} B
        </Text>
      ) : null}
      <CodeBlock title={tr('workspacePanel.fileContent')} text={text} />
    </View>
  );
}

function FileWriteResultCard({ result }: { result: ToolResult }) {
  const tr = useTranslation();
  const output = jsonObject(result.output);
  const path = stringValue(output?.path);
  const bytesWritten = numberValue(output?.bytes_written);

  return (
    <View className="border-border gap-2 rounded-md border p-3">
      <View className="flex-row items-start justify-between gap-2">
        <View className="min-w-0 flex-1">
          <Text className="text-sm font-medium">{tr('workspacePanel.fileWriteResult')}</Text>
          {path ? (
            <Text className="text-muted-foreground text-xs" numberOfLines={1}>
              {path}
            </Text>
          ) : null}
        </View>
        <StatusBadge status={result.success ? 'success' : 'failed'} />
      </View>
      {bytesWritten !== undefined ? (
        <Text className="text-muted-foreground text-xs">
          {tr('workspacePanel.bytesWritten')}: {bytesWritten} B
        </Text>
      ) : null}
      {result.display ? <Text className="text-sm leading-5">{result.display}</Text> : null}
    </View>
  );
}

function CommandsPanel({
  busy,
  confirmations,
  error,
  records,
  result,
  onApprove,
  onReject,
  onRun,
}: {
  busy: boolean;
  confirmations: ToolConfirmation[];
  error?: string | null;
  records: CommandRecord[];
  result?: ToolResult | null;
  onApprove: (confirmation: ToolConfirmation) => void;
  onReject: (confirmation: ToolConfirmation) => void;
  onRun: (draft: SandboxCommandDraft) => void;
}) {
  const tr = useTranslation();
  const [draft, setDraft] = React.useState<SandboxCommandDraft>({
    program: '',
    args: '',
    cwd: '',
  });

  function submit() {
    onRun(draft);
  }

  return (
    <View className="gap-3">
      <View className="border-border gap-3 rounded-md border p-3">
        <View className="gap-1">
          <Text className="text-sm font-medium">{tr('workspacePanel.commandRunner')}</Text>
          <Text className="text-muted-foreground text-xs leading-4">
            {tr('workspacePanel.commandRunnerDescription')}
          </Text>
        </View>
        <Field label={tr('workspacePanel.commandProgram')}>
          <Input
            autoCapitalize="none"
            autoCorrect={false}
            value={draft.program}
            onChangeText={(program) => setDraft((current) => ({ ...current, program }))}
            placeholder="ls"
          />
        </Field>
        <Field label={tr('workspacePanel.commandArgs')}>
          <Input
            autoCapitalize="none"
            autoCorrect={false}
            value={draft.args}
            onChangeText={(args) => setDraft((current) => ({ ...current, args }))}
            placeholder="-la notes"
          />
        </Field>
        <Field label={tr('workspacePanel.commandCwd')}>
          <Input
            autoCapitalize="none"
            autoCorrect={false}
            value={draft.cwd}
            onChangeText={(cwd) => setDraft((current) => ({ ...current, cwd }))}
            placeholder="."
          />
        </Field>
        <Button disabled={busy || !draft.program.trim()} onPress={submit}>
          <Icon as={Play} className="size-4" />
          <Text>{busy ? tr('workspacePanel.commandSubmitting') : tr('workspacePanel.commandSubmit')}</Text>
        </Button>
        {error ? <Text className="text-destructive text-sm">{error}</Text> : null}
      </View>

      {confirmations.length ? (
        <View className="gap-3">
          <Text className="text-sm font-medium">{tr('confirmations.pendingTitle')}</Text>
          {confirmations.map((confirmation) => (
            <ToolConfirmationCard
              key={confirmation.id}
              confirmation={confirmation}
              result={confirmation.result ? result : null}
              busy={busy}
              onApprove={() => onApprove(confirmation)}
              onReject={() => onReject(confirmation)}
            />
          ))}
        </View>
      ) : null}

      {result ? <CommandResultCard result={result} /> : null}

      {!records.length ? (
        <Text className="text-muted-foreground text-sm">{tr('workspacePanel.emptyCommands')}</Text>
      ) : (
        records.map((record) => (
          <View key={record.id} className="border-border gap-2 rounded-md border p-3">
            <View className="flex-row items-start justify-between gap-2">
              <Text className="min-w-0 flex-1 text-sm font-medium" numberOfLines={1}>
                {record.title}
              </Text>
              {record.status ? <StatusBadge status={record.status} /> : null}
            </View>
            {record.display ? <Text className="text-muted-foreground text-xs">{record.display}</Text> : null}
            {record.stdout ? <CodeBlock title={tr('workspacePanel.stdout')} text={record.stdout} /> : null}
            {record.stderr ? <CodeBlock title={tr('workspacePanel.stderr')} text={record.stderr} destructive /> : null}
          </View>
        ))
      )}
    </View>
  );
}

function CommandResultCard({ result }: { result: ToolResult }) {
  const tr = useTranslation();
  const output = jsonObject(result.output);
  const stdout = stringValue(output?.stdout);
  const stderr = stringValue(output?.stderr);

  return (
    <View className="border-border gap-2 rounded-md border p-3">
      <View className="flex-row items-start justify-between gap-2">
        <Text className="min-w-0 flex-1 text-sm font-medium" numberOfLines={1}>
          {tr('workspacePanel.commandResult')}
        </Text>
        <StatusBadge status={result.success ? 'success' : 'failed'} />
      </View>
      {result.display ? <Text className="text-muted-foreground text-xs">{result.display}</Text> : null}
      {stdout ? <CodeBlock title={tr('workspacePanel.stdout')} text={stdout} /> : null}
      {stderr ? <CodeBlock title={tr('workspacePanel.stderr')} text={stderr} destructive /> : null}
      {!stdout && !stderr ? <FriendlyRecord value={result.output} empty={tr('tools.result.empty')} /> : null}
    </View>
  );
}

function ToolEventsPanel({
  confirmations,
  events,
}: {
  confirmations: ToolConfirmation[];
  events: AgentEvent[];
}) {
  const tr = useTranslation();
  if (!events.length && !confirmations.length) {
    return <Text className="text-muted-foreground text-sm">{tr('workspacePanel.emptyTools')}</Text>;
  }
  return (
    <View className="gap-3">
      {confirmations.map((confirmation) => (
        <View key={confirmation.id} className="border-border gap-2 rounded-md border p-3">
          <View className="flex-row items-start justify-between gap-2">
            <Text className="min-w-0 flex-1 text-sm font-medium" numberOfLines={1}>
              {confirmation.tool_name}
            </Text>
            <StatusBadge status={confirmation.status} />
          </View>
          <FriendlyRecord value={confirmation.arguments} empty={tr('confirmations.noArguments')} />
        </View>
      ))}
      {events.map((event) => (
        <TraceEventRow key={event.id} event={event} />
      ))}
    </View>
  );
}

function TracePanel({ events, loading }: { events: AgentEvent[]; loading: boolean }) {
  const tr = useTranslation();
  if (!events.length) {
    return (
      <Text className="text-muted-foreground text-sm">
        {loading ? tr('common.loading') : tr('workspacePanel.emptyTrace')}
      </Text>
    );
  }
  return (
    <View className="gap-2">
      {events.map((event) => (
        <TraceEventRow key={event.id} event={event} />
      ))}
    </View>
  );
}

function TraceEventRow({ event }: { event: AgentEvent }) {
  return (
    <View className="border-border gap-2 rounded-md border p-3">
      <View className="flex-row items-start justify-between gap-2">
        <View className="min-w-0 flex-1">
          <Text className="text-sm font-medium" numberOfLines={1}>
            {event.sequence}. {event.event_type}
          </Text>
          {event.summary ? (
            <Text className="text-muted-foreground text-xs" numberOfLines={2}>
              {event.summary}
            </Text>
          ) : null}
        </View>
        <StatusBadge status={event.actor} />
      </View>
      <FriendlyRecord value={event.payload} empty="" />
    </View>
  );
}

function CodeBlock({ destructive, text, title }: { destructive?: boolean; text: string; title: string }) {
  return (
    <View className={cn('gap-1 rounded-md p-2', destructive ? 'bg-destructive/10' : 'bg-muted/60')}>
      <Text className={cn('text-xs font-medium', destructive ? 'text-destructive' : 'text-muted-foreground')}>
        {title}
      </Text>
      <Text className="font-mono text-xs leading-4">{text.trim() || '-'}</Text>
    </View>
  );
}

function parseSandboxEntries(output: JsonValue | undefined): SandboxEntry[] {
  const object = jsonObject(output);
  const entries = object?.entries;
  if (!Array.isArray(entries)) return [];
  return entries
    .map((entry) => {
      const item = jsonObject(entry);
      if (!item || typeof item.path !== 'string') return null;
      return {
        path: item.path,
        kind: typeof item.kind === 'string' ? item.kind : 'file',
        size: typeof item.size === 'number' ? item.size : 0,
      };
    })
    .filter((entry): entry is SandboxEntry => Boolean(entry));
}

function parseSandboxPath(output: JsonValue | undefined) {
  return stringValue(jsonObject(output)?.path) ?? '.';
}

function buildCommandRecords(events: AgentEvent[], confirmations: ToolConfirmation[]): CommandRecord[] {
  const records: CommandRecord[] = [];
  for (const confirmation of confirmations) {
    if (confirmation.tool_name !== 'sandbox_run_command') continue;
    const result = jsonObject(confirmation.result);
    const output = jsonObject(result?.output);
    records.push({
      id: confirmation.id,
      title: commandTitle(confirmation.arguments),
      status: confirmation.status,
      stdout: stringValue(output?.stdout),
      stderr: stringValue(output?.stderr),
      display: stringValue(result?.display),
    });
  }
  for (const event of events) {
    const payload = jsonObject(event.payload);
    if (event.event_type !== 'tool_result' || payload?.tool !== 'sandbox_run_command') continue;
    const output = jsonObject(payload.output);
    records.push({
      id: event.id,
      title: commandTitle(output ?? payload),
      status: payload.success === true ? 'success' : 'failed',
      stdout: stringValue(output?.stdout),
      stderr: stringValue(output?.stderr),
      display: stringValue(payload.display),
    });
  }
  return records;
}

function commandTitle(value: JsonValue | undefined) {
  const object = jsonObject(value);
  const program = stringValue(object?.program) ?? 'command';
  const args = Array.isArray(object?.args)
    ? object.args.map((arg) => formatFriendlyValue(arg)).join(' ')
    : '';
  return args ? `${program} ${args}` : program;
}

function parseCommandArgs(input: string): string[] {
  const value = input.trim();
  if (!value) return [];

  const args: string[] = [];
  let current = '';
  let quote: '"' | "'" | null = null;
  let escaping = false;

  for (const char of value) {
    if (escaping) {
      current += char;
      escaping = false;
      continue;
    }
    if (char === '\\') {
      escaping = true;
      continue;
    }
    if (quote) {
      if (char === quote) {
        quote = null;
      } else {
        current += char;
      }
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (/\s/.test(char)) {
      if (current) {
        args.push(current);
        current = '';
      }
      continue;
    }
    current += char;
  }

  if (escaping) current += '\\';
  if (quote) throw new Error('unfinished quote');
  if (current) args.push(current);
  return args;
}

function isConfirmationResult(result: ToolResult) {
  const output = jsonObject(result.output);
  return output?.requires_confirmation === true && typeof output.confirmation_id === 'string';
}

function errorMessage(error: unknown, fallback: string) {
  if (error instanceof Error && error.message) return error.message;
  return fallback;
}

function jsonObject(value: JsonValue | undefined): Record<string, JsonValue> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, JsonValue>)
    : null;
}

function stringValue(value: JsonValue | undefined) {
  return typeof value === 'string' ? value : undefined;
}

function numberValue(value: JsonValue | undefined) {
  return typeof value === 'number' ? value : undefined;
}
