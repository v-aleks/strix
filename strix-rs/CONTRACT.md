# Strix Rust — контракт порта

Документ фиксирует границу между Python-реализацией и Rust-портом: что
переносится, что переписывается, что удаляется и по каким правилам Rust-движок
обязан вести себя, чтобы оставаться совместимым с Python-артефактами.

Ссылка на реализацию: `strix/` (Python, остаётся в репозитории как эталон).
Ссылка на порт: `strix-rs/` (Cargo workspace).
Провайдеры в деталях: [`PROVIDERS.md`](PROVIDERS.md).

---

## 1. Границы порта

| Область | Решение |
|---|---|
| Ядро агента (`strix/core`) | порт в `strix-agent` |
| CLI (`strix/interface/cli`) | порт в `strix-cli` |
| TUI (`strix/interface/tui`) | нативная реализация в `strix-tui`; Go-sidecar и протокол v3 **не используются** |
| Viewer (`strix/interface/viewer`) | **не портируется** — направление развития — полноценный TUI |
| Отчёты (`strix/report`) | порт в `strix-report`; формат артефактов не меняется |
| Инструменты (`strix/tools`) | порт в `strix-tools` |
| Рантайм/песочница (`strix/runtime`) | порт в `strix-runtime` |
| Навыки (`strix/skills`, 79 markdown-паков) | переносятся **как данные**, без изменений |
| Промпты (`strix/agents/prompts/*.jinja`) | переносятся как данные; рендеринг — `minijinja` |

Python-реализация не удаляется и остаётся рабочей. Переключение движка
планируется через переменную окружения `STRIX_ENGINE=python|rust`.

---

## 2. Провайдеры: llama.cpp и vLLM

LiteLLM в порту **нет**. Это главное архитектурное отличие. Вместо него —
прямой клиент `OpenAI` chat-completions к двум локальным серверам:

| Провайдер | Сервер | Базовый URL по умолчанию |
|---|---|---|
| `llama_cpp` | `llama-server` | `http://127.0.0.1:8080/v1` |
| `vllm` | `vllm serve` | `http://127.0.0.1:8000/v1` |

Вид провайдера задаётся `STRIX_LLM_PROVIDER` (`auto` по умолчанию) и
определяется пробами сервера. `auto` перебирает адреса `8080`, затем `8000`,
если `LLM_API_BASE` не задан; явный `LLM_API_BASE` — единственный кандидат.
Явно заданный вид проверяется только своей пробой и не откатывается к другому
провайдеру.

### 2.1 Определение провайдера

| Проба | llama.cpp | vLLM |
|---|---|---|
| `GET {server_root}/props` | 200 | 404 |
| `GET {server_root}/version` | 404 | 200 |
| `GET {server_root}/health` | 200 | 200 |

Порядок для `auto`: `/props` → `llama_cpp`; иначе `/version` → `vllm`; иначе
ошибка со списком проверенных адресов. Результат кэшируется на клиенте,
доказательство показывается в `strix doctor`.

### 2.2 Что используется из протокола

`{base}` ниже — API-префикс из `LLM_API_BASE` (обычно `.../v1`). Серверные
эндпоинты (`/props`, `/version`, `/health`, `/tokenize`) живут **в корне
сервера**: для `LLM_API_BASE=http://host:8888/v1` движок обращается к
`http://host:8888/props`. Если корень не отвечает, тот же путь пробуется под
`/v1` — так устроены некоторые шлюзы. `/health` не обязателен: его отсутствие
компенсируется успешной провайдерной пробой (`/props` или `/version`).

| Эндпоинт | Назначение |
|---|---|
| `POST {base}/chat/completions` | основной вызов (stream и non-stream) |
| `GET  {base}/models` | проверка доступности модели |
| `GET  {server_root}/health` | предполётная проверка (необязателен) |
| `GET  {server_root}/props` | контекстное окно и шаблон чата (**только llama.cpp**) |
| `GET  {server_root}/version` | версия сервера (**только vLLM**) |
| `POST {server_root}/tokenize` | точный подсчёт токенов, форма зависит от провайдера |

### 2.3 Токенизация

Токенизатор — серверный эндпоинт `POST {server_root}/tokenize`:

| Провайдер | Тело запроса | Ответ |
|---|---|---|
| llama.cpp | `{"content": "<text>"}` | `{"tokens": [...]}` |
| vLLM | `{"model": "<model>", "prompt": "<text>"}` | `{"count": N, ...}` или `{"tokens": [...]}` |

Если корневой адрес не отвечает, движок пробует `POST {base}/tokenize`. Если
недоступны оба или ответ неожиданной формы — консервативная оценка
`ceil(chars × 2 / 7)`, один раз с предупреждением.

### 2.4 Контекстное окно

Порядок разрешения:

1. `context_tokens` из `STRIX_MODEL_PROFILE`;
2. `default_generation_settings.n_ctx` из `/props` (llama.cpp; допускается
   верхнеуровневый `n_ctx` старых сборок);
3. `max_model_len` обслуживаемой модели из `/v1/models` (vLLM);
4. `max_model_len` из ответа `/tokenize` (vLLM);
5. `context_tokens` профиля семейства;
6. fallback `200 000` токенов с предупреждением.

Серверное значение всегда приоритетнее профиля: если сервер сообщил окно
меньше, используется оно.

### 2.5 Что не используется

* Responses API — локальные серверы его не реализуют;
* префиксы провайдеров (`openrouter/`, `anthropic/`, …) — облачные провайдеры
  не поддерживаются; `STRIX_LLM` — чистое имя модели, как его знает сервер;
