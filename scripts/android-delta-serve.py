#!/usr/bin/env python3
"""Android TV LAN delta update publisher and static HTTP server (HVD1 format).

Usage:
  # Archive a built APK, generate HVD1 delta patches from previous builds, and write update-manifest.json
  python3 scripts/android-delta-serve.py publish .build/android/HulTV-arm64-v8a.apk [--abi arm64-v8a] [--port 8787]

  # Start the LAN HTTP server serving .build/android/releases/
  python3 scripts/android-delta-serve.py serve [--port 8787] [--bind 0.0.0.0]

  # Generate a standalone HVD1 delta patch between two files
  python3 scripts/android-delta-serve.py diff old.apk new.apk delta.hvd1
"""

from __future__ import annotations

import argparse
import functools
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import socketserver
import struct
import sys
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RELEASES_DIR = ROOT / ".build/android/releases"
VERSION_FILE = ROOT / "VERSION.json"

MAGIC = b"HVD1"
FLAG_ZLIB = 1
OP_EOF = 0x00
OP_COPY = 0x01
OP_INSERT = 0x02
CDC_MIN = 512
CDC_MAX = 4096
CDC_MARKER = b"\xa5"


def cdc_chunks(data: bytes, start: int, end: int):
    """Yield (chunk_start, chunk_end) content-defined spans using C-speed memchr."""
    pos = start
    while pos < end:
        min_end = pos + CDC_MIN
        if min_end >= end:
            yield pos, end
            break
        max_end = min(pos + CDC_MAX, end)
        hit = data.find(CDC_MARKER, min_end, max_end)
        nxt = (hit + 1) if hit != -1 else max_end
        yield pos, nxt
        pos = nxt


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def detect_lan_ip() -> str:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            # UDP connect selects a route without sending a packet.
            s.connect(("192.0.2.1", 80))
            ip = s.getsockname()[0]
            if ip and not ip.startswith("127."):
                return ip
    except OSError:
        pass
    return "127.0.0.1"


def zip_entry_spans(path: Path, total_size: int) -> list[tuple[int, int]]:
    """Return sorted (start_offset, end_offset) spans of ZIP local entries."""
    try:
        with zipfile.ZipFile(path, "r") as zf:
            offsets = sorted({info.header_offset for info in zf.infolist()})
    except zipfile.BadZipFile:
        return []
    if not offsets:
        return []
    # Find End of Central Directory / Central Directory start as the last entry bound.
    spans: list[tuple[int, int]] = []
    for idx, start in enumerate(offsets):
        end = offsets[idx + 1] if idx + 1 < len(offsets) else total_size
        if end > start:
            spans.append((start, end))
    return spans


