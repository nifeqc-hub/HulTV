#!/usr/bin/env python3
"""TVL & TVE version manager.

Usage:
  python3 scripts/version.py show
  python3 scripts/version.py sync
  python3 scripts/version.py check
  python3 scripts/version.py bump tvl patch|minor|major|build
  python3 scripts/version.py bump tve patch|minor|major|build
"""

from __future__ import annotations

import datetime
import hashlib
import json
import plistlib
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION_FILE = ROOT / "VERSION.json"
APPLE_PLIST = ROOT / "Apple/Info.plist"
SHELF_PLIST = ROOT / "Apple/TopShelf/Info.plist"
ANDROID_MANIFEST = ROOT / "Android/AndroidManifest.xml"
ANDROID_GRADLE = ROOT / "Android/build.gradle.kts"
CORE_CARGO = ROOT / "Core/Cargo.toml"
CORE_LOCK = ROOT / "Core/Cargo.lock"

def stage_engine_metadata(tve: dict, platform: str, destination: Path, android_abi: str = "arm64-v8a") -> str:
    if platform == "android":
        kit = ROOT / "Vendor/TVEngine/TVEngineAndroid"
        if android_abi not in ("arm64-v8a", "armeabi-v7a"):
            raise SystemExit(f"Unsupported TVEngine Android ABI: {android_abi}")
        binary = kit / "jniLibs" / android_abi / "libtve_owned_core.so"
        bindings = kit / "kotlin/tve/rust/v0/tve_owned_core.kt"
    elif platform in ("appletvos", "appletvsimulator"):
        kit = ROOT / "Vendor/TVEngine/TVEngineKit"
        variant = "tvos-arm64" if platform == "appletvos" else "tvos-arm64-simulator"
        binary = kit / "Vendor/TVERustCore.xcframework" / variant / "libtve_owned_core.a"
        bindings = kit / "App/Core/TVERustCore.swift"
    else:
        raise SystemExit(f"Unsupported TVEngine platform: {platform}")
    contract = re.search(r"\bbindings_contract_version\s*=\s*(\d+)", bindings.read_text())
    if contract is None or int(contract[1]) != tve["contract_version"]:
        raise SystemExit(f"TVEngine bindings contract does not match VERSION.json for {platform}")
    digest = hashlib.sha256()
    with binary.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    label = f"{tve['version']} ({tve['build']})"
    manifest = {
        "label": label, "platform": platform, "contract_version": tve["contract_version"],
        "artifact_sha256": digest.hexdigest(),
    }
    if tve.get("source_revision"):
        manifest["source_revision"] = tve["source_revision"]
    destination.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return label


def load_versions():
    return json.loads(VERSION_FILE.read_text(encoding="utf-8"))


def save_versions(data):
    VERSION_FILE.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def bump_semver(version: str, part: str) -> str:
    major, minor, patch = (int(x) for x in version.split("."))
    if part == "major":
        return f"{major + 1}.0.0"
    if part == "minor":
        return f"{major}.{minor + 1}.0"
    if part in ("patch", "build"):
        return f"{major}.{minor}.{patch + 1}"
    raise SystemExit(f"Unsupported bump part: {part}")


def sync_plist(path: Path, version: str, build: int, tve_version: str | None = None):
    with path.open("rb") as f:
        data = plistlib.load(f)
    data["CFBundleShortVersionString"] = version
    data["CFBundleVersion"] = str(build)
    if tve_version is not None:
        data["TVEngineVersion"] = tve_version
    with path.open("wb") as f:
        plistlib.dump(data, f, sort_keys=False)


def sync_all(data):
    tvl = data["tvl"]
    tve = data["tve"]
    version = tvl["version"]
    build = int(tvl["build"])
    tve_label = f"{tve['version']} ({tve['build']})"

    sync_plist(APPLE_PLIST, version, build, tve_version=tve_label)
    sync_plist(SHELF_PLIST, version, build)

    manifest = ANDROID_MANIFEST.read_text(encoding="utf-8")
    manifest = re.sub(r'android:versionCode="\d+"', f'android:versionCode="{build}"', manifest, count=1)
    manifest = re.sub(r'android:versionName="[^"]+"', f'android:versionName="{version}"', manifest, count=1)
    ANDROID_MANIFEST.write_text(manifest, encoding="utf-8")

    gradle = ANDROID_GRADLE.read_text(encoding="utf-8")
    gradle = re.sub(r'(?m)^(\s*versionCode = )\d+$', rf'\g<1>{build}', gradle, count=1)
    gradle = re.sub(r'(?m)^(\s*versionName = )"[^"]+"$', rf'\g<1>"{version}"', gradle, count=1)
    ANDROID_GRADLE.write_text(gradle, encoding="utf-8")

    cargo = CORE_CARGO.read_text(encoding="utf-8")
    cargo = re.sub(r'(?m)^version = "[^"]+"', f'version = "{version}"', cargo, count=1)
    CORE_CARGO.write_text(cargo, encoding="utf-8")

    lock = CORE_LOCK.read_text(encoding="utf-8")
    lock = re.sub(
        r'(name = "iptv-core"\nversion = )"[^"]+"',
        rf'\g<1>"{version}"',
        lock,
        count=1,
    )
    CORE_LOCK.write_text(lock, encoding="utf-8")