* `reasoning_effort`, prompt caching, `strict`-схемы — отсутствуют;
  `parallel_tool_calls` берётся из профиля модели;
* `tool_choice` по умолчанию `auto`; `LLM_TOOL_CHOICE=required` включает
  принудительный вызов для локальных файнтюнов, которые пишут вызов текстом;
* LiteLLM: `model_cost`, `token_counter`, `completion_cost`,
  `get_llm_provider`, `drop_params`, `modify_params`, колбэки, патчи
  провайдеров.

### 2.6 Обязательные поля запроса

```json
{
  "model": "<имя модели>",
  "messages": [ ... ],
  "stream": true,
  "parallel_tool_calls": false,
  "tools": [ ... ],
  "tool_choice": "auto"
}
```

В стриминге движок **всегда** добавляет
`"stream_options": {"include_usage": true}`: и vLLM, и обёртки над llama.cpp
присылают `usage` только по запросу, а без него бюджет скана видит ноль.
Стандартный llama.cpp поле игнорирует и присылает usage в финальном чанке.

`tool_choice` равен `"auto"`; при `LLM_TOOL_CHOICE=required` движок отправляет
`"required"` (только когда в запросе есть инструменты).

Дополнительные поля (`top_p`, `top_k`, `seed`, …) передаются через
`LLM_EXTRA_BODY` и **мерджатся в тело запроса** последними, перекрывая
провайдерные значения.

### 2.7 Профили моделей

Профиль описания в `strix-config` (`ModelProfile`), переопределяется через
`STRIX_MODEL_PROFILE` (JSON или имя семейства) и
`LLM_MAX_TOOL_CALLS_PER_TURN`.

| Поле | Gemma | Qwen | Неизвестная модель | vLLM (любая) |
|---|---|---|---|---|
| `tool_call_id_mode` | `synthesize` | `positional` | `synthesize` | `server` |
| `supports_parallel_tool_calls` | `false` | `true` | `false` | из профиля |
| `supports_reasoning` | `false` | `false` | `false` | по флагу сервера |
| `max_tool_calls_per_turn` | `1` | `8` | `8` | из профиля |

Правило: **неизвестная модель получает консервативный профиль** — движок никогда
не полагается на оптимистичное поведение. vLLM генерирует `id` вызовов сам,
поэтому клиент их не синтезирует.

### 2.8 Гигиена tool-call

Переносится из `strix/config/tool_call_{ids,arguments,limits}.py`:

* пустой `id` → синтезируется `call_<uuid4>`;
* повторяющиеся `id` в одном ходе → перенумеровываются по позиции;
* обрезанные аргументы (`finish_reason=length` посреди JSON) → попытка починки,
  иначе вызов отклоняется с диагностикой, а не падает;
* число вызовов за ход ограничивается `max_tool_calls_per_turn` профиля.

### 2.9 Reasoning

Если сервер присылает `reasoning_content` или `reasoning` в дельте (vLLM с
`--reasoning-parser`), текст складывается в `ChatResponse.reasoning` для
осмотра и учёта. Он **не** подмешивается в `content` и не возвращается модели
следующим ходом.

### 2.10 Ошибки и повторы

| Ситуация | Поведение |
|---|---|
| 429, 500, 502, 503, 504, 408, 425 | повтор с экспоненциальной задержкой; `Retry-After` учитывается, потолок — `LLM_RETRY_MAX_DELAY` (по умолчанию 90 с) |
| 401, 403 | `ClientError::Auth`, без повторов |
| 404 | `ClientError::ModelNotFound` + список обслуживаемых моделей |
| 400 с текстом про контекст | `ClientError::ContextOverflow { limit }`, без повторов; задел для компакции |
| 400 прочее | без повторов |
| обрыв соединения | повтор |

### 2.11 Журнал запросов

Каждая попытка обращения к провайдеру порождает одно событие журнала — в том
числе повтор. Событие повторяет формат Python-движка (`strix/llm/request_log.py`):
идентификатор попытки, маршрут (`local`), провайдер (`llama.cpp` или `vLLM`),
модель, хост, признак стриминга, исход, HTTP-статус, идентификатор запроса
провайдера, время начала и окончания, длительность, токены, размеры тел, время
до первого токена, причина остановки, заголовки ответа и ограниченные детали.
Сырые тела запросов и ответов не сохраняются — только их размеры. API-ключ в
журнал не попадает.

---

## 3. Переменные окружения

### 3.1 Сохраняются

Полный список с значениями по умолчанию — в `strix-rs/.env.example`.

