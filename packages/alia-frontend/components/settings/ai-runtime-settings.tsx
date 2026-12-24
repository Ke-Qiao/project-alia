import { Page } from '@/components/app/page';
import { FriendlyRecord, StatBadges } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Field } from '@/components/forms/field';
import {
  settingsSectionDescription,
  settingsSectionTitle,
  type SettingsSection,
} from '@/components/settings/settings-model';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Input } from '@/components/ui/input';
import { Separator } from '@/components/ui/separator';
import { Switch } from '@/components/ui/switch';
import { Text } from '@/components/ui/text';
import { usePatchSettings, useSettings } from '@/lib/api/hooks';
import type { SettingEntry, SettingsResponse, SettingsUpdateResponse } from '@/lib/api/types';
import { useTranslation } from '@/lib/session/use-translation';
import {
  Brain,
  Clock,
  Database,
  Gauge,
  KeyRound,
  MessageCircle,
  type LucideIcon,
  Mic,
  RotateCcw,
  Save,
  Settings2,
  Sparkles,
  Volume2,
  Zap,
} from 'lucide-react-native';
import * as React from 'react';
import { View } from 'react-native';

type Drafts = Record<string, string>;
type PatchValues = Record<string, unknown>;

type ModelRole = {
  role: string;
  title: string;
  description: string;
  badge: string;
};

type LatencyToggle = {
  key: string;
  title: string;
  description: string;
  impact: 'faster' | 'medium' | 'high' | 'background';
};

type RuntimePreset = {
  id: string;
  title: string;
  description: string;
  icon: LucideIcon;
  values: PatchValues;
  badges: string[];
};

const MODEL_ROLES: ModelRole[] = [
  {
    role: 'major',
    title: 'Main answer model',
    description: 'Primary model for normal assistant replies.',
    badge: 'core path',
  },
  {
    role: 'minor',
    title: 'Routing model',
    description: 'Smaller model for routing and lightweight decisions.',
    badge: 'routing',
  },
  {
    role: 'transcript_correction',
    title: 'Transcript correction',
    description: 'Optional LLM pass after STT and before intent routing.',
    badge: 'adds latency',
  },
  {
    role: 'memory_capture',
    title: 'Memory capture',
    description: 'Optional model for durable memory extraction.',
    badge: 'background',
  },
  {
    role: 'sentence_expression',
    title: 'Sentence expression',
    description: 'Optional model for sentence-level speech expression.',
    badge: 'adds latency',
  },
  {
    role: 'affect_inference',
    title: 'Affect inference',
    description:
      'Optional dedicated model for structured semantic affect evidence; falls back to the minor role when unset.',
    badge: 'semantic evidence',
  },
  {
    role: 'initiative_opening',
    title: 'Proactive opening',
    description:
      'Optional dedicated model for generating grounded proactive conversation openings.',
    badge: 'initiative',
  },
];

const FAST_PRESET: PatchValues = {
  'core.policies.conversation.streaming_enabled': true,
  'core.policies.transcript_correction.enabled': false,
  'core.policies.transcript_correction.apply_to_stt': false,
  'core.policies.expression.sentence_llm.enabled': false,
  'core.policies.expression.auto_motion_enabled': false,
  'core.policies.memory.capture_mode': 'explicit_tool_only',
  'core.policies.memory.consolidation_enabled': false,
  'core.policies.tools.llm_candidate_filter_enabled': false,
  'core.policies.cache.semantic_match_enabled': false,
};

const BALANCED_PRESET: PatchValues = {
  'core.policies.conversation.streaming_enabled': true,
  'core.policies.transcript_correction.enabled': false,
  'core.policies.transcript_correction.apply_to_stt': false,
  'core.policies.affect.enabled': true,
  'core.policies.regulation.enabled': true,
  'core.policies.expression.enabled': true,
  'core.policies.expression.auto_motion_enabled': true,
  'core.policies.expression.sentence_llm.enabled': false,
  'core.policies.memory.enabled': true,
  'core.policies.memory.capture_mode': 'explicit_tool_only',
  'core.policies.memory.consolidation_enabled': true,
  'core.policies.tools.llm_candidate_filter_enabled': false,
  'core.policies.cache.semantic_match_enabled': true,
};

const RICH_PRESET: PatchValues = {
  'core.policies.conversation.streaming_enabled': true,
  'core.policies.transcript_correction.enabled': true,
  'core.policies.transcript_correction.apply_to_stt': true,
  'core.policies.affect.enabled': true,
  'core.policies.regulation.enabled': true,
  'core.policies.expression.enabled': true,
  'core.policies.expression.auto_motion_enabled': true,
  'core.policies.expression.sentence_llm.enabled': true,
  'core.policies.memory.enabled': true,
  'core.policies.memory.capture_mode': 'llm_selected',
  'core.policies.memory.consolidation_enabled': true,
  'core.policies.tools.llm_candidate_filter_enabled': true,
  'core.policies.cache.semantic_match_enabled': true,
};

const RUNTIME_PRESETS: RuntimePreset[] = [
  {
    id: 'fast',
    title: 'Fast response',
    description: 'Prioritizes short speech-to-speech turns and keeps optional model passes off.',
    icon: Zap,
    values: FAST_PRESET,
    badges: ['lowest delay', 'streaming'],
  },
  {
    id: 'balanced',
    title: 'Balanced companion',
    description: 'Keeps emotional expression and memory available while avoiding extra per-turn LLM stages.',
    icon: Gauge,
    values: BALANCED_PRESET,
    badges: ['daily default', 'expressive'],
  },
  {
    id: 'rich',
    title: 'Full emotional mode',
    description: 'Enables richer correction, memory, and expression planning for maximum companion behavior.',
    icon: Sparkles,
    values: RICH_PRESET,
    badges: ['most capable', 'higher delay'],
  },
];

