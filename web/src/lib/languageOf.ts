// Which language a file is written in, by its name: what the editor lights up.

export type Language =
  | 'lua'
  | 'markdown'
  | 'json'
  | 'yaml'
  | 'toml'
  | 'rust'
  | 'javascript'
  | 'typescript'
  | 'python'
  | 'shell'
  | 'css'
  | 'sql'
  | 'html'
  | 'dockerfile'
  | 'nginx'
  | 'properties'
  | 'diff'
  | 'go'
  | 'protobuf'
  | 'plain';

const BY_EXTENSION: Record<string, Language> = {
  lua: 'lua',
  md: 'markdown',
  markdown: 'markdown',
  json: 'json',
  yml: 'yaml',
  yaml: 'yaml',
  toml: 'toml',
  rs: 'rust',
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  jsx: 'javascript',
  ts: 'typescript',
  tsx: 'typescript',
  mts: 'typescript',
  py: 'python',
  sh: 'shell',
  bash: 'shell',
  zsh: 'shell',
  css: 'css',
  sql: 'sql',
  html: 'html',
  htm: 'html',
  xml: 'html',
  svg: 'html',
  conf: 'nginx',
  ini: 'properties',
  properties: 'properties',
  env: 'properties',
  diff: 'diff',
  patch: 'diff',
  go: 'go',
  proto: 'protobuf',
};

const BY_NAME: Record<string, Language> = {
  dockerfile: 'dockerfile',
  makefile: 'properties',
  '.env': 'properties',
  nginx: 'nginx',
};

/** The language of a path, by its extension first, then by its whole name. */
export function languageOf(path: string): Language {
  const name = path.split('/').pop() ?? path;
  const lower = name.toLowerCase();
  const dot = lower.lastIndexOf('.');
  if (dot > 0) {
    const byExt = BY_EXTENSION[lower.slice(dot + 1)];
    if (byExt) return byExt;
  }
  return BY_NAME[lower] ?? 'plain';
}

/** How a language is named on the page. */
export const LANGUAGE_NAME: Record<Language, string> = {
  lua: 'Lua',
  markdown: 'Markdown',
  json: 'JSON',
  yaml: 'YAML',
  toml: 'TOML',
  rust: 'Rust',
  javascript: 'JavaScript',
  typescript: 'TypeScript',
  python: 'Python',
  shell: 'Shell',
  css: 'CSS',
  sql: 'SQL',
  html: 'HTML',
  dockerfile: 'Dockerfile',
  nginx: 'nginx',
  properties: 'Properties',
  diff: 'Diff',
  go: 'Go',
  protobuf: 'Protobuf',
  plain: 'Text',
};
