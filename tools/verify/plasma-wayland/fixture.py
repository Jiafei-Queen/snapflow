#!/usr/bin/env python3
"""Display fixed high-contrast text for OCR verification."""

import argparse
import tkinter as tk
from tkinter import font

TITLE = "SnapFlow Verification Fixture"
LINES = [
    "SnapFlow OCR Test 2027",
    "Hello, world! 你好世界",
    "Second line 1234567890",
]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--geometry", default="980x360+140+120")
    parser.add_argument("--title", default=TITLE)
    args = parser.parse_args()

    root = tk.Tk()
    root.title(args.title)
    root.configure(bg="white")
    root.geometry(args.geometry)
    root.resizable(False, False)
    title_font = font.Font(family="DejaVu Sans", size=34, weight="bold")
    cjk_font = font.Font(family="Noto Sans CJK SC", size=30)
    body_font = font.Font(family="DejaVu Sans", size=26)
    tk.Label(root, text=LINES[0], font=title_font, fg="black", bg="white").pack(
        pady=(28, 8)
    )
    tk.Label(root, text=LINES[1], font=cjk_font, fg="black", bg="white").pack(pady=8)
    tk.Label(root, text=LINES[2], font=body_font, fg="black", bg="white").pack(pady=8)
    root.mainloop()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
