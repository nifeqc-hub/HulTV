from pathlib import Path
import argparse, plistlib, shutil, subprocess, sys

parser=argparse.ArgumentParser(description="Prepare an isolated tvOS cold-start project. Does not install.")
parser.add_argument("output",type=Path)
parser.add_argument("products",type=Path,help="Original Debug-appletvos products")
args=parser.parse_args()
root=Path(__file__).resolve().parents[2]
d=args.output.resolve()
d.mkdir(parents=True,exist_ok=False)
for name in ("libiptv_core.a","libspeech.a","libtve_owned_core.a","TVEngineKit.o","TVERustBuffer.o"):
    shutil.copyfile(args.products/name,d/name)
subprocess.run([sys.executable,str(root/'Tests/Apple/stage_capacity.py'),str(d),
                'local.beck.capacityd6','--recovery'],check=True)
(d/'project/Speech').symlink_to(root/'Speech',target_is_directory=True)
media=subprocess.check_output(['ffmpeg','-loglevel','error','-f','lavfi','-i','testsrc2=size=448x252:rate=25',
    '-f','lavfi','-i','anullsrc=r=48000:cl=stereo','-t','6','-c:v','libx264','-b:v','520k',
    '-preset','veryfast','-g','25','-bf','0','-c:a','aac','-ac','2','-f','mpegts','pipe:1'])
subprocess.run(['openssl','enc','-aes-128-cbc','-K','0'*32,'-iv','0'*32,'-out',str(d/'media.bin')],
               input=media,check=True)
assert (d/'media.bin').stat().st_size>300000
a=d/'project/Apple'
for name in ['App/IPTVApp.swift','App/LiveView.swift','Library/LibraryModel.swift']:
    shutil.copyfile(root/'Apple'/name,a/name)
p=a/'App/IPTVApp.swift'
s=p.read_text().replace('struct IPTVApp: App {','struct IPTVApp: App {\n    init() { _ = ColdLoopback.service }')
p.write_text(s+'\n'+(root/'Tests/Apple/ColdLoopback.swift').read_text())
p=a/'App/LiveView.swift'
s=p.read_text().replace('            #if DEBUG && targetEnvironment(simulator)\n            if ProcessInfo.processInfo.arguments.contains("--verify-foreground"),','''            if Bundle.main.bundleIdentifier == "local.beck.capacityd6", let channel = model.channels.first {
                started = true
                model.select(channel)
                return
            }
            #if DEBUG && targetEnvironment(simulator)
            if ProcessInfo.processInfo.arguments.contains("--verify-foreground"),''').replace('                    coldStart = false\n                }','''                    TVEFlightRecorder.shared.record("FIXTURE", "coverRemoved")
                    coldStart = false
                }''')
assert 'capacityd6' in s and 'coverRemoved' in s
p.write_text(s)
p=a/'Library/LibraryModel.swift'
s=p.read_text().replace('#if DEBUG && targetEnvironment(simulator)', '#if DEBUG',2).replace('let fixture = ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"]','let fixture: String? = ColdLoopback.fixture')
assert 'ColdLoopback' in s
p.write_text(s)
p=a/'Info.plist'
v=plistlib.loads(p.read_bytes());v['CFBundleDisplayName']='TVE Cold Test'
p.write_bytes(plistlib.dumps(v))
(a/'build-core.sh').write_text('''#!/bin/bash
set -eu
mkdir -p "$BUILT_PRODUCTS_DIR" "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH"
cp "$PROJECT_DIR/../libiptv_core.a" "$PROJECT_DIR/../libspeech.a" "$BUILT_PRODUCTS_DIR/"
cp "$PROJECT_DIR/../media.bin" "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/cold.bin"
''')
