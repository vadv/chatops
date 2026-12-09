// The synonyms the ⌘K palette searches by (§9.4).
//
// The interface is English; the operator who asks is not. Every entry here is a word a person
// would type who never saw the label — Russian for an English label. Nothing in this file is
// rendered: the reader sees the label and never the word they typed, which is why it is the one
// file `webTexts.test.ts` exempts. It is also why that exemption is safe to have: the table is
// greppable in both alphabets, which is the whole point of it.
//
// §9.4 asks for it because «приходится вспоминать, где это лежит»: an operator who cannot remember
// the English label still knows what they want to change, and in their own words.

/** Settings, by what an operator would call them. */
export const SETTINGS_WORDS: Record<string, string> = {
  'set-model': 'модель моделька серверllm provider endpoint контекст context моделька',
  'set-prompts': 'промпт промпты система system prompt библиотека',
  'set-keys': 'ключ ключи доступ access token security',
  'set-secrets': 'секрет секреты credentials env переменные',
  'set-storage': 'хранилище диск место disk storage данные',
  'set-notifications': 'уведомления нотификации пуш push звук sound браузер',
  'set-appearance': 'внешний вид тема theme палитра palette тёмный тёмная светлый шрифт font размер',
  'set-prompt': 'добавка инструкция system prompt агент чат режим',
  'set-mode': 'режим инструменты tools политика policy права разрешения',
};

/** The words the palette answers to, whichever alphabet they were typed in. */
export function wordsOf(id: string, english?: string): string {
  const foreign = SETTINGS_WORDS[id];
  return foreign ? `${english ?? ''} ${foreign}`.trim() : (english ?? '');
}
