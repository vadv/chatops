// The one line of a collapsed call card (§8.5), and the rule §17.6 measures: no card ever shows
// the model's plumbing. Every branch of the table is pinned, and the fallback is pinned to be
// `key=value` rather than JSON.
import { describe, expect, it } from 'vitest';
import { oneLine, previewInput, subject } from './tools';

const NO_JSON = /\{"|":/;

describe('previewInput', () => {
  it('keeps the complete fields and the string being written, even between escapes', () => {
    const raw = String.raw`{"name":"ubuntu","script":"echo \"hi\"\nls {x}\u0021"}`;
    const final = JSON.parse(raw);
    for (let i = 0; i <= raw.length; i++) {
      const preview = previewInput(raw.slice(0, i));
      if (i >= raw.indexOf(',')) expect(preview.name).toBe('ubuntu');
      if (preview.script !== undefined) expect(final.script.startsWith(preview.script)).toBe(true);
    }
    expect(previewInput(raw.slice(0, -4))).toEqual({ name: 'ubuntu', script: 'echo "hi"\nls {x}' });
    expect(previewInput(raw)).toEqual(final);
  });

  it('does not mistake a key or text inside a string for a field', () => {
    expect(previewInput('{"path":"a.md","con')).toEqual({ path: 'a.md' });
    expect(previewInput('{"queries":["one","two')).toEqual({ queries: ['one', 'two'] });
    expect(previewInput('{"data":{"script":"echo hi')).toEqual({ data: { script: 'echo hi' } });
    expect(previewInput('not json')).toEqual({});
  });
});

describe('subject', () => {
  it('says which container and what it ran', () => {
    expect(subject('container_exec', { name: 'shell-test', script: '#!/bin/sh\necho "hi"\necho second' })).toBe('shell-test $ echo "hi"');
  });

  it('says what a container becomes and on which ports', () => {
    expect(subject('container_run', { image: 'postgres:16', name: 'pg', ports: [5432, 8080] })).toBe('postgres:16 → pg 5432,8080');
  });

  it('names the image it builds, the script it runs and the file it writes', () => {
    expect(subject('container_build', { tag: 'tools' })).toBe('tools');
    expect(subject('lua', { code: '\n\nlocal x = 1\nreturn x' })).toBe('local x = 1');
    expect(subject('memory_write', { path: 'notes/hosts.md' })).toBe('notes/hosts.md');
    expect(subject('container_write', { name: 'pg', path: '/etc/cron.d/check' })).toBe('pg /etc/cron.d/check');
  });

  it('reads the formulations whether they came as a list or as its text', () => {
    // Models send `queries` as a JSON string more often than as an array.
    expect(subject('workspace_search', { queries: '["lua sandbox", "песочница"]' })).toBe('lua sandbox · песочница');
    expect(subject('workspace_search', { queries: 'one query' })).toBe('one query');
  });

  it('joins the search formulations and keeps two of them', () => {
    expect(subject('workspace_search', { queries: ['lua sandbox', 'container internet', 'third', 'fourth'] })).toBe(
      'lua sandbox · container internet',
    );
    expect(subject('workspace_grep', { query: 'TODO', path: 'src' })).toBe('TODO · src');
  });

  it('says what the web was asked and what the schedule will do', () => {
    expect(subject('web_search', { query: 'rust async drop' })).toBe('rust async drop');
    expect(subject('web_read', { url: 'https://example.com/docs' })).toBe('https://example.com/docs');
    expect(subject('remind', { after: '10m', text: 'stretch' })).toBe('10m: stretch');
    expect(subject('schedule', { name: 'check-in', schedule: 'every 1d' })).toBe('check-in · every 1d');
  });

  it('reads the question of a call that is waiting for one', () => {
    expect(subject('wait_for_user', { question: 'Delete the volume?' })).toBe('Delete the volume?');
  });

  it('falls back to the field nearly every tool carries', () => {
    expect(subject('secret_read', { name: 'db_password' })).toBe('db_password');
    expect(subject('thread_search', { query: 'deploy', thread_id: 't2' })).toBe('deploy');
  });

  it('never shows JSON when no field is readable', () => {
    const line = subject('compact_context', { keep: 3, dry_run: true, scope: { deep: true } });
    expect(line).toBe('keep=3 · dry_run=true · scope');
    expect(NO_JSON.test(line)).toBe(false);
  });

  it('skips the fields the service adds itself', () => {
    expect(subject('artifact_read', { _artifact: 'c124', _bytes: 100, id: 'x' })).toBe('id=x');
  });

  it('says nothing at all for a call with no arguments', () => {
    expect(subject('memory_list', {})).toBe('');
    expect(subject('memory_list', null)).toBe('');
  });
});

describe('oneLine', () => {
  it('flattens a script onto one line and cuts it rather than wrapping it', () => {
    expect(oneLine('a\n  b   c')).toBe('a b c');
    expect(oneLine('x'.repeat(100))).toBe(`${'x'.repeat(87)}…`);
    expect(oneLine('x'.repeat(88))).toBe('x'.repeat(88));
  });
});
