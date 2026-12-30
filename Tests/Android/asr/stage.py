"""Verify the pinned A8 inputs and extract only the ARM64 and INT8 files used."""
from hashlib import sha256
from pathlib import Path
from shutil import copyfileobj
import argparse
import subprocess
import tarfile
import zipfile

def digest(path):
    h = sha256()
    with path.open('rb') as f:
        for block in iter(lambda: f.read(1<<20), b''):
            h.update(block)
    return h.hexdigest()

def main():
    p = argparse.ArgumentParser()
    p.add_argument('root', type=Path)
    p.add_argument('--fetch', action='store_true')
    p.add_argument('--zip-only', action='store_true')
    p.add_argument('--verify-only', action='store_true')
    args = p.parse_args()
    base = args.root.resolve()
    for line in Path(__file__).with_name('inputs.tsv').read_text().splitlines():
        expected, name, url = line.split('\t')
        if args.zip_only and name not in ('api.tar.bz2', 'zip.tar.bz2', 'c-api.h'):
            continue
        dest = (base/name).resolve()
        dest.relative_to(base)
        if not dest.exists() and args.fetch:
            dest.parent.mkdir(parents=True, exist_ok=True)
            part = dest.with_suffix(dest.suffix+'.part')
            subprocess.run(['curl','-fLSs','--proto','=https','--retry','2','-C','-',
                            '--output',str(part),url], check=True)
            if digest(part) != expected:
                raise ValueError(f'Unexpected content for {name}')
            part.rename(dest)
        if digest(dest) != expected:
            raise ValueError(f'Unexpected content for {name}')
    if args.verify_only:
        return
    for d in ['zip','assets/zip']:
        (base/d).mkdir(exist_ok=True, parents=True)
    if not args.zip_only:
        (base/'moon').mkdir(exist_ok=True)
        with zipfile.ZipFile(base/'moon.aar') as aar:
            for name in ['libmoonshine.so','libonnxruntime.so']:
                (base/'moon'/name).write_bytes(aar.read('jni/arm64-v8a/'+name))
    for archive, paths in [
        ('api.tar.bz2',{'jniLibs/arm64-v8a/'+name:'zip/'+name for name in
                       ['libonnxruntime.so','libsherpa-onnx-c-api.so']}),
        ('zip.tar.bz2',{'sherpa-onnx-streaming-zipformer-small-bilingual-zh-en-2023-02-16/'+name:
                        'assets/zip/'+Path(name).name for name in ['tokens.txt']+
                        ['64/'+part+'-epoch-99-avg-1.int8.onnx' for part in ['encoder','decoder','joiner']]})]:
        with tarfile.open(base/archive,'r|bz2',bufsize=1<<20) as package:
            for member in package:
                location = member.name.removeprefix('./')
                if location not in paths or not member.isfile():
                    continue
                with package.extractfile(member) as src, (base/paths.pop(location)).open('wb') as dst:
                    copyfileobj(src, dst)
                if not paths:
                    break
        if paths:
            raise ValueError(f'Missing files: {list(paths)}')

if __name__ == '__main__':
    main()
