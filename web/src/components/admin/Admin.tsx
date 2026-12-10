// Admin: the system prompt library, the model server and its limits, access keys.
// Every key is an admin key, so this is a place to edit, not a permission boundary.

import { navigate } from '../../lib/router';
import { cx } from '../../lib/cx';
import { Hamburger } from '../ui';
import { Appearance } from './Appearance';
import { Keys } from './Keys';
import { SecretsPanel } from '../hands/SecretsPanel';
import { Notifications } from './Notifications';
import { Storage } from './Storage';
import { Model } from './Model';
import { Prompts } from './Prompts';

// §9.3: the sections are grouped by what they touch. Everything here is a server the service talks
// to; the last group is the browser, and saying so is the point — a setting in it does not follow
// you to another machine.
const GROUPS = [
  [
    'Service',
    [
      ['model', 'Models'],
      ['prompts', 'Prompts'],
      ['keys', 'Keys'],
      ['secrets', 'Secrets'],
      ['storage', 'Storage'],
    ],
  ],
  [
    'This device',
    [
      ['notifications', 'Notifications'],
      ['appearance', 'Appearance'],
    ],
  ],
] as const;

const TABS: readonly string[] = GROUPS.flatMap(([, items]) => items.map(([id]) => id));

export function Admin({ tab }: { tab: string }) {
  const current = TABS.includes(tab) ? tab : 'prompts';

  return (
    <div className="page">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <div className="crumbs">
            <button type="button" className="crumb" onClick={() => navigate('/')}>
              chat
            </button>
            <span className="crumb-sep">›</span>
            <span>admin</span>
          </div>
          <span className="page-title">Administration</span>
        </div>
      </header>
      <div className="page-body admin-body">
        <nav className="admin-nav" aria-label="Administration sections">
          {GROUPS.map(([group, items]) => (
            <div key={group} className="admin-group">
              <span className="admin-group-name">{group}</span>
              {items.map(([id, name]) => (
                <button
                  key={id}
                  type="button"
                  className={cx('admin-item', current === id && 'active')}
                  aria-current={current === id ? 'page' : undefined}
                  onClick={() => navigate(`/admin/${id}`)}
                >
                  {name}
                </button>
              ))}
            </div>
          ))}
        </nav>
        <div className="admin-page">
          {current === 'model' ? (
            <Model />
          ) : current === 'keys' ? (
            <Keys />
          ) : current === 'secrets' ? (
            <SecretsPanel scope="shared" />
          ) : current === 'storage' ? (
            <Storage />
          ) : current === 'notifications' ? (
            <Notifications />
          ) : current === 'appearance' ? (
            <Appearance />
          ) : (
            <Prompts />
          )}
        </div>
      </div>
    </div>
  );
}
