#!/usr/bin/env python3
"""Small uinput pointer/keyboard driver for Plasma Wayland verification."""

import argparse
import fcntl
import os
import re
import struct
import subprocess
import sys
import time
from pathlib import Path

UINPUT = "/dev/uinput"
UI_DEV_CREATE = 0x5501
UI_DEV_DESTROY = 0x5502
UI_SET_EVBIT = 0x40045564
UI_SET_KEYBIT = 0x40045565
UI_SET_RELBIT = 0x40045566
EV_SYN = 0
EV_KEY = 1
EV_REL = 2
REL_X = 0
REL_Y = 1
BTN_LEFT = 0x110
BTN_RIGHT = 0x111

KEYS = {
    "esc": 1,
    "1": 2,
    "2": 3,
    "3": 4,
    "4": 5,
    "5": 6,
    "6": 7,
    "7": 8,
    "8": 9,
    "9": 10,
    "0": 11,
    "minus": 12,
    "equal": 13,
    "backspace": 14,
    "tab": 15,
    "q": 16,
    "w": 17,
    "e": 18,
    "r": 19,
    "t": 20,
    "y": 21,
    "u": 22,
    "i": 23,
    "o": 24,
    "p": 25,
    "enter": 28,
    "return": 28,
    "leftctrl": 29,
    "ctrl": 29,
    "a": 30,
    "s": 31,
    "d": 32,
    "f": 33,
    "g": 34,
    "h": 35,
    "j": 36,
    "k": 37,
    "l": 38,
    "leftshift": 42,
    "shift": 42,
    "z": 44,
    "x": 45,
    "c": 46,
    "v": 47,
    "b": 48,
    "n": 49,
    "m": 50,
    "comma": 51,
    "dot": 52,
    "slash": 53,
    "rightshift": 54,
    "leftalt": 56,
    "alt": 56,
    "space": 57,
    "capslock": 58,
    "f1": 59,
    "f2": 60,
    "f3": 61,
    "f4": 62,
    "f5": 63,
    "f6": 64,
    "f7": 65,
    "f8": 66,
    "f9": 67,
    "f10": 68,
    "rightctrl": 97,
    "rightalt": 100,
    "up": 103,
    "left": 105,
    "right": 106,
    "down": 108,
    "home": 102,
    "end": 107,
    "pageup": 104,
    "pagedown": 109,
    "insert": 110,
    "delete": 111,
    "leftmeta": 125,
    "rightmeta": 126,
    "meta": 125,
    "super": 125,
}

CURSOR_RE = re.compile(
    r"^Cursor: \((-?[0-9.]+), (-?[0-9.]+)\)$", re.MULTILINE
)


def repo_root() -> Path:
    return Path(__file__).resolve().parents[3]


def binary() -> str:
    return os.environ.get("SNAPFLOW_VERIFY_BIN") or str(
        repo_root() / "target" / "debug" / "snapflow"
    )


class UInputDevice:
    def __init__(self) -> None:
        self.fd = os.open(UINPUT, os.O_WRONLY | os.O_NONBLOCK)
        fcntl.ioctl(self.fd, UI_SET_EVBIT, EV_KEY)
        fcntl.ioctl(self.fd, UI_SET_EVBIT, EV_REL)
        for code in range(1, 0x300):
            try:
                fcntl.ioctl(self.fd, UI_SET_KEYBIT, code)
            except OSError:
                pass
        fcntl.ioctl(self.fd, UI_SET_RELBIT, REL_X)
        fcntl.ioctl(self.fd, UI_SET_RELBIT, REL_Y)
        name = b"snapflow-verify-input"
        device = name + b"\0" * (80 - len(name))
        device += struct.pack("HHHHI", 0x03, 0x1234, 0x5678, 1, 0)
        device += struct.pack("i" * 256, *([0] * 256))
        os.write(self.fd, device)
        fcntl.ioctl(self.fd, UI_DEV_CREATE)
        time.sleep(0.6)

    def emit(self, event_type: int, code: int, value: int) -> None:
        now = time.time()
        seconds = int(now)
        microseconds = int((now - seconds) * 1_000_000)
        os.write(
            self.fd,
            struct.pack("llHHi", seconds, microseconds, event_type, code, value),
        )

    def sync(self) -> None:
        self.emit(EV_SYN, 0, 0)

    def key_event(self, code: int, value: int) -> None:
        self.emit(EV_KEY, code, value)
        self.sync()

    def tap(self, key: str, hold: float = 0.05) -> None:
        code = lookup_key(key)
        self.key_event(code, 1)
        time.sleep(hold)
        self.key_event(code, 0)
        time.sleep(0.05)

    def combo(self, keys: list[str], hold: float = 0.05) -> None:
        codes = [lookup_key(key) for key in keys]
        for code in codes:
            self.key_event(code, 1)
            time.sleep(hold)
        for code in reversed(codes):
            self.key_event(code, 0)
            time.sleep(hold)

    def move_rel(self, dx: int, dy: int, chunk: int = 8, pause: float = 0.015) -> None:
        steps = max(
            1,
            (max(abs(dx), abs(dy)) + chunk - 1) // chunk,
        )
        for index in range(steps):
            step_x = round(dx * (index + 1) / steps - dx * index / steps)
            step_y = round(dy * (index + 1) / steps - dy * index / steps)
            if step_x:
                self.emit(EV_REL, REL_X, step_x)
            if step_y:
                self.emit(EV_REL, REL_Y, step_y)
            self.sync()
            time.sleep(pause)

    def button(self, button: int, value: int) -> None:
        self.key_event(button, value)

    def close(self) -> None:
        try:
            fcntl.ioctl(self.fd, UI_DEV_DESTROY)
        finally:
            os.close(self.fd)