const LATENCY_TOGGLES: LatencyToggle[] = [
  {
    key: 'core.policies.conversation.streaming_enabled',
    title: 'Streaming response',
    description: 'Improves perceived response time when the selected providers can stream.',
    impact: 'faster',
  },
  {
    key: 'core.policies.transcript_correction.enabled',
    title: 'STT transcript correction',
    description: 'Adds an LLM correction stage before the assistant starts reasoning.',
    impact: 'high',
  },
  {
    key: 'core.policies.transcript_correction.apply_to_stt',
    title: 'Use corrected STT text',
    description: 'Keeps routing and memory aligned with the correction result.',
    impact: 'medium',
  },
  {
    key: 'core.policies.expression.sentence_llm.enabled',
    title: 'Sentence expression LLM',
    description: 'Adds sentence-level style judgement before TTS phrasing.',
    impact: 'high',
  },
  {
    key: 'core.policies.expression.enabled',
    title: 'Expression runtime',
    description: 'Plans tone, style, and multimodal expression for each reply.',
    impact: 'medium',
  },
  {
    key: 'core.policies.affect.enabled',
    title: 'Affect runtime',
    description: 'Maintains short-term affect and relationship signals.',
    impact: 'medium',
  },
  {
    key: 'core.policies.regulation.enabled',
    title: 'Expression regulation',
    description: 'Clamps emotional output into a safer expressed stance.',
    impact: 'medium',
  },
  {
    key: 'core.policies.expression.auto_motion_enabled',
    title: 'Automatic motion',
    description: 'Allows expression plans to include body or head actions.',
    impact: 'medium',
  },
  {
    key: 'core.policies.tools.llm_candidate_filter_enabled',
    title: 'LLM tool filter',
    description: 'Uses a model to narrow tool candidates before final reasoning.',
    impact: 'high',
  },
];

const MEMORY_EMBEDDING_TOGGLES: LatencyToggle[] = [
  {
    key: 'core.policies.memory.enabled',
    title: 'Memory retrieval',
    description: 'Allows saved personal context to be retrieved for assistant replies.',
    impact: 'background',
  },
  {
    key: 'core.policies.cache.semantic_match_enabled',
    title: 'Semantic cache lookup',
    description: 'Checks semantic similarity before returning cached answers.',
    impact: 'background',
  },
];

const PROVIDER_FIELDS = ['api_key', 'base_url', 'api_family', 'version', 'health_probe_enabled'];
const LANGUAGE_CHOICES = [
  { value: 'zh', label: '中文' },
  { value: 'en', label: 'English' },
  { value: 'ja', label: '日本語' },
];

const SETTING_LABELS: Record<string, string> = {
  'core.llm.roles.affect_inference': 'Affect inference profile',
  'core.llm.roles.initiative_opening': 'Proactive opening profile',
  'core.llm.roles.embedding': 'Embedding profile',
  'core.profiles.llm.embedding.provider': 'Embedding provider',
  'core.profiles.llm.embedding.model': 'Embedding model',
  'core.profiles.llm.embedding.dimensions': 'Embedding dimensions',
  'core.profiles.llm.local_embedding.provider': 'Local embedding provider',
  'core.profiles.llm.local_embedding.model': 'Local embedding model',
  'core.profiles.llm.local_embedding.dimensions': 'Local embedding dimensions',
  'core.providers.llm.local_embedding.base_url': 'Local embedding base URL',
  'core.providers.llm.local_embedding.api_key': 'Local embedding API key',
  'core.providers.llm.local_embedding.api_family': 'Local embedding API family',
  'core.policies.memory.active_embedding_profile': 'Memory vector profile',
  'core.providers.whisper_cpp.endpoint': 'STT endpoint',
  'core.providers.whisper_cpp.language': 'STT language',
  'core.providers.whisper_cpp.request_timeout_sec': 'STT timeout',
  'core.providers.gpt_sovits.endpoint': 'TTS endpoint',
  'core.providers.gpt_sovits.request_timeout_sec': 'TTS request timeout',
  'core.providers.gpt_sovits.stream_idle_timeout_sec': 'TTS stream idle timeout',
  'core.profiles.voice.default.model_name': 'Voice model',
  'core.profiles.voice.default.reference_voice': 'Reference voice',
  'core.profiles.voice.default.language': 'Voice language',
  'core.profiles.voice.default.provider_specific.prompt_language': 'Reference prompt language',
};

const SETTING_HINTS: Record<string, string> = {
  'core.llm.roles.affect_inference':
    'Optional live role for low-temperature semantic affect extraction. Leave blank to reuse the minor profile.',
  'core.llm.roles.initiative_opening':
    'Optional live role for proactive opening generation. Leave blank to reuse the minor profile.',
  'core.llm.roles.embedding': 'Named LLM profile used for memory vectors and semantic cache embeddings.',
  'core.profiles.llm.embedding.provider': 'Use openai for cloud or OpenAI-compatible embedding APIs.',
  'core.profiles.llm.embedding.model': 'Embedding model name exposed by the selected provider.',
  'core.profiles.llm.embedding.dimensions': 'Vector dimensions written by the embedding model.',
  'core.profiles.llm.local_embedding.provider':
    'Dedicated local provider so embedding does not share the chat model endpoint.',
  'core.profiles.llm.local_embedding.model': 'Model name exposed by the local embedding server.',
  'core.profiles.llm.local_embedding.dimensions': 'Use 768 for LM Studio Nomic or 1024 for Qwen embedding.',
  'core.providers.llm.local_embedding.base_url': 'OpenAI-compatible local embedding API endpoint.',
  'core.providers.llm.local_embedding.api_key': 'Optional for local or private-network embedding servers.',
  'core.providers.llm.local_embedding.api_family': 'Ignored by embeddings; kept for provider compatibility.',
  'core.policies.memory.active_embedding_profile':
    'Storage profile for memory vectors. Keep this aligned with model and dimensions.',
  'core.providers.whisper_cpp.endpoint': 'Local or LAN Whisper.cpp service used before assistant reasoning.',
  'core.providers.whisper_cpp.language': 'Recognition language hint. Leave automatic only if your STT service supports it.',
  'core.providers.whisper_cpp.request_timeout_sec': 'Upper bound for one STT request before the turn is considered failed.',
  'core.providers.gpt_sovits.endpoint': 'GPT-SoVITS service used after the assistant reply is generated.',
  'core.providers.gpt_sovits.request_timeout_sec': 'Maximum time allowed for one TTS synthesis request.',
  'core.providers.gpt_sovits.stream_idle_timeout_sec': 'How long a streaming voice response may wait between audio chunks.',
  'core.profiles.voice.default.model_name': 'Default speaker model used by the voice provider.',
  'core.profiles.voice.default.reference_voice': 'Reference audio or voice id used for the assistant voice.',
  'core.profiles.voice.default.language': 'Default language sent to the voice provider.',
  'core.profiles.voice.default.provider_specific.prompt_language':
    'Language of the reference prompt used by the voice provider.',
};

