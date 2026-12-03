// A code editor on CodeMirror 6: line numbers, search, history, completion of what a
// script may call, ⌘S to save, and the file's own language lit up. Its colours are the
// page's tokens, so it follows the theme like everything else. Loaded when first needed
// — nothing that holds it is in the page's first bundle.

import { autocompletion, startCompletion } from '@codemirror/autocomplete';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import { json } from '@codemirror/lang-json';
import { markdown } from '@codemirror/lang-markdown';
import { HighlightStyle, StreamLanguage, bracketMatching, syntaxHighlighting } from '@codemirror/language';
import { css } from '@codemirror/legacy-modes/mode/css';
import { diff } from '@codemirror/legacy-modes/mode/diff';
import { dockerFile } from '@codemirror/legacy-modes/mode/dockerfile';
import { go } from '@codemirror/legacy-modes/mode/go';
import { javascript } from '@codemirror/legacy-modes/mode/javascript';
import { lua } from '@codemirror/legacy-modes/mode/lua';
import { nginx } from '@codemirror/legacy-modes/mode/nginx';
import { properties } from '@codemirror/legacy-modes/mode/properties';
import { protobuf } from '@codemirror/legacy-modes/mode/protobuf';
import { python } from '@codemirror/legacy-modes/mode/python';
import { rust } from '@codemirror/legacy-modes/mode/rust';
import { shell } from '@codemirror/legacy-modes/mode/shell';
import { standardSQL } from '@codemirror/legacy-modes/mode/sql';
import { toml } from '@codemirror/legacy-modes/mode/toml';
import { html } from '@codemirror/legacy-modes/mode/xml';
import { yaml } from '@codemirror/legacy-modes/mode/yaml';
import { Compartment, EditorState } from '@codemirror/state';
import type { Extension } from '@codemirror/state';
import {
  EditorView,
  drawSelection,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
  placeholder,
} from '@codemirror/view';
import { tags as t } from '@lezer/highlight';
import { useEffect, useLayoutEffect, useRef } from 'react';
import { cx } from '../../lib/cx';
import type { Language } from '../../lib/languageOf';

/** What the editor offers as the script is written. */
export interface Suggestion {
  label: string;
  /** What it is, shown after the label. */
  detail?: string;
  /** What it does, shown beside the list. */
  info?: string;
  kind?: 'function' | 'variable' | 'keyword' | 'property';
}

const look = EditorView.theme({
  '&': {
    color: 'var(--fg-0)',
    backgroundColor: 'var(--bg-1)',
    borderRadius: 'var(--r-8)',
    border: '1px solid var(--line-2)',
    fontSize: '12.5px',
    overflow: 'hidden',
    height: '100%',
  },
  '&.cm-focused': { outline: 'none', borderColor: 'var(--acc-line)' },
  '.cm-scroller': {
    fontFamily: 'var(--mono)',
    lineHeight: '1.6',
    maxHeight: '60vh',
    overflow: 'auto',
  },
  '.cm-content': { padding: '10px 0', caretColor: 'var(--fg-0)' },
  '.cm-line': { padding: '0 12px 0 6px' },
  '.cm-cursor': { borderLeftColor: 'var(--fg-0)', borderLeftWidth: '2px' },
  '.cm-gutters': { backgroundColor: 'var(--bg-1)', color: 'var(--fg-4)', border: 'none', paddingLeft: '6px' },
  '.cm-activeLineGutter': { backgroundColor: 'var(--bg-2)', color: 'var(--fg-2)' },
  '.cm-activeLine': { backgroundColor: 'var(--bg-2)' },
  '&.cm-focused .cm-selectionBackground, ::selection': { backgroundColor: 'var(--acc-soft)' },
  '.cm-selectionMatch': { backgroundColor: 'var(--violet-soft)' },
  '.cm-placeholder': { color: 'var(--fg-4)', fontStyle: 'italic' },
  '.cm-panels': { backgroundColor: 'var(--bg-2)', color: 'var(--fg-1)', borderColor: 'var(--line-2)' },
  '.cm-panels.cm-panels-top': { borderBottom: '1px solid var(--line-2)' },
  '.cm-searchMatch': { backgroundColor: 'var(--amber-soft)', outline: '1px solid var(--amber-line)' },
  '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'var(--amber-soft)' },
  '.cm-tooltip': {
    backgroundColor: 'var(--bg-3)',
    border: '1px solid var(--line-3)',
    borderRadius: 'var(--r-8)',
    color: 'var(--fg-1)',
  },
  '.cm-tooltip.cm-tooltip-autocomplete > ul': { fontFamily: 'var(--mono)', fontSize: '12px' },
  '.cm-tooltip.cm-tooltip-autocomplete > ul > li': { padding: '3px 8px', lineHeight: '1.5' },
  '.cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]': {
    backgroundColor: 'var(--acc-soft)',
    color: 'var(--fg-0)',
  },
  '.cm-completionDetail': { color: 'var(--fg-3)', fontStyle: 'normal', marginLeft: '8px' },
  '.cm-completionIcon': { width: '1.2em', opacity: '0.8' },
  '.cm-completionInfo': {
    backgroundColor: 'var(--bg-2)',
    border: '1px solid var(--line-2)',
    color: 'var(--fg-2)',
    fontSize: '11.5px',
    maxWidth: '320px',
    padding: '8px 10px',
    margin: '4px',
  },
});