def lookup_key(name: str) -> int:
    key = name.strip().lower()
    if key in KEYS:
        return KEYS[key]
    if len(key) == 1 and key in KEYS:
        return KEYS[key]
    raise SystemExit(f"unknown key: {name}")


def cursor_pos() -> tuple[float, float]:
    output = subprocess.check_output(
        [binary(), "capture-frame", "--list"],
        text=True,
        timeout=15,
    )
    match = CURSOR_RE.search(output)
    if not match:
        raise RuntimeError(f"could not parse cursor from capture-frame --list:\n{output}")
    return float(match.group(1)), float(match.group(2))


def move_to(device: UInputDevice, x: float, y: float, timeout: float = 15.0) -> None:
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        current_x, current_y = cursor_pos()
        last = (current_x, current_y)
        dx = x - current_x
        dy = y - current_y
        if abs(dx) <= 0.8 and abs(dy) <= 0.8:
            return
        step_x = max(-180, min(180, dx * 0.65))
        step_y = max(-180, min(180, dy * 0.65))
        if dx and round(step_x) == 0:
            step_x = 1 if dx > 0 else -1
        if dy and round(step_y) == 0:
            step_y = 1 if dy > 0 else -1
        device.move_rel(round(step_x), round(step_y))
        time.sleep(0.03)
    raise RuntimeError(f"could not reach cursor target {(x, y)}; last cursor {last}")


def click_at(device: UInputDevice, x: float, y: float, button: str) -> None:
    move_to(device, x, y)
    code = BTN_RIGHT if button == "right" else BTN_LEFT
    device.button(code, 1)
    time.sleep(0.08)
    device.button(code, 0)
    time.sleep(0.2)


def drag(device: UInputDevice, x1: float, y1: float, x2: float, y2: float) -> None:
    move_to(device, x1, y1)
    device.button(BTN_LEFT, 1)
    try:
        time.sleep(0.08)
        move_to(device, x2, y2)
        time.sleep(0.08)
    finally:
        device.button(BTN_LEFT, 0)
    time.sleep(0.2)


def main() -> int:
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="command", required=True)

    move = subparsers.add_parser("move")
    move.add_argument("x", type=float)
    move.add_argument("y", type=float)

    click = subparsers.add_parser("click")
    click.add_argument("x", type=float)
    click.add_argument("y", type=float)
    click.add_argument("--button", choices=["left", "right"], default="left")

    drag_parser = subparsers.add_parser("drag")
    drag_parser.add_argument("x1", type=float)
    drag_parser.add_argument("y1", type=float)
    drag_parser.add_argument("x2", type=float)
    drag_parser.add_argument("y2", type=float)

    key = subparsers.add_parser("key")
    key.add_argument("name")

    combo = subparsers.add_parser("combo")
    combo.add_argument("keys", help="comma or plus separated, e.g. alt+shift+s")

    args = parser.parse_args()
    device = UInputDevice()
    try:
        if args.command == "move":
            move_to(device, args.x, args.y)
        elif args.command == "click":
            click_at(device, args.x, args.y, args.button)
        elif args.command == "drag":
            drag(device, args.x1, args.y1, args.x2, args.y2)
        elif args.command == "key":
            device.tap(args.name)
        elif args.command == "combo":
            normalized = args.keys.replace(",", "+")
            names = [part for part in normalized.split("+") if part]
            device.combo(names)
        cursor_x, cursor_y = cursor_pos()
        print(f"cursor=({cursor_x:.1f}, {cursor_y:.1f})")
    finally:
        device.close()
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"uinput error: {error}", file=sys.stderr)
        raise SystemExit(1)
