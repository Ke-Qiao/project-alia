import { CheckIcon, InboxIcon, LightbulbIcon } from 'lucide-react';

import { Sigil } from '@/components/alia/status-badge';
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { Button } from '@/components/ui/button';
import type { StepState } from '@/lib/console/actions';
import { cn } from '@/lib/utils';

export interface Step {
  title: React.ReactNode,
  description?: React.ReactNode,
  /** Monospace reference shown under the description, e.g. an effect id. */
  reference?: string,
  state: StepState,
  aside?: React.ReactNode
}

const SIGIL: Record<StepState, { shape: 'square' | 'half' | 'ring', className: string }> = {
  done: { shape: 'square', className: 'text-success' },
  active: { shape: 'half', className: 'text-foreground' },
  pending: { shape: 'ring', className: 'text-warning' },
  failed: { shape: 'square', className: 'text-destructive' }
};

/** Figma "Trace Step": a vertical run of steps joined by a hairline. */
export function Steps({ steps, className, compact }: { steps: Step[], className?: string, compact?: boolean }) {
  return (
    <ol className={cn('flex flex-col', className)}>
      {steps.map((step, index) => {
        const sigil = SIGIL[step.state];
        const last = index === steps.length - 1;
        return (
          // eslint-disable-next-line @eslint-react/no-array-index-key -- steps are positional
          <li className="grid grid-cols-[0.5rem_minmax(0,1fr)_auto] gap-x-3 wrap-anywhere" key={index}>
            <div className="flex flex-col items-center pt-1.5">
              <Sigil className={sigil.className} shape={sigil.shape} />
              {!last && <span className="mt-1.5 w-px flex-1 bg-border" />}
            </div>
            <div className={cn('flex min-w-0 flex-col', compact ? 'min-h-14' : 'gap-0.5', !last && 'pb-4')}>
              <span className="font-medium text-sm">{step.title}</span>
              {step.description ? <span className={cn('text-muted-foreground text-sm', compact && 'text-[13px] leading-5')}>{step.description}</span> : null}
              {step.reference && <span className="font-mono text-faint text-xs">{step.reference}</span>}
            </div>
            <span className="pt-0.5 text-faint text-xs tabular-nums">{step.aside}</span>
          </li>
        );
      })}
    </ol>
  );
}

interface EmptyStateProps {
  title: React.ReactNode,
  description?: React.ReactNode,
  action?: React.ReactNode,
  className?: string,
  compact?: boolean
}

/** coss Empty with the fanned icon cards used across the design. */
export function EmptyState({ title, description, action, className, compact }: EmptyStateProps) {
  return (
    <Empty className={cn(compact ? 'py-8 md:py-10' : 'py-10 md:py-14', className)}>
      <EmptyHeader className="max-w-full">
        <EmptyMedia aria-hidden className="mb-4 flex h-14 w-30 items-center justify-center">
          <span className="absolute -translate-x-7.5 translate-y-0.5 -rotate-10 rounded-md border border-input bg-card p-[7.5px] shadow-alia">
            <img alt="" className="dark:hidden" src="/alia/icons/idea.svg" />
            <LightbulbIcon className="hidden size-3.5 dark:block" />
          </span>
          <span className="absolute translate-x-7.5 translate-y-0.5 rotate-10 rounded-md border border-input bg-card p-[7.5px] shadow-alia">
            <img alt="" className="dark:hidden" src="/alia/icons/check.svg" />
            <CheckIcon className="hidden size-3.5 dark:block" />
          </span>
          <span className="relative grid size-9 place-items-center rounded-md border border-input bg-card shadow-alia">
            <img alt="" className="dark:hidden" src="/alia/icons/inbox.svg" />
            <InboxIcon className="hidden size-4 dark:block" />
          </span>
        </EmptyMedia>
        <EmptyTitle className="font-medium text-sm">{title}</EmptyTitle>
        {description ? <EmptyDescription className="text-[13px] leading-5 wrap-anywhere">{description}</EmptyDescription> : null}
      </EmptyHeader>
      {action}
    </Empty>
  );
}

/**
 * Shown where the server has no published endpoint for the data yet, so the
 * console never shows invented content as if it were real, and offers no buttons that would do nothing.
 */
export function Unavailable({ what, className, onRetry }: { what: string, className?: string, onRetry?: () => void }) {
  return (
    <EmptyState
      action={onRetry && <Button onClick={onRetry} size="sm" variant="outline">重新读取</Button>}
      className={className}
      description="服务端还没有开放这部分接口，接入后会显示在这里。"
      title={`${what}暂未接入`}
    />
  );
}