| Переменная | Назначение | Значение по умолчанию |
|---|---|---|
| `STRIX_LLM` | имя модели на сервере | **обязательна** |
| `STRIX_LLM_PROVIDER` | `auto`, `llama_cpp` или `vllm` | `auto` |
| `LLM_API_BASE` | базовый URL провайдера | по виду провайдера |
| `LLM_BASE_URL` | алиас `LLM_API_BASE` | — |
| `LLM_API_KEY` | необязательный ключ (для `--api-key` или обратного прокси) | — |
| `LLM_EXTRA_HEADERS` | JSON-объект дополнительных заголовков | — |
| `LLM_EXTRA_BODY` | JSON-объект дополнительных полей тела | — |
| `LLM_DISABLE_STREAMING` | выключить SSE | `false` |
| `LLM_TOOL_CHOICE` | `auto` или `required` (принудительный вызов инструмента) | `auto` |
| `LLM_TIMEOUT` | таймаут запроса, с | `300` |
| `LLM_PREFLIGHT_TIMEOUT` | таймаут проб `/health`, `/models`, `/props`, `/version`, с | `30` |
| `LLM_MAX_RETRIES` | число повторов временных сбоев | `5` |
| `LLM_RETRY_BASE_DELAY` | базовая задержка повтора, с | `2` |
| `LLM_RETRY_MAX_DELAY` | потолок задержки повтора (в том числе для `Retry-After`), с | `90` |
| `LLM_STREAM_FIRST_EVENT_TIMEOUT` | таймаут первого события, с | `120` |
| `LLM_STREAM_IDLE_TIMEOUT` | таймаут паузы в потоке, с | `300` |
| `LLM_STREAM_TOTAL_TIMEOUT` | полный таймаут потока, с | `600` |
| `LLM_MAX_TOOL_CALLS_PER_TURN` | переопределение лимита вызовов за ход | из профиля |
| `STRIX_MAX_BUDGET_TOKENS` | бюджет скана в токенах | без ограничений |
| `STRIX_MAX_BUDGET` | бюджет в USD (необязателен) | — |
| `STRIX_MAX_TURNS` | максимум ходов агента | `500` |
| `STRIX_LLM_INPUT_COST_PER_MTOK` | цена входа, $/Mtok | — |
| `STRIX_LLM_OUTPUT_COST_PER_MTOK` | цена выхода, $/Mtok | — |
| `STRIX_LLM_CACHED_INPUT_COST_PER_MTOK` | цена кешированного входа, $/Mtok | — |
| `STRIX_CONTEXT_AUTO_COMPACT` | авто-компакция | `true` |
| `STRIX_CONTEXT_KEEP_TOKENS` | хвост, сохраняемый при компакции | `8000` |
| `STRIX_CONTEXT_BUFFER_TOKENS` | резерв под ответ модели | `20000` |
| `STRIX_TOOL_OUTPUT_MAX_TOKENS` | порог усечения вывода инструмента | `8000` |
| `STRIX_TOOL_OUTPUT_MAX_LINES` | порог усечения по строкам | `2000` |
| `STRIX_TOOL_OUTPUT_MAX_BYTES` | порог усечения по байтам | `51200` |
| `STRIX_TLS_CA_BUNDLE` | PEM-бандл для HTTPS-эндпоинта с приватным CA | — |
| `STRIX_IMAGE` | образ песочницы | `ghcr.io/usestrix/strix-sandbox:1.4.0` |
| `STRIX_HOST_WORKSPACE` | хостовый каталог, монтируемый в `/workspace` | `strix_runs/<run>/workspace` |
| `STRIX_SANDBOX_MEMORY_MB` | лимит памяти контейнера, МиБ | `4096` |
| `STRIX_SANDBOX_CPUS` | лимит CPU, целых ядер | `2` |
| `STRIX_SANDBOX_PIDS` | лимит процессов | `512` |
| `STRIX_PROXY_URL` | прокси, экспортируемый в контейнер; пусто/`none` отключает | `http://127.0.0.1:48080` |
| `STRIX_HOST_GATEWAY` | имя хоста для контейнера | `host.docker.internal` |
| `STRIX_CAIDO_COMMAND` | команда запуска Caido внутри песочницы | — |
| `STRIX_HOST_UID` / `STRIX_HOST_GID` | uid/gid хоста для артефактов | — |
| `STRIX_SKILLS_DIR` | каталог markdown-паков навыков для `load_skill` | автопоиск `strix/skills` |
| `STRIX_MAX_CONTEXT_IMAGES` | максимум изображений в контексте | `3` |
| `STRIX_DEDUPE_ENABLED` | LLM-дедупликация находок | `true` |
| `STRIX_TELEMETRY` | телеметрия | `false` |
| `STRIX_MODEL_PROFILE` | переопределение профиля модели | — |

### 3.2 Удаляются (LiteLLM-специфичные)

`STRIX_API_TYPE`, `LITELLM_BASE_URL`/`OLLAMA_API_BASE` как **основной** путь
(алиасы `LLM_API_BASE` и `OPENAI_API_KEY` поддерживаются для совместимости),
`STRIX_REASONING_EFFORT`, `STRIX_PROMPT_CACHE`, `STRIX_CACHE_BLOCK_TOKENS`,
`STRIX_FORCE_REQUIRED_TOOL_CHOICE`, `STRIX_PARALLEL_TOOL_CALLS`.

### 3.3 Бюджет

Бюджет измеряется **в токенах** (`STRIX_MAX_BUDGET_TOKENS`). Денежный бюджет
остаётся факультативным: локальный провайдер стоимости не имеет, поэтому при
отсутствии заданных цен стоимость считается нулевой.

---

## 4. Форматы артефактов

Rust-движок обязан писать **байт в байт те же** файлы, что и Python-движок.

```
strix_runs/<run-name>/
├── run.json                      # запись скана
├── penetration_test_report.md    # executive summary
├── vulnerabilities/
│   ├── vuln-0001.md              # одна находка
│   └── ...
├── vulnerabilities.json          # индекс находок (пишется, если есть находки)
├── vulnerabilities.csv           # индекс для spreadsheets (CRLF, экранирование формул)
├── findings.sarif                # SARIF 2.1.0
└── coverage.json                 # леджер покрытия
```

Ключевые инварианты:

* `run.json`: ключи `run_id`, `run_name`, `start_time`, `end_time`, `status`,
  `auth_mode`, `targets_info`, `llm_usage`;
* `findings.sarif`: `version = "2.1.0"`, `$schema` =
  `https://json.schemastore.org/sarif-2.1.0.json`, `tool.driver.name = "Strix"`;
  документ пишется **всегда**, даже когда находок нет — иначе `codeql-action`
  не сможет закрыть старые алерты;
