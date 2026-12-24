'use client';

import { useState } from 'react';

import { StatusBadge } from '@/components/alia/status-badge';
import { Button } from '@/components/ui/button';
import { Dialog, DialogDescription, DialogHeader, DialogPanel, DialogPopup, DialogTitle, DialogTrigger } from '@/components/ui/dialog';
import { useSession } from '@/lib/auth/session';
import { actionPhase, expiryLabel, useActions, useRevalidateAll } from '@/lib/console/actions';
import { syncClock, useNow } from '@/lib/console/time';
import { mockEnabled } from '@/lib/mock';
import { mockDataset } from '@/lib/mock/dataset';
import type { MockHost } from '@/lib/mock/host';

type Controls = MockHost['controls'];

/** Only mounted inside an open dialog on the demo account. No operation calls a real device. */
function DemoScenarios({ controls, close }: { controls: Controls, close: () => void }) {
  const { views } = useActions();
  const now = useNow();
  const refresh = useRevalidateAll();
  const device = controls.deviceState();
  const online = device === 'online';
  const samples = views.filter(view => mockDataset.approvalExamples.some(example => example.id === view.id));

  function show(apply: () => void) {
    apply();
    syncClock();
    close();
    void refresh();
  }

  return (
    <DialogPanel>
      <div className="flex flex-col divide-y">
        <div className="flex flex-wrap items-center justify-between gap-2 py-3">
          <span className="font-medium text-sm">书桌 Pi-5</span>
          {device === 'unbound'
            ? <span className="text-muted-foreground text-sm">已解除绑定</span>
            : <Button onClick={() => show(() => controls.setDeviceOnline(!online))} size="sm" variant="outline">{online ? '模拟设备离线' : '恢复设备连接'}</Button>}
        </div>
        {samples.map(view => {
          const phase = actionPhase(view.record, now);
          const running = phase === 'dispatched' || phase === 'unknown';
          return (
            <div className="flex flex-wrap items-center gap-2 py-3" key={view.id}>
              <span className="me-auto flex flex-col gap-0.5 font-medium text-sm">
                {view.title}
                {phase === 'pending' && <span className="font-normal text-muted-foreground text-xs">{expiryLabel(view.record, now)}</span>}
              </span>
              {phase === 'pending' && <Button onClick={() => show(() => controls.expireApproval(view.id))} size="sm" variant="outline">模拟过期</Button>}
              {phase === 'dispatched' && <Button onClick={() => show(() => controls.timeoutEffect(view.id))} size="sm" variant="outline">模拟超时</Button>}
              {running && <Button disabled={view.kind.physical && !online} onClick={() => show(() => controls.completeEffect(view.id))} size="sm" variant="outline">收到回执</Button>}
              {!running && phase !== 'pending' && <span className="text-muted-foreground text-sm">{phase === 'expired' ? '已过期' : '已结束'}</span>}
            </div>
          );
        })}
        <div className="flex flex-col items-start gap-2 pt-4">
          <p className="text-[13px] leading-5 text-muted-foreground">重新演示会把转头和调灯这两条示例恢复为待审批，保留你的对话、记忆和设置。</p>
          <Button onClick={() => show(() => controls.replayApprovals())} size="sm">重新演示审批</Button>
        </div>
      </div>
    </DialogPanel>
  );
}

function DemoBadge({ short }: { short: boolean }) {
  const session = useSession();
  const [open, setOpen] = useState(false);
  const badge = <StatusBadge title="浏览器中的模拟数据" tone="mock">{short ? '模拟' : '模拟数据'}</StatusBadge>;
  if (session?.user.id !== mockDataset.accounts[0].user.id) return badge;
  return (
    <Dialog onOpenChange={setOpen} open={open}>
      <DialogTrigger
        aria-label="模拟数据，选择演示情景"
        className="relative inline-flex shrink-0 cursor-pointer rounded-sm outline-none hover:bg-warning/10 focus-visible:ring-2 focus-visible:ring-ring pointer-coarse:after:absolute pointer-coarse:after:inset-x-0 pointer-coarse:after:-inset-y-[11px]"
      >
        {badge}
      </DialogTrigger>
      <DialogPopup className="max-w-md" closeProps={{ 'aria-label': '关闭演示情景' }} portalProps={{ className: 'relative z-70' }}>
        <DialogHeader>
          <DialogTitle>演示情景</DialogTitle>
          <DialogDescription>只改变此浏览器中的示例，所有指令都不会发给真实设备。</DialogDescription>
        </DialogHeader>
        {open && window.aliaMock && <DemoScenarios close={() => setOpen(false)} controls={window.aliaMock} />}
      </DialogPopup>
    </Dialog>
  );
}

export function MockBadge({ short = false }: { short?: boolean }) {
  return mockEnabled ? <DemoBadge short={short} /> : null;
}
