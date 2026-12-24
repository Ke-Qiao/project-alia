import { Badge, type BadgeProps } from '@/components/ui/badge';
import { Text } from '@/components/ui/text';
import type { VoiceDeliveryView } from '@/lib/cognition-inspector/view-model';
import { useTranslation } from '@/lib/session/use-translation';
import { View } from 'react-native';

export type WebDeliveryReceiptKind = 'completed' | 'not_delivered' | 'untrusted';

export function DeliveryReceiptRows({
  voice,
  web,
}: {
  voice: VoiceDeliveryView;
  web: WebDeliveryReceiptKind;
}) {
  const tr = useTranslation();

  return (
    <View className="bg-muted/30 gap-3 rounded-lg border border-dashed p-4">
      <Text className="font-semibold">{tr('deliveryReceipt.title')}</Text>
      <ReceiptRow
        channel={tr('deliveryReceipt.webChat')}
        status={tr(`deliveryReceipt.status.${web}`)}
        variant={receiptVariant(web)}
      />
      <ReceiptRow
        channel={tr('deliveryReceipt.embeddedVoice')}
        status={tr(`deliveryReceipt.status.${voice.kind}`)}
        variant={receiptVariant(voice.kind)}
      />
      {voice.targetChannelId ? (
        <ReceiptDetail label={tr('deliveryReceipt.targetChannel')} value={voice.targetChannelId} />
      ) : null}
      {voice.reasonCode ? (
        <ReceiptDetail label={tr('deliveryReceipt.reason')} value={voice.reasonCode} />
      ) : null}
    </View>
  );
}

function ReceiptRow({
  channel,
  status,
  variant,
}: {
  channel: string;
  status: string;
  variant: BadgeProps['variant'];
}) {
  return (
    <View className="flex-row flex-wrap items-center justify-between gap-2">
      <Text className="text-sm font-medium">{channel}</Text>
      <Badge variant={variant}>
        <Text>{status}</Text>
      </Badge>
    </View>
  );
}

function ReceiptDetail({ label, value }: { label: string; value: string }) {
  return (
    <View className="flex-row flex-wrap justify-between gap-2 pl-3">
      <Text className="text-muted-foreground text-xs">{label}</Text>
      <Text className="text-muted-foreground text-xs" selectable>
        {value}
      </Text>
    </View>
  );
}

function receiptVariant(
  status: WebDeliveryReceiptKind | VoiceDeliveryView['kind']
): BadgeProps['variant'] {
  if (status === 'completed') return 'default';
  if (status === 'failed' || status === 'untrusted') return 'destructive';
  if (status === 'pending') return 'secondary';
  return 'outline';
}
