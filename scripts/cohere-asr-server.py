#!/usr/bin/env python3
"""OpenAI-compatible LAN ASR server for Cohere Transcribe 2 (2B 4-bit MLX).

Supports both endpoints used by HulTV:
  - POST /v1/chat/completions      (JSON with base64 input_audio WAV; default for LAN provider)
  - POST /v1/audio/transcriptions  (multipart/form-data WAV; OpenAI Whisper format)
  - GET  /health
"""

import argparse
import base64
import json
import os
import re
import struct
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import mlx.core as mx
from mlx_audio.stt import load as load_stt


DEFAULT_LOCAL_MODEL = os.path.abspath(
    os.path.join(os.path.dirname(__file__), "..", ".build", "cohere-transcribe-2.0-4bit")
)
DEFAULT_MODEL = (
    DEFAULT_LOCAL_MODEL
    if os.path.isfile(os.path.join(DEFAULT_LOCAL_MODEL, "model.safetensors"))
    else "nativ-community/cohere-transcribe-2.0-4bit"
)


UNSUPPORTED_SCRIPT_RE = re.compile(
    r"[\u0102\u0103\u0110\u0111\u01a0\u01a1\u01af\u01b0\u1ea0-\u1ef9\u0600-\u06ff\u0370-\u03ff]"
)
REPEAT_LOOP_RE = re.compile(r"(.{2,32}?)(?:[\s,、。!！?？]*\1){3,}", re.IGNORECASE)


