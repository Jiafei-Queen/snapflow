#!/usr/bin/env python3
"""Inspect and drive SnapFlow's StatusNotifierItem via D-Bus."""

import argparse
import json
import sys
import time

try:
    import dbus
except ImportError as error:
    raise SystemExit(f"python3-dbus is required: {error}")


def to_plain(value):
    if isinstance(value, dbus.Boolean):
        return bool(value)
    if isinstance(value, (dbus.Int16, dbus.Int32, dbus.Int64, dbus.UInt16, dbus.UInt32, dbus.UInt64, dbus.Byte)):
        return int(value)
    if isinstance(value, (dbus.Double,)):
        return float(value)
    if isinstance(value, (dbus.String, dbus.ObjectPath, dbus.Signature)):
        return str(value)
    if isinstance(value, dbus.Array):
        return [to_plain(item) for item in value]
    if isinstance(value, dbus.Dictionary):
        return {str(key): to_plain(item) for key, item in value.items()}
    if isinstance(value, dbus.Struct):
        return [to_plain(item) for item in value]
    if isinstance(value, (list, tuple)):
        return [to_plain(item) for item in value]
    return value


def find_service(bus, pid):
    names = [str(name) for name in bus.list_names()]
    expected_prefix = f"org.kde.StatusNotifierItem-{pid}-"
    matches = [name for name in names if name.startswith(expected_prefix)]
    if matches:
        return sorted(matches)[0]
    for name in names:
        if not name.startswith("org.kde.StatusNotifierItem-"):
            continue
        try:
            props = get_properties(bus, name)
        except Exception:
            continue
        if props.get("Id") == "snapflow":
            return name
    return None


def wait_service(bus, pid, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        service = find_service(bus, pid)
        if service:
            return service
        time.sleep(0.1)
    return None


def get_properties(bus, service):
    obj = bus.get_object(service, "/StatusNotifierItem")
    props_iface = dbus.Interface(obj, "org.freedesktop.DBus.Properties")
    raw = props_iface.GetAll("org.kde.StatusNotifierItem")
    props = {}
    for key in ("Id", "Title", "Category", "Status", "Menu", "IconName", "ToolTip"):
        if key not in raw:
            continue
        value = raw[key]
        if key == "ToolTip":
            plain = to_plain(value)
            if isinstance(plain, list) and len(plain) >= 4:
                props["ToolTip"] = {
                    "icon_name": plain[0],
                    "title": plain[-2],
                    "description": plain[-1],
                }
            else:
                props["ToolTip"] = plain
        elif key == "Menu":
            props["Menu"] = str(value)
        else:
            props[key] = to_plain(value)
    return props


def get_layout(bus, service):
    obj = bus.get_object(service, "/MenuBar")
    menu = dbus.Interface(obj, "com.canonical.dbusmenu")
    _revision, raw_layout = menu.GetLayout(
        dbus.Int32(0),
        dbus.Int32(-1),
        dbus.Array([], signature="s"),
    )
    return to_plain(raw_layout)


def parse_layout(node):
    item_id, props, children = node[0], node[1], node[2]
    entry = {
        "id": int(item_id),
        "label": str(props.get("label", "")),
        "type": str(props.get("type", "standard")),
        "children": [parse_layout(child[0] if len(child) == 1 and isinstance(child, list) else child) for child in children],
    }
    return entry


def flatten_layout(node, output=None):
    if output is None:
        output = []
    output.append(
        {
            "id": node["id"],
            "label": node["label"],
            "type": node["type"],
        }
    )
    for child in node["children"]:
        flatten_layout(child, output)
    return output


def layout_items(bus, service):
    # dbus-python wraps the recursive children as variants; to_plain flattens
    # variant wrappers to lists. The layout root tuple is [id, props, children].
    return flatten_layout(parse_layout(get_layout(bus, service)))


def click_label(bus, service, label):
    items = layout_items(bus, service)
    matches = [item for item in items if item["label"] == label]
    if not matches:
        labels = [item["label"] for item in items if item["label"]]
        raise SystemExit(f"menu label not found: {label!r}; labels={labels!r}")
    obj = bus.get_object(service, "/MenuBar")
    menu = dbus.Interface(obj, "com.canonical.dbusmenu")
    menu.Event(
        dbus.Int32(matches[0]["id"]),
        "clicked",
        dbus.String("", variant_level=1),
        dbus.UInt32(int(time.time())),
    )
    return matches[0]


def watcher_items(bus):
    try:
        obj = bus.get_object("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher")
        props_iface = dbus.Interface(obj, "org.freedesktop.DBus.Properties")
        raw = props_iface.Get("org.kde.StatusNotifierWatcher", "RegisteredStatusNotifierItems")
        return to_plain(raw)
    except Exception:
        return None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--pid", type=int, required=True)
    sub = parser.add_subparsers(dest="command", required=True)
    wait = sub.add_parser("wait")
    wait.add_argument("--timeout", type=float, default=8.0)
    sub.add_parser("snapshot")
    sub.add_parser("layout")
    click = sub.add_parser("click")
    click.add_argument("label")
    sub.add_parser("activate")
    args = parser.parse_args()

    bus = dbus.SessionBus()
    if args.command == "wait":
        service = wait_service(bus, args.pid, args.timeout)
        if not service:
            raise SystemExit(f"SNI service for pid {args.pid} not found")
        print(service)
        return 0
    service = find_service(bus, args.pid)
    if not service:
        raise SystemExit(f"SNI service for pid {args.pid} not found")
    if args.command == "snapshot":
        payload = {
            "service": service,
            "properties": get_properties(bus, service),
            "layout": layout_items(bus, service),
            "watcher": watcher_items(bus),
        }
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    elif args.command == "layout":
        print(json.dumps(layout_items(bus, service), ensure_ascii=False, indent=2))
    elif args.command == "click":
        result = click_label(bus, service, args.label)
        print(json.dumps(result, ensure_ascii=False))
    elif args.command == "activate":
        obj = bus.get_object(service, "/StatusNotifierItem")
        iface = dbus.Interface(obj, "org.kde.StatusNotifierItem")
        iface.Activate(dbus.Int32(0), dbus.Int32(0))
        print("activated")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except dbus.DBusException as error:
        raise SystemExit(f"D-Bus error: {error}")
