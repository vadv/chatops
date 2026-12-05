// How the page looks, and whether this browser receives push notifications.

import { THEME_OPTIONS, schemeInForce, setThemeChoice, useThemeChoice } from '../../lib/theme';
import { Segmented } from '../ui';
import { Notifications } from './Notifications';

export function Appearance() {
  const choice = useThemeChoice();
  const system = window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';

  return (
    <>
      <section className="panel narrow">
        <div className="panel-head">
          <h2>Theme</h2>
        </div>
        <p className="panel-note">Follows the system until you pick one.</p>
        <div>
          <Segmented label="Theme" value={choice} options={THEME_OPTIONS} onChange={(next) => setThemeChoice(next)} />
        </div>
        <p className="panel-note">
          In force now: <strong className="mono">{schemeInForce()}</strong>
          {choice === 'system' && <> — the system reports {system}</>}
        </p>
      </section>
      <Notifications />
    </>
  );
}
