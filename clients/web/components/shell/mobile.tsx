'use client';

import { BrainIcon, ChevronRightIcon, CpuIcon, LogOutIcon, MenuIcon, MoonIcon, PuzzleIcon, ShieldIcon, SmileIcon, SparklesIcon, SunIcon, UserIcon } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import Link from 'next/link';
import { useRouter } from 'next/navigation';

import { Choice } from '@/components/alia/choice';
import { DeviceState } from '@/components/alia/device-state';
import { AliaMark } from '@/components/alia/dot-field';
import { RowList } from '@/components/alia/frame-section';
import { StatusBadge } from '@/components/alia/status-badge';
import { MobilePageHeader } from '@/components/shell/mobile-page-header';
import { useCrumbPage } from '@/components/shell/crumbs';
import { isActive, parentPage, sectionFor, TAB_BAR } from '@/components/shell/nav';
import { OfflineNotice } from '@/components/shell/offline-notice';
import { useSignOut } from '@/components/shell/use-sign-out';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { Frame, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/frame';
import { useSidebar } from '@/components/ui/sidebar';
import { Sheet, SheetDescription, SheetPopup, SheetTitle } from '@/components/ui/sheet';
import { useMemorySummary } from '@/lib/console/memory-summary';
import { useActivePersonaLabel } from '@/lib/console/persona';
import { useServiceSummary } from '@/lib/console/service-summary';
import { ROLE_LABELS, useSession } from '@/lib/auth/session';
import { COMPANION_MODE_LABELS } from '@/lib/console/presence';
import type { usePresence } from '@/lib/console/presence';
import { usePreview } from '@/lib/preview/store';
import { setTheme, useTheme } from '@/lib/theme';
import { cn } from '@/lib/utils';

type Presence = ReturnType<typeof usePresence>;

function DrawerRow({ href, icon: Icon, label, value, onNavigate }: { href: string, icon: LucideIcon, label: string, value?: React.ReactNode, onNavigate: () => void }) {
  return (
    <li>
      <Link className="flex items-center gap-2.5 px-3 py-3 text-[13px] leading-5 outline-none hover:bg-accent focus-visible:bg-accent" href={href} onClick={onNavigate}>
        <Icon aria-hidden className="size-4 shrink-0 text-muted-foreground" />
        <span className="me-auto shrink-0 font-medium">{label}</span>
        {value ? <span className="min-w-0 truncate text-muted-foreground">{value}</span> : null}
        <ChevronRightIcon aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      </Link>
    </li>
  );
}

function Drawer({ open, onOpenChange, presence }: { open: boolean, onOpenChange: (open: boolean) => void, presence: Presence }) {
  const session = useSession();
  const preview = usePreview();
  const theme = useTheme();
  const signOut = useSignOut();
  const close = () => onOpenChange(false);
  const persona = useActivePersonaLabel();
  const { needsAuthorization } = useServiceSummary(preview, open);
  const { mode } = useMemorySummary(open);
  const isAdmin = session?.user.role === 'admin';

  return (
    <Sheet onOpenChange={onOpenChange} open={open}>
      <SheetPopup className="gap-3 overflow-y-auto overscroll-contain bg-background p-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] *:shrink-0 max-[360px]:w-[calc(100%-1.5rem)]" showCloseButton={false} side="left">
        <SheetTitle className="sr-only">导航</SheetTitle>
        <SheetDescription className="sr-only">其他页面与设置</SheetDescription>
        <Card className="gap-3 p-3">
          <div className="flex items-center gap-3">
            <AliaMark className="size-9" online={presence.device.online} />
            <div className="flex min-w-0 flex-1 flex-col">
              <span className="font-medium text-sm">Alia</span>
              <DeviceState online={presence.device.online}>{presence.statusLine}</DeviceState>
            </div>
            {presence.companionMode && <StatusBadge tone={presence.companionMode === 'shadow' ? 'shadow' : 'neutral'}>{COMPANION_MODE_LABELS[presence.companionMode]}</StatusBadge>}
          </div>
          <div className="flex items-center gap-3 border-t pt-3">
            <Avatar className="border bg-card"><AvatarFallback className="bg-card text-muted-foreground">{session?.user.name.slice(0, 1)}</AvatarFallback></Avatar>
            <div className="flex min-w-0 flex-1 flex-col">
              <span className="truncate font-medium text-sm">{session?.user.name}</span>
              <span className="truncate text-muted-foreground text-xs">{session?.user.email}</span>
            </div>
            {session && <Badge variant="outline">{ROLE_LABELS.get(session.user.role) ?? session.user.role}</Badge>}
          </div>
        </Card>
        <Frame>
          <FrameHeader className="py-2.5"><FrameTitle className="font-normal text-muted-foreground">智能体与能力</FrameTitle></FrameHeader>
          <FramePanel className="p-0">
            <RowList>
              <DrawerRow href="/persona" icon={SmileIcon} label="人格" onNavigate={close} value={persona} />
              <DrawerRow
                href="/capabilities"
                icon={PuzzleIcon}
                label="能力"
                onNavigate={close}
                value={needsAuthorization.length > 0 && <StatusBadge tone="degraded">{needsAuthorization[0]}待授权</StatusBadge>}
              />
              <DrawerRow href="/devices" icon={CpuIcon} label="设备" onNavigate={close} value={presence.device.name} />
            </RowList>
          </FramePanel>
        </Frame>
        <Frame>
          <FrameHeader className="py-2.5"><FrameTitle className="font-normal text-muted-foreground">偏好与系统设置</FrameTitle></FrameHeader>
          <FramePanel className="p-0">
            <RowList>
              <DrawerRow href="/settings/companion" icon={SparklesIcon} label="主动陪伴" onNavigate={close} value={presence.companionMode && COMPANION_MODE_LABELS[presence.companionMode]} />
              <DrawerRow href="/settings/memory" icon={BrainIcon} label="记忆规则" onNavigate={close} value={mode} />
              <DrawerRow href="/settings/account" icon={UserIcon} label="个人账号" onNavigate={close} />
              {isAdmin && <DrawerRow href="/settings/deployment" icon={CpuIcon} label="模型部署" onNavigate={close} />}
              {isAdmin && <DrawerRow href="/settings/members" icon={ShieldIcon} label="成员与访问" onNavigate={close} />}
            </RowList>
          </FramePanel>
        </Frame>
        <div className="mt-auto flex flex-wrap items-center justify-between gap-1.5 border-t pt-3">
          <Choice
            aria-label="外观"
            onValueChange={setTheme}
            options={[{ value: 'light', label: <><SunIcon />浅色</> }, { value: 'dark', label: <><MoonIcon />深色</> }]}
            value={theme}
          />
          <Button onClick={() => { void signOut(); }} variant="ghost">
            <LogOutIcon />退出
          </Button>
        </div>
      </SheetPopup>
    </Sheet>
  );
}

export { MobilePageHeader } from '@/components/shell/mobile-page-header';

export function MobileDrawerTrigger({ online }: { online: boolean | null }) {
  const { setOpenMobile } = useSidebar();
  return (
    <Button aria-haspopup="dialog" aria-label="打开导航" className="relative size-8 rounded-full" onClick={() => setOpenMobile(true)} size="icon-sm" variant="ghost">
      <AliaMark online={online} />
      <span className="absolute -right-0.5 -bottom-0.5 grid size-3 place-items-center rounded-full border bg-card"><MenuIcon className="size-2!" /></span>
    </Button>
  );
}

/** Phone layout from the design: top bar with the Alia Mark (opens the drawer) and a four-tab bar. */
export function MobileShell({ pathname, presence, children }: React.PropsWithChildren<{ pathname: string, presence: Presence }>) {
  const { openMobile, setOpenMobile } = useSidebar();
  const router = useRouter();
  const { subtitle: memorySubtitle } = useMemorySummary(pathname === '/memory', true);
  const chat = isActive(pathname, '/conversations');
  const pushed = isActive(pathname, '/persona') || pathname === '/capabilities';
  const tabPage = chat || TAB_BAR.some(item => item.href === pathname);
  const section = sectionFor(pathname);
  const page = useCrumbPage();

  const title = pathname === '/actions' ? section?.label : page ?? section?.label;
  let subtitle: string | undefined;
  if (pathname === '/' || pathname === '/actions') subtitle = presence.statusLine;
  if (pathname === '/memory') subtitle = memorySubtitle;
  const secondary = pathname.startsWith('/settings/') || isActive(pathname, '/devices');

  return (
    <div className={cn('flex min-h-dvh w-full min-w-0 flex-col bg-background', chat && 'h-dvh overflow-hidden')}>
      {!pushed && !chat && (
        <MobilePageHeader
          action={secondary && <MobileDrawerTrigger online={presence.device.online} />}
          leading={tabPage ? <MobileDrawerTrigger online={presence.device.online} /> : undefined}
          onBack={tabPage ? undefined : () => router.push(parentPage(pathname))}
          subtitle={subtitle}
          title={title}
        />
      )}
      {presence.actions.offline && <OfflineNotice />}
      <main className={cn('flex min-h-0 min-w-0 flex-1 flex-col wrap-anywhere', !chat && !pushed && 'px-3 pt-3 pb-4')}>{children}</main>
      {tabPage && (
        <nav aria-label="主导航" className="sticky bottom-0 z-10 shrink-0 border-t bg-background pb-[env(safe-area-inset-bottom)]">
          <ul className="grid grid-cols-4 px-2 pt-2.25 pb-2.75">
            {TAB_BAR.map(({ href, label }) => {
              const active = isActive(pathname, href);
              const name = href === '/' ? 'presence' : (href === '/conversations' ? 'chat' : href.slice(1));
              const icon = `/alia/tabs/${name}-${active ? 'on' : 'off'}`;
              return (
                <li className="flex justify-center" key={href}>
                  <Button aria-current={active ? 'page' : undefined} aria-label={label} className="relative h-8.5! w-13! rounded-lg" render={<Link href={href} />} size="icon-lg" variant={active ? 'outline' : 'ghost'}>
                    <img alt="" className="dark:hidden" src={`${icon}-light.svg`} />
                    <img alt="" className="hidden dark:block" src={`${icon}-dark.svg`} />
                    {href === '/actions' && presence.pending.length > 0 && (
                      <Badge className="absolute -top-1 -right-1 h-5! min-w-5! rounded-full border-2 border-background bg-alia-pulse px-0.5 text-xs! text-alia-pulse-foreground" size="sm">{presence.pending.length}</Badge>
                    )}
                  </Button>
                </li>
              );
            })}
          </ul>
          <div aria-hidden className="mx-auto mb-1.25 h-1 w-33.5 rounded-full bg-foreground/20" />
        </nav>
      )}
      <Drawer onOpenChange={setOpenMobile} open={openMobile} presence={presence} />
    </div>
  );
}
