import { ListPage } from '@/components/app/page';
import { EmptyState } from '@/components/data/empty-state';
import { InfoRows, StatBadges } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Field } from '@/components/forms/field';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { Text } from '@/components/ui/text';
import { Textarea } from '@/components/ui/textarea';
import {
  useApiAction,
  useConsolidateMemories,
  useCreateMemory,
  useMemories,
  useMemoryCapabilities,
  useMemoryPrivacy,
  useSearchMemories,
  useUpdateMemoryPrivacy,
} from '@/lib/api/hooks';
import type { MemoryCapabilities, MemoryConsolidationResult } from '@/lib/api/types';
import { useTranslation } from '@/lib/session/use-translation';
import { ChevronDown, ChevronUp, Database, Plus, Search, X } from 'lucide-react-native';
import * as React from 'react';
import { View } from 'react-native';

export default function MemoriesScreen() {
  const tr = useTranslation();
  const [layer, setLayer] = React.useState('');
  const [content, setContent] = React.useState('');
  const [query, setQuery] = React.useState('');
  const [activeSearchQuery, setActiveSearchQuery] = React.useState('');
  const [showAddMemory, setShowAddMemory] = React.useState(false);
  const normalizedLayer = layer.trim();
  const memories = useMemories(normalizedLayer || undefined);
  const privacy = useMemoryPrivacy();
  const capabilities = useMemoryCapabilities();
  const create = useCreateMemory();
  const search = useSearchMemories();
  const updatePrivacy = useUpdateMemoryPrivacy();
  const consolidate = useConsolidateMemories();
  const action = useApiAction();
  const isSearchActive = activeSearchQuery.length > 0;
  const rows = isSearchActive ? (search.data ?? []) : (memories.data ?? []);
  const pageError =
    privacy.error ??
    memories.error ??
    create.error ??
    (isSearchActive ? search.error : undefined) ??
    updatePrivacy.error ??
    consolidate.error ??
    capabilities.error ??
    action.error;

  React.useEffect(() => {
    setActiveSearchQuery('');
  }, [normalizedLayer]);

  async function addMemory() {
    await create.trigger({
      content,
      memory_layer: normalizedLayer || 'episodic',
      importance: 0.5,
    });
    setContent('');
    setActiveSearchQuery('');
    setShowAddMemory(false);
    await memories.mutate();
  }

  async function searchMemory() {
    const trimmedQuery = query.trim();
    if (!trimmedQuery) return;
    setActiveSearchQuery(trimmedQuery);
    await search.trigger({
      query: trimmedQuery,
      max_results: 20,
      layers: normalizedLayer ? [normalizedLayer] : undefined,
    });
  }

  function clearSearch() {
    setQuery('');
    setActiveSearchQuery('');
  }

  async function deleteMemory(id: string) {
    await action.trigger({
      path: `/api/v1/memories/${encodeURIComponent(id)}`,
      method: 'DELETE',
    });
    await memories.mutate();
    if (activeSearchQuery) {
      await search.trigger({
        query: activeSearchQuery,
        max_results: 20,
        layers: normalizedLayer ? [normalizedLayer] : undefined,
      });
    }
  }

  return (
    <ListPage
      title={tr('memories.title')}
      description="User-visible memory controls, retrieval, and maintenance. Memory remains a server capability behind HTTP APIs."
      actions={
        <>
          <Input
            value={layer}
            onChangeText={setLayer}
            placeholder="episodic / semantic / affective"
            className="w-72"
          />
          <Button
            variant="outline"
            size="sm"
            onPress={() => setShowAddMemory((value) => !value)}>
            <Icon as={showAddMemory ? ChevronUp : ChevronDown} className="size-4" />
            <Text>{tr('memories.add')}</Text>
          </Button>
        </>
      }
      data={rows}
      keyExtractor={(memory) => memory.id}
      empty={
        <EmptyState
          title="No memories visible"
          description={
            isSearchActive
              ? 'No memories match the active search.'
              : 'Captured and directly added memories will appear here.'
          }
          icon={Database}
        />
      }
      header={
        <>
          {showAddMemory ? (
            <Card>
              <CardHeader>
                <CardTitle>{tr('memories.add')}</CardTitle>
              </CardHeader>
              <CardContent className="gap-3">
                <Field label={tr('memories.content')}>
                  <Textarea value={content} onChangeText={setContent} className="min-h-32" />
                </Field>
                <Button onPress={addMemory} disabled={!content.trim() || create.isMutating}>
                  <Icon as={Plus} className="size-4" />
                  <Text>{tr('memories.add')}</Text>
                </Button>
              </CardContent>
            </Card>
          ) : null}

          <Card>
            <CardHeader>
              <CardTitle>{tr('common.search')}</CardTitle>
              <CardDescription>
                {isSearchActive
                  ? `${rows.length} matching memories`
                  : `${rows.length} memories listed`}
              </CardDescription>
            </CardHeader>
            <CardContent className="gap-3">
              <View className="gap-2 sm:flex-row">
                <Input
                  value={query}
                  onChangeText={(value) => {
                    setQuery(value);
                    if (!value.trim()) {
                      setActiveSearchQuery('');
                    }
                  }}
                  placeholder="What should your assistant remember about me?"
                  className="flex-1"
                />
                <Button
                  variant="outline"
                  onPress={searchMemory}
                  disabled={!query.trim() || search.isMutating}>
                  <Icon as={Search} className="size-4" />
                  <Text>{tr('common.search')}</Text>
                </Button>
                {isSearchActive ? (
                  <Button
                    variant="ghost"
                    size="icon"
                    accessibilityLabel="Clear memory search"
                    onPress={clearSearch}>
                    <Icon as={X} className="size-4" />
                  </Button>
                ) : null}
                <Button
                  variant="outline"
                  onPress={() => consolidate.trigger(undefined).then(() => memories.mutate())}
                  disabled={consolidate.isMutating}>
                  <Text>{tr('memories.consolidate')}</Text>
                </Button>
              </View>
              {consolidate.data ? <ConsolidationSummary result={consolidate.data} /> : null}
            </CardContent>
          </Card>
        </>
      }
      footer={
        <View className="gap-4">
          {pageError ? (
            <Text className="text-destructive text-sm">{pageError.message}</Text>
          ) : null}

          <Card>
            <CardHeader>
              <CardTitle>{tr('memories.privacy')}</CardTitle>
              <CardDescription>{privacy.data?.capture_mode ?? 'unknown'}</CardDescription>
            </CardHeader>
            <CardContent className="gap-4">
              <View className="flex-row items-center justify-between">
                <View>
                  <Text className="text-sm font-medium">Memory enabled</Text>
                  <Text className="text-muted-foreground text-xs">
                    Controls all memory capture and retrieval.
                  </Text>
                </View>
                <Switch
                  checked={privacy.data?.enabled ?? false}
                  onCheckedChange={(enabled) =>
                    updatePrivacy.trigger({ enabled }).then(() => privacy.mutate())
                  }
                />
              </View>
              <View className="flex-row items-center justify-between">
                <View>
                  <Text className="text-sm font-medium">Automatic capture</Text>
                  <Text className="text-muted-foreground text-xs">
                    Maps to LLM-selected capture mode.
                  </Text>
                </View>
                <Switch
                  checked={privacy.data?.automatic_capture_enabled ?? false}
                  onCheckedChange={(automatic_capture_enabled) =>
                    updatePrivacy
                      .trigger({ automatic_capture_enabled })
                      .then(() => privacy.mutate())
                  }
                />
              </View>
              <MemoryCapabilitySummary capabilities={capabilities.data} />
            </CardContent>
          </Card>
        </View>
      }
      renderItem={({ item: memory }) => (
        <Card>
          <CardHeader>
            <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
              <View className="min-w-0 flex-1 gap-1">
                <CardTitle className="text-base">{memory.kind}</CardTitle>
                <CardDescription>
                  {memory.memory_layer} · {memory.node_type} · {memory.scope}
                </CardDescription>
              </View>
              <View className="flex-row gap-2">
                <StatusBadge status={memory.status} />
                {memory.sensitive ? <StatusBadge status="sensitive" /> : null}
              </View>
            </View>
          </CardHeader>
          <CardContent className="gap-3">
            <Text className="leading-6">{memory.content}</Text>
            {memory.evidence_summary ? (
              <Text className="text-muted-foreground text-sm">{memory.evidence_summary}</Text>
            ) : null}
            <View className="flex-row flex-wrap gap-2">
              {memory.topic_tags.map((tag) => (
                <StatusBadge key={tag} status={tag} />
              ))}
              {memory.affect_tags.map((tag) => (
                <StatusBadge key={tag} status={tag} />
              ))}
            </View>
            <View className="flex-row justify-between gap-3">
              <Text className="text-muted-foreground text-xs">
                importance {memory.importance.toFixed(2)} · confidence{' '}
                {memory.confidence.toFixed(2)}
              </Text>
              <Button variant="ghost" size="sm" onPress={() => deleteMemory(memory.id)}>
                <Text>{tr('common.delete')}</Text>
              </Button>
            </View>
          </CardContent>
        </Card>
      )}
    />
  );
}