export function AiRuntimeSettings({ section }: { section: SettingsSection }) {
  const tr = useTranslation();
  const settings = useSettings('core');
  const patch = usePatchSettings();
  const entries = settings.data ?? {};
  const [drafts, setDrafts] = React.useState<Drafts>({});
  const draftVersions = React.useRef<Record<string, number>>({});
  const [localError, setLocalError] = React.useState<string | null>(null);
  const [selectedProviderId, setSelectedProviderId] = React.useState('');
  const [selectedRoleId, setSelectedRoleId] = React.useState('major');

  const providerIds = React.useMemo(() => collectLlmProviderIds(entries), [entries]);
  const assignedProviderIds = React.useMemo(
    () => collectAssignedProviderIds(entries, drafts),
    [drafts, entries]
  );
  const availableModelRoles = React.useMemo(
    () => MODEL_ROLES.filter((role) => Boolean(entries[`core.llm.roles.${role.role}`])),
    [entries]
  );
  const primaryProviderId = providerForRole(entries, drafts, 'major');
  const runtimeSummary = React.useMemo(
    () => summarizeRuntime(entries, drafts, providerIds),
    [drafts, entries, providerIds]
  );
  const changedKeys = React.useMemo(
    () => Object.keys(drafts).filter((key) => Boolean(entries[key])),
    [drafts, entries]
  );

  React.useEffect(() => {
    if (!providerIds.length) {
      if (selectedProviderId) setSelectedProviderId('');
      return;
    }
    if (!providerIds.includes(selectedProviderId)) {
      setSelectedProviderId(
        primaryProviderId && providerIds.includes(primaryProviderId)
          ? primaryProviderId
          : providerIds[0]
      );
    }
  }, [primaryProviderId, providerIds, selectedProviderId]);

  React.useEffect(() => {
    if (
      availableModelRoles.length &&
      !availableModelRoles.some((role) => role.role === selectedRoleId)
    ) {
      setSelectedRoleId(availableModelRoles[0].role);
    }
  }, [availableModelRoles, selectedRoleId]);

  async function applyDrafts() {
    const submittedVersions = new Map(
      changedKeys.map((key) => [key, draftVersions.current[key] ?? 0])
    );
    const result = await applyValues(
      Object.fromEntries(
        changedKeys.map((key) => [key, parseSettingValue(drafts[key], entries[key])])
      )
    );
    if (!result?.success) return;
    const changed = new Set(result.changed);
    const accepted = new Set([
      ...result.applied,
      ...result.requires_restart.filter((key) => changed.has(key)),
    ]);
    setDrafts((current) => {
      let next = current;
      for (const key of changedKeys) {
        if (
          !accepted.has(key) ||
          current[key] !== drafts[key] ||
          (draftVersions.current[key] ?? 0) !== submittedVersions.get(key)
        ) {
          continue;
        }
        if (next === current) next = { ...current };
        delete next[key];
      }
      return next;
    });
  }

  async function applyValues(values: PatchValues) {
    setLocalError(null);
    const body = filterExistingSettings(values, entries);
    if (!Object.keys(body).length) {
      setLocalError('No matching runtime settings were returned by the server.');
      return;
    }
    let result: SettingsUpdateResponse;
    try {
      result = await patch.trigger(body);
    } catch (error) {
      setLocalError(error instanceof Error ? error.message : 'Unable to apply runtime settings.');
      return;
    }

    const rejection = result.success
      ? null
      : result.errors.join('\n') || 'The server did not apply these runtime settings.';
    if (rejection) setLocalError(rejection);
    try {
      await settings.mutate();
    } catch (error) {
      const outcome =
        rejection ??
        (result.changed.length
          ? 'Runtime settings were saved.'
          : 'The server accepted the settings request.');
      const reason = error instanceof Error ? error.message : 'Refresh failed.';
      setLocalError(`${outcome}\nUnable to refresh current runtime settings: ${reason}`);
    }
    return result;
  }

  function updateDraft(key: string, value: string) {
    // Even changing back to the submitted text is a newer edit that must survive settlement.
    draftVersions.current[key] = (draftVersions.current[key] ?? 0) + 1;
    setLocalError(null);
    setDrafts((current) => ({ ...current, [key]: value }));
  }

  return (
    <Page
      title={settingsSectionTitle(section, tr)}
      description={settingsSectionDescription(section, tr)}
      actions={
        <Button disabled={!changedKeys.length || patch.isMutating} onPress={applyDrafts}>
          <Icon as={Save} className="size-4" />
          <Text>{patch.isMutating ? 'Applying...' : `Apply ${changedKeys.length || ''}`}</Text>
        </Button>
      }>
      <Card>
        <CardHeader>
          <View className="gap-3 sm:flex-row sm:items-start sm:justify-between">
            <View className="min-w-0 flex-1 gap-1">
              <View className="flex-row items-center gap-2">
                <Icon as={Gauge} className="size-5" />
                <CardTitle>Response mode</CardTitle>
              </View>
              <CardDescription>
                Choose how much intelligence Alia spends inside one speech-to-speech turn.
              </CardDescription>
            </View>
            <View className="flex-row flex-wrap gap-2">
              <StatusBadge status={`${changedKeys.length} pending`} />
              <StatusBadge status={runtimeSummary.streamingEnabled ? 'streaming' : 'non-streaming'} />
            </View>
          </View>
        </CardHeader>
        <CardContent className="gap-5">
          <View className="gap-3 sm:flex-row">
            <SummaryMetric
              icon={MessageCircle}
              label="Model roles"
              value={runtimeSummary.configuredRoles}
              detail={`${MODEL_ROLES.length} expected`}
            />
            <SummaryMetric
              icon={KeyRound}
              label="Providers"
              value={runtimeSummary.providerCount}
              detail="LLM API targets"
            />
            <SummaryMetric
              icon={Clock}
              label="Extra LLM stages"
              value={runtimeSummary.highLatencyEnabled}
              detail="enabled now"
            />
          </View>

          <View className="gap-3">
            {RUNTIME_PRESETS.map((preset) => (
              <RuntimePresetCard
                key={preset.id}
                preset={preset}
                entries={entries}
                drafts={drafts}
                disabled={patch.isMutating}
                onApply={() => applyValues(preset.values)}
              />
            ))}
          </View>

          <View className="flex-row flex-wrap gap-2">
            <Button variant="ghost" onPress={() => setDrafts({})} disabled={!changedKeys.length}>
              <Icon as={RotateCcw} className="size-4" />
              <Text>Discard drafts</Text>
            </Button>
          </View>

          {patch.data ? <ApplySummary result={patch.data} /> : null}
          {localError || settings.error || patch.error ? (
            <Text className="text-destructive text-sm">
              {localError ?? (settings.error ?? patch.error)?.message}
            </Text>
          ) : null}
        </CardContent>
      </Card>

      <EmbeddingSettingsPanel
        entries={entries}
        drafts={drafts}
        disabled={patch.isMutating}
        onApplyValues={applyValues}
        onDraftChange={updateDraft}
      />

      <Card>
        <CardHeader>
          <View className="flex-row items-center gap-2">
            <Icon as={KeyRound} className="size-5" />
            <CardTitle>Model access</CardTitle>
          </View>
          <CardDescription>
            Provider API keys are configured once, then assigned to each assistant role.
          </CardDescription>
        </CardHeader>
        <CardContent className="gap-5">
          <View className="border-border bg-muted/30 gap-2 rounded-md border p-3">
            <View className="flex-row flex-wrap items-center gap-2">
              <Text className="font-medium">Runtime apply boundary</Text>
              <StatusBadge status="active adapters can apply live" />
              <StatusBadge status="provider routing applies live" />
            </View>
            <Text className="text-muted-foreground text-sm leading-5">
              API keys, endpoints, model parameters, chat role profiles, and chat profile providers
              apply without restarting the server. Requests already in flight finish on their old
              adapter; the next request uses the newly selected provider. Settings still marked
              restart needed keep their existing restart boundary.
            </Text>
          </View>
          <SettingGroup title="Provider credentials" icon={KeyRound}>
            <View className="gap-4">
              {providerIds.length ? (
                <>
                  <Text className="text-muted-foreground text-sm leading-5">
                    Choose a provider to edit its connection details. This selector does not route
                    requests; use Role routing below to choose the profile and provider.
                  </Text>
                  <View className="flex-row flex-wrap gap-2">
                    {providerIds.map((providerId) => (
                      <Button
                        key={providerId}
                        size="sm"
                        variant={selectedProviderId === providerId ? 'default' : 'outline'}
                        onPress={() => setSelectedProviderId(providerId)}>
                        <Text>
                          {providerId}
                          {assignedProviderIds.has(providerId) ? ' · assigned' : ''}
                        </Text>
                      </Button>
                    ))}
                  </View>
                  {selectedProviderId ? (
                    <ProviderCredentialsPanel
                      providerId={selectedProviderId}
                      assigned={assignedProviderIds.has(selectedProviderId)}
                      entries={entries}
                      drafts={drafts}
                      onDraftChange={updateDraft}
                    />
                  ) : null}
                </>
              ) : (
                <Text className="text-muted-foreground text-sm">
                  No LLM providers were returned by the server settings endpoint.
                </Text>
              )}
            </View>
          </SettingGroup>
          <Separator />
          <SettingGroup title="Role routing" icon={Brain}>
            <View className="gap-4">
              <View className="flex-row flex-wrap gap-2">
                {availableModelRoles.map((role) => (
                  <Button
                    key={role.role}
                    size="sm"
                    variant={selectedRoleId === role.role ? 'default' : 'outline'}
                    onPress={() => setSelectedRoleId(role.role)}>
                    <Text>{role.title}</Text>
                  </Button>
                ))}
              </View>
              {availableModelRoles
                .filter((role) => role.role === selectedRoleId)
                .map((role) => (
                  <ModelRolePanel
                    key={role.role}
                    role={role}
                    entries={entries}
                    drafts={drafts}
                    onDraftChange={updateDraft}
                  />
                ))}
            </View>
          </SettingGroup>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <View className="flex-row items-center gap-2">
            <Icon as={Mic} className="size-5" />
            <CardTitle>Voice pipeline</CardTitle>
          </View>
          <CardDescription>
            The services that wrap the assistant turn: speech recognition before reasoning and voice synthesis after it.
          </CardDescription>
        </CardHeader>
        <CardContent className="gap-5">
          <SettingGroup title="Speech to text" icon={Mic}>
            <FieldGrid>
              <SettingTextField
                settingKey="core.providers.whisper_cpp.endpoint"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingLanguageChoice
                settingKey="core.providers.whisper_cpp.language"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingTextField
                settingKey="core.providers.whisper_cpp.request_timeout_sec"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
            </FieldGrid>
          </SettingGroup>
          <Separator />
          <SettingGroup title="Text to speech" icon={Volume2}>
            <FieldGrid>
              <SettingTextField
                settingKey="core.providers.gpt_sovits.endpoint"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingTextField
                settingKey="core.providers.gpt_sovits.request_timeout_sec"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingTextField
                settingKey="core.providers.gpt_sovits.stream_idle_timeout_sec"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingTextField
                settingKey="core.profiles.voice.default.model_name"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingTextField
                settingKey="core.profiles.voice.default.reference_voice"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingLanguageChoice
                settingKey="core.profiles.voice.default.language"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
              <SettingLanguageChoice
                settingKey="core.profiles.voice.default.provider_specific.prompt_language"
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
            </FieldGrid>
          </SettingGroup>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <View className="flex-row items-center gap-2">
            <Icon as={Settings2} className="size-5" />
            <CardTitle>Response experience</CardTitle>
          </View>
          <CardDescription>
            Fine-grained controls for emotional behavior, memory work, correction, and cache lookups.
          </CardDescription>
        </CardHeader>
        <CardContent className="gap-4">
          <SettingChoiceRow
            settingKey="core.policies.memory.capture_mode"
            title="Memory capture mode"
            description="llm_selected can add model work after turns; explicit_tool_only is faster."
            options={['none', 'explicit_tool_only', 'llm_selected']}
            entries={entries}
            drafts={drafts}
            onDraftChange={updateDraft}
          />
          <Separator />
          <View className="gap-3">
            {LATENCY_TOGGLES.map((item) => (
              <SettingToggleRow
                key={item.key}
                item={item}
                entries={entries}
                drafts={drafts}
                onDraftChange={updateDraft}
              />
            ))}
          </View>
        </CardContent>
      </Card>

      {settings.isLoading ? (
        <Text className="text-muted-foreground text-sm">Loading AI runtime settings...</Text>
      ) : null}
    </Page>
  );
}

