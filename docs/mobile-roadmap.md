# Mobile roadmap — chat

План адаптации под телефон + список багов + мелкие фичи. Ничего не изменено в коде.

**Как считалось.** `vite dev` на `:5173`, живой сервис на `:7878`, headless Chromium с
эмуляцией `iPhone 14` (390×844 CSS px, dpr 3, `mobile:true`) и узким десктопом 880×700 /
1000×700. Каждая страница замерялась в DOM (`getBoundingClientRect`,
`getComputedStyle`, `scrollWidth > clientWidth`) и отдельно смотрелась глазами через
Vision. Ниже «замерено» = измерено в DOM, «Vision» = видно на скриншоте.

Тред для замеров: `/t/01M8SGBVFC6102BEN9GD7VS114` (картинки, web_search, container_exec,
код-блоки, reasoning) — самый плотный экран из реальных.

---

## 0. Главное, с чего начать

| # | Вывод | Почему это первое |
|---|---|---|
| 1 | Сервис слушает `127.0.0.1:7878`, с телефона его видно только как `http://192.168.x.x:7878` | Это **не** secure context → `navigator.clipboard === undefined`, и **все** кнопки Copy падают в `TypeError`. Замерено: `isSecureContext=false clipboardType=undefined` |
| 2 | `<meta viewport … viewport-fit=cover>` стоит, а `env(safe-area-inset-*)` в CSS нет ни одного | Компоузер и тосты залезают под home-индикатор |
| 3 | Компоузер фокусируется сам (`useEffect(… focus(), [thread])`) и шрифт в нём 15px | На телефоне при каждом открытии треда всплывает клавиатура, а фокус в поле 15px заставляет Safari зумить страницу |
| 4 | Под 860px скрыты `.composer-chip` → модель, системный промпт и `ctx 23.1k / 1.0M` невидимы | На телефоне не видно ни модели, ни контекста, и не переключить их из треда |
| 5 | 110 контролов на странице треда меньше 44px по высоте | Это не «некрасиво», это промахи пальцем |

---

## 1. Баги

### Блокеры

**B1. Все Copy-кнопки ломаются вне `localhost`.** `web/src/components/thread/ToolCard.tsx:76`,
`AssistantStep.tsx:87`, `admin/Keys.tsx:75`, `hands/TerminalDock.tsx:113,120`,
`components/Markdown.tsx:17`, `ChatHome.tsx:339,353`, `hands/ContainersPanel.tsx:239`,
Проверено в браузере на `http://192.168.0.30:5199`:
`isSecureContext=false`, `typeof navigator.clipboard === "undefined"`,
`navigator.clipboard.writeText(...)` → `TypeError: Cannot read properties of undefined`.
Часть вызовов в `try/catch` (Markdown → «Press ⌘C», ToolCard → тост), часть —
`void …writeText().then()` → необработанный rejection, кнопка просто молча не работает.
На телефоне приложение открывается именно по IP → 100% воспроизводимо.
*Фикс:* один helper `copyText(text)` с фолбэком на скрытый `<textarea>` +
`document.execCommand('copy')`, и заменить 12 мест. Либо HTTPS (tunnel / самоподписанный + траст).

**B2. `viewport-fit=cover` без safe-area.** `web/index.html:5` включил «залипку», а
`env(safe-area-inset-bottom)` в CSS нет нигде (проверено grep’ом). Компоузер:
`send`-кнопка заканчивается в 21px от нижнего края вьюпорта (замерено) — home-индикатор
iPhone занимает 34px. Тосты `.toasts { bottom: 20px }` (`pages.css:781`) — под тем же
пальцем-жестом. Верх: `topbar` и шапка сайдбара (`shell.css`, `Vision: header y 0–49`)
попадают под вырез. *Фикс:* `padding-bottom: calc(12px + env(safe-area-inset-bottom))`
на `.composer` и `.toasts`, `env(safe-area-inset-top)` на `.topbar`/`.sidebar-top`.

