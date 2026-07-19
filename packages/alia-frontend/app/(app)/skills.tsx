import { ListPage } from '@/components/app/page';
import { EmptyState } from '@/components/data/empty-state';
import { InfoRows } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Field } from '@/components/forms/field';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { Text } from '@/components/ui/text';
import { useMatchSkill, useSkills, useUpdateSkill } from '@/lib/api/hooks';
import { useSession } from '@/lib/session/provider';
import { useTranslation } from '@/lib/session/use-translation';
import { Brain, Search } from 'lucide-react-native';
import * as React from 'react';
import { View } from 'react-native';

export default function SkillsScreen() {
  const tr = useTranslation();
  const session = useSession();
  const skills = useSkills();
  const match = useMatchSkill();
  const updateSkill = useUpdateSkill();
  const [intent, setIntent] = React.useState('');
  const [catalogWarning, setCatalogWarning] = React.useState<string | null>(null);
  const isAdmin = session.user?.role === 'admin';

  async function toggleSkill(name: string, enabled: boolean) {
    if (!isAdmin) return;
    try {
      const response = await updateSkill.trigger({ name, updates: { enabled } });
      setCatalogWarning(
        response.catalog_status === 'pending'
          ? tr('skills.catalogPendingWarning')
          : null
      );
      await skills.mutate();
    } catch {
      // The mutation hook retains the error for the page footer.
    }
  }

  async function matchIntent() {
    if (!intent.trim()) return;
    await match.trigger({ intent });
  }

  return (
    <ListPage
      title={tr('skills.title')}
      description="Skills are intent-scoped capabilities the assistant can route into. They remain server-owned artifacts."
      actions={
        <>
          <Input
            value={intent}
            onChangeText={setIntent}
            placeholder="Summarize my recent notes"
            className="w-72"
          />
          <Button variant="outline" onPress={matchIntent} disabled={!intent || match.isMutating}>
            <Icon as={Search} className="size-4" />
            <Text>{tr('skills.match')}</Text>
          </Button>
        </>
      }
      data={skills.data ?? []}
      extraData={`${isAdmin}:${updateSkill.isMutating}`}
      keyExtractor={(skill) => skill.id}
      empty={
        <EmptyState
          title="No skills found"
          description="Builtin or API-defined skills will appear here after the server loads them."
          icon={Brain}
        />
      }
      header={
        !isAdmin || match.data ? (
          <View className="gap-3">
            {!isAdmin ? (
              <Text className="text-muted-foreground text-sm">{tr('skills.adminOnlyToggle')}</Text>
            ) : null}
            {match.data ? (
              <IntentMatchCard
                matched={match.data.matched}
                skill={match.data.skill}
                confidence={match.data.confidence}
              />
            ) : null}
          </View>
        ) : null
      }
      footer={
        catalogWarning || skills.error || updateSkill.error || match.error ? (
          <View className="gap-2">
            {catalogWarning ? (
              <Text className="text-muted-foreground text-sm">{catalogWarning}</Text>
            ) : null}
            {skills.error || updateSkill.error || match.error ? (
              <Text className="text-destructive text-sm">
                {(skills.error ?? updateSkill.error ?? match.error)?.message}
              </Text>
            ) : null}
          </View>
        ) : null
      }
      renderItem={({ item: skill }) => (
        <Card>
          <CardHeader>
            <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
              <View className="min-w-0 flex-1 gap-1">
                <CardTitle numberOfLines={1}>{skill.display_name}</CardTitle>
                <CardDescription numberOfLines={1}>
                  {skill.name} · {skill.category} · {skill.source}
                </CardDescription>
              </View>
              <StatusBadge status={skill.enabled ? 'enabled' : 'disabled'} />
            </View>
          </CardHeader>
          <CardContent className="gap-3">
            {skill.description ? (
              <Text className="text-muted-foreground text-sm leading-5">{skill.description}</Text>
            ) : null}
            <View className="flex-row flex-wrap gap-2">
              {skill.preferred_tools.map((tool) => (
                <StatusBadge key={tool} status={tool} />
              ))}
            </View>
            <View className="flex-row items-center justify-between">
              <View>
                <Text className="text-sm font-medium">Enabled</Text>
                <Text className="text-muted-foreground text-xs">Priority {skill.priority}</Text>
              </View>
              <Switch
                checked={skill.enabled}
                onCheckedChange={(checked) => toggleSkill(skill.name, checked)}
                disabled={!isAdmin || updateSkill.isMutating}
              />
            </View>
          </CardContent>
        </Card>
      )}
    />
  );
}

function IntentMatchCard({
  confidence,
  matched,
  skill,
}: {
  matched: boolean;
  skill?: string;
  confidence?: number;
}) {
  return (
    <Card>
      <CardHeader>
        <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
          <View className="gap-1">
            <CardTitle>Intent match</CardTitle>
            <CardDescription>
              {matched
                ? 'The assistant found the closest skill for this request.'
                : 'No confident skill match yet.'}
            </CardDescription>
          </View>
          <StatusBadge status={matched ? 'matched' : 'no match'} />
        </View>
      </CardHeader>
      <CardContent>
        <InfoRows
          rows={[
            { label: 'Skill', value: skill, hidden: !matched },
            {
              label: 'Confidence',
              value:
                typeof confidence === 'number' ? `${Math.round(confidence * 100)}%` : undefined,
            },
          ]}
        />
      </CardContent>
    </Card>
  );
}