* идентификаторы находок `vuln-NNNN` выдаются по порядку и **никогда не
  переиспользуются**, в том числе после удаления находки;
* `vulnerabilities.csv` использует `\r\n` и экранирует значения, начинающиеся с
  `=`, `+`, `-`, `@`, `\t`, `\r` (префикс `'`), как в `strix/report/writer.py`;
* `coverage.json`: `schema_version = 1`, секции `entries`, `gaps`, `summary`,
  `machine_observed`, `completeness`;
* `llm_usage` в `run.json`: у локального провайдера `cost = 0.0`, если цены не
  заданы.

Эталонные примеры — в `strix-rs/crates/strix-contracts/tests/fixtures/golden/`.

### 4.1 Реализация в Rust

`strix-report` пишет артефакты без вызова Python:

| Модуль | Артефакт |
|---|---|
| `state.rs` | находки, `vuln-NNNN`, `run.json`, порядок записи |
| `writer.rs` | `vulnerabilities/*.md`, `vulnerabilities.json`, `vulnerabilities.csv`, `run.json`, executive-отчёт |
| `sarif.rs` | `findings.sarif` 2.1.0 (правила, отпечатки, fixes, покрытие) |
| `coverage.rs` | `coverage.json` (ledger, gaps, completeness) |

Report-инструменты: `create_vulnerability_report`, `create_dependency_report`,
`update_vulnerability_report`, `delete_vulnerability_report`, `list_reports`,
`get_report`. Они пишут артефакты после каждого изменения, считают CVSS 3.1,
сбрасывают зависимые поля при ревизии, откатывают удаление при ошибке записи и
дедуплицируют по нормализованному title + target (без LLM-вызова).

Golden-тест `strix-report/tests/golden_reports.rs` пересобирает все 20
сценариев теми же входами, что Python-экспортёр, нормализует timestamps и
`run_id` по правилам `scripts/export_golden_fixtures.py` и сравнивает JSON как
Value, CSV и markdown как текст. Совпадение — **40/40**. `STRIX_VERSION`
зафиксирован как `1.7.1`, потому что это значение попадает в
`tool.driver.version` SARIF.

---

## 5. Golden-фикстуры

Генератор: `scripts/export_golden_fixtures.py` (Python, работает поверх
эталонной реализации).

```bash
cd strix
uv run python scripts/export_golden_fixtures.py
```

Результат: 40 сценариев + `tool-schemas.json` (43 схемы инструментов) в
`strix-rs/crates/strix-contracts/tests/fixtures/golden/`.

Сценарии покрывают: пустой скан, одну находку, находку с привязкой к коду,
две находки одного класса, endpoint-находки, все пять уровней severity,
зависимость с CVE, заголовок с префиксом формулы, заголовок с обратными
кавычками, все пять исходов покрытия, смешанное покрытие, находку с
предложенным исправлением, находку с двумя файлами, находку без CWE и без
привязки, смешанные классы, длинный заголовок.

Нормализация при экспорте: timestamps → `<TIMESTAMP>`, `end_time` →
`<END_TIME>`, `run_id` → `<RUN_ID>`. Сравнение Rust-вывода с эталоном обязано
применять ту же нормализацию.

---

## 6. Mock-прововайдер

`strix-rs/crates/strix-mock-llm` — mock локального сервера для тестов. Один
сервер эмулирует оба вида (`ServerKind::LlamaCpp` и `ServerKind::Vllm`):
различаются `/props`/`/version`, форма `/tokenize`, наличие `max_model_len` и
поведение `usage` в стриме.

Сценарии выбираются заголовком `X-Mock-Scenario` или полем `mock_scenario` тела:

| Сценарий | Что проверяет |
|---|---|
| `tool_call_ok` | корректный одиночный вызов |
| `tool_call_empty_id` | пустой `id` → синтез |
| `tool_call_duplicate_ids` | два одинаковых `id` → перенумерация |
| `tool_call_truncated_arguments` | обрезанный JSON аргументов |
| `tool_call_parallel` | два параллельных вызова с `id` `0`/`1` |
| `text_only` | ответ без вызова инструмента |
| `finish_length` | `finish_reason = "length"` |
| `context_overflow` | HTTP 400; текст различается по виду сервера |
| `server_error` | HTTP 500 |
| `rate_limited` | HTTP 429 |
| `stall_after_first_chunk` | поток замирает → клиент обязан сработать по таймауту |
| `transient_then_ok` | первые N попыток — HTTP 500, следующая успешна → проверка повторов |
| `slow_first_event` | первое событие с задержкой → проверка таймаута первого события |
| `slow_between_events` | пауза между событиями → проверка таймаута паузы |
| `reasoning_then_tool_call` | `reasoning_content` перед вызовом (vLLM) → текст не смешивается с content |

Сценарий выбирается полем `mock_scenario` тела запроса (или заголовком
`X-Mock-Scenario`); `mock_fail_count` и `mock_delay_ms` управляют числом
отказов и задержкой.

Вид сервера задаётся `ServerKind`: `LlamaCpp` (корневые `/props` и `/tokenize`,
`/health` есть, usage в финальном чанке), `Vllm` (`/version`, usage по запросу)
и `Unsloth` (обёртка над llama.cpp: `/props` в корне и под `/v1`, `/version`
только в корне, `/health` отсутствует, `/v1/tokenize` — `405`, в списке моделей
`context_length`).

---

## 7. Коды возврата

