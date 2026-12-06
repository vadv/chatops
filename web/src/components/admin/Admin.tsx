// Admin: the system prompt library, the model server and its limits, access keys.
// Every key is an admin key, so this is a place to edit, not a permission boundary.

import { navigate } from '../../lib/router';
import { Hamburger, Segmented } from '../ui';
import { Appearance } from './Appearance';
import { Keys } from './Keys';
import { SecretsPanel } from '../hands/SecretsPanel';
import { Storage } from './Storage';
import { Model } from './Model';
import { Prompts } from './Prompts';

const TABS = [
  ['prompts', 'Prompts'],
  ['model', 'Model'],
  ['keys', 'Keys'],
  ['secrets', 'Secrets'],
  ['storage', 'Storage'],
  ['appearance', 'Appearance'],
] as const;

export function Admin({ tab }: { tab: string }) {
  const current = TABS.find(([id]) => id === tab)?.[0] ?? 'prompts';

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
        <Segmented label="Sections" value={current} options={TABS} onChange={(next) => navigate(`/admin/${next}`)} />
      </header>
      <div className="page-body">
        {current === 'model' ? (
          <Model />
        ) : current === 'keys' ? (
          <Keys />
        ) : current === 'secrets' ? (
          <SecretsPanel scope="shared" />
        ) : current === 'storage' ? (
          <Storage />
        ) : current === 'appearance' ? (
          <Appearance />
        ) : (
          <Prompts />
        )}
      </div>
    </div>
  );
}
