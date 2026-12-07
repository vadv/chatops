import type { ThreadStatus } from '../../lib/types';
import { cx } from '../../lib/cx';

/** `failed`: the last turn stopped with an error and nothing has run since. */
export function StatusDot({ status, failed = false }: { status: ThreadStatus; failed?: boolean }) {
  return <span className={cx('dot', status, failed && 'failed')} aria-hidden="true" />;
}

/** Three bars that rise and fall: something is being worked on right now. */
export function Equalizer() {
  return (
    <span className="eq" aria-hidden="true">
      <i />
      <i />
      <i />
    </span>
  );
}
