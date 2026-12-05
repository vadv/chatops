import { useEffect, useState } from 'react';
import { messageOf } from '../../lib/api';
import { disableNotifications, enableNotifications, notificationStatus, type BrowserNotificationStatus } from '../../lib/notifications';
import { Button } from '../ui';

const appleMobile = () =>
  /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

export function Notifications() {
  const [status, setStatus] = useState<BrowserNotificationStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const next = await notificationStatus();
        if (alive) setStatus(next);
      } catch (err) {
        if (alive) setError(messageOf(err));
      }
    })();
    return () => {
      alive = false;
    };
  }, []);

  async function change(action: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await action();
      setStatus(await notificationStatus());
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  }

  const enabled = Boolean(status?.subscribed);
  const denied = status?.permission === 'denied';
  return (
    <section className="panel narrow">
      <div className="panel-head">
        <h2>Notifications</h2>
      </div>
      <p className="panel-note">
        {!status
          ? 'Checking this browser…'
          : !status.supported
            ? appleMobile()
              ? 'Install chat on the Home Screen to enable notifications on this device.'
              : 'This browser does not support Web Push.'
            : denied
              ? 'Notifications are blocked in the browser or operating system.'
              : enabled
                ? 'Enabled on this browser.'
                : 'When a turn finishes, fails, or needs your answer.'}
      </p>
      {status?.supported && !denied && (
        <div>
          <Button disabled={busy} onClick={() => void change(enabled ? disableNotifications : enableNotifications)}>
            {busy ? 'Working…' : enabled ? 'Disable on this browser' : 'Enable on this browser'}
          </Button>
        </div>
      )}
      {error && (
        <p className="panel-note" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
