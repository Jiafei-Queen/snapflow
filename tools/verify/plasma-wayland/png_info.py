#!/usr/bin/env python3
"""Validate a captured RGBA PNG and print basic metadata as JSON."""

import json
import sys


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit("usage: png_info.py <path>")
    try:
        from PIL import Image
    except ImportError as error:
        raise SystemExit(f"Pillow not available: {error}")
    path = sys.argv[1]
    with Image.open(path) as image:
        rgba = image.convert("RGBA")
        width, height = rgba.size
        alpha = rgba.getchannel("A")
        minimum, maximum = alpha.getextrema()
    json.dump(
        {
            "width": width,
            "height": height,
            "alpha_min": minimum,
            "alpha_max": maximum,
        },
        sys.stdout,
    )
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