**B3. Попап инструментов/режима физически недоступен пальцем.** `.policy-pop` на 390px
занял **300×994 px** и встал в `y = -205` (`menu drop="up"`, `controls.css:611 .menu-up
.menu-pop`), `max-height: none`, `overflow-y: visible` — замерено. То есть верх
панели (переключатель Plan/Act + первые категории инструментов) лежит **над** верхним
краем экрана и до него нельзя дотянуться: скролла у попапа нет. Vision подтверждает:
«top cut off, missing controls above». Это главный экран управления политиками.
*Фикс:* на узких экранах — bottom sheet вместо `drop="up"`: `position: fixed; inset: auto 0 0 0;
max-height: 82dvh; overflow-y: auto; padding-bottom: safe-area`.

**B4. Попапы вылезают за правый край.** `.ctx-pop` при 390: `x=164, w=319` → на 94px правее
вьюпорта (замерено), правая колонка значений (`ctx-part-value`, `controls.css`/
`thread.css:723`) обрезана. `opt-pop` (меню моделей) — `offRight = 0…6px` и
`240x654` по высоте. Причина: `.menu-pop` позиционируется `left: 0` / `right: 0` от
триггера (`controls.css:294-305`) без клампинга по вьюпорту. *Фикс:* clamp по
`min(left, vw - width - 8)` или `width: min(var(--pop-w), calc(100vw - 16px))`.

**B5. На телефоне не видно модель и контекст.** `thread.css:1003-1006` —
`.composer-hints, .composer-chip { display: none }` при ≤860px. Под этот же класс попадают
чип промпта (`General assistant`), чип модели (`glm-5.4`) и **ContextInfo**
(`ctx 23.1k / 1.0M`) — замерено: все три `display=none`. То есть «instruments» —
одна из фишек продукта — на мобильном исчезают целиком.

### Высокие

**B6. Композер: Enter отправляет всегда.** `Composer.tsx:147` —
`if (e.key === 'Enter' && !e.shiftKey) send()`. На софт-клавиатуре Shift+Enter
практически недоступен → многострочное сообщение ввести нельзя. Плюс нет
`enterKeyHint="send"`, поэтому на клавиатуре красуется ↵ («перевод строки»), который
на самом деле отправляет сообщение. А `useEffect(() => ref.current?.focus(), [thread])`
(`Composer.tsx:81`) при каждом переходе открывает клавиатуру поверх половины экрана.

**B7. iOS-зум при фокусе.** `inputsBelow16px` по страницам (замерено):
компоузер `15px`, домашний промпт `15px`, admin/model `12.5px`×5, admin/prompts
`12.5–14px`, admin/keys `12.5px`, KeyGate `12.5px`. Всё <16px → Safari при фокусе
увеличивает страницу и пользователь её «теряет». *Фикс:* на coarse-pointer — 16px.

**B8. Скрытая панель остаётся в фокусе и в табах.** При ≤860 сайдбар скрыт через
`transform: translateX(-102%)` drawer-блок `shell.css` (`max-width: 860px`), `visibility` остаётся `visible`
(замерено: `visibility=visible transform=…-306…`, `aria-hidden` нет, 20 кнопок внутри).
Аудит насчитал **16 фокусируемых элементов за левым краем** (`button.brand, .jump-btn,
.icon-btn, .row-link, .menu-item, .provider, input.filter-input…`). Клик по такому
селектору агент прямо говорит: `Element … is outside the viewport`. Tab-порядок и
скринридер видят «невидимую» панель.

**B9. Панель вкладок чата обрезана, и это не видно.** `.tabbar-inner` при 390:
`scrollWidth 485 > clientWidth 390` (замерено). Вкладки `Secrets` и `Settings` уходят за
край, при этом `overflow-x: auto` без тени/градиента/снапа — Vision: «cut mid-label at the
viewport edge, no affordance». То есть две вкладки чата на телефоне буквально недостижимы.
`Settings` — это и есть доступ к промпту/настройкам чата.

**B10. Контролы, живущие только на hover.** Замерено вживую (`opacity: 0` при
отсутствии мыши):
- `.step-copy` — «Copy message», `thread.css:276`, видно только `.step:hover` → на телефоне
  кнопка невидима (`op=0`, подтверждено в DOM);
- `.row .menu` — кебаб чата/треда в сайдбаре, `shell.css:366`; видно лишь у `.active`,
  у остальных `op=0` → «Rename/Delete/Open chat» на телефоне не найти;
