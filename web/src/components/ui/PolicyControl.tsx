// What a chat lets its model do: a mode, and which kinds of tools it has at all.
// Plan keeps the read-only tools; act adds the ones that change things.
// The editor is a list of categories with a purpose each — never a wall of tool
// names: the names open per category, for the moment someone looks for one.

import { Check, ChevronDown, ChevronRight, Lock, ShieldCheck, Unlock } from 'lucide-react';
import { useState } from 'react';
import { useStoreState } from '../../lib/store';
import type { ChatMeta, ChatMode, ToolCategory, ToolPolicy } from '../../lib/types';
import { cx } from '../../lib/cx';
import { Menu } from './Menu';
import { Segmented } from './Segmented';

const MODES: ReadonlyArray<readonly [ChatMode, string]> = [
  ['plan', 'Plan'],
  ['act', 'Act'],
];

const MODE_TEXT: Record<ChatMode, string> = {
  plan: 'Looks and plans, and may run inside a container it owns. It changes no stored state.',
  act: 'The model may change what this chat has: memory, files, secrets, schedules, containers.',
};

/** A category in the operator's words, not the registry's. */
const PURPOSE: Record<string, string> = {
  memory: 'what this chat remembers',
  thread: 'other sessions and their transcripts',
  workspace: 'files, notes, search',
  docker: 'containers on this host',
  secrets: 'stored keys and values',
  jobs: 'scheduled injections',
  skills: 'what the model has learned',
};

/** The policy of a chat as the service stores it. */
export function policyOf(chat: ChatMeta): ToolPolicy {
  return { mode: chat.mode ?? 'plan', categories: chat.categories ?? [] };
}

/** A category every tool of which is on for every chat: the chat has no say in it. */
export function alwaysOn(category: ToolCategory): boolean {
  return category.tools.length > 0 && category.tools.every((t) => t.always);
}

/** Read-only tools follow the categories alone; others also need act mode. The tools that
 * are always on are past both. */
export function toolAllows(policy: ToolPolicy, category: string, readOnly: boolean, always = false): boolean {
  if (always) return true;
  const inScope = policy.categories.length === 0 || policy.categories.includes(category);
  return inScope && (readOnly || policy.mode === 'act');
}

/** How many tools the model actually gets under a policy. */
export function enabledTools(catalog: ToolCategory[], policy: ToolPolicy): number {
  return catalog.reduce((n, c) => n + c.tools.filter((t) => toolAllows(policy, c.id, t.read_only, t.always)).length, 0);
}

function PolicyEditor({ policy, onChange }: { policy: ToolPolicy; onChange: (next: ToolPolicy) => void }) {
  const catalog = useStoreState().tools;
  // The categories the chat decides about, and the ones that are on whatever it says.
  const editable = catalog.filter((c) => !alwaysOn(c));
  const always = catalog.filter((c) => alwaysOn(c));
  // Which categories have their tool names unfolded. Closed by default: the answer
  // to "what may it do" is a list of purposes, and the names are one click deeper.
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  // An empty list means "every category"; spell it out before changing it, so that
  // unchecking one does not silently mean the opposite.
  const chosen = policy.categories.length === 0 ? editable.map((c) => c.id) : policy.categories;

  function toggle(id: string) {
    if (!editable.some((c) => c.id === id)) return;
    const added = !chosen.includes(id);
    const removed = chosen.filter((c) => editable.some((e) => e.id === c)).length > 1;
    if (!added && !removed) return;
    const set = new Set(chosen);
    if (added) set.add(id);
    else set.delete(id);
    // Keep the catalog's order, so the list on disk does not shuffle as it is edited.
    onChange({ ...policy, categories: editable.map((c) => c.id).filter((c) => set.has(c)) });
  }

  function unfold(id: string) {
    setOpened((was) => {
      const next = new Set(was);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  return (
    <div className="policy">
      <Segmented label="Mode" value={policy.mode} options={MODES} onChange={(mode) => onChange({ ...policy, mode })} />
      <p className="policy-text">{MODE_TEXT[policy.mode]}</p>
      <div className="policy-label">
        tools{' '}
        <span className="num">
          {enabledTools(catalog, policy)} of {catalog.reduce((n, c) => n + c.tools.length, 0)}
        </span>
        <span className="policy-legend">amber changes things</span>
      </div>
      <div className="policy-tools">
        {editable.map((category) => {
          const inScope = chosen.includes(category.id);
          const open = opened.has(category.id);
          return (
            <div key={category.id} className={cx('policy-cat', !inScope && 'off')}>
              <div className="policy-cat-row">
                <button
                  type="button"
                  role="checkbox"
                  aria-checked={inScope}
                  className="policy-cat-head"
                  onClick={() => toggle(category.id)}
                >
                  <span className={cx('check', inScope && 'on')}>{inScope && <Check size={11} />}</span>
                  <span className="policy-cat-text">
                    <span className="policy-cat-name">{category.id}</span>
                    {PURPOSE[category.id] && <span className="policy-cat-purpose ellipsis">{PURPOSE[category.id]}</span>}
                  </span>
                  <span className="policy-cat-count num">{category.tools.length}</span>
                </button>
                <button
                  type="button"
                  className="policy-cat-more"
                  aria-expanded={open}
                  aria-label={`Tools of ${category.id}`}
                  onClick={() => unfold(category.id)}
                >
                  <ChevronRight size={13} className={cx('chev', open && 'open')} />
                </button>
              </div>
              {open && (
                <ul className="policy-tool-list">
                  {category.tools.map((tool) => {
                    const live = toolAllows(policy, category.id, tool.read_only);
                    return (
                      <li
                        key={tool.name}
                        className={cx('policy-tool', !tool.read_only && 'w', !live && 'off')}
                        data-tip={`${tool.description}${tool.read_only ? '' : ' Changes things: act mode only.'}`}
                      >
                        <span className="mono policy-tool-name">{tool.name}</span>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
          );
        })}
      </div>
      {always.length > 0 && (
        <div className="policy-always" data-tip={always.flatMap((c) => c.tools.map((t) => `${t.name} — ${t.description}`)).join('\n')}>
          <ShieldCheck size={12} />
          <span className="policy-always-label">always on</span>
          <span className="policy-always-list ellipsis">{always.flatMap((c) => c.tools.map((t) => t.name)).join(' · ')}</span>
        </div>
      )}
    </div>
  );
}

/** The switch as it sits in a page's top bar: a chip that opens the editor under it. */
export function PolicyControl({ policy, onChange }: { policy: ToolPolicy; onChange: (next: ToolPolicy) => void }) {
  const count = enabledTools(useStoreState().tools, policy);
  const act = policy.mode === 'act';
  return (
    <Menu
      label={`Mode: ${act ? 'act' : 'plan'}. Tools and mode of this chat`}
      align="left"
      keepOpen
      panelClassName="policy-pop"
      summary={
        <span className={cx('policy-chip', act && 'act')}>
          {act ? <Unlock size={12} /> : <Lock size={12} />}
          {act ? 'Act' : 'Plan'}
          <span className="policy-count num">{count}</span>
          <ChevronDown size={11} className="chev" />
        </span>
      }
    >
      <PolicyEditor policy={policy} onChange={onChange} />
    </Menu>
  );
}

/** The same editor laid out flat, for a chat's page. */
export function PolicyPanel({ policy, onChange }: { policy: ToolPolicy; onChange: (next: ToolPolicy) => void }) {
  return <PolicyEditor policy={policy} onChange={onChange} />;
}
