import { ChevronRightIcon } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import Link from 'next/link';

import { cn } from '@/lib/utils';

/** Square 32×32 tile (40 in a page heading) holding a capability or action icon. */
export function IconTile({ icon: Icon, size = 'default', className }: { icon: LucideIcon, size?: 'default' | 'lg', className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        'inline-flex shrink-0 items-center justify-center rounded-md bg-warning/10 text-foreground',
        size === 'lg' ? 'size-10 rounded-lg [&_svg]:size-5' : 'size-8 [&_svg]:size-4',
        className
      )}
    >
      <Icon />
    </span>
  );
}

export interface DetailItem {
  label: React.ReactNode,
  value: React.ReactNode
}

/** Label / value rows, such as 执行内容 and 占用部件 on a request. */
export function DetailList({ items, className }: { items: DetailItem[], className?: string }) {
  return (
    <dl className={cn('grid grid-cols-[6rem_1fr] gap-x-4 gap-y-2 text-sm', className)}>
      {items.map((item, index) => (
        // Labels may repeat, so the position is the stable identity here.
        // eslint-disable-next-line @eslint-react/no-array-index-key -- static, never reordered
        <div className="contents" key={index}>
          <dt className="text-muted-foreground">{item.label}</dt>
          <dd className="min-w-0">{item.value}</dd>
        </div>
      ))}
    </dl>
  );
}

interface ListRowProps {
  icon?: LucideIcon,
  title: React.ReactNode,
  description?: React.ReactNode,
  /** Right-hand meta text, such as 依赖 2 项工具. */
  meta?: React.ReactNode,
  /** A badge or button after the meta. */
  trailing?: React.ReactNode,
  href?: string,
  /** Defaults to shown for links. */
  chevron?: boolean,
  /** In a narrow panel put status and actions below the text instead of squeezing it. */
  stackOnNarrow?: boolean,
  selected?: boolean,
  muted?: boolean,
  className?: string,
  onClick?: () => void
}

/** One row of a list card: optional icon tile, title over description, meta and status on the right. */
export function ListRow({ icon, title, description, meta, trailing, href, chevron = href !== undefined, stackOnNarrow, selected, muted, className, onClick }: ListRowProps) {
  const body = (
    <>
      {icon && <IconTile icon={icon} />}
      <div className={cn('contents', stackOnNarrow && 'wrap-anywhere @max-lg:flex @max-lg:min-w-0 @max-lg:flex-1 @max-lg:flex-col @max-lg:gap-1.5')}>
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <div className={cn('font-medium text-sm', !stackOnNarrow && 'truncate', muted && 'text-muted-foreground')}>{title}</div>
          {description ? <div className="text-muted-foreground text-sm">{description}</div> : null}
        </div>
        {meta || trailing
          ? (
            <div className={cn('contents', stackOnNarrow && '@max-lg:flex @max-lg:flex-wrap @max-lg:items-center @max-lg:gap-x-2 @max-lg:gap-y-1')}>
              {meta ? <div className={cn('text-muted-foreground text-sm', stackOnNarrow ? 'min-w-0 @max-lg:text-xs' : 'shrink-0')}>{meta}</div> : null}
              {trailing ? <div className="flex shrink-0 items-center gap-2">{trailing}</div> : null}
            </div>
          )
          : null}
      </div>
      {chevron && <ChevronRightIcon aria-hidden className="size-4 shrink-0 text-muted-foreground" />}
    </>
  );
  const rowClassName = cn(
    'flex w-full items-center gap-3 px-4 py-3 text-start',
    (href || onClick) && 'outline-none transition-colors hover:bg-accent focus-visible:bg-accent',
    selected && 'bg-accent',
    className
  );

  let content = <div className={rowClassName}>{body}</div>;
  if (href) content = <Link className={rowClassName} href={href}>{body}</Link>;
  else if (onClick) content = <button aria-pressed={selected} className={rowClassName} onClick={onClick} type="button">{body}</button>;
  return <li className={stackOnNarrow ? '@container' : undefined}>{content}</li>;
}
