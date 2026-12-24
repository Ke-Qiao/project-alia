'use client';

import { ArrowLeftIcon } from 'lucide-react';

import { MockBadge } from '@/components/mock-badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

interface Props {
  title: React.ReactNode,
  subtitle?: React.ReactNode,
  leading?: React.ReactNode,
  action?: React.ReactNode,
  onBack?: () => void
}

export function MobilePageHeader({ title, subtitle, leading, action, onBack }: Props) {
  return (
    <header className="sticky top-0 z-10 flex h-13 shrink-0 items-center gap-2.5 border-b bg-background px-3.5 md:hidden">
      {leading ?? (onBack && (
        <Button aria-label="返回" onClick={onBack} size="icon-sm" variant="ghost">
          <img alt="" className="dark:hidden" src="/alia/icons/back.svg" />
          <ArrowLeftIcon className="hidden dark:block" />
        </Button>
      ))}
      <div className={cn('flex min-w-0 flex-1 overflow-hidden', onBack ? 'flex-col' : 'items-baseline gap-2')}>
        <span className={cn('truncate font-medium text-sm', subtitle != null && !onBack && 'shrink-0')}>{title}</span>
        {subtitle != null && !onBack && <span aria-hidden className="text-faint text-xs">·</span>}
        {subtitle != null && <span className="truncate text-muted-foreground text-xs">{subtitle}</span>}
      </div>
      {action}
      <MockBadge short />
    </header>
  );
}
