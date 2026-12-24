'use client';

import { ArrowLeftIcon } from 'lucide-react';
import { useRouter } from 'next/navigation';

import { useCrumbPage } from '@/components/shell/crumbs';
import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

/** Page column widths used by the design: wide (现场, 记忆, 设备) and the narrower reading column. */
export function PageColumn({ width = 'default', className, ...props }: React.ComponentProps<'div'> & { width?: 'default' | 'wide' }) {
  return (
    <div
      className={cn('mx-auto flex w-full min-w-0 flex-col gap-6 wrap-anywhere', width === 'wide' ? 'max-w-7xl' : 'max-w-4xl', className)}
      {...props}
    />
  );
}

interface PageHeaderProps {
  title: React.ReactNode,
  description?: React.ReactNode,
  /** A 40×40 icon tile before the title, for one capability's page. */
  icon?: React.ReactNode,
  actions?: React.ReactNode,
  className?: string
}

export function PageHeader({ title, description, icon, actions, className }: PageHeaderProps) {
  const page = useCrumbPage();
  const inTopBar = typeof title === 'string' && page === title && !icon;
  return (
    <div className={cn('flex flex-wrap items-end justify-between gap-4', className)}>
      <div className={cn('flex min-w-0 items-center gap-3.5', inTopBar && !description && 'max-md:sr-only')}>
        {icon}
        <div className="flex min-w-0 flex-col gap-1">
          <h1 className={cn('font-heading font-medium text-2xl', inTopBar && 'max-md:sr-only')}>{title}</h1>
          {description ? <div className="text-muted-foreground text-sm">{description}</div> : null}
        </div>
      </div>
      {actions ? <div className="flex items-center gap-2">{actions}</div> : null}
    </div>
  );
}

/** 返回上一页 and its siblings: always a left arrow before the label. */
export function BackButton({ children = '返回上一页', href, size }: { children?: React.ReactNode, href?: string, size?: 'sm' | 'default' }) {
  const router = useRouter();
  return (
    <Button
      className="-ms-2.5 self-start text-[13px] leading-5 max-md:hidden"
      onClick={() => {
        if (href) router.push(href);
        else router.back();
      }}
      size={size}
      variant="ghost"
    >
      <img alt="" className="dark:hidden" src="/alia/icons/back.svg" />
      <ArrowLeftIcon className="hidden dark:block" />
      {children}
    </Button>
  );
}

/** A heading for a group that sits outside any card, such as 当前状态 above the stat cards. */
export function SectionHeading({ title, description, action, className }: { title: React.ReactNode, description?: React.ReactNode, action?: React.ReactNode, className?: string }) {
  return (
    <div className={cn('flex items-center justify-between gap-3', className)}>
      <div className="flex flex-col gap-0.5">
        <h2 className="font-medium text-sm">{title}</h2>
        {description ? <p className="text-[13px] leading-5 text-muted-foreground">{description}</p> : null}
      </div>
      {action}
    </div>
  );
}