| Режим | Коды |
|---|---|
| headless-скан | `0` — чисто, `1` — фатальная ошибка, `2` — находка на/выше `--fail-on` (по умолчанию `info`, любая) |
| интерактивный | всегда `0` |
| `strix doctor` | `0` — готов к скану, `1` — ошибка конфигурации или провайдер не готов |
| cloud | `0` успех, `1` ошибка, `2` неверное использование, `4` нет прав/лимита, `5` требуется оплата, `130` прерывание |

---

`strix scan` — headless-команда фазы 9. Она пишет
`strix_runs/<run-name>/` и заполняет `run.json`: `targets_info`,
`scan_mode`, `scope_mode`, `diff_scope`, `instruction`, `scan_config`.
`--fail-on` не меняет артефакты — только код возврата.

---

## 8. Нативный TUI

TUI — часть Rust-бинарника, без Go-sidecar и без внешнего протокола.
`strix tui` (и `strix scan --tui`) открывает полноэкранный htop-style интерфейс:

- строка статуса: цель, режим, статус, время, ходы, токены/бюджет;
- `AGENTS` — дерево с id, статусом и задачей;
- `ACTIVITY` — лента turn/text/tool/result/compaction/steer (ring 2000);
- `FINDINGS` — таблица находок с severity;
- строка клавиш; `?` — help overlay.

Клавиши: `q`/Ctrl-C — stop/quit, `p` — pause/resume, `s` — steering,
`a` — канал activity (все/root/субагент), `Tab`/Shift-Tab — фокус,
`j/k`/стрелки — скролл, `g/G` — top/bottom, `?`/Esc — help. Мышь не поддерживается. `--ascii` и `NO_COLOR` отключают
Unicode/цвета; минимальный размер 60×16.

Управление агентом кооперативное: `AgentControl` проверяет команды на границах
turn/tool; остановка возвращает `StopReason::Cancelled`. Потоковый запрос к
провайдеру не прерывается, поэтому stop применяется после текущего запроса.
Интерактивный режим возвращает `0`; non-TTY — ошибка до входа в alternate
screen.


---

## 8a. Нативный GUI (Iced)

GUI — часть того же Rust-бинарника, без Go-sidecar и без внешнего протокола.
Рендерер — `iced 0.14`: `wgpu` с автоматическим откатом на `tiny-skia`
(включены обе фичи), поэтому окно открывается и без GPU.

Команды:

| Команда | Что делает |
|---|---|
| `strix gui --target <t>` | открывает дашборд на скане, который запускает CLI |
| `strix scan --gui --target <t>` | то же самое |
| `strix dashboard` | автономный дашборд: сканы запускаются из вкладки Launch |

Вкладки: `Monitor` (статус, граф агентов, лента активности, находки, управление),
`Findings` (таблица с сортировкой и деталями), `Launch` (мастер запуска),
`Provider` (редактор и проверка провайдера), `History` (прогоны из
`strix_runs/`), `Artifacts` (просмотр файлов прогона, read-only),
`Memory` (артефакты SurrealDB).

### 8a.1 Настройка провайдера

Вкладка `Provider` редактирует: вид сервера (`auto`/`llama_cpp`/`vllm`),
`LLM_API_BASE`, `STRIX_LLM`, ключ, `LLM_TOOL_CHOICE`, таймаут и потоковую
выдачу. **Save** пишет их в dotenv-файл (по умолчанию `.env` в рабочем
каталоге), сохраняя комментарии и порядок остальных записей; **Check**
проверяет провайдера, ничего не записывая. Значения редактора применяются и к
сканам, которые дашборд запускает сам.

### 8a.2 Артефакты памяти

Хранилище памяти — **встроенное**: `surrealkv://<каталог прогона>/memory`
открывается движком `SurrealKV` внутри процесса. Сервер не нужен, порт не
занимается, данные лежат в файле рядом с отчётами. Вкладка `Memory`
перечисляет 14 таблиц схемы (`run`, `agent`, `message`, `compaction`,
`tool_call`, `tool_output`, `finding`, `coverage`, `note`, `todo`,
`threat_model`, `http_exchange`, `llm_request`, `artifact`) со счётчиками и
показывает записи выбранной таблицы.

Встроенный движок блокирует свой каталог, пока открыт, поэтому читаются
артефакты завершённого прогона; идущий прогон держит блокировку, и панель
сообщает об этом вместо пустого списка. Хранилище закрывается в конце рана
(`MemoryStore::shutdown`), после чего файл разблокируется.

Встроенный движок рекурсивен и требует стек в 32 МиБ: работа с ним идёт в
отдельном потоке с увеличенным стеком.

Клавиши: `Ctrl+P` — пауза/продолжение, `Ctrl+S` — steering, `Ctrl+Q` — остановка
и выход, `Tab`/`Shift+Tab` — переключение вкладок, `Esc` — закрыть поле steering.

Управление агентом кооперативное и совпадает с TUI: `AgentControl` проверяет
команды на границах turn/tool, остановка возвращает `StopReason::Cancelled`.

Коды возврата те же, что у TUI: интерактивный режим — всегда `0`; ошибка
открытия окна — `1`, диагностика пишется в `strix_runs/<run>/gui_error.log`.

Артефакты скана, запущенного из GUI, не отличаются от артефактов headless-скана:
тот же конвейер `strix-run`, тот же `run.json`, те же отчёты и SARIF.

Новых переменных окружения нет. Фича `gui` крейта `strix-cli` включена по
умолчанию; сборка без неё (`--no-default-features`) оставляет только CLI и TUI.

### 8a.3 Оформление и снимки

