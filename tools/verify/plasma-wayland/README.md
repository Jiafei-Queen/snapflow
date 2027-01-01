# Plasma Wayland verification scripts

These scripts drive the real Plasma 6 Wayland session to verify behavior that unit
tests cannot cover. They are developer tools only and are not bundled into release
packages.

## Prerequisites

Run from a terminal inside the Plasma Wayland session. The scripts need:

- `target/debug/snapflow` (or set `SNAPFLOW_VERIFY_BIN=/path/to/snapflow`).
- An installed `snapflow.desktop` with the KDE restricted screenshot interface
  (`tools/package/linux-install-user.sh --bin <binary>`).
- Python 3 with Pillow, Tk, and `python3-dbus` for the tray/notification probes.
- Read/write access to `/dev/uinput` for synthetic pointer and keyboard input.
- For OCR-based checks: the OCR model installed in the normal SnapFlow model
  directory (or `SNAPFLOW_MODEL_DIR`).

The scripts refuse to run if another SnapFlow process is already running. They
save artifacts (logs, JSON probes, screenshots where applicable, and
`summary.json`) under `tools/verify/plasma-wayland/artifacts/`.

## Suites

```text
10-display-mapping.sh   output metadata, capture, Auto target, OCR selection mapping
20-hotplug.sh           interactive output unplug/replug and scale/resolution changes
30-lock-resume.sh       interactive lock/unlock (unlock needs the real password)
40-tray.sh              SNI properties and DBusMenu actions
50-notifications.sh     success / no-text / failure notification payloads
60-kwin-compat.sh       close-animation ghost detection through OCR
90-regression.sh        fast end-to-end capture/OCR/translation smoke test
run-all.sh              non-interactive suites (10, 40, 50, 60, 90)
```

Common helpers:

- `lib.sh` — session environment, startup/cleanup, assertions, snapshot parsing,
  and artifact collection.
- `uinput.py` — relative pointer movement with cursor feedback, clicks, drags, and
  key chords.
- `sni_probe.py` — reads SnapFlow's StatusNotifierItem and invokes DBusMenu
  actions.
- `notify_monitor.py` — parses `org.freedesktop.Notifications.Notify` calls from
  `dbus-monitor` output.
- `kwin_probe` (cargo example under `examples/kwin_probe.rs`) — reads KWin
  window/cursor state for assertions and places the test fixture.

## Exit codes

- `0`: all executed checks passed.
- `1`: at least one assertion failed.
- `77`: required environment or hardware was not available; the suite was
  skipped explicitly rather than reported as passed.

## Typical use

```bash
# Fast non-interactive checks.
bash tools/verify/plasma-wayland/run-all.sh

# Target a cursor/output mapping test without OCR.
bash tools/verify/plasma-wayland/10-display-mapping.sh --no-ocr

# Multi-monitor test (needs >=2 outputs and a person to unplug/replug).
bash tools/verify/plasma-wayland/20-hotplug.sh --target DP-2

# Lock/resume test (needs a person to enter the unlock password).
bash tools/verify/plasma-wayland/30-lock-resume.sh
```
