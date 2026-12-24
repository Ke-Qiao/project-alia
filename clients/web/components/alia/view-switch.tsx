import Link from 'next/link';

import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';

/** 当前可用 / 全部, as links so the view is shareable. */
export function ViewSwitch({ base, all, available, total }: { base: string, all: boolean, available: number | null, total: number | null }) {
  return (
    <SegmentedControl aria-label="显示范围">
      <SegmentedControlItem aria-current={all ? undefined : 'page'} render={<Link href={base} />}>
        当前可用{available !== null && <span className="tabular-nums">{available}</span>}
      </SegmentedControlItem>
      <SegmentedControlItem aria-current={all ? 'page' : undefined} render={<Link href={`${base}?view=all`} />}>
        全部{total !== null && <span className="tabular-nums">{total}</span>}
      </SegmentedControlItem>
    </SegmentedControl>
  );
}