const lit = syntaxHighlighting(
  HighlightStyle.define([
    { tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.self, t.bool, t.null, t.atom], color: 'var(--violet)' },
    { tag: [t.string, t.special(t.string), t.regexp], color: 'var(--amber)' },
    { tag: [t.comment, t.lineComment, t.blockComment], color: 'var(--fg-3)', fontStyle: 'italic' },
    { tag: [t.number, t.integer, t.float], color: 'var(--mint)' },
    { tag: [t.operator, t.punctuation], color: 'var(--fg-1)' },
    { tag: [t.definition(t.variableName), t.variableName, t.propertyName], color: 'var(--fg-0)' },
    { tag: [t.function(t.variableName), t.definition(t.function(t.variableName))], color: 'var(--acc-strong)' },
    { tag: [t.standard(t.variableName), t.standard(t.name), t.typeName, t.className], color: 'var(--acc)' },
    { tag: [t.heading, t.strong, t.emphasis, t.link], color: 'var(--violet)' },
    { tag: [t.meta, t.processingInstruction], color: 'var(--fg-3)' },
    { tag: t.invalid, color: 'var(--red)' },
  ]),
);

/** The parsers, by language. Lua is a legacy parser; Markdown and JSON are Lezer's. */
const LANGUAGES: Record<Language, Extension> = {
  lua: StreamLanguage.define(lua),
  markdown: markdown(),
  json: json(),
  yaml: StreamLanguage.define(yaml),
  toml: StreamLanguage.define(toml),
  rust: StreamLanguage.define(rust),
  javascript: StreamLanguage.define(javascript),
  typescript: StreamLanguage.define(javascript),
  python: StreamLanguage.define(python),
  shell: StreamLanguage.define(shell),
  css: StreamLanguage.define(css),
  sql: StreamLanguage.define(standardSQL),
  html: StreamLanguage.define(html),
  dockerfile: StreamLanguage.define(dockerFile),
  nginx: StreamLanguage.define(nginx),
  properties: StreamLanguage.define(properties),
  diff: StreamLanguage.define(diff),
  go: StreamLanguage.define(go),
  protobuf: StreamLanguage.define(protobuf),
  plain: [],
};

/** Filling its window, for an editor that is the window: no height of its own. */
const fill = EditorView.theme({
  '&': { height: '100%', borderRadius: '0', border: 'none' },
  '.cm-scroller': { maxHeight: 'none', height: '100%' },
});

/** `tools.` and the other globals offered, as the path is typed: `tools.me` offers every
 * tool whose name starts so; a bare `inj` offers `inject`. */
export function suggest(suggestions: Suggestion[], typed: string) {
  const lower = typed.toLowerCase();
  return suggestions
    .filter((s) => s.label.toLowerCase().startsWith(lower) && s.label.toLowerCase() !== lower)
    .map((s) => ({
      label: s.label,
      detail: s.detail,
      info: s.info,
      type: s.kind ?? (s.label.includes('.') ? 'property' : 'function'),
    }));
}

