// Per-browser Web Push state. Permission and the browser subscription are the source of truth;
// there is no second "enabled" flag in localStorage that could claim something untrue.
import { api } from './api';

export interface BrowserNotificationStatus {
  supported: boolean;
  permission: NotificationPermission | 'unsupported';
  subscribed: boolean;
  /** The browser holds a subscription made with a key the service no longer has: the push
   *  service refuses every request signed with the current one. */
  stale?: boolean;
}

export function notificationsSupported(): boolean {
  return 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;
}

let serviceKey: Promise<Uint8Array<ArrayBuffer> | null> | null = null;

/** The key the service signs with now, read once per page load; null when it cannot be read. */
function currentServiceKey(): Promise<Uint8Array<ArrayBuffer> | null> {
  serviceKey ??= api
    .pushConfig()
    .then((config) => (config.public_key ? applicationServerKey(config.public_key) : null))
    .catch(() => null);
  return serviceKey;
}

export async function notificationStatus(): Promise<BrowserNotificationStatus> {
  if (!notificationsSupported()) return { supported: false, permission: 'unsupported', subscribed: false };
  const registration = await navigator.serviceWorker.getRegistration();
  const subscription = registration ? await registration.pushManager.getSubscription() : null;
  if (!subscription) return { supported: true, permission: Notification.permission, subscribed: false };
  // A subscription made with another key looks enabled and never delivers: the push service
  // answers 403 to every request signed with the key the service holds now.
  const key = await currentServiceKey();
  const stale = key !== null && !sameKey(subscription.options.applicationServerKey, key);
  return {
    supported: true,
    permission: Notification.permission,
    subscribed: !stale && Notification.permission === 'granted',
    stale,
  };
}

/** Replaces a subscription the service can no longer use. A granted permission is not asked
 *  for again: Safari requires a gesture for that request even when it would answer `granted`.
 *  A browser that still refuses stays disabled, and the settings page offers the button. */
export async function repairNotifications(): Promise<void> {
  try {
    if ((await notificationStatus()).stale) await enableNotifications();
  } catch {
    // The settings page says what to do.
  }
}

export function applicationServerKey(value: string): Uint8Array<ArrayBuffer> {
  const base64 = value.replaceAll('-', '+').replaceAll('_', '/');
  const padded = base64.padEnd(Math.ceil(base64.length / 4) * 4, '=');
  const decoded = atob(padded);
  const bytes = new Uint8Array(decoded.length);
  for (let index = 0; index < decoded.length; index += 1) bytes[index] = decoded.charCodeAt(index);
  return bytes;
}

function sameKey(actual: ArrayBuffer | null, expected: Uint8Array): boolean {
  if (!actual || actual.byteLength !== expected.length) return false;
  const bytes = new Uint8Array(actual);
  return expected.every((byte, index) => bytes[index] === byte);
}

/** The settings button grants permission when needed; automatic repair already has it. */
export async function enableNotifications(): Promise<void> {
  if (!notificationsSupported()) throw new Error('This browser cannot receive Web Push notifications.');
  if (Notification.permission === 'default') {
    const permission = await Notification.requestPermission();
    if (permission !== 'granted') throw new Error('Notifications were not allowed.');
  } else if (Notification.permission !== 'granted') {
    throw new Error('Notifications were not allowed.');
  }

  const config = await api.pushConfig();
  if (!config.available || !config.public_key) {
    throw new Error(config.error || 'Web Push is not configured on the service.');
  }
  const publicKey = applicationServerKey(config.public_key);
  await navigator.serviceWorker.register('/push-sw.js', { scope: '/', updateViaCache: 'none' });
  const registration = await navigator.serviceWorker.ready;

  let subscription = await registration.pushManager.getSubscription();
  // A restored or freshly initialized service can have a new VAPID identity. A subscription
  // made with the old application key cannot be reused with the new one.
  if (subscription && !sameKey(subscription.options.applicationServerKey, publicKey)) {
    // Forget the dead endpoint on the service too; otherwise every notification keeps
    // being refused for it after the browser has moved to a fresh subscription.
    await api.unsubscribePush(subscription.endpoint);
    await subscription.unsubscribe();
    subscription = null;
  }
  const created = !subscription;
  subscription ??= await registration.pushManager.subscribe({
    userVisibleOnly: true,
    applicationServerKey: publicKey,
  });
  const json = subscription.toJSON();
  if (!json.endpoint || !json.keys?.p256dh || !json.keys.auth) {
    throw new Error('The browser returned an incomplete push subscription.');
  }
  try {
    await api.subscribePush({ endpoint: json.endpoint, keys: { p256dh: json.keys.p256dh, auth: json.keys.auth } });
  } catch (error) {
    if (created) await subscription.unsubscribe();
    throw error;
  }
}

export async function disableNotifications(): Promise<void> {
  const registration = await navigator.serviceWorker.getRegistration();
  const subscription = registration ? await registration.pushManager.getSubscription() : null;
  if (!subscription) return;
  // Remove the service side first. If that fails, the browser keeps its working subscription
  // rather than claiming notifications are disabled while the service still knows the endpoint.
  await api.unsubscribePush(subscription.endpoint);
  await subscription.unsubscribe();
}
