import { ListPage } from '@/components/app/page';
import { PendingEmbeddedCard } from '@/components/app/pending-embedded-card';
import { EmptyState } from '@/components/data/empty-state';
import { StatBadges } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Text } from '@/components/ui/text';
import { useApiAction, useChannels } from '@/lib/api/hooks';
import type { ChannelInfo, DisabledChannelInfo } from '@/lib/api/types';
import { useTranslation } from '@/lib/session/use-translation';
import { Cable, MessageCircle, RotateCcw } from 'lucide-react-native';
import { View } from 'react-native';

type ChannelRow =
  | { channel: ChannelInfo; kind: 'active' }
  | { channel: DisabledChannelInfo; kind: 'disabled' };

export default function ConnectorsScreen() {
  const tr = useTranslation();
  const channels = useChannels();
  const action = useApiAction();
  const active = channels.data?.active ?? [];
  const disabled = channels.data?.disabled ?? [];
  const rows: ChannelRow[] = [
    ...active.map((channel) => ({ channel, kind: 'active' as const })),
    ...disabled.map((channel) => ({ channel, kind: 'disabled' as const })),
  ];

  async function restart(id: string) {
    await action.trigger({ path: `/api/v1/channels/${encodeURIComponent(id)}/restart` });
    await channels.mutate();
  }

  return (
    <ListPage
      title={tr('channels.title')}
      description={tr('channels.description')}
      data={rows}
      keyExtractor={(row) => `${row.kind}:${row.channel.id}`}
      header={
        <>
          <PendingEmbeddedCard />
          <WorkspaceOverview activeCount={active.length} disabledCount={disabled.length} />
        </>
      }
      empty={
        <EmptyState
          title={tr('channels.empty.title')}
          description={tr('channels.empty.description')}
          icon={Cable}
        />
      }
      footer={
        action.error ? (
          <Text className="text-destructive text-sm">{action.error.message}</Text>
        ) : null
      }
      renderItem={({ item: row }) => {
        if (row.kind === 'active') {
          const channel = row.channel;
          return (
            <Card>
              <CardHeader>
                <View className="flex-row items-start justify-between gap-3">
                  <View className="min-w-0 flex-1 gap-1">
                    <CardTitle numberOfLines={1}>{formatChannelName(channel.id, tr)}</CardTitle>
                    <CardDescription>{formatChannelType(channel.channel_type, tr)}</CardDescription>
                  </View>
                  <StatusBadge status={channel.health} />
                </View>
              </CardHeader>
              <CardContent className="gap-3">
                <Text className="text-muted-foreground text-sm leading-5">
                  {channelHealthText(channel.health, tr)}
                </Text>
                <Button
                  variant="outline"
                  size="sm"
                  onPress={() => restart(channel.id)}
                  disabled={action.isMutating}>
                  <Icon as={RotateCcw} className="size-4" />
                  <Text>{tr('channels.restart')}</Text>
                </Button>
              </CardContent>
            </Card>
          );
        }

        const channel = row.channel;
        return (
          <Card className="border-amber-200 dark:border-amber-900">
            <CardHeader>
              <View className="flex-row items-start justify-between gap-3">
                <View className="min-w-0 flex-1 gap-1">
                  <CardTitle numberOfLines={1}>{formatChannelName(channel.id, tr)}</CardTitle>
                  <CardDescription>{formatChannelType(channel.channel_type, tr)}</CardDescription>
                </View>
                <StatusBadge status="disabled" />
              </View>
            </CardHeader>
            <CardContent>
              <Text className="text-muted-foreground text-sm leading-5">{channel.reason}</Text>
            </CardContent>
          </Card>
        );
      }}
    />
  );
}

function WorkspaceOverview({
  activeCount,
  disabledCount,
}: {
  activeCount: number;
  disabledCount: number;
}) {
  const tr = useTranslation();

  return (
    <Card>
      <CardHeader>
        <View className="flex-row items-start gap-3">
          <View className="bg-secondary rounded-lg p-2">
            <Icon as={MessageCircle} className="size-5" />
          </View>
          <View className="min-w-0 flex-1 gap-1">
            <CardTitle>{tr('channels.overview.title')}</CardTitle>
            <CardDescription>
              {tr('channels.overview.description')}
            </CardDescription>
          </View>
        </View>
      </CardHeader>
      <CardContent className="gap-3">
        <StatBadges
          items={[
            { label: tr('channels.overview.active'), value: activeCount },
            { label: tr('channels.overview.needSetup'), value: disabledCount },
          ]}
        />
        <Text className="text-muted-foreground text-sm leading-5">
          {tr('channels.overview.note')}
        </Text>
      </CardContent>
    </Card>
  );
}

function formatChannelName(id: string, tr: (key: string) => string) {
  const key = `channels.name.${id.toLowerCase()}`;
  const translated = tr(key);
  if (translated !== key) return translated;

  return id
    .split(/[-_.]+/)
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(' ');
}

function formatChannelType(type: string, tr: (key: string) => string) {
  const normalized = type.replace(/[-_]+/g, ' ');
  if (!normalized) return tr('channels.adapter.generic');
  const specificKey = `channels.adapter.${type.toLowerCase().replace(/[-_]+/g, '-')}`;
  const translated = tr(specificKey);
  if (translated !== specificKey) return translated;
  return formatConnectorText(tr, 'channels.adapter.named', {
    type: `${normalized.charAt(0).toUpperCase()}${normalized.slice(1)}`,
  });
}

function channelHealthText(status: string, tr: (key: string) => string) {
  const normalized = status.toLowerCase();
  if (
    normalized.includes('error') ||
    normalized.includes('failed') ||
    normalized.includes('unhealthy')
  ) {
    return tr('channels.health.attention');
  }
  if (normalized.includes('healthy') || normalized === 'ok' || normalized === 'active') {
    return tr('channels.health.ready');
  }
  if (normalized.includes('disabled')) {
    return tr('channels.health.disabled');
  }
  if (normalized.includes('starting') || normalized.includes('checking')) {
    return tr('channels.health.checking');
  }
  return tr('channels.health.reported');
}

function formatConnectorText(
  tr: (key: string) => string,
  key: string,
  values: Record<string, string | number>
) {
  return Object.entries(values).reduce(
    (text, [name, value]) => text.replace(`{${name}}`, String(value)),
    tr(key)
  );
}
