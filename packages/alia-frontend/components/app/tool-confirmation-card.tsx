import { FriendlyRecord } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Button } from '@/components/ui/button';
import { Icon } from '@/components/ui/icon';
import { Text } from '@/components/ui/text';
import type { ToolConfirmation, ToolResult } from '@/lib/api/types';
import { useTranslation } from '@/lib/session/use-translation';
import { Check, Clock, X } from 'lucide-react-native';
import { View } from 'react-native';

type ToolConfirmationCardProps = {
  confirmation: ToolConfirmation;
  result?: ToolResult | null;
  busy?: boolean;
  onApprove: () => void;
  onReject: () => void;
};

export function ToolConfirmationCard({
  busy,
  confirmation,
  onApprove,
  onReject,
  result,
}: ToolConfirmationCardProps) {
  const tr = useTranslation();
  const resolved = confirmation.status !== 'pending';

  return (
    <View className="border-border bg-muted/30 gap-3 rounded-md border p-3">
      <View className="gap-3 sm:flex-row sm:items-start sm:justify-between">
        <View className="min-w-0 flex-1 gap-1">
          <Text className="font-medium">{tr('confirmations.title')}</Text>
          <Text className="text-muted-foreground text-sm leading-5">
            {tr('confirmations.description')}
          </Text>
        </View>
        <StatusBadge status={confirmation.status} />
      </View>

      <View className="gap-2">
        <View className="flex-row flex-wrap gap-2">
          <StatusBadge status={confirmation.tool_name} />
          <StatusBadge status={confirmation.source} />
        </View>
        <View className="flex-row items-center gap-2">
          <Icon as={Clock} className="text-muted-foreground size-4" />
          <Text className="text-muted-foreground text-xs">
            {tr('confirmations.expiresAt')} {formatDateTime(confirmation.expires_at)}
          </Text>
        </View>
      </View>

      <View className="gap-2">
        <Text className="text-sm font-medium">{tr('confirmations.arguments')}</Text>
        <FriendlyRecord value={confirmation.arguments} empty={tr('confirmations.noArguments')} />
      </View>

      {result ? (
        <View className="gap-2">
          <Text className="text-sm font-medium">{tr('confirmations.result')}</Text>
          <FriendlyRecord value={result.output} empty={tr('tools.result.empty')} />
        </View>
      ) : null}

      {!resolved ? (
        <View className="flex-row justify-end gap-2">
          <Button variant="outline" size="sm" onPress={onReject} disabled={busy}>
            <Icon as={X} className="size-4" />
            <Text>{busy ? tr('confirmations.processing') : tr('confirmations.reject')}</Text>
          </Button>
          <Button size="sm" onPress={onApprove} disabled={busy}>
            <Icon as={Check} className="size-4" />
            <Text>{busy ? tr('confirmations.processing') : tr('confirmations.approve')}</Text>
          </Button>
        </View>
      ) : null}
    </View>
  );
}

function formatDateTime(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}