function SummaryMetric({
  detail,
  icon,
  label,
  value,
}: {
  label: string;
  value: string | number;
  detail: string;
  icon: LucideIcon;
}) {
  return (
    <View className="border-border bg-muted/30 min-w-0 flex-1 gap-2 rounded-md border p-3">
      <View className="flex-row items-center gap-2">
        <Icon as={icon} className="text-muted-foreground size-4" />
        <Text className="text-muted-foreground text-xs font-medium uppercase">{label}</Text>
      </View>
      <View className="gap-0.5">
        <Text className="text-xl font-semibold">{String(value)}</Text>
        <Text className="text-muted-foreground text-xs">{detail}</Text>
      </View>
    </View>
  );
}

function RuntimePresetCard({
  disabled,
  drafts,
  entries,
  onApply,
  preset,
}: {
  preset: RuntimePreset;
  entries: SettingsResponse;
  drafts: Drafts;
  disabled: boolean;
  onApply: () => void;
}) {
  const match = presetAlignment(preset.values, entries, drafts);

  return (
    <View className="border-border gap-3 rounded-md border p-4 sm:flex-row sm:items-center sm:justify-between">
      <View className="min-w-0 flex-1 gap-2">
        <View className="flex-row flex-wrap items-center gap-2">
          <Icon as={preset.icon} className="size-4" />
          <Text className="font-medium">{preset.title}</Text>
          <StatusBadge status={match} />
        </View>
        <Text className="text-muted-foreground text-sm leading-5">{preset.description}</Text>
        <View className="flex-row flex-wrap gap-2">
          {preset.badges.map((badge) => (
            <StatusBadge key={badge} status={badge} />
          ))}
        </View>
      </View>
      <Button variant="outline" disabled={disabled} onPress={onApply}>
        <Icon as={preset.icon} className="size-4" />
        <Text>Use preset</Text>
      </Button>
    </View>
  );
}

