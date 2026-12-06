import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { disableNotifications, enableNotifications, notificationStatus, type BrowserNotificationStatus } from '../../lib/notifications';
import type { NotificationEventSettings } from '../../lib/types';
import { Button } from '../ui';

const EVENT_OPTIONS = [
  ['finished', 'Turn finished'],
  ['failed', 'Turn failed'],
  ['waiting', 'Answer needed'],
  ['agent', 'Agent message'],
] as const;

const appleMobile = () =>
  /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

export function Notifications() {
  const [status, setStatus] = useState<BrowserNotificationStatus | null>(null);
  const [events, setEvents] = useState<NotificationEventSettings | null>(null);
  const [available, setAvailable] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const [next, config] = await Promise.all([notificationStatus(), api.pushConfig()]);
        if (alive) {
          setStatus(next);
          setEvents(config.events);
          setAvailable(config.available);
        }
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

  async function toggle(key: keyof NotificationEventSettings) {
    if (!events) return;
    const previous = events;
    const next = { ...events, [key]: !events[key] };
    setEvents(next);
    setBusy(true);
    setError(null);
    try {
      await api.savePushEvents(next);
    } catch (err) {
      setEvents(previous);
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
              : status.stale
                ? 'The service\u2019s push key changed since this browser was enabled. Enable it again.'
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
      {events && (
        <>
          <p className="panel-note notification-events-title">Send to all browsers</p>
          <div className="notification-events">
            {EVENT_OPTIONS.map(([key, label]) => (
              <label key={key}>
                <input type="checkbox" checked={events[key]} disabled={busy || !available} onChange={() => void toggle(key)} />
                <span>{label}</span>
              </label>
            ))}
          </div>
        </>
      )}
      {error && (
        <p className="panel-note" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