function MemoryCapabilitySummary({
  capabilities,
}: {
  capabilities: MemoryCapabilities | undefined;
}) {
  if (!capabilities) {
    return (
      <Text className="text-muted-foreground text-sm">Memory capabilities are still loading.</Text>
    );
  }

  return (
    <View className="gap-3">
      <InfoRows
        rows={[
          { label: 'Memory backend', value: capabilities.system },
          { label: 'ABI version', value: capabilities.abi_version },
          { label: 'Write mode', value: capabilities.async_writes ? 'Async' : 'Sync' },
          {
            label: 'Max content',
            value: capabilities.max_content_chars
              ? `${capabilities.max_content_chars} chars`
              : undefined,
          },
        ]}
      />
      <StatBadges
        items={[
          { label: 'Store', value: capabilities.supports_store ? 'Yes' : 'No' },
          { label: 'Search', value: capabilities.supports_search_filters ? 'Yes' : 'No' },
          { label: 'Graph', value: capabilities.supports_graph ? 'Yes' : 'No' },
          { label: 'Metadata', value: capabilities.supports_metadata ? 'Yes' : 'No' },
        ]}
      />
    </View>
  );
}

function ConsolidationSummary({ result }: { result: MemoryConsolidationResult }) {
  return (
    <View className="border-border bg-muted/40 gap-3 rounded-md border p-3">
      <Text className="font-medium">Consolidation complete</Text>
      <StatBadges
        items={[
          { label: 'Scanned', value: result.scanned },
          { label: 'Deduplicated', value: result.deduplicated },
          { label: 'Promoted', value: result.promoted },
          { label: 'Demoted', value: result.demoted },
          { label: 'Superseded', value: result.superseded },
          { label: 'Contradictions', value: result.contradictions },
        ]}
      />
    </View>
  );
}
