#!/usr/bin/env python3
"""Parse org.freedesktop.Notifications.Notify method calls from dbus-monitor output."""

import ast
import json
import sys


def decode_string(text):
    idx = text.find("string ")
    if idx < 0:
        return None
    literal = text[idx + len("string ") :].strip()
    try:
        return ast.literal_eval(literal)
    except (ValueError, SyntaxError):
        return literal.strip('"')


def parse_blocks(text):
    blocks = []
    current = None
    for line in text.splitlines():
        if line.startswith(("method call ", "method return ", "signal ", "error ")):
            if current is not None:
                blocks.append(current)
            if line.startswith("method call ") and "member=Notify" in line:
                current = []
            else:
                current = None
        elif current is not None:
            current.append(line)
    if current is not None:
        blocks.append(current)
    return blocks


def parse_block(lines):
    top_strings = []
    replaces_id = 0
    expire_timeout = -1
    actions = []
    hints = {}
    array_kind = None
    array_index = 0
    current_hint = None
    for line in lines:
        indent = len(line) - len(line.lstrip(" "))
        stripped = line.strip()
        if indent == 3:
            if stripped.startswith("string "):
                top_strings.append(decode_string(stripped))
                array_kind = None
            elif stripped.startswith("uint32 "):
                replaces_id = int(stripped.split()[1])
                array_kind = None
            elif stripped.startswith("int32 "):
                expire_timeout = int(stripped.split()[1])
                array_kind = None
            elif stripped == "array [":
                array_index += 1
                array_kind = "actions" if array_index == 1 else "hints"
                current_hint = None
            elif stripped == "]":
                array_kind = None
                current_hint = None
            continue
        if array_kind == "actions":
            if stripped.startswith("string "):
                actions.append(decode_string(stripped))
        elif array_kind == "hints":
            if stripped.startswith("string "):
                current_hint = decode_string(stripped)
            elif stripped.startswith("variant "):
                remainder = stripped[len("variant ") :].strip()
                if remainder.startswith("byte "):
                    hints[current_hint] = int(remainder.split()[1])
                elif "string " in remainder:
                    hints[current_hint] = decode_string(remainder)
                elif remainder.startswith("uint32 "):
                    hints[current_hint] = int(remainder.split()[1])
                elif remainder.startswith("int32 "):
                    hints[current_hint] = int(remainder.split()[1])
                elif remainder.startswith("boolean "):
                    hints[current_hint] = remainder.split()[1] == "true"

    if len(top_strings) < 4:
        raise ValueError(f"not enough Notify string args: {top_strings!r}")
    app_name, app_icon, summary, body = top_strings[:4]
    return {
        "app_name": app_name,
        "replaces_id": replaces_id,
        "app_icon": app_icon,
        "summary": summary,
        "body": body,
        "urgency": hints.get("urgency"),
        "desktop_entry": hints.get("desktop-entry"),
        "actions": actions,
        "expire_timeout": expire_timeout,
        "raw_hints": hints,
    }


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: notify_monitor.py <dbus-monitor-log>")
    text = open(sys.argv[1], encoding="utf-8", errors="replace").read()
    entries = []
    for block in parse_blocks(text):
        try:
            entries.append(parse_block(block))
        except ValueError as error:
            entries.append({"error": str(error)})
    json.dump(entries, sys.stdout, ensure_ascii=False, indent=2)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
