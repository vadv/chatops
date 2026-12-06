import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from './api';
import { applicationServerKey, disableNotifications, enableNotifications, notificationStatus, repairNotifications } from './notifications';

vi.mock('./api', () => ({
  api: { pushConfig: vi.fn(), subscribePush: vi.fn(), unsubscribePush: vi.fn() },
}));

type MockSubscription = {
  endpoint: string;
  options: { applicationServerKey: ArrayBuffer | null };
  toJSON: () => { endpoint: string; keys: { p256dh: string; auth: string } };
  unsubscribe: ReturnType<typeof vi.fn>;
};
type MockRegistration = {
  pushManager: {
    getSubscription: ReturnType<typeof vi.fn>;
    subscribe: ReturnType<typeof vi.fn>;
  };
};
type MockServiceWorker = {
  register: ReturnType<typeof vi.fn>;
  ready: Promise<MockRegistration>;
  getRegistration: ReturnType<typeof vi.fn>;
};

const config = vi.mocked(api);
let subscription: MockSubscription;
let registration: MockRegistration;
let serviceWorker: MockServiceWorker;

beforeEach(() => {
  subscription = {
    endpoint: 'https://push.example/browser',
    options: { applicationServerKey: null },
    toJSON: () => ({ endpoint: subscription.endpoint, keys: { p256dh: 'key', auth: 'auth' } }),
    unsubscribe: vi.fn().mockResolvedValue(true),
  };
  registration = {
    pushManager: {
      getSubscription: vi.fn().mockResolvedValue(null),
      subscribe: vi.fn().mockImplementation((options: { applicationServerKey: Uint8Array<ArrayBuffer> }) => {
        subscription.options.applicationServerKey = options.applicationServerKey.buffer;
        return Promise.resolve(subscription);
      }),
    },
  };
  serviceWorker = {
    register: vi.fn().mockResolvedValue(registration),
    ready: Promise.resolve(registration),
    getRegistration: vi.fn().mockResolvedValue(registration),
  };
  vi.stubGlobal('navigator', { serviceWorker });
  vi.stubGlobal('PushManager', {});
  vi.stubGlobal('Notification', { permission: 'granted', requestPermission: vi.fn().mockResolvedValue('granted') });
  config.pushConfig.mockResolvedValue({
    available: true,
    public_key: 'AQID',
    error: null,
    events: { finished: true, failed: true, waiting: true, agent: true },
  });
  config.subscribePush.mockImplementation(() => Promise.resolve());
  config.unsubscribePush.mockImplementation(() => Promise.resolve());
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe('browser push subscriptions', () => {
  it('registers a cache-free worker without asking again for a granted permission', async () => {
    await enableNotifications();
    expect(Notification.requestPermission).not.toHaveBeenCalled();
    expect(serviceWorker.register).toHaveBeenCalledWith('/push-sw.js', { scope: '/', updateViaCache: 'none' });
    expect(registration.pushManager.subscribe).toHaveBeenCalledWith({
      userVisibleOnly: true,
      applicationServerKey: applicationServerKey('AQID'),
    });
    expect(config.subscribePush).toHaveBeenCalledWith({
      endpoint: 'https://push.example/browser',
      keys: { p256dh: 'key', auth: 'auth' },
    });
    expect(subscription.unsubscribe).not.toHaveBeenCalled();
  });

  it('asks for permission from the enable button when it is still undecided', async () => {
    Object.assign(Notification, { permission: 'default' });
    await enableNotifications();
    expect(Notification.requestPermission).toHaveBeenCalledOnce();
  });

  it('replaces a subscription made with another VAPID key', async () => {
    subscription.options.applicationServerKey = Uint8Array.from([9, 9, 9]).buffer;
    registration.pushManager.getSubscription.mockResolvedValue(subscription);
    await enableNotifications();
    expect(config.unsubscribePush).toHaveBeenCalledWith('https://push.example/browser');
    expect(subscription.unsubscribe).toHaveBeenCalledOnce();
    expect(registration.pushManager.subscribe).toHaveBeenCalledOnce();
  });

  it('a subscription made with another key is not enabled, and is replaced without a gesture', async () => {
    subscription.options.applicationServerKey = Uint8Array.from([9, 9, 9]).buffer;
    registration.pushManager.getSubscription.mockResolvedValue(subscription);
    expect(await notificationStatus()).toMatchObject({ subscribed: false, stale: true });
    await repairNotifications();
    expect(subscription.unsubscribe).toHaveBeenCalledOnce();
    expect(registration.pushManager.subscribe).toHaveBeenCalledOnce();
    expect(config.subscribePush).toHaveBeenCalledOnce();
    expect(Notification.requestPermission).not.toHaveBeenCalled();
  });

  it('a subscription made with the key the service signs with is enabled', async () => {
    subscription.options.applicationServerKey = applicationServerKey('AQID').buffer;
    registration.pushManager.getSubscription.mockResolvedValue(subscription);
    expect(await notificationStatus()).toMatchObject({ subscribed: true, stale: false });
  });

  it('a browser that refuses a fresh subscription is left disabled', async () => {
    subscription.options.applicationServerKey = Uint8Array.from([9, 9, 9]).buffer;
    registration.pushManager.getSubscription.mockResolvedValue(subscription);
    subscription.unsubscribe.mockImplementation(() => {
      registration.pushManager.getSubscription.mockResolvedValue(null);
      return Promise.resolve(true);
    });
    registration.pushManager.subscribe.mockRejectedValue(new Error('needs a gesture'));
    await expect(repairNotifications()).resolves.toBeUndefined();
    expect(subscription.unsubscribe).toHaveBeenCalledOnce();
    expect(await notificationStatus()).toMatchObject({ subscribed: false });
  });

  it('rolls back a new browser subscription when the service refuses it', async () => {
    config.subscribePush.mockRejectedValue(new Error('no'));
    await expect(enableNotifications()).rejects.toThrow('no');
    expect(subscription.unsubscribe).toHaveBeenCalledOnce();
  });

  it('does not claim disabled while the service still has the endpoint', async () => {
    registration.pushManager.getSubscription.mockResolvedValue(subscription);
    config.unsubscribePush.mockRejectedValue(new Error('offline'));
    await expect(disableNotifications()).rejects.toThrow('offline');
    expect(subscription.unsubscribe).not.toHaveBeenCalled();
    config.unsubscribePush.mockImplementation(() => Promise.resolve());
    await disableNotifications();
    expect(subscription.unsubscribe).toHaveBeenCalledOnce();
  });
});
