"""Stage a separate tvOS test target under an empty local build directory."""
import plistlib
import re
import shutil
import subprocess
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[2]
output = Path(sys.argv[1]).resolve()
identifier = sys.argv[2]
if not re.fullmatch(r'[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+', identifier):
    raise SystemExit('Supply an independent test bundle identifier')
recovery = sys.argv[3:] == ['--recovery']
project = output / 'project'
project.mkdir(parents=True, exist_ok=False)
if not recovery:
    subprocess.run([sys.executable, str(root / 'Tests/Fixtures/capacity.py'), str(output / 'fixture')], check=True)
for name in ['Core', 'Rules', 'Vendor']:
    (project / name).symlink_to(root / name, target_is_directory=True)
for name in ['Apple', 'IPTV.xcodeproj']:
    shutil.copytree(root / name, project / name)

app = project / 'Apple/App/IPTVApp.swift'
text = app.read_text()
probe = (root / 'Tests/Apple' / ('RecoveryProbe.swift' if recovery else 'CapacityProbe.swift')).read_text()
app.write_text(text[:text.index('@main')] + probe + text[text.index('// SwiftUI reads'):])
pbx = project / 'IPTV.xcodeproj/project.pbxproj'
text = pbx.read_text()
if identifier.casefold() in text.casefold():
    raise SystemExit('Choose an unused app identifier')
for before, after in [
        (', D4000000000000000000000C);', ');'),
        ('dependencies = (D40000000000000000000013)', 'dependencies = ()'),
        ('"local.beck.iptvrebuild"', f'"{identifier}"'),
        ('com.apple.ApplicationGroups.iOS = { enabled = 1;', 'com.apple.ApplicationGroups.iOS = { enabled = 0;')]:
    if before not in text:
        raise SystemExit('Project layout changed, review isolation before building')
    text = text.replace(before, after)
pbx.write_text(text)
info = project / 'Apple/Info.plist'
values = plistlib.loads(info.read_bytes())
values.pop('CFBundleURLTypes', None)
values['CFBundleDisplayName'] = 'Recovery Test' if recovery else 'D6 Test'
info.write_bytes(plistlib.dumps(values))
if not recovery:
    with (project / 'Apple/build-core.sh').open('a') as out:
        out.write('\nditto "$PROJECT_DIR/../fixture" "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/fixture"\n')
