import { FriendlyRecord } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Button } from '@/components/ui/button';
import { Icon } from '@/components/ui/icon';
import { Text } from '@/components/ui/text';
import type { JsonValue, ToolConfirmation, ToolResult } from '@/lib/api/types';
import { useTranslation } from '@/lib/session/use-translation';
import { AlertCircle, Check, Clock, X } from 'lucide-react-native';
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
  const summary = summarizeConfirmation(confirmation, tr);
  const displayResult = result ?? parseToolResult(confirmation.result);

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

      {resolved ? (
        <Text className="text-muted-foreground text-sm leading-5">
          {tr(`confirmations.status.${confirmation.status}`)}
        </Text>
      ) : null}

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

      {summary.length ? (
        <View className="gap-2">
          <Text className="text-sm font-medium">{tr('confirmations.summary')}</Text>
          <View className="gap-1">
            {summary.map((item) => (
              <View key={item.label} className="flex-row gap-2">
                <Text className="text-muted-foreground w-24 text-xs">{item.label}</Text>
                <Text className="min-w-0 flex-1 text-xs" numberOfLines={2}>
                  {item.value}
                </Text>
              </View>
            ))}
          </View>
        </View>
      ) : null}

      <View className="gap-2">
        <Text className="text-sm font-medium">{tr('confirmations.arguments')}</Text>
        <FriendlyRecord value={confirmation.arguments} empty={tr('confirmations.noArguments')} />
      </View>

      {confirmation.error ? (
        <View className="bg-destructive/10 flex-row items-start gap-2 rounded-md p-2">
          <Icon as={AlertCircle} className="text-destructive mt-0.5 size-4" />
          <Text className="text-destructive min-w-0 flex-1 text-sm leading-5">
            {tr('confirmations.errorLabel')}: {confirmation.error}
          </Text>
        </View>
      ) : null}

      {displayResult ? (
        <View className="gap-2">
          <Text className="text-sm font-medium">{tr('confirmations.result')}</Text>
          {displayResult.display ? (
            <Text className="text-muted-foreground text-sm leading-5">{displayResult.display}</Text>
          ) : null}
          <FriendlyRecord value={displayResult.output} empty={tr('tools.result.empty')} />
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

function summarizeConfirmation(
  confirmation: ToolConfirmation,
  tr: (key: string) => string
): Array<{ label: string; value: string }> {
  const args = jsonObject(confirmation.arguments);
  if (!args) return [];

  if (confirmation.tool_name === 'sandbox_write_file') {
    const content = stringValue(args.content) ?? '';
    return compactRows([
      [tr('confirmations.field.path'), stringValue(args.path)],
      [tr('confirmations.field.append'), booleanValue(args.append, tr)],
      [tr('confirmations.field.contentBytes'), String(content.length)],
    ]);
  }

  if (confirmation.tool_name === 'sandbox_run_command') {
    const commandArgs = Array.isArray(args.args)
      ? args.args.map((item) => formatJsonValue(item)).join(' ')
      : undefined;
    return compactRows([
      [tr('confirmations.field.program'), stringValue(args.program)],
      [tr('confirmations.field.args'), commandArgs],
      [tr('confirmations.field.cwd'), stringValue(args.cwd) ?? '.'],
    ]);
  }

  return compactRows([
    [tr('confirmations.field.tool'), confirmation.tool_name],
    [tr('confirmations.field.source'), confirmation.source],
  ]);
}

function parseToolResult(value: JsonValue | undefined | null): ToolResult | null {
  const object = jsonObject(value);
  if (!object || typeof object.success !== 'boolean') return null;
  return {
    call_id: stringValue(object.call_id) ?? '',
    success: object.success,
    output: object.output ?? null,
    display: stringValue(object.display) ?? null,
  };
}

function compactRows(rows: Array<[string, string | undefined]>) {
  return rows
    .filter((row): row is [string, string] => typeof row[1] === 'string' && row[1].length > 0)
    .map(([label, value]) => ({ label, value }));
}

function booleanValue(value: JsonValue | undefined, tr: (key: string) => string) {
  if (typeof value !== 'boolean') return undefined;
  return value ? tr('common.yes') : tr('common.no');
}

function formatJsonValue(value: JsonValue) {
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  if (value === null) return 'null';
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

function jsonObject(value: JsonValue | undefined | null): Record<string, JsonValue> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, JsonValue>)
    : null;
}

function stringValue(value: JsonValue | undefined) {
  return typeof value === 'string' ? value : undefined;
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
