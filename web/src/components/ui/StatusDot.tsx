import type { ThreadStatus } from '../../lib/types';

export function StatusDot({ status }: { status: ThreadStatus }) {
  return <span className={`dot ${status}`} aria-hidden="true" />;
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
