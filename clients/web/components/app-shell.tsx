'use client';

import { LogOutIcon, MoonIcon, PanelLeftIcon } from 'lucide-react';
import Link from 'next/link';
import { usePathname } from 'next/navigation';
import { Fragment } from 'react';

import { DeviceState } from '@/components/alia/device-state';
import { PresenceMatrix } from '@/components/alia/dot-field';
import { StatusBadge } from '@/components/alia/status-badge';
import { MockBadge } from '@/components/mock-badge';
import { CrumbProvider } from '@/components/shell/crumb-provider';
import { useCrumbPage } from '@/components/shell/crumbs';
import { MobileShell } from '@/components/shell/mobile';
import { OfflineNotice } from '@/components/shell/offline-notice';
import { isActive, NAV_GROUPS, sectionFor, SETTINGS_NAV } from '@/components/shell/nav';
import type { NavItem } from '@/components/shell/nav';
import { useSignOut } from '@/components/shell/use-sign-out';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from '@/components/ui/breadcrumb';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarProvider,
  SidebarSeparator,
  useSidebar
} from '@/components/ui/sidebar';
import { useMediaQuery } from '@/hooks/use-media-query';
import { useSession } from '@/lib/auth/session';
import { COMPANION_MODE_LABELS, deviceLine, usePresence } from '@/lib/console/presence';
import { setTheme, useTheme } from '@/lib/theme';
import { cn } from '@/lib/utils';

type Presence = ReturnType<typeof usePresence>;

function PresenceCard({ presence }: { presence: Presence }) {
  const { companionMode, device, statusLine } = presence;
  return (
    <Card className="gap-3 rounded-xl border-input p-3.5 shadow-alia before:hidden">
      <div className="flex items-center justify-between gap-2">
        <span className="font-medium text-foreground text-sm">Alia</span>
        {companionMode && (
          <StatusBadge tone={companionMode === 'enabled' ? 'verified' : (companionMode === 'shadow' ? 'shadow' : 'neutral')}>
            {COMPANION_MODE_LABELS[companionMode]}
          </StatusBadge>
        )}
      </div>
      <PresenceMatrix state={device.online === null ? 'unknown' : (device.online ? 'idle' : 'offline')} />
      <div className="flex flex-col gap-0.5">
        <p className="font-medium text-[13px] leading-5 text-foreground">{statusLine}</p>
        <DeviceState online={device.online}><span className="truncate">{deviceLine(device.name, device.online)}</span></DeviceState>
      </div>
    </Card>
  );
}

function AccountRow() {
  const session = useSession();
  const signOut = useSignOut();
  const name = session?.user.name ?? '';
  return (
    <div className="flex items-center gap-2.5 py-1.5 pe-1 ps-1.5">
      <Link aria-label="个人账号" className="flex min-w-0 flex-1 items-center gap-2.5 rounded-lg outline-none focus-visible:ring-2 focus-visible:ring-ring" href="/settings/account">
        <Avatar className="size-7.5 border border-input bg-card text-[13px]">
          <AvatarFallback className="bg-card text-muted-foreground">{name.slice(0, 1)}</AvatarFallback>
        </Avatar>
        <span className="flex min-w-0 flex-col">
          <span className="truncate font-medium text-[13px] leading-5 text-foreground">{name}</span>
          <span className="truncate text-muted-foreground text-xs">{session?.user.email}</span>
        </span>
      </Link>
      <Button aria-label="退出登录" onClick={() => { void signOut(); }} size="icon-sm" variant="ghost">
        <img alt="" className="dark:hidden" src="/alia/icons/sign-out.svg" />
        <LogOutIcon className="hidden dark:block" />
      </Button>
    </div>
  );
}

function NavLink({ item, pathname }: { item: NavItem, pathname: string }) {
  const { href, label, glyph, icon: Icon } = item;
  const active = isActive(pathname, href);
  return (
    <SidebarMenuButton
      aria-current={active ? 'page' : undefined}
      className="h-8.5 gap-2.5 px-2.5 font-medium text-[13px] leading-5 data-[active=true]:border data-[active=true]:border-input data-[active=true]:shadow-alia"
      isActive={active}
      render={<Link href={href} />}
    >
      <img alt="" className="shrink-0 dark:hidden" src={`/alia/icons/${glyph}.svg`} />
      <Icon className="hidden dark:block" strokeWidth={1.5} />
      <span>{label}</span>
    </SidebarMenuButton>
  );
}

