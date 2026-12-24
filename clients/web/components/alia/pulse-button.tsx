import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

/**
 * The one vermilion action on a decision: 批准, 保存设置. Everything else uses
 * the coss variants unchanged.
 */
export function PulseButton({ className, ...props }: React.ComponentProps<typeof Button>) {
  return (
    <Button
      className={cn('border-alia-pulse bg-alia-pulse text-alia-pulse-foreground shadow-alia-pulse/24 hover:bg-alia-pulse hover:brightness-95 data-pressed:bg-alia-pulse dark:hover:brightness-110', className)}
      {...props}
    />
  );
}
