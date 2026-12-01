# Провайдеры Rust-движка: llama.cpp и vLLM

Rust-движок Strix подключается к локальным серверам по протоколу OpenAI
chat-completions. Поддерживаются два вида, различающиеся пробами и мелкими
деталями протокола:

| Вид | Сервер | Базовый URL по умолчанию |
|---|---|---|
| `llama_cpp` | [`llama-server`](https://github.com/ggml-org/llama.cpp) | `http://127.0.0.1:8080/v1` |
| `vllm` | [`vllm serve`](https://docs.vllm.ai/) | `http://127.0.0.1:8000/v1` |

Облачные провайдеры (OpenAI, Anthropic, Azure, Vertex AI, Bedrock, OpenRouter и
другие) не поддерживаются — это осознанная граница порта, см.
[`CONTRACT.md`](CONTRACT.md).

## Быстрый старт

### llama.cpp

```bash
llama-server -m /models/qwen3-coder-30b.gguf \
  --jinja \
  --host 127.0.0.1 --port 8080 \
  --temp 0.2
```

Ключевое — `--jinja` и tool-capable chat-template: без них сервер вернёт вызов
инструмента текстом, и агент не увидит вызова.

### vLLM

```bash
vllm serve Qwen/Qwen3-Coder-30B-A3B-Instruct \
  --host 127.0.0.1 --port 8000 \
  --enable-auto-tool-choice \
  --tool-call-parser hermes
```

Для reasoning-моделей добавьте `--reasoning-parser` (`deepseek_r1`, `qwen3`, …):
текст рассуждений придёт в `reasoning_content` и не смешается с ответом.

### Движок

```bash
export STRIX_LLM="qwen3-coder-30b"          # имя, которое знает сервер
export LLM_API_BASE="http://127.0.0.1:8080/v1"   # необязательно, есть дефолт
export STRIX_LLM_PROVIDER="auto"           # auto | llama_cpp | vllm
strix doctor
```

`strix doctor` — ранний срез CLI: он разбирает настройки, определяет провайдера,
проверяет `/health`, список моделей, контекстное окно и токенизатор. Полезен до
запуска скана и как чек-лист в issue.

## Как определяется провайдер

1. `STRIX_LLM_PROVIDER=llama_cpp|vllm` — проба только этого вида; если она не
   прошла, движок падает, а не откатывается к другому провайдеру.
2. `STRIX_LLM_PROVIDER=auto` (по умолчанию): `GET /props` → `llama_cpp`, иначе
   `GET /version` → `vllm`.
3. Если `LLM_API_BASE` не задан, `auto` пробует сначала `127.0.0.1:8080`, затем
   `127.0.0.1:8000`. Явный `LLM_API_BASE` — единственный кандидат: опечатка в
   адресе не должна молча уводить движок на другой порт.

## Корень сервера и `/health`

`LLM_API_BASE` — это API-префикс, обычно `.../v1`. Серверные эндпоинты
(`/props`, `/version`, `/health`, `/tokenize`) живут **в корне**:
`http://host:8888/v1` → проба `http://host:8888/props`. Движок пробует корень
первым, затем тот же путь под `/v1` на случай шлюза с другим маунтом.

`/health` не обязателен. Если сервер его не отдаёт (так ведёт себя, например,
Unsloth Studio), готовность определяется по успешной провайдерной пробе
(`/props` или `/version`) и доступному списку моделей.

## Различия, которые скрывает транспорт

| Аспект | llama.cpp | vLLM |
|---|---|---|
| Проба | `GET /props` 200 | `GET /version` 200 |
| Контекст | `default_generation_settings.n_ctx` (старые сборки — `n_ctx`) | `max_model_len` из `/v1/models` или `/tokenize` |
| Токенизатор | `POST /tokenize {"content": …}` → `tokens[]` | `POST /tokenize {"model", "prompt": …}` → `count`/`tokens[]` |
| Usage в стриме | в последнем чанке сразу; обёртки — только по `stream_options.include_usage` | только при `stream_options.include_usage`, которое движок добавляет сам |
| Reasoning | `reasoning_content`, если шаблон его отдаёт | `reasoning_content`/`reasoning` при `--reasoning-parser` |
| `tool_call.id` | зависит от семейства модели (профиль) | генерирует сервер |
| Ошибка контекста | `exceed_context_size_error` | `maximum context length is N tokens` |
| `/health` | `200 OK` | `200` с пустым телом |

Контекстное окно разрешается в порядке: профиль модели → сервер (`/props`,
`/v1/models`, `/tokenize`) → профиль семейства → консервативный fallback
`200 000`. Серверное значение меньше профильного всегда выигрывает.

## Переменные окружения

| Переменная | Назначение | Дефолт |
|---|---|---|
| `STRIX_LLM` | имя модели | обязательна |
| `STRIX_LLM_PROVIDER` | `auto`, `llama_cpp`, `vllm` | `auto` |
| `LLM_API_BASE` | базовый URL, включая `/v1`, либо без пути | по виду провайдера |
| `LLM_BASE_URL` | алиас `LLM_API_BASE` | — |
| `LLM_API_KEY` | bearer-ключ (если сервер за `--api-key` или прокси) | — |
| `LLM_EXTRA_HEADERS` | JSON-объект дополнительных заголовков | — |
| `LLM_EXTRA_BODY` | JSON-объект дополнительных полей тела | — |
| `LLM_TIMEOUT` | таймаут запроса, с | `300` |
| `LLM_PREFLIGHT_TIMEOUT` | таймаут проб, с | `30` |
| `LLM_STREAM_FIRST_EVENT_TIMEOUT` | таймаут первого события, с | `120` |
| `LLM_STREAM_IDLE_TIMEOUT` | таймаут паузы в потоке, с | `300` |
| `LLM_STREAM_TOTAL_TIMEOUT` | полный таймаут потока, с | `600` |
| `LLM_MAX_TOOL_CALLS_PER_TURN` | лимит вызовов за ход | из профиля |
| `LLM_TOOL_CHOICE` | `auto` или `required` | `auto` |
| `LLM_MAX_RETRIES` | число повторов временных сбоев | `5` |
| `LLM_RETRY_BASE_DELAY` | базовая задержка повтора, с | `2` |
| `LLM_RETRY_MAX_DELAY` | потолок задержки повтора, с | `90` |
| `STRIX_TLS_CA_BUNDLE` | PEM-бандл для приватного CA | — |
| `STRIX_MODEL_PROFILE` | JSON или имя семейства (`gemma`, `qwen`, …) | автодетект |

`LLM_API_BASE` без пути (`http://127.0.0.1:8000`) получает `/v1`
автоматически; непустой путь используется дословно.

## Проверка вручную

Автоматическая приёмка идёт на mock-сервере (оба вида, сеть не нужна). Живой
прогон выполняется, когда есть запущенный сервер:

```bash
# llama.cpp
STRIX_LLM="<model>" LLM_API_BASE="http://127.0.0.1:8080/v1" strix doctor
# vLLM
STRIX_LLM="<model>" LLM_API_BASE="http://127.0.0.1:8000/v1" strix doctor
```

Ожидаемо: `provider` определён верно, `context window` совпадает с параметрами
запуска сервера, `tokenizer: ok`, `ready: yes`. Полный smoke-тест (два коротких
запроса, в том числе стриминговый) запускается так:

```bash
cd strix-rs
set -a; . ./.env; set +a
cargo test -p strix-llm --test live_provider -- --ignored --nocapture
```

Mock-сервер для ручных проверок:

```bash
cargo run -p strix-mock-llm -- --port 8080 --kind llama_cpp --model mock-model
cargo run -p strix-mock-llm -- --port 8000 --kind vllm --model mock-model
```

## `tool_choice`: `auto` или `required`

По умолчанию движок отправляет `tool_choice: "auto"` — модель сама решает,
вызывать инструмент или отвечать текстом. Некоторые локальные файнтюны
(например, redteam-модели) на `auto` пишут вызов **текстом** в code fence,
и агент не видит вызова. Для них есть `LLM_TOOL_CHOICE=required`: каждый ход с
инструментами требует структурного `tool_calls`.

```bash
export LLM_TOOL_CHOICE="required"   # только если auto даёт текст вместо вызова
```

Это осознанный компромисс: принудительный вызов может быть галлюцинацией,
поэтому по умолчанию он выключен. Проверить поведение модели можно так:

```bash
curl -s "$LLM_API_BASE/chat/completions"   -H "Authorization: Bearer $LLM_API_KEY"   -H 'content-type: application/json'   -d '{"model":"'"$STRIX_LLM"'","messages":[{"role":"user","content":"Record a thought."}],"tools":[{"type":"function","function":{"name":"think","parameters":{"type":"object","properties":{"thought":{"type":"string"}},"required":["thought"]}}}],"tool_choice":"auto","max_tokens":256}'
```

Если в ответе `tool_calls` пусто, а `content` содержит вызов — модель требует
`required` и/или сервер не разбирает tool-токены (см. ниже).

## Проверено на реальном сервере

Rust-движок проверялся против llama.cpp под Unsloth Studio
(`192.168.10.213:8888`, `build_info: unsloth-studio/v0.1.926-beta`).

Текущая загруженная модель — `unsloth/gemma-4-E4B-it-GGUF`, контекст 131072,
шаблон поддерживает `tools` и параллельные вызовы. Результаты живых тестов
(`tests/live_provider.rs`, `tests/live_agent.rs`):

- `strix doctor`: провайдер `llama_cpp`, окно 131072, токенизатор и модели
  доступны, `ready: yes` (предупреждение только про отсутствующий `/health`);
- не-стриминговый и стриминговый вызовы возвращают `usage`
  (`include_usage` обязателен);
- структурированный `tool_calls` получен (вызов `think`, ~536 completion
  токенов);
- агентный цикл: `think` → `finish_scan`, 2 хода, ~2100 токенов, 0 ошибок
  инструментов, `stop=scan_finished`; `LLM_TOOL_CHOICE=auto` работает, поэтому
  принудительный режим этой модели не нужен.

Особенности модели: перед вызовом она тратит несколько сотен токенов на
`reasoning_content`. При `max_tokens` 256 ход заканчивается
`finish_reason=length` без вызова; для агентного цикла нужен бюджет вывода
порядка 1024+ токенов. В автономном режиме вызов `wait_for_user` возвращает
ошибку (это ожидаемо), и модель продолжает работу.

Ранее загруженный `RedTeamLab/Gemma-4-12B-redteam-v5` для цикла не подошёл:
он тратил весь бюджет на reasoning и не выдавал ни текста, ни вызова.

## Диагностика

**Модель отвечает текстом вместо `tool_calls`.**
Сервер не разбирает tool-токены. Для llama.cpp нужен `--jinja` и подходящий
`--chat-template`; для vLLM — `--enable-auto-tool-choice` и правильный
`--tool-call-parser` (`hermes`, `qwen3_xml`, `llama3_json`). Движок не умеет
исполнять вызовы, напечатанные текстом.

**`ready: no`, «the provider does not serve …».**
`STRIX_LLM` должен совпадать с `id` из `/v1/models`, включая `--served-model-name`
у vLLM.

**Контекстное окно меньше ожидаемого.**
llama.cpp: `-c`/`--ctx-size`; vLLM: `--max-model-len`. Движок берёт серверное
значение; профиль `STRIX_MODEL_PROFILE` его не увеличит.

**`tokenizer: unavailable`.**
Движок перейдёт на консервативную оценку `ceil(chars × 2 / 7)`; это безопаснее,
но менее точно. Проверьте, что `/tokenize` доступен и не закрыт прокси.

**401/403.**
Сервер запущен с `--api-key` (llama.cpp) или за прокси: задайте `LLM_API_KEY`.
Ключ никогда не попадает в журнал и в вывод `doctor` (только «set»/«unset»).

**HTTPS с приватным CA.**
Укажите `STRIX_TLS_CA_BUNDLE=/path/to/ca.pem`; движок добавит сертификат в
корневые. Отключать проверку TLS нельзя.