Дашборд использует собственную тему iced (`AppTheme`): палитра, радиусы
карточек, границы, акцентные кнопки, статусные пилюли и сайдбар-навигация.
Тема описана в `crates/strix-gui/src/theme.rs` и реализует каталоги виджетов
`button`, `text`, `container`, `scrollable`, `table`, `text_input`, `checkbox`,
`rule` и `markdown`.

`strix screenshot --output <file> --tab <tab> --theme <dark|light>` рисует
дашборд вне окна и сохраняет PNG: интерфейс можно проверять в CI и смотреть
без дисплея.

Две цветовые схемы — `Palette::DARK` и `Palette::LIGHT` (акцент в обеих —
оранживый Ubuntu Yaru `#E95420`). Режим хранится в `State::theme_mode`,
переключается сообщением `ToggleTheme` и сохраняется в dotenv как
`STRIX_GUI_THEME`; при старте читается из окружения, по умолчанию — тёмная.

---

## 9. Сессии и компакция

Схема сессий Rust — собственная (`strix_rs_session_v1`). Сессии Python
(`agents.db`) **не возобновляются из Rust**. Обратное тоже не гарантируется:
совместимость форматов не заявлена и не проверяется.

### 9.1 Хранилище

SQLite, три таблицы:

| Таблица | Содержимое |
|---|---|
| `sessions` | `id`, `schema`, `schema_version`, `model`, `created_at`, `updated_at` |
| `messages` | `session_id`, `position`, роль, JSON-payload сообщения, оценка токенов |
| `compactions` | сессия, время, число сообщений до/после, текст резюме |

Каждый ход агента дописывается в сессию; `strix agent --session PATH`
создаёт сессию, `--resume ID` продолжает её. Ошибка записи не роняет скан —
она логируется.

### 9.2 Компакция

Порог: `max(keep_tokens, context_window − buffer_tokens)`; значения берутся
из `ContextSettings` (по умолчанию хвост 8000, буфер 20 000 токенов),
контекстное окно — из preflight сервера. Проверка выполняется перед каждым
ходом, если `STRIX_CONTEXT_AUTO_COMPACT` включена.

Правила:

* старые сообщения сериализуются в один запрос на резюме (лимит вывода
  **4096** токенов, head/tail-усечение входа под окно модели);
* граница «голова/хвост» сдвигается назад, пока не останется ни одного
  tool-call без парного ответа;
* резюме оборачивается в `<conversation-checkpoint>` и ставится после
  system-промпта; хвост сохраняется дословно;
* неудачный вызов резюме оставляет историю нетронутой;
* `ContextOverflow` от провайдера вызывает принудительную компакцию и один
  повтор запроса.

Fallback контекстного окна — 200 000 токенов. Оценка токенов для компакции
консервативная (`ceil(chars × 2 / 7)`), без обращения к серверу.

Формат сообщений координатора сохраняется, чтобы TUI и промпты оставались
совместимыми:

```json
{"role": "user", "content": "[Message from {name} ({id}) | type={type} | priority={priority}]\n{content}"}
```

`child_initial_input` передаётся одним сообщением пользователя — так
чередуются роли, как того требует локальный chat-template.

---

## 10. Соответствие модулей Python → Rust

| Python | Rust |
|---|---|
| `strix/core/execution.py` | `strix-agent` |
| `strix/core/hooks.py` | `strix-agent` (бюджет, паузы) |
| `strix/core/agents.py` | `strix-agent` (граф агентов) |
| `strix/core/sessions.py` | `strix-agent` (`strix_rs_session_v1`) |
| `strix/core/inputs.py` | `strix-cli` / `strix-agent` |
| `strix/llm/compaction.py` | `strix-agent` (компакция) |
| `strix/config/models.py` | `strix-config` (профили) |
| `strix/config/tool_call_*.py` | `strix-llm` (гигиена вызовов) |
| `strix/agents/factory.py` | `strix-tools` (43 инструмента) |
| `strix/tools/**` | `strix-tools` |
| `strix/runtime/**` | `strix-runtime` |
| `strix/report/**` | `strix-report` |
| `strix/interface/tui/backend/**` | `strix-tui` |
| `strix/interface/cli/**` | `strix-cli` |
| провайдерная настройка (LiteLLM) | `strix-config::ProviderKind` + `strix-llm::provider` |
| — (только Rust) | `strix-memory` (память агента, `SurrealDB`) |

---

## 11. Инструменты и агентный цикл (частично)

Rust-цикл не использует SDK `openai-agents`. Один ход:

1. запрос с системным промптом, историей и схемами инструментов;
2. ответ без вызовов и с непустым текстом — `Completed`; без вызовов и без
   текста — `EmptyResponse` (нельзя выдавать исчерпанный reasoning за успех);
3. гигиена вызовов: пустой/дублирующийся `id`, обрезанные аргументы, лимит
   вызовов; обрезанный вызов **не исполняется**, модель получает отказ; при
   сериализации истории каждый вызов несёт обязательное `"type": "function"`;
4. приведение аргументов к схеме, проверка обязательных полей (`null` допустим,
   если схема объявляет его для поля), исполнение;
5. ошибка инструмента возвращается модели как результат, ход продолжается;
6. `finish_scan` завершает скан, `wait_for_user` паркует интерактивный запуск.

### 11.1 Реализованные инструменты

| Группа | Инструменты |
|---|---|
| Ядро | `think`, `finish_scan`, `wait_for_user` |
| Песочница | `exec_command` (регистрируется при `--sandbox`) |
| Навыки | `load_skill` |
| Планирование | `create_todo`, `list_todos`, `update_todo`, `mark_todo_done`, `mark_todo_pending`, `delete_todo` |
| Заметки | `create_note`, `list_notes`, `get_note`, `update_note`, `delete_note` |
| Покрытие | `record_coverage`, `update_coverage`, `list_coverage` |
| Threat model | `get_threat_model`, `save_threat_model`, `amend_threat_model` |