function ProviderCredentialsPanel({
  assigned,
  drafts,
  entries,
  onDraftChange,
  providerId,
}: {
  providerId: string;
  assigned: boolean;
  entries: SettingsResponse;
  drafts: Drafts;
  onDraftChange: (key: string, value: string) => void;
}) {
  const typeKey = `core.providers.llm.${providerId}.type`;
  const providerType = settingText(entries[typeKey], drafts[typeKey]) || providerId;
  const fieldKeys = PROVIDER_FIELDS.map((field) => `core.providers.llm.${providerId}.${field}`).filter(
    (key) => Boolean(entries[key])
  );

  if (!fieldKeys.length) return null;

  return (
    <View className="border-border gap-4 rounded-md border p-4">
      <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
        <View className="min-w-0 flex-1 gap-1">
          <View className="flex-row flex-wrap items-center gap-2">
            <Text className="font-medium">{providerId}</Text>
            <StatusBadge status={providerType} />
            <StatusBadge status={assigned ? 'assigned to a role' : 'not assigned'} />
          </View>
          <Text className="text-muted-foreground text-sm leading-5">
            Endpoint, API key, and provider-specific compatibility settings.
          </Text>
        </View>
        <Icon as={KeyRound} className="text-muted-foreground size-5" />
      </View>
      <FieldGrid>
        {fieldKeys.map((key) => (
          <SettingTextField
            key={key}
            settingKey={key}
            entries={entries}
            drafts={drafts}
            onDraftChange={onDraftChange}
          />
        ))}
      </FieldGrid>
    </View>
  );
}

function ModelRolePanel({
  drafts,
  entries,
  onDraftChange,
  role,
}: {
  role: ModelRole;
  entries: SettingsResponse;
  drafts: Drafts;
  onDraftChange: (key: string, value: string) => void;
}) {
  const roleKey = `core.llm.roles.${role.role}`;
  const roleEntry = entries[roleKey];
  if (!roleEntry) return null;

  const profileId = settingText(roleEntry, drafts[roleKey]).trim();
  const providerKey = profileId ? `core.profiles.llm.${profileId}.provider` : '';
  const providerEntry = providerKey ? entries[providerKey] : undefined;
  const providerId = providerEntry ? settingText(providerEntry, drafts[providerKey]).trim() : '';

  return (
    <View className="border-border gap-4 rounded-md border p-4">
      <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
        <View className="min-w-0 flex-1 gap-1">
          <Text className="font-medium">{role.title}</Text>
          <Text className="text-muted-foreground text-sm leading-5">{role.description}</Text>
        </View>
        <View className="flex-row flex-wrap gap-2">
          <StatusBadge status={role.badge} />
          {providerId ? <StatusBadge status={providerId} /> : null}
        </View>
      </View>
      <FieldGrid>
        <SettingTextField
          settingKey={roleKey}
          entries={entries}
          drafts={drafts}
          onDraftChange={onDraftChange}
        />
        {providerKey ? (
          <SettingTextField
            settingKey={providerKey}
            entries={entries}
            drafts={drafts}
            onDraftChange={onDraftChange}
          />
        ) : null}
        {profileId ? (
          <SettingTextField
            settingKey={`core.profiles.llm.${profileId}.model`}
            entries={entries}
            drafts={drafts}
            onDraftChange={onDraftChange}
          />
        ) : null}
        {profileId ? (
          <SettingTextField
            settingKey={`core.profiles.llm.${profileId}.temperature`}
            entries={entries}
            drafts={drafts}
            onDraftChange={onDraftChange}
          />
        ) : null}
        {profileId ? (
          <SettingTextField
            settingKey={`core.profiles.llm.${profileId}.max_output_tokens`}
            entries={entries}
            drafts={drafts}
            onDraftChange={onDraftChange}
          />
        ) : null}
      </FieldGrid>
    </View>
  );
}

