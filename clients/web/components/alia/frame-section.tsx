import { Frame, FrameDescription, FrameFooter, FrameHeader, FrameTitle } from '@/components/ui/frame';
import { cn } from '@/lib/utils';

interface FrameSectionProps extends Omit<React.ComponentProps<typeof Frame>, 'title'> {
  title: React.ReactNode,
  description?: React.ReactNode,
  /** A badge or a ghost button on the right of the header. */
  action?: React.ReactNode,
  /** A note and, optionally, one button, on the tray below the panels. */
  footer?: React.ReactNode,
  footerClassName?: string,
  compact?: boolean
}

/**
 * A coss Frame with its title on the tray: the muted tray holds one or more
 * raised FramePanels. Reserved for things that belong together and are acted on as a whole.
 */
export function FrameSection({ title, description, action, footer, footerClassName, children, className, compact, ...props }: FrameSectionProps) {
  return (
    <Frame className={cn('min-w-0', className)} {...props}>
      <FrameHeader className={cn('mb-1 flex-row items-center justify-between gap-3 px-4 pt-4 pb-3 max-md:px-3', compact && 'pe-3 pt-2.5 pb-2')}>
        <div className="flex min-w-0 flex-col gap-0.5">
          <FrameTitle aria-level={2} className="font-medium wrap-anywhere" role="heading">{title}</FrameTitle>
          {description ? <FrameDescription className="text-[13px] leading-5 wrap-anywhere">{description}</FrameDescription> : null}
        </div>
        {action}
      </FrameHeader>
      {children}
      {footer
        ? (
          <FrameFooter className={cn('flex items-center justify-between gap-2 px-4 py-2.5 text-[13px] leading-5 text-muted-foreground max-md:flex-wrap max-md:px-3', compact && 'mt-1 pt-1.5 pe-1.5 pb-1 ps-3.5', footerClassName)}>
            {footer}
          </FrameFooter>
        )
        : null}
    </Frame>
  );
}

/** Rows inside a FramePanel or Card: hairline separated, the row padding provided by ListRow. */
export function RowList({ className, ...props }: React.ComponentProps<'ul'>) {
  return <ul className={cn('flex flex-col divide-y', className)} {...props} />;
}
