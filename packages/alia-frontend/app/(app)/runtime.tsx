import { Page } from '@/components/app/page';
import { PendingEmbeddedCard } from '@/components/app/pending-embedded-card';
import { StatusBadge } from '@/components/data/status-badge';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Progress } from '@/components/ui/progress';
import { Text } from '@/components/ui/text';
import { useChannels, useHealth, useMemoryPrivacy, useRelationshipProfile } from '@/lib/api/hooks';
import { useSession } from '@/lib/session/provider';
import { useTranslation } from '@/lib/session/use-translation';
import { Link, type Href } from 'expo-router';
import {
  Cable,
  ChevronRight,
  Database,
  HeartPulse,
  Server,
  Settings,
  Sparkles,
  type LucideIcon,
} from 'lucide-react-native';
import { View } from 'react-native';

export default function RuntimeScreen() {
  const tr = useTranslation();
  const session = useSession();
  const health = useHealth();
  const channels = useChannels();
  const memory = useMemoryPrivacy();
  const relationship = useRelationshipProfile();
  const modules = Object.entries(health.data?.modules ?? {});
  const activeConnectors = channels.data?.active ?? [];
  const disabledConnectors = channels.data?.disabled ?? [];
  const displayName =
    session.user?.name?.trim() || session.user?.email?.split('@')[0] || tr('runtime.user.fallback');
  const serverReady = isReadyStatus(health.data?.status);
  const memoryReady = memory.data?.enabled ?? false;
  const relationshipScore = Math.round((relationship.data?.familiarity ?? 0) * 100);

  return (
    <Page title={tr('runtime.title')} description={tr('runtime.description')}>
      <PendingEmbeddedCard />

      <Card className="border-primary/20 bg-primary/5">
        <CardContent className="gap-5 p-5 md:p-6">
          <View className="gap-3 md:flex-row md:items-start md:justify-between">
            <View className="min-w-0 flex-1 gap-2">
              <Badge variant={serverReady ? 'default' : 'secondary'} className="self-start">
                <Text>
                  {serverReady
                    ? tr('runtime.hero.badge.online')
                    : health.isLoading
                      ? tr('runtime.hero.badge.checking')
                      : tr('runtime.hero.badge.attention')}
                </Text>
              </Badge>
              <Text className="text-3xl font-semibold tracking-normal">
                {formatRuntimeText(tr, 'runtime.hero.greeting', { name: displayName })}
              </Text>
              <Text className="text-muted-foreground max-w-3xl text-base leading-6">
                {tr('runtime.hero.description')}
              </Text>
            </View>
            <View className="bg-background/70 rounded-lg p-3">
              <Icon as={Sparkles} className="text-primary size-7" />
            </View>
          </View>

          <View className="gap-3 lg:flex-row">
            <QuickAction
              href="/memories"
              icon={Database}
              title={tr('runtime.quick.remember.title')}
              description={tr('runtime.quick.remember.description')}
            />
            <QuickAction
              href="/chat"
              icon={Sparkles}
              title={tr('runtime.quick.workspace.title')}
              description={tr('runtime.quick.workspace.description')}
            />
            <QuickAction
              href="/settings"
              icon={Settings}
              title={tr('runtime.quick.tune.title')}
              description={tr('runtime.quick.tune.description')}
            />
          </View>
        </CardContent>
      </Card>

      <View className="gap-3 md:flex-row">
        <AssistantSummaryCard
          title={tr('runtime.summary.server.title')}
          value={
            serverReady
              ? tr('runtime.summary.server.ready')
              : health.isLoading
                ? tr('runtime.summary.server.checking')
                : tr('runtime.summary.server.attention')
          }
          detail={
            health.data?.version
              ? formatRuntimeText(tr, 'runtime.summary.server.version', {
                  version: health.data.version,
                })
              : tr('runtime.summary.server.connection')
          }
          icon={Server}
        />
        <AssistantSummaryCard
          title={tr('runtime.summary.connections.title')}
          value={
            activeConnectors.length
              ? formatRuntimeText(tr, 'runtime.summary.connections.active', {
                  count: activeConnectors.length,
                })
              : tr('runtime.summary.connections.notConnected')
          }
          detail={
            disabledConnectors.length
              ? formatRuntimeText(tr, 'runtime.summary.connections.needSetup', {
                  count: disabledConnectors.length,
                })
              : tr('runtime.summary.connections.platforms')
          }
          icon={Cable}
        />
        <AssistantSummaryCard
          title={tr('runtime.summary.memory.title')}
          value={
            memoryReady ? tr('runtime.summary.memory.on') : tr('runtime.summary.memory.paused')
          }
          detail={
            memory.data?.capture_mode
              ? formatRuntimeText(tr, 'runtime.summary.memory.capture', {
                  mode: memory.data.capture_mode,
                })
              : tr('runtime.summary.memory.context')
          }
          icon={Database}
        />
        <AssistantSummaryCard
          title={tr('runtime.summary.style.title')}
          value={
            relationshipScore
              ? formatRuntimeText(tr, 'runtime.summary.style.learned', {
                  percent: relationshipScore,
                })
              : tr('runtime.summary.style.learning')
          }
          detail={tr('runtime.summary.style.detail')}
          icon={HeartPulse}
        />
      </View>

      <View className="gap-4 lg:flex-row">
        <Card className="flex-1">
          <CardHeader>
            <CardTitle>{tr('runtime.memoryCard.title')}</CardTitle>
            <CardDescription>{tr('runtime.memoryCard.description')}</CardDescription>
          </CardHeader>
          <CardContent className="gap-4">
            <View className="flex-row items-center justify-between gap-3">
              <View className="min-w-0 flex-1 gap-1">
                <Text className="text-sm font-medium">{tr('runtime.memoryCard.capture')}</Text>
                <Text className="text-muted-foreground text-sm" numberOfLines={2}>
                  {memoryReady
                    ? tr('runtime.memoryCard.captureEnabled')
                    : tr('runtime.memoryCard.capturePaused')}
                </Text>
              </View>
              <StatusBadge status={memoryReady ? 'enabled' : 'disabled'} />
            </View>
            <Link href={'/memories' as Href} asChild>
              <Button variant="outline">
                <Icon as={Database} className="size-4" />
                <Text>{tr('runtime.memoryCard.manage')}</Text>
              </Button>
            </Link>
          </CardContent>
        </Card>

        <Card className="flex-1">
          <CardHeader>
            <CardTitle>{tr('runtime.connectionsCard.title')}</CardTitle>
            <CardDescription>{tr('runtime.connectionsCard.description')}</CardDescription>
          </CardHeader>
          <CardContent className="gap-3">
            {activeConnectors.slice(0, 4).map((channel) => (
              <View key={channel.id} className="flex-row items-center justify-between gap-3">
                <View className="min-w-0 flex-1">
                  <Text className="text-sm font-medium" numberOfLines={1}>
                    {channel.id}
                  </Text>
                  <Text className="text-muted-foreground text-xs" numberOfLines={1}>
                    {channel.channel_type}
                  </Text>
                </View>
                <StatusBadge status={channel.health} />
              </View>
            ))}
            {!activeConnectors.length ? (
              <Text className="text-muted-foreground text-sm leading-5">
                {tr('runtime.connectionsCard.empty')}
              </Text>
            ) : null}
            <Link href={'/connectors' as Href} asChild>
              <Button variant="outline">
                <Icon as={Cable} className="size-4" />
                <Text>{tr('runtime.connectionsCard.open')}</Text>
              </Button>
            </Link>
          </CardContent>
        </Card>
      </View>

      <View className="gap-4 lg:flex-row">
        <Card className="flex-1">
          <CardHeader>
            <CardTitle>{tr('runtime.styleCard.title')}</CardTitle>
            <CardDescription>{tr('runtime.styleCard.description')}</CardDescription>
          </CardHeader>
          <CardContent className="gap-4">
            <View className="gap-2">
              <View className="flex-row justify-between">
                <Text className="text-sm font-medium">{tr('runtime.styleCard.familiarity')}</Text>
                <Text className="text-muted-foreground text-sm">
                  {Math.round((relationship.data?.familiarity ?? 0) * 100)}%
                </Text>
              </View>
              <Progress value={(relationship.data?.familiarity ?? 0) * 100} />
            </View>
            <View className="gap-2">
              <View className="flex-row justify-between">
                <Text className="text-sm font-medium">{tr('runtime.styleCard.trust')}</Text>
                <Text className="text-muted-foreground text-sm">
                  {Math.round((relationship.data?.trust ?? 0) * 100)}%
                </Text>
              </View>
              <Progress value={(relationship.data?.trust ?? 0) * 100} />
            </View>
            <Text className="text-muted-foreground text-sm leading-5">
              {relationship.data?.summary ||
                relationship.data?.preference_summary ||
                tr('runtime.styleCard.empty')}
            </Text>
          </CardContent>
        </Card>

        <Card className="flex-1">
          <CardHeader>
            <CardTitle>{tr('runtime.systemCard.title')}</CardTitle>
            <CardDescription>{tr('runtime.systemCard.description')}</CardDescription>
          </CardHeader>
          <CardContent className="gap-3">
            {modules.slice(0, 8).map(([name, module]) => (
              <View key={name} className="flex-row items-center justify-between gap-3">
                <View className="min-w-0 flex-1">
                  <Text className="text-sm font-medium" numberOfLines={1}>
                    {name}
                  </Text>
                  {module.message ? (
                    <Text className="text-muted-foreground text-xs" numberOfLines={1}>
                      {module.message}
                    </Text>
                  ) : null}
                </View>
                <StatusBadge status={module.status} />
              </View>
            ))}
            {!modules.length ? (
              <Text className="text-muted-foreground text-sm">
                {tr('runtime.systemCard.empty')}
              </Text>
            ) : null}
            <Link href={'/settings' as Href} asChild>
              <Button variant="ghost" className="justify-start px-0">
                <Icon as={Settings} className="size-4" />
                <Text>{tr('runtime.systemCard.advanced')}</Text>
              </Button>
            </Link>
          </CardContent>
        </Card>
      </View>
    </Page>
  );
}

