# /// script
# requires-python = ">=3.12"
# dependencies = ["numpy==2.5.5", "pillow==13.0.0", "scipy==1.18.1"]
# ///
"""Run uv run build_sprites.py PATH_TO_ORIGINAL_JPEGS to rebuild the four atlases."""

from pathlib import Path
import argparse
import numpy as np
from PIL import Image
from scipy import ndimage as nd

SOURCES = {
    "coordinator": "sky_guild_coordinator_bluebird_spritesheet_v3_1797516676738.jpg",
    "fixer": "fixer_finch_sheet_v2_1797516565733.jpg",
    "checker": "checker_owl_sheet_v2_1797516588635.jpg",
    "builder": "builder_sparrow_sheet_1797516536427.jpg",
}
SIZE = 256


def key(cell):
    rgb = np.array(cell, dtype=np.float32)
    r, g, b = rgb.transpose(2, 0, 1)
    # Both red and blue must exceed green. Keep scarlet, brass and sky blue.
    chroma = np.minimum(r, b) - g
    border = np.zeros(chroma.shape, bool)
    border[[0, -1], :] = True
    border[:, [0, -1]] = True
    # Include isolated holes between legs or under a tool only for near-pure key.
    seeds = (border & (chroma > 60)) | (chroma > 205)
    outside = nd.binary_propagation(seeds, mask=chroma > 22)
    alpha = np.where(outside, np.clip((155 - chroma) / 126, 0, 1), 1)
    # Eliminate isolated JPEG noise, retaining detached hand-painted accents.
    labels, _ = nd.label(alpha > 0.15)
    alpha[np.bincount(labels.ravel())[labels] < 9] = 0
    edge = (nd.binary_dilation(alpha == 0, iterations=4) | (alpha < 1)) & (alpha > 0)
    spill = edge & ((r + b) / 2 > g)
    common = np.maximum(0, np.minimum(r, b) - g)
    # Preserve the dominant channel's original hue at the edge.
    for channel in [r, b]:
        channel[spill] -= common[spill]
    return Image.fromarray(np.dstack([rgb, alpha * 255]).astype("uint8"))


def build(source, target):
    image = Image.open(source).convert("RGB")
    if image.size != (1024, 1024):
        raise ValueError(f"{source}: expected a 4×4 grid of 256px cells")
    sheet = Image.new("RGBA", image.size)
    for i in range(16):
        x, y = i % 4 * SIZE, i // 4 * SIZE
        frame = key(image.crop((x, y, x + SIZE, y + SIZE)))
        bounds = frame.getchannel("A").point(lambda a: 255 if a > 32 else 0).getbbox()
        if not bounds:
            raise ValueError(f"Empty frame {i} in {source}")
        sprite = frame.crop(bounds)
        sprite.thumbnail((248, 248), Image.Resampling.LANCZOS)
        sheet.paste(
            sprite, (x + (SIZE - sprite.width) // 2, y + SIZE - 4 - sprite.height)
        )
    sheet.save(target, lossless=True, method=4)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path)
    dest = Path(__file__).parent / "assets" / "sprites"
    dest.mkdir(exist_ok=True)
    args = parser.parse_args()
    for role, name in SOURCES.items():
        build(args.sources / name, dest / f"{role}-sheet.webp")
