import subprocess
import sys
import time

COMMAND = [
    "hf", "download",
    "jesdga/Qwen4-35B-A3B-Basalt",
    "Qwen4-35B-A3B-NVFP4.basalt",
    "--local-dir", "models",
]

RETRY_DELAY = 10  # секунд между попытками

attempt = 0
while True:
    attempt += 1
    print(f"[попытка {attempt}] Запуск: {' '.join(COMMAND)}", flush=True)

    try:
        # check=False чтобы не бросал исключение, а возвращал код
        result = subprocess.run(COMMAND)
        exit_code = result.returncode
    except FileNotFoundError:
        print("Ошибка: команда 'hf' не найдена в PATH.", file=sys.stderr)
        sys.exit(1)

    if exit_code == 0:
        print("Загрузка завершена успешно.")
        break

    print(
        f"Ошибка загрузки (код {exit_code}). Повтор через {RETRY_DELAY} с...",
        file=sys.stderr,
    )
    time.sleep(RETRY_DELAY)
