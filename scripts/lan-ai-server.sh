#!/bin/bash
# Start/stop/status helper for running LAN ASR + Translation llama-server on macOS GPU.
# Usage:
#   scripts/lan-ai-server.sh start
#   scripts/lan-ai-server.sh stop
#   scripts/lan-ai-server.sh status
#   scripts/lan-ai-server.sh health
#
# Optional environment overrides:
#   LLAMA_SERVER_BIN   Path to llama-server binary
#   ASR_MODEL          Path to ASR GGUF model (e.g. Rumble-2-Flash / Qwen3-ASR)
#   ASR_MMPROJ         Path to ASR audio mmproj GGUF
#   ASR_PORT           ASR server port (default: 18946)
#   NMT_MODEL          Path to translation GGUF model (e.g. HY-MT / Qwen)
#   NMT_ALIAS          Served model alias for Chat Completions (default: hy-mt)
#   NMT_PORT           Translation server port (default: 18947)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/hultv-lan-ai"
mkdir -p "$STATE_DIR"

ASR_PORT="${ASR_PORT:-18946}"
NMT_PORT="${NMT_PORT:-18947}"
NMT_ALIAS="${NMT_ALIAS:-hy-mt}"

detect_lan_ip() {
    local ip=""
    for iface in en0 en1 en2; do
        ip=$(ipconfig getifaddr "$iface" 2>/dev/null || true)
        if [[ -n "$ip" ]]; then
            printf '%s\n' "$ip"
            return 0
        fi
    done
    printf '127.0.0.1\n'
}

resolve_llama_server() {
    if [[ -n "${LLAMA_SERVER_BIN:-}" && -x "$LLAMA_SERVER_BIN" ]]; then
        printf '%s\n' "$LLAMA_SERVER_BIN"
        return 0
    fi
    local candidates=(
        "$ROOT/.build/asr-open-bench/llama-release/llama-b12521/llama-server"
        "/opt/homebrew/bin/llama-server"
        "/usr/local/bin/llama-server"
    )
    for c in "${candidates[@]}"; do
        if [[ -x "$c" ]]; then
            printf '%s\n' "$c"
            return 0
        fi
    done
    if command -v llama-server >/dev/null 2>&1; then
        command -v llama-server
        return 0
    fi
    return 1
}

is_running() {
    local pid_file=$1
    [[ -f "$pid_file" ]] || return 1
    local pid
    pid=$(cat "$pid_file" 2>/dev/null || true)
    [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null
}

start_one() {
    local name=$1 pid_file=$2 log_file=$3; shift 3
    if is_running "$pid_file"; then
        echo "[$name] already running (pid $(cat "$pid_file"))"
        return 0
    fi
    nohup "$@" >"$log_file" 2>&1 &
    local pid=$!
    printf '%s\n' "$pid" >"$pid_file"
    echo "[$name] started (pid $pid, log: $log_file)"
}

stop_one() {
    local name=$1 pid_file=$2
    if is_running "$pid_file"; then
        local pid
        pid=$(cat "$pid_file")
        kill "$pid" 2>/dev/null || true
        sleep 0.5
        if kill -0 "$pid" 2>/dev/null; then
            kill -9 "$pid" 2>/dev/null || true
        fi
        rm -f "$pid_file"
        echo "[$name] stopped (pid $pid)"
    else
        rm -f "$pid_file"
        echo "[$name] not running"
    fi
}

print_status() {
    local ip
    ip=$(detect_lan_ip)
    echo "LAN IP: $ip"
    if is_running "$STATE_DIR/asr.pid"; then
        echo "  ASR        : RUNNING (pid $(cat "$STATE_DIR/asr.pid")) -> http://$ip:$ASR_PORT"
    else
        echo "  ASR        : STOPPED (expected http://$ip:$ASR_PORT)"
    fi
    if is_running "$STATE_DIR/nmt.pid"; then
        echo "  Translation: RUNNING (pid $(cat "$STATE_DIR/nmt.pid")) -> http://$ip:$NMT_PORT/v1/chat/completions (model: $NMT_ALIAS)"
    else
        echo "  Translation: STOPPED (expected http://$ip:$NMT_PORT/v1/chat/completions)"
    fi
}

cmd="${1:-status}"
case "$cmd" in
    start)
        BIN=$(resolve_llama_server || true)
        if [[ -z "$BIN" ]]; then
            echo "Error: llama-server not found. Set LLAMA_SERVER_BIN or install via 'brew install llama.cpp'." >&2
            exit 1
        fi
        started_any=0
        if [[ -n "${ASR_MODEL:-}" && -n "${ASR_MMPROJ:-}" && -f "$ASR_MODEL" && -f "$ASR_MMPROJ" ]]; then
            start_one "ASR" "$STATE_DIR/asr.pid" "$STATE_DIR/asr.log" \
                "$BIN" -m "$ASR_MODEL" --mmproj "$ASR_MMPROJ" \
                --host 0.0.0.0 --port "$ASR_PORT" -ngl 99 -c 2048 -np 1
            started_any=1
        else
            echo "[ASR] skipped (set ASR_MODEL and ASR_MMPROJ to enable)"
        fi
        if [[ -n "${NMT_MODEL:-}" && -f "$NMT_MODEL" ]]; then
            start_one "NMT" "$STATE_DIR/nmt.pid" "$STATE_DIR/nmt.log" \
                "$BIN" -m "$NMT_MODEL" --alias "$NMT_ALIAS" \
                --host 0.0.0.0 --port "$NMT_PORT" -ngl 99 -c 2048 -np 2
            started_any=1
        else
            echo "[NMT] skipped (set NMT_MODEL to enable)"
        fi
        if [[ "$started_any" -eq 0 ]]; then
            echo "Hint: example usage:"
            echo "  ASR_MODEL=/path/to/Rumble.gguf ASR_MMPROJ=/path/to/mmproj.gguf NMT_MODEL=/path/to/HY-MT.gguf $0 start"
        fi
        print_status
        ;;
    stop)
        stop_one "ASR" "$STATE_DIR/asr.pid"
        stop_one "NMT" "$STATE_DIR/nmt.pid"
        ;;
    status)
        print_status
        ;;
    health)
        ip=$(detect_lan_ip)
        for pair in "ASR:$ASR_PORT" "Translation:$NMT_PORT"; do
            name="${pair%%:*}"
            port="${pair##*:}"
            if curl -fsS --max-time 2 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
                echo "[$name] OK -> http://$ip:$port"
            else
                echo "[$name] DOWN -> http://$ip:$port"
            fi
        done
        ;;
    *)
        echo "Usage: $0 {start|stop|status|health}" >&2
        exit 2
        ;;
esac
