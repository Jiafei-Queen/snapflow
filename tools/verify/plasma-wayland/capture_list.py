#!/usr/bin/env python3
"""Parse `snapflow capture-frame --list` text output into JSON."""

import json
import re
import sys

CURSOR_RE = re.compile(r"^Cursor: \((-?[0-9.]+), (-?[0-9.]+)\)$")
DISPLAY_RE = re.compile(
    r"^Display (\d+)(?: \[([^\]]*)\])?(?: \(primary\))?: "
    r"logical \((-?[0-9.]+), (-?[0-9.]+)\) "
    r"([0-9.]+)×([0-9.]+), physical (.*), scale ([0-9.]+)$"
)


def main() -> int:
    text = sys.stdin.read()
    cursor = None
    displays = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        cursor_match = CURSOR_RE.match(line)
        if cursor_match:
            cursor = [float(cursor_match.group(1)), float(cursor_match.group(2))]
            continue
        display_match = DISPLAY_RE.match(line)
        if display_match:
            displays.append(
                {
                    "id": int(display_match.group(1)),
                    "name": display_match.group(2),
                    "logical": {
                        "x": float(display_match.group(3)),
                        "y": float(display_match.group(4)),
                        "width": float(display_match.group(5)),
                        "height": float(display_match.group(6)),
                    },
                    "physical_text": display_match.group(7),
                    "scale": float(display_match.group(8)),
                }
            )
            continue
        raise SystemExit(f"unrecognized capture-frame --list line: {line}")
    json.dump({"cursor": cursor, "displays": displays}, sys.stdout, ensure_ascii=False)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
