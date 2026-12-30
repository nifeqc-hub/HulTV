"""Stage only verified local preview artwork. Never ship it in release or CI."""
import hashlib
import json
import os
from pathlib import Path
import re


def stage(rules, destination, preview):
    local = rules / "LocalArtwork"
    wanted = {}
    if preview and local.is_dir():
        for name, entry in json.loads((rules / "local-artwork.json").read_text()).items():
            if not re.fullmatch(r"[a-zA-Z0-9]+", name):
                raise ValueError("Invalid artwork key")
            source = local / (name + ".jpg")
            if not source.is_file():
                continue
            data = source.read_bytes()
            digest = hashlib.sha256(data).hexdigest()
            if digest != entry["sha256"]:
                raise ValueError(f"Programme artwork digest mismatch for {name}")
            wanted[digest + ".jpg"] = data
    # Also remove superseded images after changing the manifest or build mode.
    if destination.is_dir():
        for path in destination.glob("*.jpg"):
            if path.name not in wanted and re.fullmatch(r"[0-9a-f]{64}\.jpg", path.name):
                path.unlink()
    if wanted:
        destination.mkdir(parents=True, exist_ok=True)
        for filename, data in wanted.items():
            path = destination / filename
            if not path.exists() or path.read_bytes() != data:
                path.write_bytes(data)


if __name__ == "__main__":
    env = os.environ
    stage(Path(env["PROJECT_DIR"]) / "Rules",
          Path(env["TARGET_BUILD_DIR"]) / env["UNLOCALIZED_RESOURCES_FOLDER_PATH"] / "ProgrammeArt",
          env["CONFIGURATION"] == "Debug" and env.get("ACTION") == "build"
          and not env.get("CI") and not env.get("CI_WORKFLOW"))
