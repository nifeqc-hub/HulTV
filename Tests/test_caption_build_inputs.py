"""Catch missing incremental-build dependencies in the Apple Rust phase."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]


class CaptionBuildInputsTest(unittest.TestCase):
    def setUp(self):
        project = (ROOT / "IPTV.xcodeproj/project.pbxproj").read_text()
        phase = project.split("/* Build Rust core */ = {", 1)[1].split("outputPaths =", 1)[0]
        self.inputs = set(re.findall(r'"\$\(PROJECT_DIR\)/([^"]+)"', phase))

    def test_rust_caption_sources_are_inputs(self):
        src = ROOT / "Core/src"
        files = [src / "translation.rs"]
        for folder in ("subtitles", "translation", "requests"):
            files.extend(path for path in (src / folder).rglob("*.rs") if path.name != "tests.rs")
        self.assertEqual({str(path.relative_to(ROOT)) for path in files} - self.inputs, set())

    def test_embedded_caption_resources_are_inputs(self):
        files = set((ROOT / "Speech/vocab").glob("*.inc"))
        files.update(p for p in (ROOT / "Speech").glob("*.hpp") if p.name != "Yamnet.hpp")
        files.update([ROOT / "Speech/Models/gtcrn.bin", ROOT / "Speech/GTCRN-LICENSE.txt"])
        files.update(p for p in (ROOT / "Speech/DeepFilter").rglob("*")
                     if p.is_file() and "target" not in p.parts and p.suffix in
                     (".h", ".rs", ".sh", ".toml", ".lock", ".gz", ".patch", ".txt"))
        for folder in ("subtitles", "translation"):
            files.update(path for path in (ROOT / "Core/src" / folder).rglob("*.json")
                         if path.name != "validation-cases.json")
        self.assertEqual({str(path.relative_to(ROOT)) for path in files} - self.inputs, set())

    def test_declared_core_inputs_exist(self):
        self.assertEqual(sorted(name for name in self.inputs if not (ROOT / name).exists()), [])


if __name__ == "__main__":
    unittest.main()
