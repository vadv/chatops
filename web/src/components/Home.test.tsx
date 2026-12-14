// §9.1: `/` is a duty screen, not a landing. What is checked here is the part a screenshot cannot
// show — which sections are drawn where, and the two that belong to the rail and not to the page.

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { mockMedia } from '../test/media';
import type { State } from '../lib/store';
import { api } from '../lib/api';
import { Home } from './Home';

vi.mock('../lib/api', () => ({
  api: { createChat: vi.fn(), containers: vi.fn() },
  messageOf: (e: unknown) => String(e),
}));

const state = {
  chats: [{ id: 'c1', title: 'Main', prompt: 'p1', mode: 'plan', categories: [], created: '', updated: '' }],
  threads: {},
  jobs: {},
  prompts: [{ id: 'default', title: 'Default' }],
  tools: [],
  providers: { providers: [{ name: 'qwen', base_url: 'http://x', model: 'm', context_window: 262144 }], default: 'qwen' },
  seen: {},
  containersVersion: {},
} as unknown as State;

/** The same store with something waiting on the operator. */
const withWaiting = {
  ...state,
  threads: {
    t1: {
      id: 't1',
      chat: 'c1',
      title: 'probe one',
      status: 'idle',
      provider: '',
      phase: null,
      created: '',
      updated: '',
      digest_upto: 0,
      last_error: null,
      waiting_for_user: { question: 'Delete volume pgdata?' },
      queue: [],
      blocks: 0,
      last_seq: 0,
    },
  },
} as unknown as State;

/** The same store with a thread mid-turn: what an operator resumes. */
const withRunning = {
  ...state,
  threads: {
    t2: {
      id: 't2',
      chat: 'c1',
      title: 'probe two',
      status: 'running',
      provider: '',
      phase: 'tools',
      created: '',
      updated: '',
      digest_upto: 0,
      last_error: null,
      queue: [],
      blocks: 0,
      last_seq: 0,
    },
  },
} as unknown as State;

// The store is module-level, so the mock reads a box that each test fills: `vi.mock` is hoisted
// above the declaration it would otherwise close over.
const box: { current: State } = { current: state };
vi.mock('../lib/store', async (orig) => {
  const real = await orig<typeof import('../lib/store')>();
  return { ...real, useStoreState: () => box.current };
});

/** The axis the page branches on: the rail is pinned at `wide` and slides away below it. */
const wide = (yes: boolean) => {
  window.matchMedia = mockMedia((q) => yes && q.includes('min-width: 1100px')) as unknown as typeof window.matchMedia;
};

/** Headings as `label count`. `textContent` has no space where CSS puts the gap, and the
 *  capitals are `text-transform`, so neither survives into the text. */
const headings = () =>
  [...document.querySelectorAll('.now-head')].map((e) =>
    [...e.childNodes]
      .map((n) => n.textContent?.trim())
      .filter(Boolean)
      .join(' ')
      .toLowerCase(),
  );

afterEach(() => {
  cleanup();
  wide(false);
  box.current = state;
});

describe('the duty screen', () => {
  it('has no landing: no heading, no paragraph, no prompt examples', () => {
    wide(false);
    render(<Home />);
    expect(document.querySelector('.home-hero')).toBeNull();
    expect(document.querySelector('h1')).toBeNull();
    expect(screen.queryByText(/in the background/i)).toBeNull();
    expect(document.querySelector('.composer-box.hero')).not.toBeNull();
  });

  it('draws the sections of its own, and one grey line for the empty one', () => {
    wide(false);
    render(<Home />);
    expect(headings()).toEqual(['recent', 'soon 0', 'models 1', 'containers show']);
    expect(screen.getByText('Nothing is scheduled.')).not.toBeNull();
  });

  it('leaves the two shared sections to the rail when the rail is on screen', () => {
    // §5 puts them in the rail. At `wide` the rail is pinned beside the page, so reading one list
    // twice on one screen would be noise and the page drops them.
    wide(true);
    render(<Home />);
    expect(headings()).toEqual(['recent', 'soon 0', 'models 1', 'containers show']);
    expect(document.querySelector('.side-heading')).toBeNull();
  });

  it('takes them itself where the rail slides away', () => {
    wide(false);
    box.current = withWaiting;
    render(<Home />);
    // The rail's own component, drawn by the page: same rows, same order, one implementation.
    expect(document.querySelector('.side-heading')?.textContent).toContain('Needs you');
    expect(screen.getAllByText('probe one').length).toBeGreaterThan(0);
    expect(screen.getByText('Delete volume pgdata?')).not.toBeNull();
  });

  it('lists the threads mid-turn where the rail is not, and drops them where it is', () => {
    wide(false);
    box.current = withRunning;
    const { unmount } = render(<Home />);
    expect(headings()).toContain('resume 1');
    unmount();
    wide(true);
    render(<Home />);
    expect(headings()).not.toContain('resume 1');
  });

  it('asks the engine about running containers only when the page says so', async () => {
    // The overview fans out once per chat, so it is a question the reader asks, not a poll on load.
    wide(false);
    const running = {
      name: 'probe',
      id: 'k1',
      image: 'img',
      state: 'running',
      status: 'Up 3 minutes',
      role: 'service',
      command: null,
      ports: [],
      secrets: [],
      workspace: false,
      internet: false,
      thread: null,
      exit_code: null,
    };
    vi.mocked(api.containers).mockResolvedValue({ containers: [running], engine: { ok: true } });
    render(<Home />);
    expect(api.containers).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Show' }));
    expect(api.containers).toHaveBeenCalledWith('c1');
    expect(await screen.findByText('probe')).not.toBeNull();
  });
});
