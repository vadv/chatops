import { Menu as MenuIcon } from 'lucide-react';
import { toggleSidebar, useSidebar } from '../../lib/shell';
import { IconButton } from './IconButton';

/** The sidebar's switch, on every page: collapse or bring back on a wide screen, open or
 *  close the drawer on a narrow one. ⌘B does the same. */
export function Hamburger() {
  const { open } = useSidebar();
  return (
    <IconButton label={open ? 'Hide the sidebar (⌘B)' : 'Show the sidebar (⌘B)'} icon={<MenuIcon size={17} />} onClick={toggleSidebar} />
  );
}
