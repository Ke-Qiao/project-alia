import { ChevronRightIcon } from 'lucide-react';

import { PresenceMatrix } from '@/components/alia/dot-field';
import { RequireGuest } from '@/components/auth/session-guard';
import { MockBadge } from '@/components/mock-badge';
import { aliaApiUrl } from '@/lib/api-url';
import { mockEnabled } from '@/lib/mock';

export default function AuthLayout({ children }: React.PropsWithChildren) {
  return (
    <RequireGuest>
      <main className="flex flex-1 flex-col items-center justify-center gap-6 bg-muted px-4 py-12">
        <div className="flex flex-col items-center gap-3">
          <PresenceMatrix brand />
          <span className="font-medium text-2xl">Alia</span>
        </div>
        {children}
        <div className="flex max-w-full items-start justify-center gap-3 text-muted-foreground text-xs">
          <MockBadge />
          <details className="group min-w-0 max-w-60">
            <summary className="flex min-h-5.5 w-fit cursor-pointer list-none items-center gap-1 rounded-sm hover:text-foreground focus-visible:ring-2 pointer-coarse:py-1 [&::-webkit-details-marker]:hidden">
              连接详情
              <ChevronRightIcon aria-hidden className="size-3 transition-transform group-open:rotate-90" />
            </summary>
            <p className="mt-2 wrap-anywhere leading-5">
              {mockEnabled ? '数据只保存在当前浏览器中，不会连接真实服务或设备。' : <>服务地址 <span className="font-mono">{aliaApiUrl}</span></>}
            </p>
          </details>
        </div>
      </main>
    </RequireGuest>
  );
}
