'use client';

import { ChevronRightIcon } from 'lucide-react';

import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from '@/components/ui/collapsible';
import { cn } from '@/lib/utils';

interface DisclosureProps {
  label: React.ReactNode,
  /** What is inside, so the user can decide whether to open it. */
  hint?: React.ReactNode,
  children: React.ReactNode,
  className?: string
}

/** A collapsed row such as 诊断详情 or 动作参数与来源. */
export function Disclosure({ label, hint, children, className }: DisclosureProps) {
  return (
    <Collapsible className={className}>
      <CollapsibleTrigger className="group flex items-center gap-2 rounded-md py-1 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring">
        <ChevronRightIcon aria-hidden className="size-4 text-muted-foreground transition-transform group-data-panel-open:rotate-90" />
        <span className="font-medium">{label}</span>
        {hint ? <span className="text-muted-foreground text-xs">{hint}</span> : null}
      </CollapsibleTrigger>
      <CollapsiblePanel>
        <div className="pt-2 ps-6">{children}</div>
      </CollapsiblePanel>
    </Collapsible>
  );
}

/** IDs, digests and versions: the only place the console uses monospace. */
export function DiagnosticList({ items, className }: { items: Array<[label: string, value: string | null | undefined]>, className?: string }) {
  return (
    <dl className={cn('grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-xs', className)}>
      {items.flatMap(([label, value]) => (value == null || value === ''
        ? []
        : [(
          <div className="contents" key={label}>
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="min-w-0 break-all font-mono">{value}</dd>
          </div>
        )]))}
    </dl>
  );
}

export function Diagnostics({ hint, items, className }: { hint: string, items: Array<[string, string | null | undefined]>, className?: string }) {
  return (
    <Disclosure className={className} hint={hint} label="诊断详情">
      <DiagnosticList items={items} />
    </Disclosure>
  );
}