function EmbeddingSettingsPanel({
  disabled,
  drafts,
  entries,
  onApplyValues,
  onDraftChange,
}: {
  entries: SettingsResponse;
  drafts: Drafts;
  disabled: boolean;
  onDraftChange: (key: string, value: string) => void;
  onApplyValues: (values: PatchValues) => void;
}) {
  const roleKey = 'core.llm.roles.embedding';
  const roleEntry = entries[roleKey];
  if (!roleEntry) return null;

  const profileId = settingText(roleEntry, drafts[roleKey]).trim();
  const providerKey = profileId ? `core.profiles.llm.${profileId}.provider` : '';
  const providerEntry = providerKey ? entries[providerKey] : undefined;
  const providerId = providerEntry ? settingText(providerEntry, drafts[providerKey]).trim() : '';
  const dimensionKey = profileId ? `core.profiles.llm.${profileId}.dimensions` : '';
  const dimensions = dimensionKey ? settingText(entries[dimensionKey], drafts[dimensionKey]) : '';
  const providerAccessKeys = providerId
    ? ['api_key', 'base_url', 'api_family']
        .map((field) => `core.providers.llm.${providerId}.${field}`)
        .filter((key) => Boolean(entries[key]))
    : [];

  return (
    <Card>
      <CardHeader>
        <View className="gap-3 sm:flex-row sm:items-start sm:justify-between">
          <View className="min-w-0 flex-1 gap-1">
            <View className="flex-row items-center gap-2">
              <Icon as={Database} className="size-5" />
              <CardTitle>Memory embedding</CardTitle>
            </View>
            <CardDescription>
              Configure the vector model used by memory retrieval and semantic cache lookup.
            </CardDescription>
          </View>
          <View className="flex-row flex-wrap gap-2">
            {profileId ? <StatusBadge status={profileId} /> : null}
            {providerId ? <StatusBadge status={providerId} /> : null}
            {dimensions ? <StatusBadge status={`${dimensions} dims`} /> : null}
          </View>
        </View>
      </CardHeader>
      <CardContent className="gap-5">
        <SettingGroup title="Embedding model" icon={Database}>
          <FieldGrid>
            <SettingTextField
              settingKey={roleKey}
              entries={entries}
              drafts={drafts}
              onDraftChange={onDraftChange}
            />
            {providerKey ? (
              <SettingTextField
                settingKey={providerKey}
                entries={entries}
                drafts={drafts}
                onDraftChange={onDraftChange}
              />
            ) : null}
            {profileId ? (
              <SettingTextField
                settingKey={`core.profiles.llm.${profileId}.model`}
                entries={entries}
                drafts={drafts}
                onDraftChange={onDraftChange}
              />
            ) : null}
            {dimensionKey ? (
              <SettingTextField
                settingKey={dimensionKey}
                entries={entries}
                drafts={drafts}
                onDraftChange={onDraftChange}
              />
            ) : null}
          </FieldGrid>
        </SettingGroup>

        {providerAccessKeys.length ? (
          <>
            <Separator />
            <SettingGroup title="Provider access" icon={KeyRound}>
              <FieldGrid>
                {providerAccessKeys.map((key) => (
                  <SettingTextField
                    key={key}
                    settingKey={key}
                    entries={entries}
                    drafts={drafts}
                    onDraftChange={onDraftChange}
                  />
                ))}
              </FieldGrid>
            </SettingGroup>
          </>
        ) : null}

        <Separator />
        <SettingGroup title="Memory retrieval" icon={Brain}>
          <FieldGrid>
            <SettingTextField
              settingKey="core.policies.memory.active_embedding_profile"
              entries={entries}
              drafts={drafts}
              onDraftChange={onDraftChange}
            />
          </FieldGrid>
          <View className="gap-3">
            {MEMORY_EMBEDDING_TOGGLES.map((item) => (
              <SettingToggleRow
                key={item.key}
                item={item}
                entries={entries}
                drafts={drafts}
                onDraftChange={onDraftChange}
              />
            ))}
          </View>
        </SettingGroup>

        <View className="flex-row flex-wrap gap-2">
          <Button
            variant="outline"
            disabled={disabled}
            onPress={() =>
              onApplyValues({
                'core.llm.roles.embedding': 'local_embedding',
                'core.profiles.llm.local_embedding.provider': 'local_embedding',
                'core.profiles.llm.local_embedding.model': 'text-embedding-nomic-embed-text-v1.5',
                'core.profiles.llm.local_embedding.dimensions': 768,
                'core.providers.llm.local_embedding.base_url': 'http://127.0.0.1:1234/v1',
                'core.policies.memory.active_embedding_profile': 'generic.embedding.768.cosine.v1',
                'core.policies.memory.enabled': true,
                'core.policies.cache.semantic_match_enabled': false,
              })
            }>
            <Icon as={Database} className="size-4" />
            <Text>Use local embedding</Text>
          </Button>
          <Button
            variant="outline"
            disabled={disabled}
            onPress={() =>
              onApplyValues({
                'core.llm.roles.embedding': 'embedding',
                'core.profiles.llm.embedding.provider': 'openai',
                'core.profiles.llm.embedding.model': 'text-embedding-3-small',
                'core.profiles.llm.embedding.dimensions': 1536,
                'core.policies.memory.active_embedding_profile':
                  'openai.text-embedding-3-small.1536.cosine.v1',
                'core.policies.memory.enabled': true,
                'core.policies.cache.semantic_match_enabled': true,
              })
            }>
            <Icon as={KeyRound} className="size-4" />
            <Text>Use cloud embedding</Text>
          </Button>
        </View>
      </CardContent>
    </Card>
  );
}

function SettingGroup({
  children,
  icon,
  title,
}: {
  title: string;
  icon: LucideIcon;
  children: React.ReactNode;
}) {
  return (
    <View className="gap-3">
      <View className="flex-row items-center gap-2">
        <Icon as={icon} className="text-muted-foreground size-4" />
        <Text className="font-medium">{title}</Text>
      </View>
      {children}
    </View>
  );
}

function FieldGrid({ children }: { children: React.ReactNode }) {
  return <View className="gap-3">{children}</View>;
}

