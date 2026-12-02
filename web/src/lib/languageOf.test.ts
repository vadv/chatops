import { expect, it } from 'vitest';
import { languageOf } from './languageOf';

it('knows a file by its extension, then by its name', () => {
  expect(languageOf('notes/ports.md')).toBe('markdown');
  expect(languageOf('attachments/Config.YAML')).toBe('yaml');
  expect(languageOf('scripts/check.sh')).toBe('shell');
  expect(languageOf('tsconfig.json')).toBe('json');
  expect(languageOf('workspace/Dockerfile')).toBe('dockerfile');
  expect(languageOf('Dockerfile.dev')).toBe('plain');
  expect(languageOf('Makefile')).toBe('properties');
  expect(languageOf('README')).toBe('plain');
  expect(languageOf('.env')).toBe('properties');
});
