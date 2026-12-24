import { cn } from '@/lib/utils';

/** Plain dot + text, never a pill (the header keeps badges for 模拟数据 only). */
export function DeviceState({ online, children, className }: { online: boolean | null, children: React.ReactNode, className?: string }) {
  return (
    <span className={cn('inline-flex min-w-0 items-center gap-1.5 text-[13px] leading-5 text-muted-foreground', className)}>
      {online === true && <img alt="" className="shrink-0 dark:hidden" src="/alia/icons/connected.svg" />}
      <span
        aria-hidden
        className={cn('size-1.5 shrink-0 rounded-full', online === true && 'hidden bg-success dark:block', online === false && 'bg-destructive', online === null && 'bg-alia-dot')}
      />
      {children}
    </span>
  );
}