function SettingTextField({
  drafts,
  entries,
  onDraftChange,
  settingKey,
}: {
  settingKey: string;
  entries: SettingsResponse;
  drafts: Drafts;
  onDraftChange: (key: string, value: string) => void;
}) {
  const entry = entries[settingKey];
  if (!entry) return null;

  const schema = entry.schema;
  const secret = schema?.secret;
  const current = settingText(entry, drafts[settingKey]);
  const displayValue = secret && drafts[settingKey] === undefined && current ? '********' : current;
  const edited = drafts[settingKey] !== undefined;
  const options = schema?.options ?? [];
  const label = SETTING_LABELS[settingKey] ?? schema?.label ?? friendlySettingName(settingKey);
  const description =
    SETTING_HINTS[settingKey] ?? schema?.description ?? friendlySettingPath(settingKey);

  if (options.length) {
    return (
      <Field label={label} description={description}>
        <View className="gap-2">
          <View className="flex-row flex-wrap gap-2">
            {options.map((option) => (
              <Button
                key={option || '__none__'}
                size="sm"
                variant={current === option ? 'default' : 'outline'}
                onPress={() => onDraftChange(settingKey, option)}>
                <Text>{option || 'Use fallback'}</Text>
              </Button>
            ))}
          </View>
          <SettingFieldBadges edited={edited} entry={entry} />
        </View>
      </Field>
    );
  }

  if (typeof entry.value === 'boolean') {
    const checked = (drafts[settingKey] ?? String(entry.value)) === 'true';
    return (
      <Field label={label} description={description}>
        <View className="gap-2">
          <View className="border-border flex-row items-center justify-between gap-4 rounded-md border p-3">
            <Text className="font-medium">{checked ? 'Enabled' : 'Disabled'}</Text>
            <Switch
              checked={checked}
              onCheckedChange={(value) => onDraftChange(settingKey, String(value))}
            />
          </View>
          <SettingFieldBadges edited={edited} entry={entry} />
        </View>
      </Field>
    );
  }

  return (
    <Field label={label} description={description}>
      <View className="gap-2">
        <Input
          value={displayValue}
          secureTextEntry={secret}
          keyboardType={typeof entry.value === 'number' ? 'numeric' : 'default'}
          placeholder={secret ? 'Paste a new key' : undefined}
          onFocus={() => {
            if (secret && drafts[settingKey] === undefined) onDraftChange(settingKey, '');
          }}
          onChangeText={(value) => onDraftChange(settingKey, value)}
        />
        <SettingFieldBadges edited={edited} entry={entry} />
      </View>
    </Field>
  );
}

function SettingFieldBadges({ edited, entry }: { edited: boolean; entry: SettingEntry }) {
  return (
    <View className="flex-row flex-wrap gap-2">
      {edited ? <StatusBadge status="edited" /> : null}
      <StatusBadge status={entry.schema?.requires_restart ? 'restart needed' : 'live eligible'} />
      {entry.schema?.secret ? <StatusBadge status="secret" /> : null}
    </View>
  );
}

function SettingLanguageChoice({
  drafts,
  entries,
  onDraftChange,
  settingKey,
}: {
  settingKey: string;
  entries: SettingsResponse;
  drafts: Drafts;
  onDraftChange: (key: string, value: string) => void;
}) {
  const entry = entries[settingKey];
  if (!entry) return null;

  const selected = settingText(entry, drafts[settingKey]);
  const edited = drafts[settingKey] !== undefined;
  const knownValue = LANGUAGE_CHOICES.some((choice) => choice.value === selected);

  return (
    <Field
      label={SETTING_LABELS[settingKey] ?? entry.schema?.label ?? friendlySettingName(settingKey)}
      description={SETTING_HINTS[settingKey] ?? entry.schema?.description ?? friendlySettingPath(settingKey)}>
      <View className="gap-2">
        <View className="flex-row flex-wrap gap-2">
          {LANGUAGE_CHOICES.map((choice) => (
            <Button
              key={choice.value}
              size="sm"
              variant={selected === choice.value ? 'default' : 'outline'}
              onPress={() => onDraftChange(settingKey, choice.value)}>
              <Text>{choice.label}</Text>
            </Button>
          ))}
        </View>
        <View className="flex-row flex-wrap gap-2">
          {edited ? <StatusBadge status="edited" /> : null}
          {!knownValue && selected ? <StatusBadge status={`current: ${selected}`} /> : null}
          <StatusBadge status={entry.schema?.requires_restart ? 'restart needed' : 'live'} />
        </View>
      </View>
    </Field>
  );
}

function SettingToggleRow({
  drafts,
  entries,
  item,
  onDraftChange,
}: {
  item: LatencyToggle;
  entries: SettingsResponse;
  drafts: Drafts;
  onDraftChange: (key: string, value: string) => void;
}) {
  const entry = entries[item.key];
  if (!entry || typeof entry.value !== 'boolean') return null;

  const checked = (drafts[item.key] ?? String(entry.value)) === 'true';
  const edited = drafts[item.key] !== undefined;

  return (
    <View className="border-border gap-3 rounded-md border p-3 sm:flex-row sm:items-center sm:justify-between">
      <View className="min-w-0 flex-1 gap-1">
        <View className="flex-row flex-wrap items-center gap-2">
          <Text className="font-medium">{item.title}</Text>
          <StatusBadge status={latencyImpactLabel(item.impact)} />
          {edited ? <StatusBadge status="edited" /> : null}
          <StatusBadge status={entry.schema?.requires_restart ? 'restart needed' : 'live'} />
        </View>
        <Text className="text-muted-foreground text-sm leading-5">{item.description}</Text>
      </View>
      <Switch checked={checked} onCheckedChange={(value) => onDraftChange(item.key, String(value))} />
    </View>
  );
}

function SettingChoiceRow({
  description,
  drafts,
  entries,
  onDraftChange,
  options,
  settingKey,
  title,
}: {
  settingKey: string;
  title: string;
  description: string;
  options: string[];
  entries: SettingsResponse;
  drafts: Drafts;
  onDraftChange: (key: string, value: string) => void;
}) {
  const entry = entries[settingKey];
  if (!entry) return null;

  const selected = settingText(entry, drafts[settingKey]);
  const edited = drafts[settingKey] !== undefined;

  return (
    <View className="gap-3">
      <View className="gap-1">
        <View className="flex-row flex-wrap items-center gap-2">
          <Text className="font-medium">{title}</Text>
          {edited ? <StatusBadge status="edited" /> : null}
          <StatusBadge status={entry.schema?.requires_restart ? 'restart needed' : 'live'} />
        </View>
        <Text className="text-muted-foreground text-sm leading-5">{description}</Text>
      </View>
      <View className="flex-row flex-wrap gap-2">
        {options.map((option) => (
          <Button
            key={option}
            size="sm"
            variant={selected === option ? 'default' : 'outline'}
            onPress={() => onDraftChange(settingKey, option)}>
            <Text>{option}</Text>
          </Button>
        ))}
      </View>
    </View>
  );
}

