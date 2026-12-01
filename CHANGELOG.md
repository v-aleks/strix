# Changelog

Все значимые изменения проекта Strix фиксируются в этом файле.

Формат основан на [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/),
проект придерживается [семантического версионирования](https://semver.org/lang/ru/).

## [Unreleased]

### Added — Rust-движок, фаза 0 (каркас и контракт)

Rust-порт Strix развивается параллельно с Python-реализацией, которая остаётся
в репозитории как эталон. Подробный контракт порта — в
[`strix-rs/CONTRACT.md`](strix-rs/CONTRACT.md).

- **Cargo workspace `strix-rs/`** — новый параллельный крейт-воркспейс с
  крейтами `strix-config`, `strix-llm`, `strix-agent`, `strix-tools`,
  `strix-runtime`, `strix-report`, `strix-tui`, `strix-cli`, а также
  вспомогательными `strix-mock-llm` и `strix-contracts`.
- **`strix-config`** — чтение окружения и профили моделей. Единственный
  поддерживаемый провайдер — локальный `llama-server`; LiteLLM не используется.
  Профили Gemma и Qwen описывают поведение `tool_call_id` (синтез / позиционная
  нумерация), параллельные вызовы и лимит вызовов за ход. Неизвестная модель
  получает консервативный профиль.
- **`strix-llm`** — транспорт чат-комплишенов: сборка тела запроса без
  облачных возможностей (`reasoning_effort`, prompt caching, `strict`-схемы,
  `tool_choice: required`), не-стриминговый вызов и предполётная проверка
  доступности провайдера.
- **`strix-mock-llm`** — mock `llama-server` для тестов с одиннадцатью
  сценариями отказа: пустой `id` вызова инструмента, дублирующиеся `id`,
  обрезанные аргументы, параллельные вызовы, `finish_reason=length`,
  превышение контекстного окна (HTTP 400), HTTP 500, HTTP 429 и зависающий
  поток.
- **`strix-contracts`** — контрактные тесты поверх golden-фикстур.
- **`scripts/export_golden_fixtures.py`** — экспорт 20 эталонных сценариев из
  Python-реализации: `run.json`, `vulnerabilities.json`, `vulnerabilities.csv`,
  `findings.sarif`, `coverage.json`, отчёты по находкам, а также JSON-схемы всех
  43 инструментов агента. Временные метки и идентификаторы скана нормализуются,
  чтобы вывод Rust-сборки сравнивался с эталоном.
- **`strix-rs/CONTRACT.md`** — границы порта, инвентарь переменных окружения
  (сохраняемые и удаляемые), форматы артефактов, коды возврата, протокол TUI
  версии 3, профили моделей и карта соответствия модулей Python → Rust.
- **CI `.github/workflows/rust.yml`** — форматирование, clippy с `-D warnings`,
  сборка и тесты (в том числе против mock-провайдера) на Linux и macOS, а также
  проверка того, что golden-фикстуры соответствуют Python-реализации.

### Added — Rust-движок, фаза 1 (LLM-транспорт)

- **Полноценный клиент локального провайдера** в `strix-llm`:
  - **стриминг** с разбором `data:`-событий и маркера `[DONE]`, сборкой
    разорванных по частям вызовов инструментов и тремя независимыми границами:
    таймаут первого события, таймаут паузы в потоке и полный таймаут потока;
  - **повторы** с экспоненциальной задержкой: временные сбои (429, 5xx, обрыв
    соединения) повторяются, ошибка запроса (HTTP 400) — нет, иначе неверный
    запрос зациклился бы до конца бюджета;
  - **гигиена вызовов инструментов** — порт `strix/config/tool_call_*.py`:
    пустой `id` синтезируется, дубликаты различаются по позиции в ходе,
    обрезанные аргументы приводятся к валидному JSON с сохранением исходного
    текста, число вызовов за ход ограничивается; модели дополнительно
    объясняется, что оборванный вызов не выполнялся и его нужно повторить;
  - **подсчёт токенов** через `/tokenize` с консервативной оценкой в запас,
    когда токенизатор недоступен;
  - **журнал запросов** в формате событий Python-движка: по событию на попытку,
    с идентификатором провайдера, таймингами, размерами, токенами и
    ограниченными деталями; сырые тела запросов и ответов не сохраняются;
  - **предполётная проверка** `/health`, `/models` и `/props`: сервер доступен,
    модель обслуживается, размер контекстного окна известен.
- **Расширен mock `llama-server`** тремя сценариями: временная ошибка с
  последующим успехом, задержка первого события и задержка между событиями.
  Управление сценарием перенесено в тело запроса (`mock_scenario`,
  `mock_fail_count`, `mock_delay_ms`), чтобы сценарии были достижимы из самого
  клиента.
- **`implementation-plan.md`** — трекер реализации: карточки всех двенадцати
  фаз с чекбоксами по задачам, сводная таблица прогресса, журнал решений и
  открытые вопросы к продукту.

### Added — Rust-движок, фаза 2 (провайдеры llama.cpp и vLLM)

- **Два первоклассных локальных провайдера.** `strix-llm` определяет вид
  сервера по пробам (`GET /props` → llama.cpp, `GET /version` → vLLM) или
  берёт явный `STRIX_LLM_PROVIDER`; адреса по умолчанию — `:8080` и `:8000`,
  а `LLM_API_BASE` всегда главнее. `auto` перебирает оба порта, явный вид не
  откатывается к другому провайдеру.
- **Протокольные различия скрыты в транспорте:**
  - контекстное окно из `default_generation_settings.n_ctx` (llama.cpp),
    `max_model_len` из `/v1/models` и `/tokenize` (vLLM) с приоритетом
    серверного значения над профилем;
  - токенизатор в двух формах — `{"content"}` и `{"model","prompt"}`;
  - `stream_options.include_usage` отправляется только vLLM, иначе usage в
    стриме не приходит и бюджет видит ноль;
  - `reasoning_content`/`reasoning` складывается в отдельное поле ответа и не
    смешивается с `content`.
- **Типизированные ошибки транспорта:** `Auth` (401/403), `ModelNotFound`
  (404), `ContextOverflow` (400 с текстом про контекст, с извлечённым лимитом)
  и учёт `Retry-After` при повторах. Переполнение контекста — задел для
  компакции.
- **`strix doctor`** — ранний срез Rust-CLI: разбирает настройки, показывает
  провайдера и доказательство определения, контекстное окно, токенизатор,
  список моделей и готовность к скану; есть `--json` и `--env-file`, секреты
  печатаются только как «set»/«unset». Коды возврата `0`/`1`.
- **`STRIX_TLS_CA_BUNDLE`** для локальных HTTPS-эндпоинтов с приватным CA.
- **Mock обоих видов** (`ServerKind`): `/version`, `max_model_len`, форма
  токенизатора, usage по запросу и сценарий `reasoning_then_tool_call`;
  бинарник mock получил `--kind`.
- **`strix-rs/PROVIDERS.md`** — запуск llama.cpp и vLLM, матрица переменных,
  различия протоколов, диагностика и ручная процедура проверки.
- Обновлены `CONTRACT.md`, `README.md`, `PLAN.md` и `implementation-plan.md`:
  добавлена фаза 2, последующие фазы перенумерованы (2–11 → 3–12), итог
  пересчитан как 260–294 дня.

### Fixed — Rust-движок, проверка на реальном провайдере

- **Серверные эндпоинты ищутся в корне сервера.** `LLM_API_BASE` — это
  API-префикс (`.../v1`), а `/props`, `/version`, `/health` и `/tokenize` у
  настоящих llama.cpp и vLLM живут в корне. Движок пробует корень первым и
  падает обратно на `/v1`; раньше `/v1/tokenize` отвечал `405`, а
  `/v1/props` на stock llama.cpp — `404`, из-за чего определение провайдера и
  токенизация не работали.
- **`/health` больше не обязателен.** Если сервер его не отдаёт (Unsloth
  Studio), готовность определяется по успешной пробе `/props` или `/version`
  и доступному списку моделей; ложное «model not found» из `health` убрано.
- **`stream_options.include_usage` отправляется всегда.** И vLLM, и обёртки
  над llama.cpp присылают usage в стриме только по запросу; без этого бюджет
  видел ноль токенов.
- **`LLM_TOOL_CHOICE=auto|required`.** Локальные файнтюны, которые на `auto`
  пишут вызов инструмента текстом, можно перевести на принудительный
  `tool_choice: "required"`; по умолчанию поведение не меняется.
- **Mock воспроизводит Unsloth Studio** (`ServerKind::Unsloth`): `/props` в
  корне и под `/v1`, `/version` только в корне, `/health` отсутствует,
  `/v1/tokenize` — `405`, `context_length` в списке моделей.
- **Живой smoke-тест** `crates/strix-llm/tests/live_provider.rs` (ignored):
  против настоящего llama.cpp подтверждены определение провайдера, контекст
  262144, токенизатор, usage в стриме и структурированный `tool_calls`.

### Added — Rust-движок, фазы 3–4 (инструменты и агентный цикл)

- **`strix-tools`** — слой инструментов, порт `strix.agents.factory`:
  реестр с OpenAI-схемами, приведение аргументов (`_coerce_arguments`,
  `_allows_null`, nullish-фильтры), ошибка инструмента как результат,
  head/tail-усечение вывода, `think`, `finish_scan` и `wait_for_user`.
  Схема `think` сверена с golden-фикстурой.
- **`strix-agent`** — цикл «модель → вызовы → результаты → модель»:
  гигиена вызовов, учёт токенов, остановка по бюджету, лимиту ходов,
  терминальному инструменту или пустому ответу
  (`StopReason::EmptyResponse` для исчерпанного reasoning); события для CLI/TUI.
- **`strix agent`** — ранний срез CLI: запускает один цикл против настроенного
  провайдера, печатает ход или отдаёт JSON, коды возврата `0/1/2`.
- **Mock**: сценарии `tool_then_text`, `finish_scan`, `unknown_tool`,
  `empty_response` для проверки всех выходов цикла.
- **Живой прогон**: `tests/live_agent.rs` (ignored) запускает цикл против
  настоящего провайдера. После смены модели на
  `unsloth/gemma-4-E4B-it-GGUF` цикл проходит целиком: `think` →
  `finish_scan`, два хода, ноль ошибок инструментов; `LLM_TOOL_CHOICE=auto`
  достаточно. Прежний redteam-файнтюн для цикла не подошёл (тратил весь
  output-бюджет на reasoning).

### Added — Rust-движок, фаза 3 (инструменты: состояние и навыки)

- **18 новых инструментов** поверх `think`/`finish_scan`/`wait_for_user`:
  `load_skill`, шесть todo-инструментов, пять заметок, три покрытия и три
  threat model; `sandbox_registry` добавляет `exec_command`.
- **Схемы из golden-фикстуры**: `strix-tools/src/fixture.rs` встраивает
  `tool-schemas.json` через `include_str!`, поэтому `description` и
  `parameters` не могут разойтись с Python; тест сверяет 19 реализованных схем.
- **Состояние на агента**: todo, заметки, покрытие и threat model живут в
  общем `AgentToolsState` под мьютексом; реестр не делит их между экземплярами.
- **`load_skill`** ищет markdown-паки по имени без учёта регистра в
  `STRIX_SKILLS_DIR` или автопоиском `strix/skills`; лимит 5 навыков и 50 000
  символов на вызов.
- **Тесты**: 19 модульных тестов инструментов и 10 интеграционных, включая
  сверку всех реализованных схем с фикстурой.

### Fixed — контекст llama.cpp переполнялся до компакции

- `needs_compaction` считал токены по укороченному представлению (`serialize_message`
  режет tool-output до 2 КБ), поэтому реальный запрос на 151 449 токенов при окне
  131 072 не считался переполненным. Теперь считаются полные content/tool-call
  сообщения, порог компакции — **75 % контекстного окна**, а `select_split`
тоже использует полные токены.
- `send_request`/`view_request` больше не отдают до 200 КБ HTML за вызов:
  тело ограничено 20 КБ и помечается `response_body_truncated`.
- После пустого ответа модель получает один шанс: принудительная компакция +
  сообщение «continue / call finish_scan» вместо немедленного `empty_response`.
- Для не-успешного завершения `run.json` получает `status`/`end_time`/`error`,
  а `penetration_test_report.md` — fallback-сводку, даже если `finish_scan`
  не был вызван.

### Fixed — рекурсивные субагенты и отсутствие их логов

- Вложенные `create_agent` запрещены: root создаёт специалистов, но специалист
  выполняет задачу сам. Раньше модель строила цепочку
  Root → Recon → Recon → Recon, не проводила тестов и «завершалась» с
  вымышленной ошибкой communication layer.
- Системный промпт субагента явно говорит: работать своими инструментами,
  не создавать детей, завершиться через `finish_scan`.
- События дочерних агентов теперь пишутся в `agents.log` (tool calls/results,
  текст, turn), поэтому такие сбои видно без догадок.
- `agents.log` создаётся вместе с каталогом прогона.

### Fixed — дочерний агент зависал в `wait_for_agents`

- `wait_for_agents` больше не считает ancestors активными: в inline-графе
  родитель заблокирован в `create_agent`, поэтому leaf-агент ждал 300 секунд
  без единого запроса к LLM. Теперь при отсутствии дочерних узлов инструмент
  сразу возвращает `No child agents are active`.
- При отмене прогона `stop_all` переводит root и всех `running`/`waiting`
  детей в `stopped`; root больше не помечается `crashed` после `q`.
- Добавлены тесты: leaf-wait возвращается быстрее 2 секунд, cancel помечает
  все активные узлы `stopped`.

### Fixed — TUI worker завершался без `Finished` на `finish_scan`

- Исход `Agent::run` теперь отправляется в TUI **до** остановки worker-runtime;
  паника при shutdown runtime, гонка с IO-задачей или паника самого агента
  перехватываются и превращаются в `TuiError` с текстом причины, а не в
  `agent worker exited unexpectedly`.
- Panic-hook восстанавливает терминал только для main-потока; паника worker
  больше не ломает alternate screen.
- Добавлен regression-тест: `finish_scan` в worker доставляет `Finished` с
  `StopReason::ScanFinished`.
- Длинные строки в AGENTS/ACTIVITY/FINDINGS/footer переносятся по ширине
  терминала (ratatui `Wrap`), а не обрезаются; для узких терминалов header и
  footer получают дополнительную строку.
- ACTIVITY хранит полный текст сообщений (без preview), а клавиша `a`
  переключает канал: все агенты → root → каждый субагент. События детей
  транслируются в TUI и `agents.log`.
- `finish_scan` теперь сохраняет четыре секции в `run.json.scan_results` и
  `penetration_test_report.md`; при ошибке TUI пишет `tui_error.log`.
- **Промежуточные артефакты пишутся по ходу скана**: TUI каждые 500 мс
  обновляет `run.json` (`turns`, `llm_usage`, `status`) и `activity.log`;
  headless-скан сохраняет прогресс на каждом turn/tool/usage.
- Устранена гонка `try_recv`/`is_closed`: `Finished`, пришедший одновременно с
  закрытием канала, больше не теряется (это и давало ложное
  `agent worker exited unexpectedly` сразу после `finish_scan`).
- TUI сохраняет `final_text` терминального инструмента, поэтому `finish_scan`
  теперь доходит до `run.json.scan_results` и `penetration_test_report.md`.
- `activity.log` создаётся вместе с каталогом прогона; `agent_state.json`
  сохраняет todos/notes/coverage/threat models.

### Fixed — `.env` загружается автоматически

- `strix scan`/`tui`/`agent`/`doctor` ищут `.env` в текущем каталоге и вверх по
  дереву, если не передан `--env-file`; существующие переменные окружения
  сохраняют приоритет. Это устраняет ошибку `STRIX_LLM is required` при запуске
  из `strix-rs/`, где лежит подготовленный `.env`.

### Added — Rust-движок, фаза 11 (навыки и промпты)

- **`strix-skills`** — 78 markdown-паков из Python-репозитория встроены через
  `include_dir`, с SHA-256-контролем целостности и поиском по имени/пути.
  `load_skill` использует диск, если он есть, иначе встроенный пак.
- **Полный system prompt** — `system_prompt.jinja` и `scope.jinja` встроены и
  рендерятся `minijinja`; `<cache_point>` вырезается. Включается
  `STRIX_FULL_PROMPT=1`; по умолчанию остаётся компактный локальный промпт.
- **Краевые тесты** — пустой ответ с одним retry, stall потока, битые
  tool-аргументы, embedded skill без файлов.
- **Golden 40/40** — добавлены 20 сценариев и `input.json` для каждого;
  Rust-тест генерирует артефакты из тех же входов и сравнивает с Python.

### Added — Rust-движок, фаза 10 (нативный TUI)

- **`strix-tui`** — htop-style интерфейс на `ratatui`/`crossterm`: header,
  дерево агентов, лента активности, таблица находок, help overlay.
- **Управление** — `AgentControl` с pause/resume/steer/stop, события
  `Usage`/`Steered` и остановка `Cancelled` на границах turn/tool.
- **Терминал** — alternate screen, raw mode, RAII-восстановление и panic hook,
  ASCII-режим, `NO_COLOR`, минимальный размер 60×16.
- **CLI** — `strix tui` и `strix scan --tui`, общие `ScanOptions`; headless
  `scan` не изменился.
- **Без Go-sidecar и протокола v3** — контракт §8 переписан под нативный TUI.
- **Тесты** — состояние, keymap, render (`TestBackend`) и agent control.

### Added — Rust-движок, фаза 9 (headless CLI)

- **`strix scan`** — `--target`/`--target-list`, `--instruction`/`--instruction-file`,
  `--scan-mode` quick/standard/deep, `--scope-mode`/`--diff-base`,
  `--run-name`, `--fail-on`, `--max-turns`, `--budget-tokens`, `--sandbox`,
  `--workspace`, `--run-dir`, `--json`.
- **Артефакты** — `strix_runs/<run-name>/` с `run.json`, `coverage.json`,
  `findings.sarif`, `vulnerabilities.*`, `agent_graph.json`;
  `run.json` содержит `targets_info`, `scan_config`, `diff_scope`,
  `instruction`.
- **Коды возврата** — `0` чисто, `1` ошибка, `2` находка на/выше
  `--fail-on` (по умолчанию `info`).
- **Проверено** — mock-прогон с finding: exit 2 и полный набор артефактов;
  `text_only`: exit 0.

### Added — Rust-движок, фазы 3 и 4 (инструменты, HTTP/proxy, граф агентов)

- **Все 43 инструмента golden-фикстуры** реализованы: к прежним группам
  добавились `list_requests`, `view_request`, `repeat_request`, `list_sitemap`,
  `view_sitemap_entry`, `scope_rules`, `view_agent_graph`,
  `send_message_to_agent`, `wait_for_agents`, `create_agent`, `stop_agent`.
- **Локальный HTTP/proxy backend** — `send_request` записывает обмен в
  capture-store; list/view/repeat/sitemap/scope читают его без Caido. Схемы
  шести proxy-инструментов совпадают с фикстурой.
- **Граф агентов** — узлы, родители, статусы, inbox, coordinator-формат
  `[Message from ... | type=... | priority=...]`; дочерний агент получает
  копию реестра, выполняется inline и пишет отчёт в граф. Артефакт
  `agent_graph.json`.
- **Бюджет** — `extend_budget` продлевает лимит и продолжает тот же диалог.
- **Живая проверка** — GET и повтор `https://lab.lemara.tech/` через
  `send_request`/`repeat_request` (200); CLI E2E с mock: root создаёт
  `Recon Child`, ребёнок завершается, граф сохраняется.
- **Тесты** — 3 модульных и 4 интеграционных теста графа, 2 модульных и 2
  интеграционных теста proxy, тест продления бюджета.

### Added — Rust-движок, фаза 8 (интеграции и MCP)

- **MCP-клиент** — stdio JSON-RPC, `initialize`, ленивые сессии, `tools/list`
  с пагинацией, `tools/call`, таймауты; конфигурация через
  `STRIX_MCP_SERVERS` или `STRIX_MCP_CONFIG`.
- **Пять dispatch-инструментов** — `list_mcps`, `search_mcp_tools`,
  `get_mcp_tool_schema`, `describe_mcp`, `call_mcp`; схемы из golden-фикстуры.
- **Веб-инструменты** — `web_search` (DuckDuckGo HTML) и `web_get_contents`
  (прямой HTTP, до 10 URL, HTML→текст) без API-ключей.
- **Живой тест** — `https://lab.lemara.tech/` прочитан напрямую (200, `IC LAB`)
  и через агентный цикл локальной модели за 2 хода.
- **Тесты** — mock MCP-сервер, каталог/поиск/схема/вызов, web-парсер и
  игнорируемый живой web-тест. Телеметрия отсутствует by design.

### Added — Rust-движок, фаза 7 (артефакты и SARIF)

- **`strix-report`** — порт артефактного слоя: находки с `vuln-NNNN`,
  markdown-отчёты, `vulnerabilities.json`, `vulnerabilities.csv` (CRLF,
  сортировка, экранирование CSV-формул), `run.json`, `coverage.json` и
  executive-отчёт.
- **SARIF 2.1.0** — правила по CWE/CVE/находке, CWE→STRIDE-теги,
  `security-severity`, физические/логические/синтетические локации,
  `partialFingerprints`, class-hash, `fixes`, результаты покрытия и invocation.
- **Golden-приёмка** — `golden_reports.rs` пересобирает все 20 сценариев теми
  же входами, что Python-экспортёр, нормализует timestamps/`run_id` и сравнивает
  JSON, CSV и markdown: **40/40 совпадают**.
- **Шесть report-инструментов** — `create_vulnerability_report`,
  `create_dependency_report`, `update_vulnerability_report`,
  `delete_vulnerability_report`, `list_reports`, `get_report`; CVSS 3.1,
  валидация CVE/CWE/code locations, ревизия с зависимыми полями, откат удаления,
  детерминированная дедупликация. Подключены к агенту и CLI (`--run-dir`).
- **Учёт usage** — токены и число запросов попадают в `run.json`; стоимость
  локальных провайдеров — 0.
- **Тесты** — 7 модульных и 5 интеграционных тестов отчётов, включая golden
  40/40; end-to-end CLI-прогон с mock-провайдером.

### Added — Rust-движок, фаза 5 (сессии и компакция)

- **`strix-agent/src/sessions.rs`** — SQLite-хранилище
  `strix_rs_session_v1`: сессии, сообщения с JSON-payload и токенами, журнал
  компакций; загрузка, замена истории и список сессий.
- **`strix-agent/src/compaction.rs`** — порт `strix/llm/compaction.py`:
  сериализация истории, безопасный split без «висящих» tool-call, резюме с
  лимитом 4096 токенов, тег `<conversation-checkpoint>`, head/tail-усечение
  входа.
- **Интеграция в цикл:** компакция перед ходом при превышении окна,
  принудительная компакция и один повтор при `ContextOverflow`, сохранение
  каждого сообщения в сессию.
- **CLI:** `strix agent --session PATH` и `--resume ID`; контекстное окно
  берётся из preflight, id сессии печатается в human/JSON-выводе.
- **Mock:** сценарий `overflow_then_ok` для проверки forced-компакции.
- **Тесты:** 17 модульных тестов агента и 12 интеграционных, включая resume
  сессии, split-инвариант, компакцию перед ходом и повтор после overflow.

### Added — Rust-движок, фаза 6 (рантайм и песочница)

- **`strix-runtime`** — Docker-песочница на bollard: образ, контейнер
  `tail -f /dev/null`, `NET_ADMIN`/`NET_RAW`, bridge, лимиты памяти/CPU/pids,
  ротация `json-file`, bind-mount хостового workspace в `/workspace`,
  переменные прокси/`HOST_GATEWAY`/`STRIX_HOST_UID`/`GID`.
- **`exec_command`** — инструмент выполнения `sh -lc` внутри контейнера с
  таймаутом, абсолютным `cwd` и ошибкой-результатом для модели.
- **Caido** — проверка HTTP-доступности на 48080 и запуск по
  `STRIX_CAIDO_COMMAND` с ожиданием готовности.
- **CLI** — `strix agent --sandbox [--workspace PATH] [--caido]`; без Docker
  демона команда завершается понятной ошибкой и кодом `1`.
- **Конфигурация** — `STRIX_HOST_WORKSPACE`, `STRIX_SANDBOX_MEMORY_MB/CPUS/PIDS`,
  `STRIX_PROXY_URL` (пусто отключает), `STRIX_HOST_GATEWAY`,
  `STRIX_CAIDO_COMMAND`.
- **Тесты** — 11 модульных тестов runtime и Docker-тест
  (`STRIX_DOCKER_TESTS=1`). Живая приёмка выполнена на Docker 29.10.1 +
  `alpine:3.20`: lifecycle, `NET_ADMIN`/`NET_RAW`, `extra_hosts`, лимит памяти,
  bind-mount и `.tool-output`, сеть контейнер→хост. CLI-прогон
  `strix agent --sandbox` записал артефакты на хост, подтвердил
  `http_proxy`/`HOST_GATEWAY` в контейнере и удалил его.
- **`.env.example`** — 52 переменных окружения с секциями, значениями по
  умолчанию и комментариями; секретов не содержит.

### Changed

- Ничего в поведении Python-движка не менялось: фазы 0–2 добавляют только
  параллельную реализацию и документацию.
- В Rust-движке поведение для llama.cpp по умолчанию не изменилось: тело
  запроса и события журнала совпадают с фазой 1 (регрессионный тест).

[Unreleased]: https://github.com/usestrix/strix/compare/v1.7.1...HEAD
