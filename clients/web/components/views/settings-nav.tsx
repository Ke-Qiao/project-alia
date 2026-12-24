'use client';

import Link from 'next/link';
import { usePathname } from 'next/navigation';

import { SidebarGroup, SidebarGroupLabel, SidebarMenu, SidebarMenuButton, SidebarMenuItem } from '@/components/ui/sidebar';
import { useSession } from '@/lib/auth/session';
import { useDevice } from '@/lib/console/presence';
import { mockEnabled } from '@/lib/mock';

/** 个人 / 设备 / 管理员 groups; 成员与访问 only for administrators. */
export function SettingsNav() {
  const pathname = usePathname();
  const session = useSession();
  const device = useDevice();
  const groups = [
    { label: '个人', items: [{ href: '/settings/account', label: '个人账号' }, { href: '/settings/companion', label: '主动陪伴' }, { href: '/settings/memory', label: '记忆' }] },
    { label: '设备', items: [{ href: mockEnabled ? '/settings/devices/pi-5' : '/settings/device', label: device.name }] },
    ...(session?.user.role === 'admin' ? [{ label: '管理员', items: [{ href: '/settings/deployment', label: '模型部署' }, { href: '/settings/members', label: '成员与访问' }] }] : [])
  ];

  return (
    <nav aria-label="设置" className="w-36 shrink-0 max-md:hidden lg:w-50">
      {groups.map(group => (
        <SidebarGroup className="p-0 pb-3" key={group.label}>
          <SidebarGroupLabel className="text-faint">{group.label}</SidebarGroupLabel>
          <SidebarMenu>
            {group.items.map(item => (
              <SidebarMenuItem key={item.href}>
                <SidebarMenuButton aria-current={pathname === item.href ? 'page' : undefined} isActive={pathname === item.href} render={<Link href={item.href} />}>
                  <span>{item.label}</span>
                </SidebarMenuButton>
              </SidebarMenuItem>
            ))}
          </SidebarMenu>
        </SidebarGroup>
      ))}
    </nav>
  );
}
