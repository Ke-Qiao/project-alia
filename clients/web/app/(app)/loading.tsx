import { Skeleton } from '@/components/ui/skeleton';

export default function PageLoading() {
  return (
    <div aria-live="polite" className="mx-auto flex w-full max-w-4xl flex-col gap-4 py-2" role="status">
      <span className="sr-only">正在加载页面</span>
      <Skeleton className="h-7 w-28" />
      <Skeleton className="h-4 w-2/3" />
      <Skeleton className="h-36 rounded-xl" />
    </div>
  );
}