| Отчёты | `create_vulnerability_report`, `create_dependency_report`, `update_vulnerability_report`, `delete_vulnerability_report`, `list_reports`, `get_report` |
| Веб | `web_search`, `web_get_contents` |
| MCP | `list_mcps`, `search_mcp_tools`, `get_mcp_tool_schema`, `describe_mcp`, `call_mcp` |
| Proxy | `send_request`, `list_requests`, `view_request`, `repeat_request`, `list_sitemap`, `view_sitemap_entry`, `scope_rules` |
| Граф | `view_agent_graph`, `send_message_to_agent`, `wait_for_agents`, `create_agent`, `stop_agent` |

Итого 46 базовых инструментов (47 с `exec_command`); 43 из них входят в
golden-фикстуру, плюс `finish_scan`, `wait_for_user` и локальный
`send_request`. Состояние (todo, заметки,
покрытие, threat model) изолировано на агента и не разделяется между
экземплярами реестра. Схемы 19 профильных инструментов берутся из
golden-фикстуры `tool-schemas.json` дословно; CI-тест сверяет каждого из них.
Оставшиеся группы — отчёты о находках, HTTP/Caido, MCP и граф агентов —
появляются с фазами 7–8 и графом.

### 11.2 Локальный HTTP/proxy backend

`send_request` выполняет HTTP-запрос и записывает обмен в capture-store;
`list_requests`, `view_request`, `repeat_request`, `list_sitemap`,
`view_sitemap_entry` и `scope_rules` работают поверх этого стора. Это
локальная замена Caido для прогонов без внешнего прокси; схемы инструментов
совпадают с Python-фикстурой. `repeat_request` применяет modifications
(`method`, `url`, `headers`, `body`) и записывает новый обмен.

### 11.3 Навыки

`load_skill` читает markdown-паки из `STRIX_SKILLS_DIR` или автопоиска
`strix/skills`; если файлов нет, используется встроенный набор `strix-skills`
(78 паков, SHA-256-контроль). Файл находится по имени/пути без учёта регистра,
за вызов отдаётся не более 5 навыков и 50 000 символов.

Полный Python system prompt встроен в `strix-agent` и рендерится `minijinja`;
`STRIX_FULL_PROMPT=1` включает его вместо компактного локального промпта.
`<cache_point>` вырезается перед отправкой.

Остановки цикла: `Completed`, `ScanFinished`, `WaitForUser`, `MaxTurns`,
`BudgetExhausted`, `ProviderError`, `EmptyResponse`. Сессии и компакция
реализованы (см. §9); пауза/резерв бюджета и граф агентов — впереди.

`strix agent` — диагностическая команда этого слоя; полноценный CLI скана
приходит с фазой 9.

---

## 12. Рантайм и песочница

Docker обязателен для сканирующего режима: `strix agent --sandbox` создаёт
контейнер и без него не стартует. Контейнер:

* образ `STRIX_IMAGE` (по умолчанию `ghcr.io/usestrix/strix-sandbox:1.4.0`),
  команда `["tail","-f","/dev/null"]`, рабочая папка `/workspace`;
* `cap_add = ["NET_ADMIN","NET_RAW"]`,
  `extra_hosts = ["<host_gateway>:host-gateway"]`, bridge-сеть;
* лимиты памяти/CPU/pids (`STRIX_SANDBOX_*`), лог `json-file` с ротацией
  `max-size=10m`, `max-file=3`;
* bind-mount `STRIX_HOST_WORKSPACE` → `/workspace` (по умолчанию
  `strix_runs/<run>/workspace`), поэтому артефакты сразу видны на хосте;
* переменные `http_proxy`/`https_proxy`/`ALL_PROXY` = `STRIX_PROXY_URL`
  (по умолчанию `http://127.0.0.1:48080`), `NO_PROXY=localhost,127.0.0.1`,
  `HOST_GATEWAY`, `STRIX_HOST_UID`/`STRIX_HOST_GID` при наличии.

Инструмент `exec_command` выполняет `sh -lc <command>` через Docker exec,
возвращает `exit_code`, `stdout`, `stderr`; таймаут 1–600 с (по умолчанию 120),
`cwd` — только абсолютный путь. Ошибка команды — результат для модели, не
падение хода.

Caido: движок не угадывает CLI. `STRIX_CAIDO_COMMAND` задаёт команду запуска;
`--caido` запускает её и ждёт HTTP-ответ на порту 48080 (любой статус), без
команды — ошибка. Без `--caido` движок только предупреждает, что прокси не
отвечает.

Каталог сброса `/workspace/.tool-output` создаётся вместе с workspace.
Приёмка выполнена на Docker 29.10.1 (`alpine:3.20`): lifecycle, capabilities
`NET_ADMIN`/`NET_RAW`, `extra_hosts`, лимит памяти, bind-mount, сеть
контейнер→хост и артефакты на хосте проверены; CLI-прогон подтвердил
прокси-переменные и удаление контейнера. Тест включается через
`STRIX_DOCKER_TESTS=1`.

Ограничение: реальный трафик через Caido не проверялся — в тестовом образе нет
Caido, а команда запуска задаётся `STRIX_CAIDO_COMMAND`.

---

## 13. MCP и веб-инструменты

MCP-серверы задаются JSON-массивом в `STRIX_MCP_SERVERS` или файлом из
`STRIX_MCP_CONFIG`:

