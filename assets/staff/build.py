#!/usr/bin/env python3
"""Bundle assets/staff/template.html + assets/staff/img/*.webp into self-contained assets/staff.html."""

import base64
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent
TEMPLATE_PATH = ROOT / "template.html"
IMG_DIR = ROOT / "img"
OUT_PATH = ROOT.parent / "staff.html"

PLACEHOLDER_RE = re.compile(r"\{\{ASSET:([a-z0-9_-]+)\}\}")


def main() -> int:
    html = TEMPLATE_PATH.read_text(encoding="utf-8")
    used = set()

    def replace(match: re.Match[str]) -> str:
        name = match.group(1)
        img_path = IMG_DIR / f"{name}.webp"
        if not img_path.is_file():
            raise FileNotFoundError(f"Missing WebP asset: {img_path}")
        used.add(name)
        encoded = base64.b64encode(img_path.read_bytes()).decode("ascii")
        return f"data:image/webp;base64,{encoded}"

    bundled = PLACEHOLDER_RE.sub(replace, html)
    OUT_PATH.write_text(bundled, encoding="utf-8")
    size_kb = OUT_PATH.stat().st_size / 1024.0
    print(f"Built {OUT_PATH.name}: {size_kb:.1f} KB ({len(used)} assets inlined: {', '.join(sorted(used))})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