- `.page-title .title-edit` — карандаш переименования, `shell.css:564`.
*Фикс:* `@media (hover: none) { opacity: 1 }` для всех трёх.

**B11. Кнопка «↓ Latest» лежит поверх текста.** `.jump` 74×28 в `.jump-slot` (`thread.css:603`)
при 390 встала в `y=697` и перекрывает последнюю строку сообщения — Vision: «closing `)`
hidden behind the pill». Плюс сама 28px по высоте.

**B12. Композер не всплывает над клавиатурой.** `.app { height: 100dvh; overflow: hidden }`
(`shell.css:6`), обработчика `visualViewport` в коде нет (grep: 0 вхождений). На iOS
расшировка клавиатурой не меняет layout-viewport → поле ввода и отправка уходят под
клавиатуру. *Фикс:* слушать `visualViewport` и ставить `height: var(--vvh)` /
поднимать `.composer` на `vh - visualViewport.height`.

**B13. Возврат телефона в foreground не пересинхронизируется.** `visibilitychange` в коде
нет. На iOS подвешенная вкладка рвёт SSE-стрим; `openStream` (`lib/sse.ts:16`) делает
backoff-реконнект (это хорошо), но «дотянуть» пропущенные блоки при возврате не пытается —
частично спасает только реконнект. Нужен `visibilitychange → store.load()`.

### Средние

**B14. Мёртвая зона 861–900px.** Сайдбар становится drawer’ом при ≤860px (блок `max-width: 860px` в `shell.css`),
а ручка ресайза скрыта при ≤900px (`shell.css:73`). Замерено при 880px с сохранённой
шириной 520px: `sidebar=520`, `main=360`, `edgeDisplay=none`. Контент сжат в 360px,
а поправить это нельзя — только полностью свернуть.

**B15. 21% ширины съеден rail’ю.** При 390px тело сообщения начинается с `x=83` и
имеет `width=293` (замерено; `padding 14px` + 24px rail + gap + колонка иконок). На
узких экранах имеет смысл оставить 16px rail или перенести иконку в тело.

**B16. Вложенный скролл.** У tool-карточек `.tool-pre` = `max-height 320px` с внутренним
скроллом (замерено: `tool-pre: 6658/320`), внутри `.scroller` тоже скроллится, плюс
`pre { overflow-x: auto; scrollWidth 441 > clientWidth 316 }` → на тач-экране три
вложенных скролла друг в друге, жест «ловится» не тем контейнером.

**B17. Разметка «узкого десктопа».** В 880×700 и 1000×700 горизонтального оверфлоу нет
(замерено: `html=880/1000`), но: `select` системного промпта на домашней странице
`11.5px`; `main`-шапка режет заголовок «Live check: an image a…» при наличии места
(Vision); `pre` в 360-пиксельной панели скроллится по горизонтали без подсказки.

**B18. Ничего нет для «приставить к экрану».** `web/public/` отсутствует, `<link rel="manifest">`
нет (grep: 0), `apple-touch-icon` нет (иконка — data-URL SVG в `index.html`, iOS её не
подхватит как иконку рабочего стола). На телефон заходят именно «приставить», и
без манифеста приложение = вкладка с адресной строкой.

**B19. Нет `touch-action` / `tap-highlight`.** В CSS нет ни `-webkit-tap-highlight-color`,
ни `touch-action: manipulation` (grep: только `touch-action: none` на ручке сайдбара,
которая на телефоне скрыта) → серый прямоугольник-подсветка при каждом тапе и 300ms
задержка на double-tap-zoom там, где она не нужна.

**B20. `narrow()` читается один раз при рендере.** `lib/shell.ts:38` и `App.tsx:201` — `if (narrow()) return null` — порога нет ни у `matchMedia`, ни у `resize`, ни у `orientationchange`.
Проверено живьём: при 1200px ручка сайдбара есть, при перетаскивании окна в 700px она
остаётся в DOM (`edge after resize to 700: STILL PRESENT`), а grid уже перешёл в drawer
(`grid=700px`, `transform=translateX(-306)`). Практика: после поворота телефона или
переезда в Split View `toggleSidebar()` по-прежнему смотрит на старый `narrow()` —
гамбургер начинает то складывать колонку, то открывать drawer, пока страницу не перезагрузить.
*Фикс:* `matchMedia(...).addEventListener('change', …)` → перерисовка.