def generate_hvd1_patch(old_path: Path, new_path: Path, patch_path: Path) -> dict:
    """Create a streaming HVD1 delta patch from old_path to new_path."""
    old_data = old_path.read_bytes()
    new_data = new_path.read_bytes()
    old_len = len(old_data)
    new_len = len(new_data)

    # Index 1: exact ZIP local entry spans for shift-invariant whole-file COPYs.
    # Index 2: content-defined chunks (CDC) so shifted .so/.dex bytes still match.
    old_spans = zip_entry_spans(old_path, old_len)
    entry_index: dict[tuple[bytes, int], int] = {}
    chunk_index: dict[tuple[bytes, int], int] = {}
    mv_old = memoryview(old_data)
    mv_new = memoryview(new_data)

    if old_spans:
        for start, end in old_spans:
            length = end - start
            digest = hashlib.blake2b(mv_old[start:end], digest_size=16).digest()
            entry_index.setdefault((digest, length), start)
            for c_start, c_end in cdc_chunks(old_data, start, end):
                c_len = c_end - c_start
                if c_len >= CDC_MIN:
                    key = (hashlib.blake2b(mv_old[c_start:c_end], digest_size=12).digest(), c_len)
                    chunk_index.setdefault(key, c_start)
    else:
        for c_start, c_end in cdc_chunks(old_data, 0, old_len):
            c_len = c_end - c_start
            if c_len >= CDC_MIN:
                key = (hashlib.blake2b(mv_old[c_start:c_end], digest_size=12).digest(), c_len)
                chunk_index.setdefault(key, c_start)

    # Build raw op list: ('copy', offset, length) or ('insert', start, end)
    ops: list[tuple] = []

    def emit_copy(offset: int, length: int) -> None:
        if length <= 0:
            return
        if ops and ops[-1][0] == OP_COPY and ops[-1][1] + ops[-1][2] == offset:
            ops[-1] = (OP_COPY, ops[-1][1], ops[-1][2] + length)
        else:
            ops.append((OP_COPY, offset, length))

    def emit_insert(start: int, end: int) -> None:
        if end <= start:
            return
        if ops and ops[-1][0] == OP_INSERT and ops[-1][2] == start:
            ops[-1] = (OP_INSERT, ops[-1][1], end)
        else:
            ops.append((OP_INSERT, start, end))

    def diff_range(r_start: int, r_end: int) -> None:
        pos = r_start
        while pos < r_end:
            min_end = pos + CDC_MIN
            if min_end < r_end:
                max_end = min(pos + CDC_MAX, r_end)
                hit = new_data.find(CDC_MARKER, min_end, max_end)
                c_end = (hit + 1) if hit != -1 else max_end
            else:
                c_end = r_end
            c_len = c_end - pos
            old_off = None
            if c_len >= CDC_MIN:
                key = (hashlib.blake2b(mv_new[pos:c_end], digest_size=12).digest(), c_len)
                old_off = chunk_index.get(key)
            if old_off is not None and mv_old[old_off : old_off + c_len] == mv_new[pos:c_end]:
                # Extend match greedily across contiguous bytes.
                matched = c_len
                max_ext = min(r_end - pos, old_len - old_off)
                for step in (4096, 256, 32, 1):
                    while (
                        matched + step <= max_ext
                        and mv_old[old_off + matched : old_off + matched + step]
                        == mv_new[pos + matched : pos + matched + step]
                    ):
                        matched += step
                emit_copy(old_off, matched)
                pos += matched
            else:
                emit_insert(pos, c_end)
                pos = c_end

    new_spans = zip_entry_spans(new_path, new_len)
    if new_spans and old_spans:
        cursor = 0
        for start, end in new_spans:
            if start > cursor:
                diff_range(cursor, start)
            length = end - start
            digest = hashlib.blake2b(mv_new[start:end], digest_size=16).digest()
            old_off = entry_index.get((digest, length))
            if old_off is not None and mv_old[old_off : old_off + length] == mv_new[start:end]:
                emit_copy(old_off, length)
            else:
                diff_range(start, end)
            cursor = end
        if cursor < new_len:
            diff_range(cursor, new_len)
    else:
        diff_range(0, new_len)

    compressor = zlib.compressobj(level=6)
    patch_path.parent.mkdir(parents=True, exist_ok=True)
    with patch_path.open("wb") as out:
        out.write(MAGIC)
        out.write(struct.pack("<I", FLAG_ZLIB))
        for op in ops:
            if op[0] == OP_COPY:
                _, off, length = op
                while length > 0:
                    take = min(length, 0xFFFFFFFF)
                    out.write(compressor.compress(struct.pack("<BQI", OP_COPY, off, take)))
                    off += take
                    length -= take
            else:
                _, start, end = op
                cur = start
                while cur < end:
                    take = min(end - cur, 16 * 1024 * 1024)
                    out.write(compressor.compress(struct.pack("<BI", OP_INSERT, take)))
                    out.write(compressor.compress(new_data[cur : cur + take]))
                    cur += take
        out.write(compressor.compress(struct.pack("<B", OP_EOF)))
        out.write(compressor.flush())

    patch_size = patch_path.stat().st_size
    return {
        "old_size": old_len,
        "new_size": new_len,
        "patch_size": patch_size,
        "ratio": round(patch_size / max(1, new_len), 4),
        "patch_sha256": sha256_file(patch_path),
    }


def apply_hvd1_patch_py(old_path: Path, patch_path: Path, new_path: Path) -> str:
    """Reference Python applier for round-trip verification."""
    with patch_path.open("rb") as pf:
        header = pf.read(8)
        if len(header) != 8 or header[:4] != MAGIC:
            raise ValueError("Invalid HVD1 magic")
        (flags,) = struct.unpack("<I", header[4:8])
        if flags != FLAG_ZLIB:
            raise ValueError(f"Unsupported flags: {flags}")
        raw = zlib.decompress(pf.read())

    pos = 0
    h = hashlib.sha256()
    with old_path.open("rb") as old_f, new_path.open("wb") as out_f:
        while True:
            op = raw[pos]
            pos += 1
            if op == OP_EOF:
                break
            if op == OP_COPY:
                off, length = struct.unpack_from("<QI", raw, pos)
                pos += 12
                old_f.seek(off)
                data = old_f.read(length)
                if len(data) != length:
                    raise ValueError("Truncated copy")
                out_f.write(data)
                h.update(data)
            elif op == OP_INSERT:
                (length,) = struct.unpack_from("<I", raw, pos)
                pos += 4
                data = raw[pos : pos + length]
                pos += length
                if len(data) != length:
                    raise ValueError("Truncated insert")
                out_f.write(data)
                h.update(data)
            else:
                raise ValueError(f"Unknown op: {op}")
    return h.hexdigest()