function DesktopSidebar({ pathname, presence }: { pathname: string, presence: Presence }) {
  const { open } = useSidebar();
  return (
    <Sidebar className="p-3" inert={!open} variant="inset">
      <SidebarHeader className="select-none p-0 pb-4">
        <PresenceCard presence={presence} />
      </SidebarHeader>
      <SidebarContent aria-label="主导航" className="gap-0" role="navigation">
        {NAV_GROUPS.map((group, index) => (
          <Fragment key={group[0].href}>
            {index > 0 && <SidebarSeparator className="my-2.25" />}
            <SidebarGroup className="p-0">
              <SidebarMenu className="gap-0.5">
                {group.map(item => (
                  <SidebarMenuItem key={item.href}>
                    <NavLink item={item} pathname={pathname} />
                    {item.href === '/actions' && presence.pending.length > 0 && (
                      <SidebarMenuBadge className="right-2.5 min-w-4.5 rounded-full bg-alia-pulse-tint text-alia-pulse-label">{presence.pending.length}</SidebarMenuBadge>
                    )}
                  </SidebarMenuItem>
                ))}
              </SidebarMenu>
            </SidebarGroup>
          </Fragment>
        ))}
      </SidebarContent>
      <SidebarFooter className="gap-4 p-0 pt-4">
        <SidebarMenu>
          <SidebarMenuItem>
            <NavLink item={SETTINGS_NAV} pathname={pathname} />
          </SidebarMenuItem>
        </SidebarMenu>
        <AccountRow />
      </SidebarFooter>
    </Sidebar>
  );
}

export function ThemeToggle() {
  const theme = useTheme();
  const next = theme === 'dark' ? 'light' : 'dark';
  return (
    <Button aria-label={next === 'dark' ? '切换到深色' : '切换到浅色'} onClick={() => setTheme(next)} size="icon-sm" variant="ghost">
      {theme === 'dark' ? <MoonIcon /> : <img alt="" src="/alia/icons/sun.svg" />}
    </Button>
  );
}

function Header({ pathname, presence }: { pathname: string, presence: Presence }) {
  const section = sectionFor(pathname);
  const page = useCrumbPage();
  const { device, pending } = presence;
  const { open, toggleSidebar } = useSidebar();
  return (
    <header className="sticky top-0 z-10 flex h-13 shrink-0 items-center gap-2 rounded-t-xl border-b bg-background pe-3 ps-2.5">
      <Button aria-expanded={open} aria-label="收起或展开侧边栏" aria-keyshortcuts="Control+b Meta+b" onClick={toggleSidebar} size="icon-sm" variant="ghost">
        <img alt="" className="dark:hidden" src="/alia/icons/panel-left.svg" />
        <PanelLeftIcon className="hidden dark:block" />
      </Button>
      <Breadcrumb className="min-w-0">
        <BreadcrumbList className="flex-nowrap text-[13px] leading-5 [&>li:last-child]:min-w-0 [&>li:last-child>span]:truncate">
          {section && (
            <BreadcrumbItem>
              {page ? <BreadcrumbLink className="text-foreground" render={<Link href={section.href} />}>{section.label}</BreadcrumbLink> : <BreadcrumbPage>{section.label}</BreadcrumbPage>}
            </BreadcrumbItem>
          )}
          {section && page && <BreadcrumbSeparator />}
          {page && <BreadcrumbItem><BreadcrumbPage className="text-muted-foreground">{page}</BreadcrumbPage></BreadcrumbItem>}
        </BreadcrumbList>
      </Breadcrumb>
      <div className="ms-auto flex shrink-0 items-center gap-2">
        <MockBadge />
        <DeviceState className="max-lg:hidden" online={device.online}>{device.online === false ? '设备离线' : (device.online ? '设备在线' : '设备状态未知')}</DeviceState>
        {pending.length > 0 && (
          <Button className="sm:text-[13px]" render={<Link href="/actions" />} size="sm" variant="ghost">{pending.length} 项待审批</Button>
        )}
        <ThemeToggle />
      </div>
    </header>
  );
}

function Shell({ children }: React.PropsWithChildren) {
  const pathname = usePathname();
  // The sidebar component and this shell must agree on one breakpoint.
  const { isMobile } = useSidebar();
  const presence = usePresence();

  if (isMobile) return <MobileShell pathname={pathname} presence={presence}>{children}</MobileShell>;

  return (
    <>
      <DesktopSidebar pathname={pathname} presence={presence} />
      <SidebarInset className={cn('min-w-0 border border-input', isActive(pathname, '/conversations') && 'h-[calc(100dvh-1rem)] overflow-hidden')}>
        <Header pathname={pathname} presence={presence} />
        {presence.actions.offline && <OfflineNotice />}
        {/* 对话 is a full-height three-column workspace; every other page is a padded column. */}
        <div className={cn('flex min-w-0 flex-1 flex-col', isActive(pathname, '/conversations') ? 'min-h-0' : 'px-8 pt-7 pb-9.5 max-lg:px-5')}>{children}</div>
      </SidebarInset>
    </>
  );
}

const SIDEBAR_PREFERENCE = /(?:^|;\s*)sidebar_state=(true|false)(?:;|$)/;

function defaultSidebarOpen(narrow: boolean) {
  if (typeof document === 'undefined') return !narrow;
  try {
    const saved = SIDEBAR_PREFERENCE.exec(document.cookie);
    return saved ? saved[1] === 'true' : !narrow;
  } catch {
    return !narrow;
  }
}

/** Signed-in frame: inset sidebar on desktop; top bar, drawer and tab bar on phones. */
export function AppShell({ children }: React.PropsWithChildren) {
  const tablet = useMediaQuery('md:max-lg');
  return (
    <SidebarProvider defaultOpen={defaultSidebarOpen(tablet)}>
      <CrumbProvider>
        <Shell>{children}</Shell>
      </CrumbProvider>
    </SidebarProvider>
  );
}
