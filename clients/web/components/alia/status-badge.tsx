import { Badge } from '@/components/ui/badge';
import { cn } from '@/lib/utils';

type BadgeVariant = React.ComponentProps<typeof Badge>['variant'];

/**
 * Figma "Badge" statuses. The sigil says how sure we are (confirmed, waiting,
 * simulated, unknown); the colour says how it turned out.
 */
export type StatusTone =
  | 'verified'
  | 'failed'
  | 'proposed'
  | 'degraded'
  | 'streaming'
  | 'unknown'
  | 'shadow'
  | 'mock'
  | 'signal'
  | 'neutral';

type SigilShape = 'square' | 'ring' | 'half' | 'dashed' | null;

const TONES: Record<StatusTone, { variant: BadgeVariant, sigil: SigilShape, className?: string }> = {
  verified: { variant: 'success', sigil: 'square' },
  failed: { variant: 'error', sigil: 'square' },
  proposed: { variant: 'warning', sigil: 'ring', className: 'bg-warning/10' },
  degraded: { variant: 'warning', sigil: 'half' },
  streaming: { variant: 'secondary', sigil: 'half' },
  unknown: { variant: 'outline', sigil: 'dashed', className: 'border-dashed border-muted-foreground bg-transparent text-muted-foreground' },
  shadow: { variant: 'secondary', sigil: 'ring', className: 'text-muted-foreground' },
  mock: { variant: 'warning', sigil: 'ring', className: 'border-dashed border-warning bg-transparent' },
  signal: { variant: 'error', sigil: 'square', className: 'bg-alia-pulse-tint text-alia-pulse-label' },
  neutral: { variant: 'outline', sigil: null, className: 'text-muted-foreground' }
};

const SIGIL_COLOR: Partial<Record<StatusTone, string>> = {
  verified: 'text-success',
  failed: 'text-destructive',
  signal: 'text-alia-pulse'
};

export function Sigil({ shape, className }: { shape: Exclude<SigilShape, null>, className?: string }) {
  return (
    <svg aria-hidden className={cn('size-2 shrink-0', className)} fill="none" viewBox="0 0 8 8">
      {shape === 'square' && <rect fill="currentColor" height="7" rx="2" width="7" x="0.5" y="0.5" />}
      {shape !== 'square' && (
        <circle cx="4" cy="4" r="3.25" stroke="currentColor" strokeDasharray={shape === 'dashed' ? '1.6 1.2' : undefined} strokeWidth="1.5" />
      )}
      {shape === 'half' && <path d="M4 0a4 4 0 0 1 0 8z" fill="currentColor" />}
    </svg>
  );
}

interface StatusBadgeProps extends Omit<React.ComponentProps<typeof Badge>, 'variant'> {
  tone: StatusTone
}

export function StatusBadge({ tone, className, children, ...props }: StatusBadgeProps) {
  const { variant, sigil, className: toneClassName } = TONES[tone];
  const ring = tone === 'shadow' ? 'shadow' : 'pending';
  return (
    <Badge
      className={cn(
        'gap-1.25 rounded-sm ps-1.25 pe-1.5 text-xs',
        tone === 'mock' ? 'h-5.5 ps-1.5 pe-1.75 sm:h-5.5' : 'min-h-5 h-auto py-px sm:h-auto',
        toneClassName, className
      )}
      variant={variant}
      {...props}
    >
      {sigil === 'ring'
        ? <><img alt="" className="shrink-0 dark:hidden" src={`/alia/icons/${ring}.svg`} /><Sigil className="hidden dark:block" shape="ring" /></>
        : sigil && <Sigil className={cn('opacity-100', SIGIL_COLOR[tone])} shape={sigil} />}
      {children}
    </Badge>
  );
}
