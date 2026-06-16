import { Badge } from '@/components/ui/badge';
import { Text } from '@/components/ui/text';
import { useTranslation } from '@/lib/session/use-translation';

type StatusBadgeProps = {
  status?: string | boolean | null;
};

export function StatusBadge({ status }: StatusBadgeProps) {
  const tr = useTranslation();
  const label = formatStatusLabel(status, tr);
  const normalized =
    typeof status === 'boolean' ? (status ? 'active' : 'inactive') : (status ?? 'unknown').toLowerCase();
  const variant =
    normalized.includes('unhealthy') || normalized.includes('error') || normalized.includes('failed')
      ? 'destructive'
      : normalized.includes('healthy') ||
          normalized === 'ok' ||
          normalized === 'active' ||
          normalized === 'enabled'
        ? 'default'
        : normalized.includes('degraded') || normalized.includes('disabled') || normalized.includes('setup')
          ? 'secondary'
          : 'outline';

  return (
    <Badge variant={variant}>
      <Text>{label}</Text>
    </Badge>
  );
}

function formatStatusLabel(status: StatusBadgeProps['status'], tr: (key: string) => string) {
  if (typeof status === 'boolean') {
    return tr(status ? 'status.active' : 'status.inactive');
  }

  const raw = String(status ?? 'unknown');
  const match = raw.match(/^([A-Za-z][A-Za-z_ -]*)(.*)$/);
  const token = match?.[1]?.trim().toLowerCase().replace(/[\s_]+/g, '-');
  if (!token) return raw;

  const key = `status.${token}`;
  const translated = tr(key);
  if (translated === key) return raw;
  return `${translated}${formatStatusDetail(match?.[2] ?? '', tr)}`;
}

function formatStatusDetail(detail: string, tr: (key: string) => string) {
  const embeddedMatch = detail.match(/^\("no embedded endpoint discovered for ([^"]+)"\)$/);
  if (embeddedMatch?.[1]) {
    return formatStatusText(tr, 'status.detail.noEmbeddedEndpoint', {
      service: embeddedMatch[1],
    });
  }

  return detail;
}

function formatStatusText(
  tr: (key: string) => string,
  key: string,
  values: Record<string, string | number>
) {
  return Object.entries(values).reduce(
    (text, [name, value]) => text.replace(`{${name}}`, String(value)),
    tr(key)
  );
}