def clean_repetition_hallucination(text: str) -> str:
    if not text:
        return ""
    m = REPEAT_LOOP_RE.search(text)
    if not m:
        return text
    prefix = text[: m.start()].strip(" ,、。!！?？")
    # If the repetition dominated the utterance, drop the whole hallucination.
    if len(prefix) < 4 or (m.end() - m.start()) > max(24, len(text) // 2):
        return prefix if len(prefix) >= 6 else ""
    return prefix


def compute_max_tokens(wav_bytes: bytes) -> int:
    pcm_bytes = max(0, len(wav_bytes) - 44)
    duration_s = max(0.5, pcm_bytes / 32000.0)
    return min(128, max(32, int(duration_s * 18) + 24))


def infer_language(text: str, hint: str) -> str:
    if hint and hint != "auto":
        return "zh" if hint.lower().startswith("zh") else hint.lower()
    if any("\u3040" <= ch <= "\u30ff" for ch in text):
        return "ja"
    if any("\uac00" <= ch <= "\ud7af" for ch in text):
        return "ko"
    if any("\u4e00" <= ch <= "\u9fff" for ch in text):
        return "zh"
    return "auto"


def parse_multipart_wav(content_type: str, body: bytes) -> tuple[bytes | None, str]:
    match = re.search(r'boundary=([^;\s]+)', content_type)
    if not match:
        return None, "auto"
    boundary = match.group(1).strip('"').encode("ascii", errors="ignore")
    delimiter = b"--" + boundary
    wav_bytes = None
    lang_hint = "auto"
    for part in body.split(delimiter)[1:]:
        if part.startswith(b"--"):
            break
        part = part.lstrip(b"\r\n")
        sep = part.find(b"\r\n\r\n")
        if sep < 0:
            continue
        header_block = part[:sep].decode("utf-8", errors="replace")
        payload = part[sep + 4 :]
        if payload.endswith(b"\r\n"):
            payload = payload[:-2]
        name_m = re.search(r'name="([^"]+)"', header_block)
        if not name_m:
            continue
        field = name_m.group(1)
        if field == "file":
            wav_bytes = payload
        elif field == "language":
            val = payload.decode("utf-8", errors="replace").strip()
            if val:
                lang_hint = val
    return wav_bytes, lang_hint


def extract_chat_audio(payload: dict) -> tuple[bytes | None, str]:
    lang_hint = str(payload.get("language") or "auto").strip() or "auto"
    messages = payload.get("messages") or []
    for msg in messages:
        content = msg.get("content")
        if isinstance(content, list):
            for item in content:
                if isinstance(item, dict) and item.get("type") == "input_audio":
                    audio = item.get("input_audio") or {}
                    data = audio.get("data")
                    if isinstance(data, str) and data:
                        return base64.b64decode(data), lang_hint
    return None, lang_hint


MAX_WAITING_REQUESTS = 2
MAX_QUEUE_WAIT_S = 8.0
HEALTH_STALL_S = 10.0


class ServerBusyError(RuntimeError):
    pass


class Engine:
    def __init__(self, model_id: str, transcript_mode: str):
        self.model_id = model_id
        self.transcript_mode = transcript_mode
        self.lock = threading.Lock()
        self.meta_lock = threading.Lock()
        self.waiting = 0
        self.active_since: float | None = None
        self.warming_up = False
        t0 = time.monotonic()
        print(f"[cohere-asr] Loading {model_id} ...", flush=True)
        self.model = load_stt(model_id)
        dt = time.monotonic() - t0
        print(f"[cohere-asr] Model ready in {dt:.2f}s", flush=True)

    def health(self) -> tuple[bool, dict]:
        with self.meta_lock:
            waiting = self.waiting
            active_since = self.active_since
            warming_up = self.warming_up
        active_s = (time.monotonic() - active_since) if active_since is not None else 0.0
        busy = active_s > HEALTH_STALL_S or waiting >= MAX_WAITING_REQUESTS
        return (
            not (warming_up or busy),
            {
                "status": "warming_up" if warming_up else "busy" if busy else "ok",
                "model": self.model_id,
                "waiting": waiting,
                "active_ms": int(active_s * 1000),
                "data": [{"id": self.model_id, "object": "model"}],
            },
        )

    def start_warm_up(self):
        with self.meta_lock:
            self.warming_up = True
        try:
            threading.Thread(target=self._warm_up, name="cohere-asr-warm-up", daemon=True).start()
        except RuntimeError:
            with self.meta_lock:
                self.warming_up = False
            raise

    def _warm_up(self):
        try:
            sample_rate = 16_000
            pcm = b"\x00\x00" * (sample_rate // 2)
            header = struct.pack(
                "<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + len(pcm), b"WAVE", b"fmt ",
                16, 1, 1, sample_rate, sample_rate * 2, 2, 16, b"data", len(pcm),
            )
            _, _, elapsed_ms = self.transcribe(header + pcm, "auto", warm_up=True)
            print(f"[cohere-asr] Warm-up inference complete in {elapsed_ms:.0f}ms", flush=True)
        except Exception as exc:
            print(f"[cohere-asr] Warm-up skipped: {exc}", flush=True)
        finally:
            with self.meta_lock:
                self.warming_up = False

    def transcribe(self, wav_bytes: bytes, lang_hint: str, *, warm_up: bool = False) -> tuple[str, str, float]:
        queued_at = time.monotonic()
        with self.meta_lock:
            if self.warming_up and not warm_up:
                raise ServerBusyError("warming_up")
            if self.waiting >= MAX_WAITING_REQUESTS:
                raise ServerBusyError("server_busy")
            self.waiting += 1
        lang_arg = "auto" if not lang_hint or lang_hint == "auto" else (
            "zh" if lang_hint.lower().startswith("zh") else lang_hint.lower()
        )
        tmp_path = None
        try:
            with self.lock:
                with self.meta_lock:
                    self.waiting = max(0, self.waiting - 1)
                wait_s = time.monotonic() - queued_at
                if wait_s > MAX_QUEUE_WAIT_S:
                    print(f"[cohere-asr] dropped stale queued request ({wait_s:.1f}s wait)", flush=True)
                    raise ServerBusyError("request_stale")
                with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
                    tmp.write(wav_bytes)
                    tmp_path = tmp.name
                max_tokens = compute_max_tokens(wav_bytes)
                with self.meta_lock:
                    self.active_since = time.monotonic()
                try:
                    result = self.model.generate(
                        tmp_path,
                        language=lang_arg,
                        transcript_mode=self.transcript_mode,
                        word_timestamps=False,
                        max_tokens=max_tokens,
                    )
                    mx.clear_cache()
                finally:
                    with self.meta_lock:
                        self.active_since = None
        except BaseException:
            # Ensure waiting counter is decremented if exception happened before lock acquisition.
            if tmp_path is None:
                with self.meta_lock:
                    if self.active_since is None and self.waiting > 0:
                        self.waiting = max(0, self.waiting - 1)
            raise
        finally:
            if tmp_path is not None:
                try:
                    os.unlink(tmp_path)
                except OSError:
                    pass
        text = (getattr(result, "text", None) or "").strip()
        cleaned = clean_repetition_hallucination(text)
        if cleaned != text:
            print(f"[cohere-asr] trimmed repetition hallucination ({len(text)}->{len(cleaned)}): {text[:50]}", flush=True)
            text = cleaned
        if lang_arg == "auto" and text and UNSUPPORTED_SCRIPT_RE.search(text):
            print(f"[cohere-asr] dropped unsupported-script hallucination: {text[:40]}", flush=True)
            text = ""
        detected = infer_language(text, getattr(result, "language", None) or lang_hint)
        elapsed_ms = (time.monotonic() - queued_at) * 1000.0
        return text, detected, elapsed_ms


def make_handler(engine: Engine):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            pass

        def _send_json(self, code: int, obj: dict):
            raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            try:
                self.send_response(code)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def do_GET(self):
            if self.path.split("?")[0] in ("/", "/health", "/v1/models"):
                ok, payload = engine.health()
                self._send_json(200 if ok else 503, payload)
                return
            self._send_json(404, {"error": "not_found"})

        def do_POST(self):
            path = self.path.split("?")[0]
            length = int(self.headers.get("Content-Length") or 0)
            if length <= 0 or length > 25 * 1024 * 1024:
                self._send_json(400, {"error": "invalid_content_length"})
                return
            body = self.rfile.read(length)
            try:
                if path == "/v1/audio/transcriptions":
                    ct = self.headers.get("Content-Type", "")
                    wav_bytes, lang_hint = parse_multipart_wav(ct, body)
                    if not wav_bytes:
                        self._send_json(400, {"error": "missing_audio_file"})
                        return
                    text, lang, ms = engine.transcribe(wav_bytes, lang_hint)
                    print(f"[cohere-asr] /transcriptions {ms:.0f}ms lang={lang} len={len(text)} | {text[:60]}", flush=True)
                    self._send_json(200, {"text": text, "language": lang})
                    return

                if path == "/v1/chat/completions":
                    payload = json.loads(body.decode("utf-8"))
                    wav_bytes, lang_hint = extract_chat_audio(payload)
                    if not wav_bytes:
                        self._send_json(400, {"error": "missing_input_audio"})
                        return
                    text, lang, ms = engine.transcribe(wav_bytes, lang_hint)
                    print(f"[cohere-asr] /chat/completions {ms:.0f}ms lang={lang} len={len(text)} | {text[:60]}", flush=True)
                    content = f"language {lang}<asr_text>{text}" if text else ""
                    self._send_json(
                        200,
                        {
                            "id": "cohere-asr",
                            "object": "chat.completion",
                            "model": engine.model_id,
                            "choices": [
                                {
                                    "index": 0,
                                    "message": {"role": "assistant", "content": content},
                                    "finish_reason": "stop",
                                }
                            ],
                        },
                    )
                    return

                self._send_json(404, {"error": "not_found"})
            except ServerBusyError as exc:
                self._send_json(503, {"error": str(exc)})
            except Exception as exc:
                print(f"[cohere-asr] ERROR {path}: {exc}", flush=True)
                self._send_json(500, {"error": str(exc)})

    return Handler


def main():
    parser = argparse.ArgumentParser(description="Cohere Transcribe 2 (MLX) LAN ASR server")
    parser.add_argument("--host", default="0.0.0.0")
    parser.add_argument("--port", type=int, default=18946)
    parser.add_argument("--model", default=DEFAULT_MODEL)
    parser.add_argument("--mode", default="clean", choices=["clean", "verbatim"])
    args = parser.parse_args()

    engine = Engine(args.model, args.mode)
    server = ThreadingHTTPServer((args.host, args.port), make_handler(engine))
    try:
        engine.start_warm_up()
        print(f"[cohere-asr] Listening on http://{args.host}:{args.port}", flush=True)
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
