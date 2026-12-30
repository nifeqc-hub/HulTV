import hashlib
import json
from pathlib import Path
import shutil
import contextlib
import io
import tempfile
import unittest

from PIL import Image, UnidentifiedImageError

import build


class CommunityTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.source = self.root / "Community"
        self.source.mkdir()
        (self.source / "package.yaml").write_text("id: test\nname: Test\n")
        category = self.source / "categories/sport"
        category.mkdir(parents=True)
        (category / "category.yaml").write_text("id: sport\npath: [Sport]\n")
        (self.source / "programmes/news").mkdir(parents=True)
        self.cup = self.source / "programmes/sports/cup"
        self.cup.mkdir(parents=True)
        self.definition = self.cup / "programme.yaml"
        self.definition.write_text("id: cup\nname: Cup\ncategory: sport\ntests: {match: [Cup], reject: [Cupcake]}\n")

    def run_build(self, name="out"):
        target = self.root / name
        with contextlib.redirect_stdout(io.StringIO()):
            build.build(self.source, target)
        return json.loads((target / "programmes.json").read_text())

    def test_move_is_stable(self):
        before = self.run_build()
        self.cup.rename(self.source / "programmes/news/cup")
        self.assertEqual(before, self.run_build("moved"))

    def test_duplicate_identity(self):
        shutil.copytree(self.cup, self.source / "programmes/news/cup")
        with self.assertRaisesRegex(ValueError, "duplicate ID"):
            self.run_build()

    def test_match_regression(self):
        self.definition.write_text(self.definition.read_text().replace("[Cupcake]", "[Cup]"))
        with self.assertRaisesRegex(ValueError, "cup/programme.yaml.*expected match=false"):
            self.run_build()

    def test_duplicate_key(self):
        with self.definition.open("a") as f:
            f.write("name: Surprise\n")
        with self.assertRaisesRegex(ValueError, "duplicate YAML key"):
            self.run_build()

    def test_no_attribution(self):
        (self.cup / "cover.jpg").write_bytes(b"missing credit")
        with self.assertRaisesRegex(ValueError, "artwork.yaml"):
            self.run_build()

    def test_artwork(self):
        (self.cup / "artwork.yaml").write_text(
            "cover: {author: test, source: synthetic, license: test, ai: false}\n")
        jpg = self.cup / "cover.jpg"
        jpg.write_bytes(b"invalid")
        with self.assertRaises(UnidentifiedImageError):
            self.run_build("invalid")
        Image.new("RGB", (800, 450)).save(jpg)
        pack = self.run_build()
        programme = next(entry for entry in pack["programmes"] if entry["id"] == "cup")
        for size, width in [("preview", 640), ("full", 800)]:
            key = programme["cover"][size]
            path = self.root / "out/assets" / (key + ".jpg")
            self.assertEqual(key, hashlib.sha256(path.read_bytes()).hexdigest())
            with Image.open(path) as image:
                self.assertEqual(image.width, width)
        self.assertNotIn("LocalArtwork", str(pack))


if __name__ == "__main__":
    unittest.main()