def cmd_publish(args: argparse.Namespace) -> None:
    apk = Path(args.apk).resolve()
    if not apk.is_file():
        raise SystemExit(f"APK not found: {apk}")

    version = args.version
    build = args.build
    if (not version or not build) and VERSION_FILE.is_file():
        vdata = json.loads(VERSION_FILE.read_text(encoding="utf-8"))["tvl"]
        version = version or vdata["version"]
        build = build or int(vdata["build"])
    if not version or not build:
        raise SystemExit("Specify --version and --build (or ensure VERSION.json exists)")

    abi_dir = RELEASES_DIR / args.abi
    abi_dir.mkdir(parents=True, exist_ok=True)
    archive_name = f"HulTV-{version}-b{build}-{args.abi}.apk"
    archive_path = abi_dir / archive_name
    if apk != archive_path:
        shutil.copy2(apk, archive_path)

    full_sha = sha256_file(archive_path)
    full_size = archive_path.stat().st_size
    host = args.host or detect_lan_ip()
    base_url = f"http://{host}:{args.port}/{args.abi}"

    # Discover archived older APKs for this ABI.
    archived: list[tuple[int, Path]] = []
    pat = re.compile(rf"^HulTV-.+-b(\d+)-{re.escape(args.abi)}\.apk$")
    for p in abi_dir.iterdir():
        m = pat.match(p.name)
        if m:
            b = int(m.group(1))
            if b < build:
                archived.append((b, p))
    archived.sort(key=lambda item: item[0], reverse=True)
    recent_bases = archived[: args.keep]

    patches: dict[str, dict] = {}
    for old_build, old_apk in recent_bases:
        patch_name = f"{old_build}-to-{build}.hvd1"
        patch_path = abi_dir / patch_name
        stats = generate_hvd1_patch(old_apk, archive_path, patch_path)
        patches[str(old_build)] = {
            "base_sha256": sha256_file(old_apk),
            "url": f"{base_url}/{patch_name}",
            "sha256": stats["patch_sha256"],
            "size": stats["patch_size"],
        }
        print(
            f"Patch {old_build} -> {build}: {stats['patch_size'] / 1024:.1f} KB "
            f"({stats['ratio'] * 100:.1f}% of {full_size / (1024 * 1024):.1f} MB)"
        )

    manifest = {
        "abi": args.abi,
        "latest_version": version,
        "latest_build": build,
        "notes": args.notes or "",
        "full": {
            "url": f"{base_url}/{archive_name}",
            "sha256": full_sha,
            "size": full_size,
        },
        "patches": patches,
    }
    manifest_path = abi_dir / "update-manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Manifest written: {manifest_path}")
    print(f"LAN Manifest URL: {base_url}/update-manifest.json")


def cmd_serve(args: argparse.Namespace) -> None:
    RELEASES_DIR.mkdir(parents=True, exist_ok=True)
    lan_ip = detect_lan_ip()
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(RELEASES_DIR))

    class ThreadingServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
        allow_reuse_address = True
        daemon_threads = True

    with ThreadingServer((args.bind, args.port), handler) as httpd:
        print(f"Serving Android delta updates from {RELEASES_DIR}")
        print(f"LAN URL (arm64-v8a):   http://{lan_ip}:{args.port}/arm64-v8a/update-manifest.json")
        print(f"LAN URL (armeabi-v7a): http://{lan_ip}:{args.port}/armeabi-v7a/update-manifest.json")
        try:
            httpd.serve_forever()
        except KeyboardInterrupt:
            print("\nStopped.")


def cmd_diff(args: argparse.Namespace) -> None:
    stats = generate_hvd1_patch(Path(args.old), Path(args.new), Path(args.out))
    print(json.dumps(stats, indent=2))


def main() -> None:
    parser = argparse.ArgumentParser(description="Android TV LAN delta update publisher & server")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_pub = sub.add_parser("publish", help="Archive APK, build delta patches, and write update-manifest.json")
    p_pub.add_argument("apk", help="Path to built APK")
    p_pub.add_argument("--abi", default="arm64-v8a", choices=["arm64-v8a", "armeabi-v7a"])
    p_pub.add_argument("--version", help="App versionName (defaults to VERSION.json)")
    p_pub.add_argument("--build", type=int, help="App versionCode (defaults to VERSION.json)")
    p_pub.add_argument("--host", help="LAN IP/hostname for URLs (auto-detected if omitted)")
    p_pub.add_argument("--port", type=int, default=8787)
    p_pub.add_argument("--keep", type=int, default=5, help="Max previous builds to generate delta patches from")
    p_pub.add_argument("--notes", default="", help="Optional release notes")
    p_pub.set_defaults(func=cmd_publish)

    p_srv = sub.add_parser("serve", help="Start LAN HTTP server for update manifests and patches")
    p_srv.add_argument("--bind", default="0.0.0.0")
    p_srv.add_argument("--port", type=int, default=8787)
    p_srv.set_defaults(func=cmd_serve)

    p_diff = sub.add_parser("diff", help="Generate a standalone HVD1 patch")
    p_diff.add_argument("old")
    p_diff.add_argument("new")
    p_diff.add_argument("out")
    p_diff.set_defaults(func=cmd_diff)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
