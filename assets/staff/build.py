#!/usr/bin/env python3
"""Inline the shared Sky Guild components, staff styles and artwork into staff.html."""

import base64
import gzip
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent
SHARED = ROOT.parents[1] / "mockup" / "sky-guild-v2"
TEMPLATE_PATH = ROOT / "template.html"
IMG_DIR = ROOT / "img"
OUT_PATH = ROOT.parent / "staff.html"

PLACEHOLDER_RE = re.compile(r"\{\{ASSET:([a-z0-9_-]+)\}\}")


def main() -> int:
    html = TEMPLATE_PATH.read_text(encoding="utf-8")
    for source in (
        "appearance.js",
        "stamps.js",
        "sky-guild-player.mjs",
        "polish.css",
        "appearance.css",
    ):
        html = html.replace(
            "{{SHARED:" + source + "}}", (SHARED / source).read_text(encoding="utf-8")
        )
    html = html.replace(
        "{{STAFF:crew.css}}", (ROOT / "crew.css").read_text(encoding="utf-8")
    )
    subprocess.run(["npm", "run", "build:world"], cwd=SHARED.parent, check=True)
    script = (SHARED.parent / "dist-world/world.js").read_bytes()
    packed = base64.b64encode(gzip.compress(script, mtime=0)).decode("ascii")
    html = html.replace("{{STAFF:world-bundle}}", packed)
    html = html.replace("{{STAFF:world.js}}", (ROOT / "world.js").read_text(encoding="utf-8"))
    html = html.replace("{{STAFF:world.css}}", (SHARED.parent / "src/world/world.css").read_text(encoding="utf-8"))
    html = html.replace("{{STAFF:story.css}}", (ROOT / "story.css").read_text(encoding="utf-8"))
    used = set()

    def replace(match: re.Match[str]) -> str:
        name = match.group(1)
        img_path = IMG_DIR / f"{name}.webp"
        mime = "image/webp"
        if not img_path.is_file():
            img_path = IMG_DIR / f"{name}.svg"
            mime = "image/svg+xml"
        used.add(name)
        encoded = base64.b64encode(img_path.read_bytes()).decode("ascii")
        return f"data:{mime};base64,{encoded}"

    bundled = PLACEHOLDER_RE.sub(replace, html)
    OUT_PATH.write_text(bundled, encoding="utf-8")
    size_kb = OUT_PATH.stat().st_size / 1024.0
    print(
        f"Built {OUT_PATH.name}: {size_kb:.1f} KB ({len(used)} assets inlined: {', '.join(sorted(used))})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
