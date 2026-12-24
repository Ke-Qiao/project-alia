import {
  ActivityIcon,
  BlocksIcon,
  BrainIcon,
  CpuIcon,
  MessagesSquareIcon,
  PuzzleIcon,
  SettingsIcon,
  SmileIcon,
  WorkflowIcon
} from 'lucide-react';
import type { LucideIcon } from 'lucide-react';

export interface NavItem {
  href: string,
  label: string,
  icon: LucideIcon,
  glyph: string
}

const CHAT = { href: '/conversations', label: '对话', icon: MessagesSquareIcon, glyph: 'chat' };
const HOME = { href: '/', label: '现场', icon: ActivityIcon, glyph: 'activity' };
const ACTIONS = { href: '/actions', label: '动作', icon: BlocksIcon, glyph: 'actions' };
const MEMORY = { href: '/memory', label: '记忆', icon: BrainIcon, glyph: 'memory' };

/** Sidebar groups, separated by hairlines: what needs me, who Alia is, what she is attached to. */
export const NAV_GROUPS: NavItem[][] = [
  [HOME, CHAT, ACTIONS],
  [
    { href: '/persona', label: '人格', icon: SmileIcon, glyph: 'persona' },
    { href: '/capabilities', label: '能力', icon: PuzzleIcon, glyph: 'capabilities' },
    { href: '/capabilities/graphs', label: '接线工作台', icon: WorkflowIcon, glyph: 'graphs' }
  ],
  [
    { href: '/devices', label: '设备', icon: CpuIcon, glyph: 'device' },
    MEMORY
  ]
];

export const SETTINGS_NAV: NavItem = { href: '/settings', label: '设置', icon: SettingsIcon, glyph: 'settings' };

/** Mobile tab bar: the four places people go most. */
export const TAB_BAR: NavItem[] = [CHAT, HOME, ACTIONS, MEMORY];

/** A deep link on a phone must also have a way out when there is no browser history. */
export function parentPage(pathname: string) {
  if (pathname.startsWith('/actions/')) return '/actions';
  if (pathname.startsWith('/capabilities/')) {
    const start = '/capabilities/'.length;
    const slash = pathname.indexOf('/', start);
    if (slash > start) {
      const category = pathname.slice(start, slash);
      return `/capabilities/${category}${category === 'services' ? '?view=all' : ''}`;
    }
    return '/capabilities';
  }
  if (isActive(pathname, '/settings/device') || isActive(pathname, '/settings/devices')) return '/devices';
  return '/';
}

export function isActive(pathname: string, href: string): boolean {
  if (href === '/capabilities' && pathname === '/capabilities/graphs') return false;
  return href === '/' ? pathname === '/' : pathname === href || pathname.startsWith(`${href}/`);
}

const ALL_NAV = [...NAV_GROUPS.flat(), SETTINGS_NAV];

export function sectionFor(pathname: string): NavItem | undefined {
  return ALL_NAV.find(item => isActive(pathname, item.href));
}
