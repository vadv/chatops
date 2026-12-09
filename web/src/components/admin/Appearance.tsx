// How the page looks on this browser. Notifications are their own section (§9.3): they are about
// whether this device is told, not about how the page looks.

import { PALETTE_OPTIONS, THEME_OPTIONS, setPalette, setThemeChoice, useTheme, type Palette } from '../../lib/theme';
import { Field, Segmented } from '../ui';

const NOTE: Record<Palette, string> = {
  graphite: 'Neutral greys, an indigo accent',
  warm: 'Warm greys, a coral accent',
  slate: 'Cool greys, a blue accent',
};

export function Appearance() {
  const { choice, palette, scheme } = useTheme();
  const system = window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';

  return (
    <>
      <section className="panel narrow">
        <div className="panel-head">
          <h2>Theme</h2>
        </div>
        <Field
          as="div"
          label="Scheme"
          hint={
            <>
              In force now: <strong className="mono">{scheme}</strong>
              {choice === 'system' && <> — the system reports {system}</>}
            </>
          }
        >
          <Segmented label="Scheme" value={choice} options={THEME_OPTIONS} onChange={setThemeChoice} />
        </Field>
        {/* Each card is drawn with its own palette's tokens, in the scheme in force: the
            preview is the real thing, not a copy of its colors. */}
        <Field as="div" label="Palette" hint="Each family comes in both schemes; the cards show the scheme in force.">
          <div className="palettes" role="radiogroup" aria-label="Palette">
            {PALETTE_OPTIONS.map(([id, name]) => (
              <button
                key={id}
                type="button"
                role="radio"
                aria-checked={id === palette}
                className="theme-card"
                onClick={() => setPalette(id)}
              >
                <span className="theme-card-shot" data-theme={scheme} data-palette={id}>
                  <span className="theme-card-chrome" />
                  <span className="theme-card-line" />
                  <span className="theme-card-line short" />
                  <span className="theme-card-btn" />
                </span>
                <span className="theme-card-name">{name}</span>
                <span className="theme-card-note">{NOTE[id]}</span>
              </button>
            ))}
          </div>
        </Field>
      </section>
    </>
  );
}
