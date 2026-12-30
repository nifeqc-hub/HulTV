#!/usr/bin/env python3
"""Read-only NewsQA preflight. Check identity, build inputs and signing lifetime."""
import argparse
import datetime as dt
import hashlib
import json
from pathlib import Path
import plistlib
import subprocess


def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def require(ok, reason):
    if not ok:
        raise SystemExit(reason)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', type=Path)
    parser.add_argument('core', type=Path, help='Rust target output before the Xcode copy')
    parser.add_argument('--minutes', type=int, default=30)
    parser.add_argument('--device', help='paired device identifier; checked locally, not printed')
    args = parser.parse_args()
    require(args.minutes > 0, 'duration must be positive')
    info = plistlib.loads((args.app/'Info.plist').read_bytes())
    name = info['CFBundleIdentifier']
    require(name == 'local.beck.iptvrebuild.remotetests', 'unexpected app identity')
    profile = plistlib.loads(subprocess.check_output(
        ['security', 'cms', '-D', '-i', args.app/'embedded.mobileprovision']))
    expires = profile['ExpirationDate'].replace(tzinfo=dt.timezone.utc)
    require(expires > dt.datetime.now(dt.timezone.utc)+dt.timedelta(minutes=args.minutes),
            'development profile would expire during the planned run')
    if args.device:
        require(args.device in profile['ProvisionedDevices'], 'device absent from profile')
    subprocess.run(['codesign', '--verify', '--strict', args.app], check=True)
    library = args.app.parent/'libiptv_core.a'
    binary = args.app/(info['CFBundleExecutable']+'.debug.dylib')
    if not binary.exists():
        binary = args.app/info['CFBundleExecutable']
    root = Path(__file__).resolve().parents[1]/'Core'
    inputs = [root/'Cargo.toml', root/'Cargo.lock', root/'build.rs']
    inputs += [f for f in (root/'src').rglob('*.rs') if f.name != 'tests.rs']
    changed = [str(f.relative_to(root)) for f in inputs if f.stat().st_mtime_ns > args.core.stat().st_mtime_ns]
    require(not changed, 'newer Rust sources, verify rebuild: '+', '.join(changed))
    expected = sha(args.core)
    require(sha(library) == expected, 'Xcode copy differs from Cargo output')
    require(binary.stat().st_mtime_ns >= args.core.stat().st_mtime_ns, 'executable predates Cargo output')
    print(json.dumps(dict(bundle=name, expires=expires.isoformat(), core=expected, binary=sha(binary))))


if __name__ == '__main__':
    main()
