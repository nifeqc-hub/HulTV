#!/usr/bin/env bash
set -euo pipefail

SCRIPT_PATH="$(readlink "$0" 2>/dev/null || echo "$0")"
ROOT="$(cd "$(dirname "$SCRIPT_PATH")/.." && pwd)"
PYTHON="$ROOT/.build/cohere-asr-venv/bin/python"
SERVER="$ROOT/scripts/cohere-asr-server.py"
LOG="$ROOT/.build/cohere-asr.log"
PORT="${COHERE_ASR_PORT:-18946}"

pids() {
  pgrep -f "cohere-asr-server.py" || true
}

wait_for_health() {
  local attempt
  for attempt in {1..40}; do
    if curl -fsS --max-time 1 "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
      return 0
    fi
    [[ -n "$(pids)" ]] || return 1
    sleep 1
  done
  return 1
}

case "${1:-status}" in
  start)
    if [[ -z "$(pids)" ]]; then
      nohup "$PYTHON" "$SERVER" --host 0.0.0.0 --port "$PORT" >"$LOG" 2>&1 &
    fi
    if wait_for_health; then
      echo "Cohere ASR ready (PID: $(pids | tr '\n' ' ')) -> http://$(ipconfig getifaddr en0 2>/dev/null || echo 127.0.0.1):$PORT"
    else
      echo "Cohere ASR is not ready on port $PORT. Check $LOG" >&2
      exit 1
    fi
    ;;
  stop)
    P="$(pids)"
    if [[ -z "$P" ]]; then
      echo "Cohere ASR is not running."
      exit 0
    fi
    kill $P 2>/dev/null || true
    sleep 1
    echo "Cohere ASR stopped."
    ;;
  restart)
    "$0" stop
    "$0" start
    ;;
  status)
    P="$(pids)"
    if [[ -n "$P" ]]; then
      echo "Cohere ASR running (PID: $(echo "$P" | tr '\n' ' '))"
      curl -fsS --max-time 2 "http://127.0.0.1:$PORT/health" && echo "" || echo "Service is not ready"
    else
      echo "Cohere ASR is stopped."
    fi
    ;;
  log)
    tail -n 40 "$LOG"
    ;;
  *)
    echo "Usage: $0 {start|stop|restart|status|log}"
    exit 1
    ;;
esac