```json
[{"name":"fs","command":"npx","args":["-y","@modelcontextprotocol/server-filesystem","/tmp"],"env":{},"description":"files"}]
```

Клиент стартует сервер лениво при первом запросе каталога, выполняет
`initialize`/`notifications/initialized`, затем `tools/list` (с курсорами) и
`tools/call`; таймаут одного запроса — 20 с, процесс убивается при завершении
сессии. Транспорт — stdio, JSON-RPC по одному сообщению на строку.

Веб-инструменты локальные: `web_search` использует HTML-выдачу DuckDuckGo,
`web_get_contents` делает прямой HTTP-запрос (до 10 URL, лимит тела 2 МБ,
текст до 40 000 символов). Ключи Exa/Perplexity не нужны и не читаются;
телеметрия не отправляется.

---

## 14. Что порт **не** переносит

* LiteLLM целиком: `model_cost`, `token_counter`, `completion_cost`,
  `get_llm_provider`, `validate_environment`, `drop_params`, `modify_params`,
  колбэки успеха/провала, патч `litellm.OpenrouterConfig`;
* облачных провайдеров (OpenAI, Anthropic, Azure, Vertex AI, Bedrock, Groq,
  OpenRouter и прочие) и их схемы аутентификации; поддерживаются только
  локальные llama.cpp и vLLM;
* Responses API, prompt caching, `reasoning_effort`;
* SDK `openai-agents`: `Runner.run_streamed`, `RunHooks`,
  `agents.memory.SQLiteSession`, `agents.sandbox.*`, `agents.mcp.*`,
  `agents.models.interface.Model`, `agents.usage.Usage`, `agents.retry.*` —
  это переписывается, а не переносится;
* viewer (React/Vite SPA и `viewer/server.py`), PDF-отчёт (`reportlab`).

Модуль памяти (`strix-memory`) — обратное: в Python-эталоне его нет, и
переносить его некуда. Он дополняет порт, а не заменяет части эталонa.

---

## 15. Модуль памяти агента (`strix-memory`)

### 15.1. Что это

Крейт `strix-memory` хранит в `SurrealDB 4` всё, что агент порождает за
прогон: находки, покрытие, заметки, задачи, модели угроз, сообщения между
агентами, вызовы инструментов, HTTP-обмены, журнал обращений к провайдеру,
чекпойнты компакции, граф агентов и итоговые артефакты.

Файлы под `strix_runs/<run>/` остаются **источником истины**: база — это
зеркало и индекс для recall, а не замена артефактов. Формат файлов не
меняется, поэтому golden-фикстуры Python и `strix-report/tests/golden_reports.rs`
(40/40) остаются зелёными.

### 15.2. Режимы

| Режим | Когда | Ограничение |
|---|---|---|
| `surrealkv://` (встроенный) | по умолчанию; каталог внутри прогона | каталог эксклюзивен: вторая попытка открыть его из другого процесса отказана (`…/LOCK is already locked by another process`) |
| `mem://` | разовые прогоны, ничего не сохраняется | данные уходят вместе с процессом |
| `ws://host:port` | общий доступ между прогонами | нужны учётные данные |

Один handle обслуживает весь прогон; дочерние агенты получают его клонированием.
Использование клона из другого runtime (`spawn_blocking` в `strix-cli`)
проверено и работает.

### 15.3. Особенности `SurrealDB 4`, на которые опирается схема

* **Ошибка statement не роняет запрос.** `query()` возвращает `Ok`, а ошибка
  приходит из `take(i)` или `check()`; `take_errors()` остаётся пустым. Writer
  проверяет каждый statement отдельно, и неудачный переписывается отдельно —
  один плохой record не уносит весь батч.
* **Write conflict** («Transaction write conflict. This transaction can be
  retried») — гонка за одну схему или за одни и те же записи. Схема и
  выбор namespace повторяются, батч — тоже.
* **FULLTEXT-индекс покрывает один столбец.** `FIELDS title, body` — ошибка
  разбора (`Expected one column, found 2`), поэтому каждая искаемая таблица
  держит вычисляемое поле `search_text` и индекс по нему.
* **Идентификатор с дефисом** (`vuln-0001`) в тексте запроса читается как
  вычитание. Record ID поэтому **связывается параметром**, а не пишется в
  текст.
* **Опциональное поле не принимает `NULL`.** Незаполненное поле не попадает
  в запись вовсе, а не отправляется как `null`.
* **`DEFINE` без `IF NOT EXISTS` падает при конкуренции** («The field 'x'
  already exists»), поэтому каждое определение в схеме идемпотентно.

### 15.4. Деградация

Падение базы **не** роняет скан. События идут в ограниченную очередь; очередь
переполнена — событие отбрасывается и считается; база недоступна — батч
повторяется; повтор не помог — батч считается несохранённым. Счётчики видны
в `strix doctor`.

### 15.5. Сборка

Клиент `surrealdb` — под фичей `surreal` крейта `strix-memory`. Без неё
сборка по умолчанию не содержит крейта `SurrealDB` (лицензия BSL 1.1), а
модуль памяти компилируется в no-op.

```bash
cargo build --release --features strix-memory/surreal
```

Минимальная поддерживаемая версия Rust — **1.95**: стягивает максимальное
`rust-version` в дереве зависимостей (`sysinfo` 1.95, `geo`/`rstar` 1.90).

### 15.6. Инструмент `search_memory`

Инструмент существует только в Rust-порте и **не** входит в золотой набор
схем (43 инструмента Python-фикстуры). Его схема написана руками, по
образцу `send_request`.