function ApplySummary({ result }: { result: SettingsUpdateResponse }) {
  return (
    <View className="border-border bg-muted/40 gap-3 rounded-md border p-3">
      <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
        <View className="min-w-0 flex-1 gap-1">
          <Text className="font-medium">Apply result</Text>
          <Text className="text-muted-foreground text-sm">
            {result.success ? 'Accepted by server.' : 'Some settings returned errors.'}
          </Text>
        </View>
        <StatusBadge status={result.success ? 'applied' : 'error'} />
      </View>
      <StatBadges
        items={[
          { label: 'Changed', value: result.changed.length },
          { label: 'Secret unchanged', value: result.ignored_secret_values.length },
          { label: 'Live', value: result.applied.length },
          { label: 'Restart', value: result.requires_restart.length },
          { label: 'Errors', value: result.errors.length },
        ]}
      />
      <FriendlyRecord
        value={{
          applied: result.applied,
          ignored_secret_values: result.ignored_secret_values,
          requires_restart: result.requires_restart,
          ignored_runtime: result.ignored_runtime,
          errors: result.errors,
        }}
        empty="No apply details."
      />
    </View>
  );
}

function collectLlmProviderIds(entries: SettingsResponse) {
  const ids = new Set<string>();
  for (const key of Object.keys(entries)) {
    const match = key.match(/^core\.providers\.llm\.([^.]+)\./);
    if (match?.[1]) ids.add(match[1]);
  }
  for (const key of Object.keys(entries)) {
    const match = key.match(/^core\.profiles\.llm\.[^.]+\.provider$/);
    if (match) {
      const providerId = settingText(entries[key], undefined).trim();
      if (providerId) ids.add(providerId);
    }
  }
  return [...ids].sort();
}

function summarizeRuntime(entries: SettingsResponse, drafts: Drafts, providerIds: string[]) {
  const configuredRoles = MODEL_ROLES.filter((role) =>
    settingText(entries[`core.llm.roles.${role.role}`], drafts[`core.llm.roles.${role.role}`]).trim()
  ).length;
  const highLatencyEnabled = LATENCY_TOGGLES.filter(
    (item) => item.impact === 'high' && settingBoolean(entries[item.key], drafts[item.key])
  ).length;

  return {
    configuredRoles,
    highLatencyEnabled,
    providerCount: providerIds.length,
    streamingEnabled: settingBoolean(
      entries['core.policies.conversation.streaming_enabled'],
      drafts['core.policies.conversation.streaming_enabled']
    ),
  };
}

function collectAssignedProviderIds(entries: SettingsResponse, drafts: Drafts) {
  const roleIds = [...MODEL_ROLES.map((role) => role.role), 'default', 'embedding'];
  return new Set(
    roleIds.map((role) => providerForRole(entries, drafts, role)).filter((providerId) => providerId)
  );
}

function providerForRole(entries: SettingsResponse, drafts: Drafts, role: string) {
  const roleKey = `core.llm.roles.${role}`;
  const profileId = settingText(entries[roleKey], drafts[roleKey]).trim();
  if (!profileId) return '';
  const providerKey = `core.profiles.llm.${profileId}.provider`;
  return settingText(entries[providerKey], drafts[providerKey]).trim();
}

function presetAlignment(values: PatchValues, entries: SettingsResponse, drafts: Drafts) {
  const keys = Object.keys(values).filter((key) => Boolean(entries[key]));
  if (!keys.length) return 'not available';
  const aligned = keys.filter((key) => {
    const current = currentSettingValue(entries[key], drafts[key]);
    return JSON.stringify(current) === JSON.stringify(values[key]);
  }).length;
  return aligned === keys.length ? 'active' : `${aligned}/${keys.length} aligned`;
}

function currentSettingValue(entry: SettingEntry | undefined, draft: string | undefined) {
  if (draft !== undefined) return parseSettingValue(draft, entry);
  return entry?.value;
}

function settingBoolean(entry: SettingEntry | undefined, draft: string | undefined) {
  if (draft !== undefined) return draft === 'true';
  return entry?.value === true;
}

function latencyImpactLabel(impact: LatencyToggle['impact']) {
  switch (impact) {
    case 'faster':
      return 'reduces latency';
    case 'high':
      return 'high delay';
    case 'medium':
      return 'some delay';
    case 'background':
      return 'background';
  }
}

function filterExistingSettings(values: PatchValues, entries: SettingsResponse) {
  return Object.fromEntries(
    Object.entries(values).filter(([key]) => Boolean(entries[key]))
  ) as PatchValues;
}

function parseSettingValue(raw: string | undefined, entry: SettingEntry | undefined) {
  if (!entry) return raw;
  if (typeof entry.value === 'number') return Number(raw ?? 0);
  if (typeof entry.value === 'boolean') return raw === 'true';
  if (entry.value === null) {
    const value = (raw ?? '').trim();
    return value ? value : null;
  }
  return raw ?? '';
}

function settingText(entry: SettingEntry | undefined, draft: string | undefined) {
  if (draft !== undefined) return draft;
  const value = entry?.value;
  if (value === null || value === undefined) return '';
  if (typeof value === 'object') return JSON.stringify(value);
  return String(value);
}

function friendlySettingPath(key: string) {
  return key
    .replace(/^core\./, '')
    .split('.')
    .map(friendlySettingPart)
    .join(' / ');
}

function friendlySettingName(key: string) {
  const parts = key.split('.');
  return friendlySettingPart(parts[parts.length - 1] ?? key);
}

function friendlySettingPart(part: string) {
  return part.replace(/_/g, ' ').replace(/\b\w/g, (letter) => letter.toUpperCase());
}
