import { cn } from '@/lib/utils';

/**
 * The dot-field is how Alia shows her own status (Figma: Presence Matrix,
 * Alia Mark, Posture Disc). It is not used as decoration anywhere else.
 */

export type PresenceState = 'idle' | 'offline' | 'unknown';

interface PresenceMatrixProps {
  state?: PresenceState,
  brand?: boolean,
  className?: string
}

function ThemeImage({ name, live }: { name: 'presence' | 'mark', live: boolean }) {
  const motion = live && 'motion-safe:animate-alia-breathe';
  return (
    <>
      <img alt="" className={cn('dark:hidden', motion)} src={`/alia/${name}.svg`} />
      <img alt="" className={cn('hidden dark:block', motion)} src={`/alia/${name}-dark.svg`} />
    </>
  );
}

export function PresenceMatrix({ state = 'idle', brand, className }: PresenceMatrixProps) {
  return (
    <span aria-hidden className={cn('inline-flex shrink-0', state === 'offline' && 'opacity-50 grayscale', className)}>
      {brand ? <img alt="" src="/alia/sign-in.svg" /> : <ThemeImage live={state === 'idle'} name="presence" />}
    </span>
  );
}

/** Dots of a square grid that fall inside a circle of `radius` around (`centre`, `centre`). */
function discDots(size: number, pitch: number, inset: number): Array<{ x: number, y: number }> {
  const centre = size / 2;
  const radius = centre - inset / 2;
  const dots: Array<{ x: number, y: number }> = [];
  for (let x = inset; x <= size - inset + 0.01; x += pitch) {
    for (let y = inset; y <= size - inset + 0.01; y += pitch) {
      if (Math.hypot(x - centre, y - centre) <= radius) dots.push({ x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10 });
    }
  }
  return dots;
}

/** Round Alia mark beside her messages and on the phone navigation button. */
export function AliaMark({ className, online }: { className?: string, online?: boolean | null }) {
  return (
    <span aria-hidden className={cn('inline-flex size-8 shrink-0 items-center justify-center rounded-full border border-input bg-card shadow-alia', online === false && 'grayscale', className)}>
      <ThemeImage live={online === true} name="mark" />
    </span>
  );
}

const FIELD_SIZE = 80;
const FIELD_PITCH = 6.4;
const FIELD_DOTS = discDots(FIELD_SIZE, FIELD_PITCH, 4.8);
/** Calibrated safe envelope, in field coordinates (Figma: dashed rounded box). */
const ENVELOPE = { x: 15, y: 22, width: 50, height: 36 };
/** Degrees per field unit: ±30° spans the disc. */
const DEG_TO_FIELD = 35 / 30;

function nearestDot(x: number, y: number) {
  let best = FIELD_DOTS[0];
  for (let i = 0, len = FIELD_DOTS.length; i < len; i++) {
    const dot = FIELD_DOTS[i];
    if (Math.hypot(dot.x - x, dot.y - y) < Math.hypot(best.x - x, best.y - y)) best = dot;
  }
  return best;
}

function formatDegrees(degrees: number): string {
  const value = Math.round(degrees * 10) / 10;
  if (value === 0) return '0°';
  return `${value > 0 ? '+' : '−'}${Math.abs(value)}°`;
}

interface PostureDiscProps {
  pitch: number,
  yaw: number,
  roll: number,
  showEnvelope?: boolean,
  className?: string
}

/** Neck posture: the vermilion dot is the current pose, the dashed box the safe envelope. */
export function PostureDisc({ pitch, yaw, roll, showEnvelope = true, className }: PostureDiscProps) {
  const pose = nearestDot(FIELD_SIZE / 2 + yaw * DEG_TO_FIELD, FIELD_SIZE / 2 - pitch * DEG_TO_FIELD);
  const neighbours = new Set([[0, -1], [-1, 0], [1, 0], [0, 1]].map(([dx, dy]) => `${Math.round((pose.x + dx * FIELD_PITCH) * 10) / 10}:${Math.round((pose.y + dy * FIELD_PITCH) * 10) / 10}`));
  const inEnvelope = (x: number, y: number) => x >= ENVELOPE.x && x <= ENVELOPE.x + ENVELOPE.width && y >= ENVELOPE.y && y <= ENVELOPE.y + ENVELOPE.height;
  const readout = [['俯仰', pitch], ['偏航', yaw], ['翻滚', roll]] as const;

  // The design includes a static field for its example pose. Real samples have their own coordinates.
  const samplePose = showEnvelope && pitch === -4 && yaw === 11 && roll === 0;
  return (
    <figure className={cn('flex w-27 shrink-0 flex-col items-center gap-2.5', className)}>
      {samplePose && (
        <div aria-hidden className="relative grid size-22 place-items-center rounded-full border border-input bg-muted dark:hidden">
          <img alt="" src="/alia/icons/posture.svg" />
          <span className="absolute h-9 w-12.5 rounded-lg border border-dashed border-muted-foreground" />
        </div>
      )}
      <svg aria-hidden className={cn('size-22 rounded-full border border-input bg-muted', samplePose && 'hidden dark:block')} viewBox="-4 -4 88 88">
        {FIELD_DOTS.map(({ x, y }) => {
          const key = `${x}:${y}`;
          const isPose = x === pose.x && y === pose.y;
          const near = neighbours.has(key);
          let fill = !showEnvelope || inEnvelope(x, y) ? 'fill-muted-foreground' : 'fill-alia-dot';
          if (isPose || near) fill = 'fill-alia-pulse';
          return <circle className={fill} cx={x} cy={y} key={key} r={isPose ? 2.75 : (near ? 1.2 : 1)} />;
        })}
        {showEnvelope && <rect className="stroke-muted-foreground" fill="none" height={ENVELOPE.height} rx="10" strokeDasharray="3 2" width={ENVELOPE.width} x={ENVELOPE.x} y={ENVELOPE.y} />}
      </svg>
      <figcaption className="flex gap-4 whitespace-nowrap">
        {readout.map(([label, value]) => (
          <span className="flex flex-col items-center" key={label}>
            <span className="text-muted-foreground text-xs">{label}</span>
            <span className="font-medium text-[13px] leading-5 tabular-nums">{formatDegrees(value)}</span>
          </span>
        ))}
      </figcaption>
    </figure>
  );
}
