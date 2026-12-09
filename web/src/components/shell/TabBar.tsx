// The bottom bar of a phone (§10.1). Four places, and no fifth: a thread has its composer where
// this would be, so the bar is only for the screens that start somewhere.

import { CalendarClock, MessageSquare, MoreHorizontal, Zap } from 'lucide-react';
import { cx } from '../../lib/cx';
import { navigate } from '../../lib/router';
import { toggleSidebar, useSidebar } from '../../lib/shell';

const TABS = [
  { key: 'now', label: 'Now', icon: Zap, run: () => navigate('/') },
  { key: 'chats', label: 'Chats', icon: MessageSquare, run: () => toggleSidebar() },
  { key: 'jobs', label: 'Schedule', icon: CalendarClock, run: () => navigate('/jobs') },
  { key: 'more', label: 'More', icon: MoreHorizontal, run: () => navigate('/admin/prompts') },
] as const;

/**
 * Which tab is this. `Chats` is the one that is not a page: on a phone the explorer is the rail
 * that slides in, so it is current while it is open and nowhere else.
 */
export function activeTab(page: string | undefined, open: boolean): string {
  if (open) return 'chats';
  if (page === 'admin') return 'more';
  if (page === 'jobs') return 'jobs';
  return 'now';
}

export function TabBar({ page }: { page: string | undefined }) {
  const { drawer } = useSidebar();
  const here = activeTab(page, drawer);

  return (
    <nav className="tabbar" aria-label="Places">
      {TABS.map((tab) => (
        <button
          key={tab.key}
          type="button"
          className={cx('tabbar-tab', here === tab.key && 'on')}
          aria-current={here === tab.key ? 'page' : undefined}
          onClick={tab.run}
        >
          <tab.icon size={18} />
          <span>{tab.label}</span>
        </button>
      ))}
    </nav>
  );
}
