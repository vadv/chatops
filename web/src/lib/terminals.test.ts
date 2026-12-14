// The terminal dock: the shells are the service's, the dock only says which are shown,
// which is in front, and what waits to be typed into one.

import { renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { mockMedia } from '../test/media';
import type * as terminals from './terminals';

// The store is a module singleton: a fresh copy per test.
type Module = typeof terminals;
const fresh = async (): Promise<Module> => {
  vi.resetModules();
  return await import('./terminals');
};

const dock = (m: Module) => renderHook(() => m.useDock()).result.current;

const shell = (id: string, name = 'ubuntu', exited = false) => ({ id, name, created: '2026-12-01T10:00:00Z', exited });

type Route = [method: string, match: RegExp, body: unknown, status?: number];

function answer(...routes: Route[]) {
  const fetcher = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    const url = String(input);
    for (const [m, re, body, status] of routes) {
      if (method === m && re.test(url))
        return new Response(JSON.stringify(body), { status: status ?? 200, headers: { 'Content-Type': 'application/json' } });
    }
    throw new Error(`unexpected ${method} ${url}`);
  });
  vi.stubGlobal('fetch', fetcher);
  return fetcher;
}

beforeEach(() => {
  window.matchMedia = mockMedia(() => false) as unknown as typeof window.matchMedia;
});

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
});

describe('the terminal dock', () => {
  it('creates a new terminal from the rail, opens the dock and leaves logs behind', async () => {
    const m = await fresh();
    answer(['GET', /\/shells$/, { shells: [shell('s1')] }], ['POST', /\/containers\/ubuntu\/shells$/, shell('s2')]);
    m.showLogs('c2', 'other');
    m.collapseDock();
    await m.newShell('c1', 'ubuntu');
    expect(dock(m)).toMatchObject({
      chat: 'c1',
      open: true,
      collapsed: false,
      logs: null,
      active: 's2',
      shells: [shell('s1'), shell('s2')],
    });
  });

  it('ignores a stale refresh that would hide the terminal just created', async () => {
    const m = await fresh();
    answer(['GET', /\/shells$/, { shells: [shell('s1')] }]);
    await m.openDock('c1');
    let complete!: (result: Response) => void;
    const fetcher = answer(['GET', /\/shells$/, { shells: [shell('s1')] }], ['POST', /\/containers\/ubuntu\/shells$/, shell('s2')]);
    fetcher.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          complete = resolve;
        }),
    );
    const pending = m.refreshShells('c1');
    await m.newShell('c1', 'ubuntu');
    complete(Response.json({ shells: [shell('s1')] }));
    await pending;
    expect(dock(m)).toMatchObject({ active: 's2', shells: [shell('s1'), shell('s2')] });
  });

  it('selects by session id even when two terminals share a container', async () => {
    const m = await fresh();
    const fetcher = answer(['GET', /\/shells$/, { shells: [shell('s1'), shell('s2')] }]);
    m.showLogs('c1', 'ubuntu');
    await m.openSession('c1', 's2');
    expect(dock(m)).toMatchObject({ open: true, active: 's2', logs: null });
    expect(fetcher).toHaveBeenCalledTimes(1);
    const tabs = [shell('s1'), shell('s3', 'other'), shell('s2')];
    expect(tabs.map((s) => m.terminalTitle(tabs, s))).toEqual(['ubuntu · 1', 'other', 'ubuntu · 2']);
  });

  it('opens with a new shell in the container, through the service', async () => {
    const m: Module = await fresh();
    const fetcher = answer(['GET', /\/shells$/, { shells: [] }], ['POST', /\/containers\/ubuntu\/shells$/, shell('s1')]);
    await m.openDock('c1', 'ubuntu');
    const state = dock(m);
    expect(state).toMatchObject({ chat: 'c1', open: true, collapsed: false, active: 's1' });
    expect(state.shells).toEqual([shell('s1')]);
    expect(fetcher.mock.calls.some(([, init]) => init?.method === 'POST')).toBe(true);
  });

  it('brings back the shell that is already open in that container, instead of a second one', async () => {
    const m: Module = await fresh();
    const fetcher = answer(['GET', /\/shells$/, { shells: [shell('s1', 'ubuntu'), shell('s2', 'alpine')] }]);
    await m.openDock('c1', 'ubuntu');
    expect(dock(m).active).toBe('s1');
    expect(fetcher.mock.calls.filter(([, init]) => init?.method === 'POST')).toHaveLength(0);
  });

  it('opens a new shell when the one in that container has exited', async () => {
    const m: Module = await fresh();
    answer(['GET', /\/shells$/, { shells: [shell('s1', 'ubuntu', true)] }], ['POST', /containers\/ubuntu\/shells$/, shell('s2')]);
    await m.openDock('c1', 'ubuntu');
    expect(dock(m).shells.map((s) => s.id)).toEqual(['s1', 's2']);
    expect(dock(m).active).toBe('s2');
  });

  it('holds text taken to a shell until the page is attached to it, once', async () => {
    const m: Module = await fresh();
    answer(['GET', /\/shells$/, { shells: [shell('s1')] }]);
    await m.openDock('c1', 'ubuntu', 'ls -la');
    expect(m.takeWaiting('s1')).toBe('ls -la');
    expect(m.takeWaiting('s1')).toBeUndefined();
  });

  it('collapses to the strip and comes back; hiding closes nothing on the service', async () => {
    const m: Module = await fresh();
    const fetcher = answer(['GET', /\/shells$/, { shells: [shell('s1')] }]);
    await m.openDock('c1');
    m.collapseDock();
    expect(dock(m)).toMatchObject({ open: false, collapsed: true });
    expect(dock(m).shells).toHaveLength(1);
    m.expandDock();
    expect(dock(m)).toMatchObject({ open: true, collapsed: false });
    expect(fetcher.mock.calls.some(([, init]) => init?.method === 'DELETE')).toBe(false);
  });

  it('ends a shell through the service and takes it off the dock', async () => {
    const m: Module = await fresh();
    const fetcher = answer(['GET', /\/shalls$/, {}], ['DELETE', /\/shells\/s1$/, null, 204]);
    await m.openDock('c1');
    await m.closeShell('c1', 's1');
    expect(dock(m).shells).toEqual([]);
    expect(dock(m).active).toBeNull();
    expect(fetcher.mock.calls.some(([u, init]) => init?.method === 'DELETE' && String(u).endsWith('/shells/s1'))).toBe(true);
  });

  it('marks a shell the service said has exited', async () => {
    const m: Module = await fresh();
    answer(['GET', /\/shells$/, { shells: [shell('s1')] }]);
    await m.openDock('c1');
    m.shellExited('s1');
    expect(dock(m).shells[0].exited).toBe(true);
  });
});
