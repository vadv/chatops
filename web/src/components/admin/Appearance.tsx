// How the page looks. The scheme follows the system until the user picks one; the type
// settings will join it here when the redesign of the type scale lands.

import { THEME_OPTIONS, schemeInForce, setThemeChoice, useThemeChoice } from '../../lib/theme';
import { Segmented } from '../ui';

export function Appearance() {
  const choice = useThemeChoice();
  const system = window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';

  return (
    <section className="panel narrow">
      <div className="panel-head">
        <h2>Theme</h2>
      </div>
      <p className="panel-note">The page takes the system&apos;s appearance. Pick one here to keep it regardless of the system.</p>
      <div>
        <Segmented label="Theme" value={choice} options={THEME_OPTIONS} onChange={(next) => setThemeChoice(next)} />
      </div>
      <p className="panel-note">
        In force now: <strong className="mono">{schemeInForce()}</strong>
        {choice === 'system' && <> — the system reports {system}</>}
      </p>
    </section>
  );
}