function AssistantSummaryCard({
  detail,
  icon,
  title,
  value,
}: {
  detail: string;
  icon: LucideIcon;
  title: string;
  value: string;
}) {
  return (
    <Card className="flex-1">
      <CardContent className="gap-3 p-4">
        <View className="bg-secondary size-10 items-center justify-center rounded-lg">
          <Icon as={icon} className="size-5" />
        </View>
        <View className="gap-1">
          <Text className="text-muted-foreground text-xs font-medium uppercase">{title}</Text>
          <Text className="text-xl font-semibold">{value}</Text>
          <Text className="text-muted-foreground text-sm" numberOfLines={2}>
            {detail}
          </Text>
        </View>
      </CardContent>
    </Card>
  );
}

function QuickAction({
  description,
  href,
  icon,
  title,
}: {
  description: string;
  href: string;
  icon: LucideIcon;
  title: string;
}) {
  return (
    <Link href={href as Href} asChild>
      <Button
        variant="outline"
        className="bg-background/70 h-auto min-h-20 flex-1 items-start justify-between p-3">
        <View className="min-w-0 flex-1 flex-row items-start gap-3">
          <View className="bg-secondary rounded-md p-2">
            <Icon as={icon} className="size-4" />
          </View>
          <View className="min-w-0 flex-1 gap-1">
            <Text className="font-medium">{title}</Text>
            <Text className="text-muted-foreground text-xs" numberOfLines={2}>
              {description}
            </Text>
          </View>
        </View>
        <Icon as={ChevronRight} className="text-muted-foreground size-4" />
      </Button>
    </Link>
  );
}

function isReadyStatus(status: string | undefined) {
  if (!status) return false;
  const normalized = status.toLowerCase();
  return (
    normalized === 'ok' ||
    normalized === 'healthy' ||
    normalized === 'ready' ||
    normalized === 'running'
  );
}

function formatRuntimeText(
  tr: (key: string) => string,
  key: string,
  values: Record<string, string | number>
) {
  return Object.entries(values).reduce(
    (text, [name, value]) => text.replace(`{${name}}`, String(value)),
    tr(key)
  );
}
