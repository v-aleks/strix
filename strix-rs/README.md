# strix-rs — Rust-движок Strix

Параллельная Rust-реализация ядра Strix. Python-реализация (`../strix/`)
остаётся в репозитории как эталон и не меняется.

Границы порта, инвентарь переменных окружения, форматы артефактов и коды
возврата описаны в [`CONTRACT.md`](CONTRACT.md).

## Крейты

| Крейт | Назначение |
|---|---|
| `strix-config` | окружение, выбор провайдера, профили моделей, бюджет |
| `strix-llm` | клиент чат-комплишенов для локальных `llama.cpp` и `vLLM`, определение провайдера |
| `strix-agent` | цикл агента, бюджет, сессии, компакция контекста |
| `strix-tools` | реестр инструментов, JSON-схемы, приведение аргументов |
| `strix-runtime` | песочница Docker, рабочая папка, управление Caido |
| `strix-report` | находки, markdown/CSV/JSON, SARIF 2.1.0, покрытие (40/40 golden) |
| `strix-integrations` | web-поиск/чтение и stdio MCP-клиент с dispatch-инструментами |
| `strix-proxy` | локальный capture-store, `send_request`, list/view/repeat, sitemap, scope |
| `strix-agent/graph` | граф агентов, coordinator-сообщения, inline child runner |
| `strix-tui` | нативный htop-style TUI (ratatui/crossterm), без Go-sidecar — **deprecated**, заменён дашбордом |
| `strix-gui` | нативный дашборд на Iced: монитор, находки, мастер запуска, настройка провайдера, история, артефакты, память |
| `strix-run` | общий конвейер запуска: провайдер, песочница, память, инструменты, граф |
| `strix-skills` | 78 встроенных markdown-паков с проверкой целостности |
| `strix-cli` | точка входа CLI (`doctor`, `scan`, `tui`, `gui`, `dashboard`, `agent`) |
| `strix-mock-llm` | mock `llama.cpp`/`vLLM` со сценариями отказа |
| `strix-memory` | память агента: все артефакты скана в `SurrealDB 4` |
| `strix-contracts` | контрактные тесты по golden-фикстурам |

## Сборка и проверка

```bash
cd strix-rs
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
```

## Эталонные фикстуры

Фикстуры генерируются из Python-реализации и служат контрактом для порта:

```bash
cd ..
uv run python scripts/export_golden_fixtures.py
```

Результат: `crates/strix-contracts/tests/fixtures/golden/` — 40 сценариев и
JSON-схемы 43 инструментов агента.

## Память агента

Крейт `strix-memory` хранит в `SurrealDB 4` всё, что агент порождает за
прогон: находки, покрытие, заметки, задачи, модели угроз, сообщения между
агентами, вызовы инструментов, HTTP-обмены, журнал обращений к провайдеру и
граф агентов. Файлы под `strix_runs/<run>/` остаются источником истины:
база — зеркало и индекс для recall.

Память выключена по умолчанию. Чтобы её включить, соберите движок с
клиентом `SurrealDB` и задайте переменные окружения:

```bash
cargo build --release --features strix-memory/surreal

export STRIX_MEMORY_ENABLED="true"
# Пустой адрес — база живёт внутри прогона (strix_runs/<run>/memory).
export STRIX_MEMORY_URL=""
# Или общий доступ между прогонами:
# export STRIX_MEMORY_URL="ws://127.0.0.1:8000"
# export STRIX_MEMORY_USER="root"
# export STRIX_MEMORY_PASS="root"
```

Поднять сервер SurrealDB 4:

```bash
docker run --rm -p 8000:8000 surrealdb/surrealdb:v4.0.2 start \
  --user root --pass root surrealkv://strix-memory
```

Агент получает инструмент `search_memory` (поиск по находкам, заметкам и
покрытию прошлых прогонов) и брифинг «Prior knowledge» на старте скана по
совпадающему target'у. Недоступность базы никогда не роняет скан: события
отбрасываются и считаются, а состояние видно в `strix doctor`.

Полное описание — в [`CONTRACT.md`](CONTRACT.md) §15.

## Провайдеры

Поддерживаются два локальных сервера, совместимых с OpenAI chat-completions:
`llama.cpp` (`llama-server`) и `vLLM` (`vllm serve`). Вид определяется пробами
`/props` и `/version`; `STRIX_LLM_PROVIDER` позволяет задать его явно.

```bash
export STRIX_LLM="qwen3-coder-30b"
export LLM_API_BASE="http://127.0.0.1:8080/v1"   # llama.cpp; для vLLM — :8000
export STRIX_LLM_PROVIDER="auto"                 # auto | llama_cpp | vllm
# export LLM_TOOL_CHOICE="required"              # если модель пишет вызов текстом
cargo run -p strix-cli -- doctor                # проверка перед сканом

# локальная проверка без настоящей модели:
cargo run -p strix-mock-llm -- --port 8080 --kind llama_cpp --model qwen3-coder-30b
cargo run -p strix-mock-llm -- --port 8000 --kind vllm --model qwen3-coder-30b
```

