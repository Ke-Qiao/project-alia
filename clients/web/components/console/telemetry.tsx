import { Meter, MeterIndicator, MeterLabel, MeterTrack } from '@/components/ui/meter';
import type { PreviewState } from '@/lib/preview/data';
import { cn } from '@/lib/utils';

type Readings = PreviewState['device']['telemetry'];

/** Microphone level shown on a −60…0 dB scale. */
const MIC_FLOOR_DB = -60;

function Reading({ label, value, max, text, accent }: { label: string, value: number, max: number, text: string, accent?: boolean }) {
  return (
    <Meter aria-valuetext={text} max={max} min={0} value={value}>
      <div className="flex flex-wrap items-center justify-between gap-x-1 gap-y-0.5">
        <MeterLabel className="text-[13px] leading-5 max-md:font-normal max-md:text-xs">{label}</MeterLabel>
        <span className="text-muted-foreground text-xs whitespace-nowrap tabular-nums">{text}</span>
      </div>
      <MeterTrack className="h-1.5 rounded-full">
        <MeterIndicator className={cn('rounded-full bg-foreground', accent && 'bg-alia-pulse')} />
      </MeterTrack>
    </Meter>
  );
}

/** 芯片温度 / 内存 / 麦克风音量 as coss Meters. */
export function Telemetry({ telemetry, className, stale = false, staleLabelInHeader }: { telemetry: Readings, className?: string, stale?: boolean, staleLabelInHeader?: boolean }) {
  return (
    <div className={cn('flex min-w-0 flex-col gap-3 max-md:gap-2.5', className)}>
      {stale && !staleLabelInHeader && <span className="text-muted-foreground text-xs">上次采样 · 当前读数未更新</span>}
      <Reading label="芯片温度" max={telemetry.chipTempMaxC} text={`${telemetry.chipTempC} °C`} value={telemetry.chipTempC} />
      <Reading label="内存" max={telemetry.memoryTotalGb} text={`${telemetry.memoryUsedGb} / ${telemetry.memoryTotalGb} GB`} value={telemetry.memoryUsedGb} />
      <Reading accent={!stale} label="麦克风音量" max={-MIC_FLOOR_DB} text={stale ? '未更新' : `${telemetry.micDb < 0 ? '−' : ''}${Math.abs(telemetry.micDb)} dB`} value={stale ? 0 : telemetry.micDb - MIC_FLOOR_DB} />
    </div>
  );
}
