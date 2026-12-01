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
| `strix-report` | находки, markdown/CSV/JSON, SARIF 2.1.0, покрытие (20/20 golden) |
| `strix-tui` | backend протокола TUI версии 3 (Go-sidecar не меняется) |
| `strix-cli` | точка входа CLI (`strix doctor`) |
| `strix-mock-llm` | mock `llama.cpp`/`vLLM` со сценариями отказа |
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

Результат: `crates/strix-contracts/tests/fixtures/golden/` — 20 сценариев и
JSON-схемы 43 инструментов агента.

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
`load_skill`, `think`, `finish_scan`, `wait_for_user`), шесть report-инструментов
и `exec_command` в песочнице. Схемы сверяются с golden-фикстурой Python.
Артефакты прогона пишутся в `strix_runs/<run-id>`; каталог можно задать
`--run-dir`.

Цикл агента против выбранного провайдера:

```bash
cargo run -p strix-cli -- agent --target example.com --max-turns 3
cargo run -p strix-cli -- agent --prompt "Record one thought, then finish the scan" --json
cargo run -p strix-cli -- agent --target example.com --session strix_runs/scan.db
cargo run -p strix-cli -- agent --target example.com --session strix_runs/scan.db --resume rs-…
cargo run -p strix-cli -- agent --target example.com --sandbox --caido   # Docker + STRIX_CAIDO_COMMAND
```

Полный список переменных окружения — [`.env.example`](.env.example):
`cp .env.example .env` и заполнить нужное.

Подробности — [`PROVIDERS.md`](PROVIDERS.md).
