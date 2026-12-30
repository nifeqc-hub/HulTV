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

case "${1:-status}" in
  start)
    if [[ -n "$(pids)" ]]; then
      echo "Cohere ASR is already running (PID: $(pids | tr '\n' ' ')) on port $PORT"
      exit 0
    fi
    nohup "$PYTHON" "$SERVER" --host 0.0.0.0 --port "$PORT" >"$LOG" 2>&1 &
    sleep 2
    if [[ -n "$(pids)" ]]; then
      echo "Cohere ASR started (PID: $(pids | tr '\n' ' ')) -> http://$(ipconfig getifaddr en0 2>/dev/null || echo 127.0.0.1):$PORT"
    else
      echo "Failed to start. Check $LOG" >&2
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
      curl -s --max-time 2 "http://127.0.0.1:$PORT/health" && echo "" || echo "Health check failed"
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