**B21. Скачивания на iOS Safari могут молча не срабатывать.** `TerminalDock.tsx:143-146` и
`WorkspaceTree.tsx:343-348` делают `a.click()` и **в той же очереди**
`URL.revokeObjectURL(url)`. На WebKit revoke до следующего тика обрывает ещё не
начавшуюся загрузку — «экспорт лога» и «скачать файл» превращаются в тишину.
*Фикс:* `setTimeout(() => URL.revokeObjectURL(url), 4000)`.

**B22. Картинки в композере теряются без следа.** `Composer.tsx:75` —
`useEffect(() => setAttached([]), [thread])` при смене треда роняет массив картинок,
**не вызывая `URL.revokeObjectURL`** (blob'ы утекают), а `drafts` для текста при этом
живёт в модульной `Map` (`Composer.tsx:15`). Итог: приложил скриншот → свернул drawer →
ткнулся в соседний тред → картинка исчезла, а текст черновика остался. На телефоне,
где drawer дёргают постоянно, это самый короткий способ потерять вложение.

### Мелкие / косметика

- **M1.** 110 контролов <44px на странице треда при 390px (замерено). Худшие: `send`
  32×32, attach 24×24, `.thinking-head` 318×28, `.tool-head` 316×34, `menu-item` 32px,
  вкладки `.tab` 38px, админ-сегменты 26px, `.codeblock-copy` 42×20, `.job-head` 304×21.
- **M2.** Мелкий шрифт: `11px` (`.ctx-part-note`, `.tl-time`), `10.5px` (`Vision: breadcrumb`),
  `10.5px` «LIVE», `.count-badge` «5» ~12px кружком (Vision).
- **M3.** `ShortcutsDialog` на телефоне показывает ⌘-комбинации (`ShortcutsDialog.tsx:3`
  считает `mac = /Mac|iPhone|iPad/` → на iPhone показывать «⌘K»).
- **M4.** KeyGate: поле ключа `type="password"` + 12.5px (`api.ts` KEY 15px нет) → подсказка
  менеджера паролей, зум, и нет `autocapitalize="off"`/`spellCheck={false}`.
- **M5.** Композер на 390 занимает 109px высоты при одной строке ввода (замерено) —
  половина высоты ушла в отступы/подсказки, которые на телефоне скрыты.
- **M6.** `.attached` превью 160px (`thread.css:1072`) и `.pending-x` (`thread.css:1047`) — снять
  прикреплённую картинку пальцем сложно.
- **M7.** Терминал (`xterm`) на телефоне не имеет смысла без быстрого ряда клавиш
  (Esc/Ctrl-C/↑/Tab) — сейчас его единственная точка входа `.btn` 35×26 «Documents…».

---

## 1a. Ещё по коду (читаю, не трогая)

- **`.jump-slot` имеет `height: 0`** (`thread.css:603`) → кнопка «Latest» не отнимает места у
  текста и ложится поверх него (B11), плюс `z-index: 2` против `z-index` тул-карточек.
- **`keydown`-обработчик висит на `window` с пустым списком зависимостей**
  (`App.tsx:66-91`): он переживает смену экрана и читает `store` напрямую. Сейчас это
  безопасно (стор мутируемый, `setHelp` стабилен), но любой новый обработчик «по месту»
  в этом же `useEffect` унаследует ловушку stale-closure.
- **Нет `window.onerror`/`onunhandledrejection`** → на телефоне, где DevTools нет,
  любой такой баг (как B1) выглядит как «кнопка не работает».
- **Опровергнуто по ходу проверки:** таймеров-«протеканов» в `lib/terminals.ts` нет —
  единственные `setInterval` живут в `components/ui/Time.tsx` и чистятся корректно.
  А вот `ContainersPanel.tsx:65` крутит `setTimeout(load, 2000)`-поллинг контейнеров:
  на телефоне страницу не закрывают никогда, так что это единственный активный поллинг,
  который будет крутиться с открытым drawer в кармане.
- **Тесты не покрывают мобильное.** В `web/src/test/setup.ts` стоит заглушка `matchMedia →
  false`, то есть ни один тест никогда не исполняет ветку «телефон». Ни один из B5, B8, B9
  не был бы замечен регрессией.

---

## 2. План адаптации (фазы)

### Фаза 0 — чтобы вообще можно было пользоваться (≈полдня)

1. Открывать сервис на телефоне: `make start LISTEN=0.0.0.0:7878` (в Makefile по умолчанию
   `127.0.0.1:7878`) и записать это в README; сразу завести `copyText()`-helper с
   `execCommand`-фолбэком (B1).
2. Safe-area: `env(safe-area-inset-*)` на композер, тосты, topbar, drawer (B2).
3. `-webkit-tap-highlight-color: transparent`, `touch-action: manipulation` на кнопки
   (B19).
4. `@media (hover: none)` → показать `.step-copy`, `.row .menu`, `.title-edit` (B10).
5. Шрифты инпутов 16px на coarse-pointer: композер, админ, KeyGate (B7).

### Фаза 1 — клавиатура и композер (≈день)

6. `enterKeyHint="send"`; отправлять по Enter только если `e.shiftKey === false &&
   !isCoarsePointer` — на телефоне Enter = перевод строки, отправка кнопкой (B6).
7. Не фокусировать композер автоматически на coarse-pointer (B6).
8. `visualViewport`-слушатель → `--vvh`, композер над клавиатурой (B12).
9. Компактный композер на телефоне: 60px в одну строку + растущий textarea.

### Фаза 2 — попапы как bottom sheet (≈день)

10. Единый паттерн «низистый лист» для `.menu-pop` при ≤860px: `fixed`, `max-height: 82dvh`,
    `overflow-y: auto`, safe-area, свайп-вниз/тап-по-скриму (B3, B4).
11. Клампинг `.menu-pop` по вьюпорту для остальных (B4).
12. `.policy-pop` — 82dvh + внутренний скролл; заголовок «mode» прилипает сверху.
13. `.ctx-pop` — полноэкранный лист; `ctx-parts` в 2 колонки, а не `116px | 1fr | 44px`
    (`thread.css:711`).

### Фаза 3 — навигация и вкладки (≈день)

14. `.tabbar-inner`: `scroll-snap-type: x` + `scroll-padding-left` + градиентная маска
    справа; активную вкладку доводить до видимости (`scrollIntoView({inline:'nearest'})`)
    (B9). На ≤860 — перенести `Settings` в меню «⋯», чтобы влезли 5 вкладок.
15. Скрытый drawer → `visibility: hidden` + `inert` + `aria-hidden` (B8).
16. Свайп справа налево — закрыть drawer; слева направо от левого края — открыть.
17. «↓ Latest» → круглая FAB 44×44 над композером, в зарезервированном слоте, а не поверх
    текста (B11); убрать пересечение с последней строкой.
18. Narrow-desktop: передвинуть границу `sidebar-edge` с 900 на 860px, чтобы mёртвой зоны
18. Narrow-desktop: передвинуть границу `sidebar-edge` с 900 на 860px, чтобы мёртвой зоны

### Фаза 4 — плотность и читаемость (≈день)

19. Touch-target pass: тап-цели ≥44px для `send`, attach, thinking-head, tool-head,
    menu-item, tab, segmented-контролов; визуально можно оставить иконку 16px, но
    hit-area — отступом (`::after`), как это уже сделано у `.sidebar-edge`.
20. Rail: при ≤480px `grid-template-columns: 0 20px minmax(0,1fr)` и `padding: 16px 12px`
    → +18px полезной ширины (B15).
21. В tool-карточках снять внутренний `max-height: 320px` на телефоне: пусть растёт и
    скроллится один общий `.scroller` (B16).
22. «LIVE 1», breadcrumb, count-badge: +1px и контраст на `--fg-2` (M2).

### Фаза 5 — то, что делает мобильное использование приятным (≈день)

23. Манифест + иконки + `apple-touch-icon` + `display: standalone` (B18). `theme-color`
    уже обновляется темой (`lib/theme.ts:35`) — останется не сломать.
24. `visibilitychange` → `store.load()` (B13).
25. «На телефоне» — показать компактный чип модели/ctx (B5), иначе вся «приборная панель»
    пропадает.
26. В `ShortcutsDialog` на iPhone не показывать ⌘-строки, а показать жесты (M3).

### Фаза 6 — проверка (вечность)

27. В `web` есть Vitest + jsdom. Добавить smoke-тест «drawer hidden ⇒ not focusable»
    (`expect(el).not.toBeVisible()`/`inert`) и «tabbar scrolls ⇒ active tab in view».
28. Пит-лист для ручной проверки на реальном iPhone: 8 пунктов — композер над клавиатурой,
    safe-area, bottom sheet инструментов, вкладки Secrets/Settings, copy по IP,
    Long-press→copy, возврат из background, standalone-режим.
29. Реальный iPhone обязателен: `visualViewport`, safe-area и dvh в headless-эмуляции не
    проверяются.

---

## 3. Мелкие фичи и приколы

**Мобильные**

1. **Long-press по сообщению → Copy.** Дешевле и естественнее, чем реверт hover-кнопки;
   300ms таймер + `navigator.vibrate(8)` там, где он есть.
2. **Pull-to-refresh** сверху `.scroller` → `store.load()`. Единственный жест, который
   на телефоне означает «обнови», и его сейчас нет.
3. **Wake Lock во время работы** (`navigator.wakeLock.request('screen')`, пока есть
   `runningThreads`) — «background-first» продукт, а телефон гасит экран и ничего не видно.
4. **`Notification` о конце поворота** + манифест → «запустил, положил телефон, пришёл
   тост». Это ровно то обещание, которое написано в первом абзаце README; на телефоне оно
   до сих пор не выполняется. Нужен HTTPS-контекст (или tunnel), поэтому — после B1.
5. **Компактный чип «N live»** в topbar (сейчас live-треды видны только в скрытом drawer).
6. **Двойной тап по rail со временем** → скопировать ISO-время блока (ops-привычка).
7. **Быстрые клавиши в терминале** (`Esc · Ctrl-C · ↑ · Tab · ⌘-paste`) — без них
   xterm на телефоне бесполезен.

**Не только мобильные, но дёшево**

8. `enterKeyHint`/`inputMode` на всех полях (`Keys`, `Model URL`, filter).
9. Разрешить «Показать/скрыть time-rail» — `.tl-time` сейчас `display:none` при ≤860,
   хотя время полезно и в 11px.
10. Сохранять позицию скролла треда при уходе и возврате (сейчас при возврате — всегда
    bottom-follow, если `stick.current` не успел измениться).
11. В `.md table` (`content.css:162`) добавить «тень-подсказку» горизонтального скролла —
    таблицы сейчас молча обрезаются.
12. `scrollIntoView` на целевой блок после «Open» из тоста — сейчас тост ведёт в тред, но
    не к сообщению.
13. `?`-диалог на телефоне — заменить на жесты; там же показать «как открыть сайдбар».
14. Манифест + иконки = «установить на телефон», и дальше без адресной строки.

---

## 4. Что не проверено

- Реальный iOS Safari: `visualViewport` + клавиатура, `dvh`, safe-area, bounce-scroll —
  в headless-эмуляции не воспроизводятся, все пункты про клавиатуру надо проверить руками.
- Бэкенд: `docker`-контейнеры (`ContainersPanel`) и `WorkspaceTree` на телефоне я открыть
  не смог (в этом проекте контейнеры не подняты) — плотность этих двух панелей не замерена.
- Реального стриминга живого поворота я не ждал (LLM-ключ боевой, дёргать не стал): поведение
  follow-scroll при `blocks`-стриминге на мобильном — на честную проверку.
- Android: `overflow-anchor`, `overscroll-behavior` и поведение back-жеста не проверялись.
- Vision-модель по 3×-скриншотам иногда привирала про «sidebar занимает треть экрана»;
  в баг-лист попали только те пункты, которые дополнительно подтверждены замерами в DOM.
- Фоновый аудитор кода (reviewer-субагент) упал по таймауту 30 минут, не выдав отчёт;
  раздел «Ещё по коду» собран вручную и неполный — стриминг follow-scroll, `store.apply` и
  терминальные эффекты стоит разобрать отдельно.
- Панели `WorkspaceTree` / `ContainersPanel` на мобильном не озвучены: контейнеры в этом
  проекте не подняты, а дерево файлов открывается только из боковой панели чата.