export function CodeEditor({
  value,
  onChange,
  onSave,
  placeholder: placeholderText,
  suggestions = [],
  minHeight,
  fill: fillWindow = false,
  language = 'plain',
  lineToFocus,
  readOnly = false,
  label,
}: {
  value: string;
  onChange: (next: string) => void;
  /** ⌘S / Ctrl+S. */
  onSave?: () => void;
  placeholder?: string;
  suggestions?: Suggestion[];
  /** A least height, for an editor inside a form. */
  minHeight?: string;
  /** The editor fills its container's height, for one that is a window. */
  fill?: boolean;
  language?: Language;
  /** The line to put the cursor on, once the text is in: from 1. */
  lineToFocus?: number;
  readOnly?: boolean;
  label: string;
}) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  // The latest props, read by the listeners made once; kept after every render.
  const latest = useRef({ onChange, onSave, suggestions });
  useLayoutEffect(() => {
    latest.current = { onChange, onSave, suggestions };
  });
  const tongue = useRef(new Compartment());
  const shape = useRef(new Compartment());
  // Read-only is a state the window can leave: a file is read-only while it loads and
  // editable once the text is in. Reconfigured below, not only set at birth.
  const lock = useRef(new Compartment());

  useEffect(() => {
    if (!host.current || view.current) return;
    const state = EditorState.create({
      doc: value,
      extensions: [
        tongue.current.of(LANGUAGES[language]),
        lit,
        look,
        shape.current.of([]),
        lineNumbers(),
        history(),
        drawSelection(),
        highlightActiveLine(),
        highlightActiveLineGutter(),
        bracketMatching(),
        EditorState.allowMultipleSelections.of(true),
        EditorView.lineWrapping,
        lock.current.of([EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]),
        autocompletion({
          override: [
            (context) => {
              const word = context.matchBefore(/[\w.]+/);
              if (!word) return null;
              return { from: word.from, options: suggest(latest.current.suggestions, word.text), validFor: /^[\w.]*$/ };
            },
          ],
          activateOnTyping: true,
          maxRenderedOptions: 30,
        }),
        keymap.of([
          indentWithTab,
          ...defaultKeymap,
          ...historyKeymap,
          {
            key: 'Mod-s',
            run: () => {
              latest.current.onSave?.();
              return true;
            },
          },
          {
            // The list on demand.
            key: 'Ctrl-Space',
            run: (v) => {
              startCompletion(v);
              return true;
            },
          },
        ]),
        placeholder(placeholderText ?? ''),
        EditorView.updateListener.of((update) => {
          if (update.docChanged) latest.current.onChange(update.state.doc.toString());
        }),
      ],
    });
    const created = new EditorView({ state, parent: host.current });
    view.current = created;
    // The window opens with a pop animation and the webfonts land late: measuring only
    // at birth can leave the CodeMirror thinking its viewport is a few lines tall, so
    // the document renders cut off with a blank area where the rest should be. Measure
    // again on the next frame and once the open animation has settled.
    requestAnimationFrame(() => created.requestMeasure());
    const settle = window.setTimeout(() => created.requestMeasure(), 260);
    return () => {
      window.clearTimeout(settle);
      created.destroy();
      view.current = null;
    };
    // Made once for the mount: the doc follows `value` from outside below, never by
    // remounting, which would lose the cursor and the history.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    view.current?.dispatch({ effects: tongue.current.reconfigure(LANGUAGES[language]) });
  }, [language]);

  useEffect(() => {
    view.current?.dispatch({
      effects: lock.current.reconfigure([EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]),
    });
  }, [readOnly]);

  useEffect(() => {
    const sized = minHeight ? EditorView.theme({ '.cm-scroller': { minHeight } }) : [];
    view.current?.dispatch({ effects: shape.current.reconfigure(fillWindow ? [fill, sized] : [sized]) });
  }, [minHeight, fillWindow]);

  useEffect(() => {
    const v = view.current;
    if (!v) return;
    // What came from outside — a loaded file, a revert — replaces the doc; what the
    // editor itself reported does not.
    if (v.state.doc.toString() !== value) v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: value } });
  }, [value]);

  useEffect(() => {
    const v = view.current;
    if (!v || !lineToFocus) return;
    const line = v.state.doc.line(Math.min(lineToFocus, v.state.doc.lines));
    v.dispatch({ selection: { anchor: line.from }, effects: EditorView.scrollIntoView(line.from, { y: 'center' }) });
    v.focus();
  }, [lineToFocus]);

  return (
    <div
      ref={host}
      className={cx('code-editor', fillWindow && 'fill')}
      role="textbox"
      aria-label={label}
      aria-multiline="true"
      aria-readonly={readOnly}
    />
  );
}
