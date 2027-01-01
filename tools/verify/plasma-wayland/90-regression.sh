#!/usr/bin/env bash
# Fast end-to-end regression for the Plasma Wayland capture/OCR flow.

SCRIPT_NAME="90-regression"
source "$(dirname "$0")/lib.sh"

preflight_common
require_command wl-paste
require_command wl-copy
require_fixture_env
has_ocr_model || skip_all "regression" "OCR model not installed"

start_resident
save_clipboard

baseline="${ARTIFACT_DIR}/displays-baseline"
refresh_displays "$baseline" || fail "display list" "capture-frame --list failed"
TARGET_NAME="$(python3 - "$baseline.json" <<'PY'
import json, sys
for display in json.load(open(sys.argv[1]))["displays"]:
    if display.get("name"):
        print(display["name"])
        break
PY
)"

start_fixture
read -r fx fy fw fh < <(python3 - "$baseline.json" "$TARGET_NAME" <<'PY'
import json, sys
d = next(d for d in json.load(open(sys.argv[1]))["displays"] if d.get("name") == sys.argv[2])
b = d["logical"]
w = min(900.0, max(400.0, b["width"] - 80.0))
h = 340.0
x = b["x"] + (b["width"] - w) / 2.0
y = b["y"] + max(60.0, (b["height"] - h) / 3.0)
print(f"{x:.2f} {y:.2f} {w:.2f} {h:.2f}")
PY
)
move_fixture "$fx" "$fy" "$fw" "$fh"
sleep 0.4
selection_prefix="${ARTIFACT_DIR}/regression-selection"
prepare_fixture_selection "$TARGET_NAME" "$selection_prefix" \
  || fail "fixture selection" "could not locate fixture text; see ${selection_prefix}-ocr.err"

hotkey=""
if [[ -f "${HOME}/.config/kglobalshortcutsrc" ]]; then
  hotkey="$(awk -F= '
    /^\[snapflow\]$/ { in_section=1; next }
    /^\[/ { in_section=0 }
    in_section && /^ocr_to_clipboard=/ { print $2 }
  ' "${HOME}/.config/kglobalshortcutsrc" | cut -d, -f1 | tr -d '[:space:]')"
fi
baseline_presented="$(log_count "overlay Presented received")"
baseline_done="$(log_count "outcome: done")"
triggered=0
if [[ -n "$hotkey" ]]; then
  hotkey_keys="$(python3 - "$hotkey" <<'PY'
import sys
raw = sys.argv[1]
mapping = {"ctrl": "ctrl", "control": "ctrl", "alt": "alt", "shift": "shift", "meta": "meta", "logo": "meta"}
parts = []
for part in raw.split("+"):
    lower = part.lower()
    parts.append(mapping.get(lower, lower))
print("+".join(parts))
PY
)"
  if python3 "${VERIFY_DIR}/uinput.py" combo "$hotkey_keys" >/dev/null 2>"${ARTIFACT_DIR}/hotkey.err" \
    && wait_log_count "overlay Presented received" "$baseline_presented" 10; then
    pass "hotkey trigger" "$hotkey"
    triggered=1
  else
    fail_soft "hotkey trigger" "hotkey ${hotkey} did not present overlay"
  fi
else
  mark_skip "hotkey trigger" "could not determine active ocr_to_clipboard shortcut"
fi
if (( triggered == 0 )); then
  baseline_presented="$(log_count "overlay Presented received")"
  signal_cli_capture clipboard "$TARGET_NAME" || fail "pipeline trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "pipeline trigger" "overlay not presented"
fi

drag_selection "${selection_prefix}-selection.json" >/dev/null 2>"${ARTIFACT_DIR}/drag.err" \
  || fail "pipeline selection" "drag failed"
python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 \
  || fail "pipeline selection" "enter failed"
wait_log_count "outcome: done" "$baseline_done" 12 \
  || fail "pipeline OCR" "OCR did not complete"
clipboard="$(clipboard_text)"
if [[ "$clipboard" == *"SnapFlow"* && "$clipboard" == *"Hello"* && "$clipboard" == *"1234567890"* ]]; then
  pass "pipeline OCR to clipboard" "fixture text copied"
else
  fail_soft "pipeline OCR to clipboard" "unexpected clipboard: ${clipboard:0:160}"
fi
{
  last_log_line "trigger→capture ready" || true
  last_log_line "trigger→first frame presented" || true
  last_log_line "confirm→OCR complete" || true
  last_log_line "confirm→clipboard" || true
} >"${ARTIFACT_DIR}/latency.txt"
wait_window_title "SnapFlow Overlay" absent 5 || true

translate_root="${SNAPFLOW_TRANSLATE_MODEL_DIR:-${XDG_CONFIG_HOME:-${HOME}/.config}/snapflow/models}"
if compgen -G "${translate_root}/opus-mt-*" >/dev/null; then
  sentinel="snapflow-translate-sentinel-$$"
  printf '%s' "$sentinel" | timeout 3 wl-copy >/dev/null 2>&1 || true
  baseline_presented="$(log_count "overlay Presented received")"
  signal_cli_capture translate "$TARGET_NAME" || fail "translation trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "translation trigger" "overlay not presented"
  drag_selection "${selection_prefix}-selection.json" >/dev/null 2>&1 \
    || fail "translation selection" "drag failed"
  python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 \
    || fail "translation selection" "enter failed"
  if wait_window_title "SnapFlow Translate" present 25; then
    if [[ "$(clipboard_text)" == "$sentinel" ]]; then
      pass "translation window" "window appeared and clipboard stayed unchanged"
    else
      fail_soft "translation window" "clipboard changed during translate action"
    fi
  else
    fail_soft "translation window" "translation window did not appear"
  fi
else
  mark_skip "translation window" "no opus-mt translation model installed"
fi

finish_with_results