Доступно 21 базовый инструмент (todo, заметки, покрытие, threat model,
`load_skill`, `think`, `finish_scan`, `wait_for_user`), шесть report-инструментов,
два web-инструмента, пять MCP-dispatch-инструментов, семь proxy/HTTP-инструментов
и пять инструментов графа агентов; `exec_command` — в песочнице. Схемы
сверяются с golden-фикстурой Python.
Артефакты прогона пишутся в `strix_runs/<run-id>`; каталог можно задать
`--run-dir`.

MCP-серверы задаются `STRIX_MCP_SERVERS` (JSON-массив) или
`STRIX_MCP_CONFIG`; веб-поиск и чтение работают без ключей. Навыки встроены в
бинарник; `STRIX_FULL_PROMPT=1` включает полный Python system prompt.

Headless-скан с полным набором артефактов и кодом возврата по находкам:

```bash
cargo run -p strix-cli -- scan --target https://lab.lemara.tech --scan-mode quick \
    --run-name lab-check --fail-on high --non-interactive
```

Нативный htop-style TUI (без Go-sidecar):

```bash
cargo run -p strix-cli -- tui --target https://lab.lemara.tech --scan-mode quick
# q — выйти, p — пауза, s — steering, a — канал агента, Tab — панель, ? — помощь
# TUI помечен как deprecated: его заменяет `strix dashboard`.
```

Нативный дашборд на Iced (`wgpu` с автоматическим откатом на `tiny-skia`):

```bash
cargo run -p strix-cli -- gui --target https://lab.lemara.tech --scan-mode quick
cargo run -p strix-cli -- dashboard        # автономный дашборд
# вкладки: Monitor, Findings, Launch, Provider, History, Artifacts, Memory
# Ctrl+P — пауза, Ctrl+S — steering, Ctrl+Q — остановка, Tab — вкладки
```

### Настройка провайдера из GUI

Вкладка `Provider` — редактор провайдера: вид сервера (`auto`, `llama_cpp`,
`vllm`), база, модель, ключ, режим tool-call, таймауты и потоковая выдача.
Кнопка **Save** пишет значения в dotenv-файл (`.env` в рабочем каталоге или
тот, что указан в поле «Configuration file») — тот же файл читает CLI, поэтому
настройка из GUI действует и на командную строку. Кнопка **Check** проверяет
провайдера без сохранения. Поля редактора применяются и к сканам, которые
GUI запускает сам (вкладка `Launch`).

### Артефакты SurrealDB из GUI

Вкладка `Memory` показывает то, что скан записал в память. Хранилище
**встроенное**: файл `strix_runs/<run>/memory` открывается напрямую
движком `SurrealKV`, сервер не нужен и порт не занимается. Панель перечисляет
14 таблиц схемы (`finding`, `coverage`, `note`, `tool_call`, `http_exchange`,
`llm_request`, …) со счётчиками и показывает записи выбранной таблицы.

Ограничение встроенного движка: он блокирует свой каталог, пока открыт.
Поэтому артефакты **завершённого** прогона читаются, а идущего — нет: панель
сообщает, что хранилище занято. Сам прогон закрывает хранилище в конце рана,
и тогда файл разблокируется.

Дашборд запускает сканы сам (вкладка Launch), показывает находки с деталями,
готовность провайдера, историю прогонов в `strix_runs/` и артефакты выбранного
прогона. Сборка без GUI: `cargo build --release --no-default-features`.

### Оформление

Интерфейс построен на собственной теме iced: палитра, скруглённые карточки,
тонкие границы, акцентные кнопки и статусные пилюли. Слева — сайдбар с
навигацией, сверху — заголовок страницы с показателями прогона (статус, ходы,
токены, время).

Акцент — оранживый Ubuntu Yaru `#E95420`. Есть две цветовые схемы: тёмная
(по умолчанию) и светлая в духе Yaru-light. Переключатель — кнопка «light
theme» / «dark theme» внизу сайдбара; выбор сохраняется в dotenv-файл как
`STRIX_GUI_THEME=light|dark` и переживает перезапуск.

Отрисовать дашборд в PNG можно без окна:

```bash
strix screenshot --output dashboard.png --tab launch --theme light
# вкладки: monitor, findings, launch, provider, history, artifacts, memory
# темы: dark (по умолчанию), light
```

Диалоговый цикл агента:

```bash
cargo run -p strix-cli -- agent --target example.com --max-turns 3
cargo run -p strix-cli -- agent --prompt "Record one thought, then finish the scan" --json
cargo run -p strix-cli -- agent --target example.com --session strix_runs/scan.db
cargo run -p strix-cli -- agent --target example.com --session strix_runs/scan.db --resume rs-…
cargo run -p strix-cli -- agent --target example.com --sandbox --caido   # Docker + STRIX_CAIDO_COMMAND
```

Полный список переменных окружения — [`.env.example`](.env.example):
`cp .env.example .env` и заполнить нужное. `.env` подхватывается автоматически
из текущего каталога или ближайшего родителя; явный `--env-file PATH` имеет
приоритет. Уже экспортированные переменные не перезаписываются.

Подробности — [`PROVIDERS.md`](PROVIDERS.md).
