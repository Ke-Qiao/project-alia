import { ListPage } from '@/components/app/page';
import { EmptyState } from '@/components/data/empty-state';
import { InfoRows, formatFriendlyValue } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Text } from '@/components/ui/text';
import { useSensors } from '@/lib/api/hooks';
import type { JsonValue } from '@/lib/api/types';
import { useRealtimeRevalidate } from '@/lib/realtime/provider';
import { useTranslation } from '@/lib/session/use-translation';
import { Radar } from 'lucide-react-native';
import { View } from 'react-native';

export default function SignalsScreen() {
  const tr = useTranslation();
  const sensors = useSensors();
  const rows = sensors.data ?? [];
  // Ingest can be bursty: refetch the summary at most every two seconds.
  useRealtimeRevalidate(['other'], () => sensors.mutate(), {
    types: ['SensorDataIngested'],
    throttleMs: 2_000,
  });

  return (
    <ListPage
      title={tr('signals.title')}
      description="Signals are server-side observable inputs. They may come from any channel or integration."
      data={rows}
      keyExtractor={(sensor) => sensor.sensor_id}
      empty={
        <EmptyState
          title="No signals registered"
          description="Sensor definitions and latest readings will appear here when providers register them."
          icon={Radar}
        />
      }
      footer={
        sensors.error ? (
          <Text className="text-destructive text-sm">{sensors.error.message}</Text>
        ) : null
      }
      renderItem={({ item: sensor }) => (
        <Card>
          <CardHeader>
            <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
              <View className="min-w-0 flex-1 gap-1">
                <CardTitle numberOfLines={1}>{sensor.display_name}</CardTitle>
                <CardDescription>{sensor.sensor_id}</CardDescription>
              </View>
              <StatusBadge status={sensor.online ? 'online' : 'offline'} />
            </View>
          </CardHeader>
          <CardContent className="gap-3">
            {sensor.unit ? (
              <View className="flex-row flex-wrap gap-2">
                <StatusBadge status={sensor.unit} />
              </View>
            ) : null}
            <InfoRows
              rows={[
                {
                  label: 'Current value',
                  value:
                    sensor.latest_value === undefined || sensor.latest_value === null
                      ? undefined
                      : formatFriendlyValue(sensor.latest_value as JsonValue),
                },
                { label: 'Last reading', value: sensor.latest_timestamp ?? undefined },
                { label: 'Readings', value: String(sensor.reading_count) },
              ]}
              empty="No reading has been received yet."
            />
          </CardContent>
        </Card>
      )}
    />
  );
}