def check_all(data) -> list[str]:
    errors = []
    tvl = data["tvl"]
    tve = data["tve"]
    version = tvl["version"]
    build = str(tvl["build"])
    tve_label = f"{tve['version']} ({tve['build']})"

    for path, expect_tve in [(APPLE_PLIST, tve_label), (SHELF_PLIST, None)]:
        with path.open("rb") as f:
            plist = plistlib.load(f)
        if plist.get("CFBundleShortVersionString") != version:
            errors.append(f"{path.relative_to(ROOT)}: CFBundleShortVersionString={plist.get('CFBundleShortVersionString')} != {version}")
        if plist.get("CFBundleVersion") != build:
            errors.append(f"{path.relative_to(ROOT)}: CFBundleVersion={plist.get('CFBundleVersion')} != {build}")
        if expect_tve is not None and plist.get("TVEngineVersion") != expect_tve:
            errors.append(f"{path.relative_to(ROOT)}: TVEngineVersion={plist.get('TVEngineVersion')} != {expect_tve}")

    manifest = ANDROID_MANIFEST.read_text(encoding="utf-8")
    if f'android:versionCode="{build}"' not in manifest:
        errors.append(f"Android/AndroidManifest.xml: versionCode != {build}")
    if f'android:versionName="{version}"' not in manifest:
        errors.append(f"Android/AndroidManifest.xml: versionName != {version}")

    gradle = ANDROID_GRADLE.read_text(encoding="utf-8")
    if not re.search(rf'(?m)^\s*versionCode = {build}$', gradle):
        errors.append(f"Android/build.gradle.kts: versionCode != {build}")
    if not re.search(rf'(?m)^\s*versionName = "{re.escape(version)}"$', gradle):
        errors.append(f"Android/build.gradle.kts: versionName != {version}")

    cargo = CORE_CARGO.read_text(encoding="utf-8")
    if not re.search(rf'(?m)^version = "{re.escape(version)}"$', cargo):
        errors.append(f"Core/Cargo.toml: version != {version}")

    lock = CORE_LOCK.read_text(encoding="utf-8")
    if not re.search(rf'name = "iptv-core"\nversion = "{re.escape(version)}"', lock):
        errors.append(f"Core/Cargo.lock: iptv-core version != {version}")

    return errors


def main():
    args = sys.argv[1:]
    cmd = args[0] if args else "show"
    data = load_versions()

    if cmd == "show":
        tvl, tve = data["tvl"], data["tve"]
        print(f"TVL {tvl['version']} ({tvl['build']})  updated {tvl['updated']}")
        print(f"TVE {tve['version']} ({tve['build']})  contract v{tve['contract_version']}  updated {tve['updated']}")
    elif cmd == "sync":
        sync_all(data)
        print("Synced VERSION.json -> Apple, Shelf, Android, Core.")
    elif cmd == "check":
        errors = check_all(data)
        if errors:
            for e in errors:
                print("MISMATCH:", e, file=sys.stderr)
            raise SystemExit(1)
        print("OK: All TVL & TVE version references match VERSION.json.")
    elif cmd == "engine-metadata" and len(args) in (3, 4):
        print(stage_engine_metadata(data["tve"], args[1], Path(args[2]), *args[3:]))
    elif cmd == "bump" and len(args) == 3:
        project, part = args[1], args[2]
        if project not in ("tvl", "tve"):
            raise SystemExit("Project must be 'tvl' or 'tve'")
        entry = data[project]
        entry["version"] = bump_semver(entry["version"], part)
        entry["build"] = int(entry["build"]) + 1
        entry["updated"] = datetime.date.today().isoformat()
        save_versions(data)
        sync_all(data)
        print(f"Bumped {project.upper()} -> {entry['version']} ({entry['build']}) and synced.")
    else:
        print(__doc__.strip(), file=sys.stderr)
        raise SystemExit(2)


if __name__ == "__main__":
    main()
