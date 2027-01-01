#!/usr/bin/env bash
# Verify that hiding own windows does not leave a close-animation ghost in captures.

SCRIPT_NAME="60-kwin-compat"
source "$(dirname "$0")/lib.sh"

ITERATIONS=5
while [[ $# -gt 0 ]]; do
  case "$1" in
    --iterations)
      [[ $# -ge 2 ]] || { echo "--iterations requires a number" >&2; exit 2; }
      ITERATIONS="$2"
      shift 2
      ;;
    -h|--help)
      echo "usage: $0 [--iterations N]"
      exit 0
      ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

preflight_common
require_command wl-paste
require_command wl-copy
require_fixture_env
has_ocr_model || skip_all "close animation compatibility" "OCR model not installed"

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
if ! timeout 10 "$BIN" console >"${ARTIFACT_DIR}/open-console.out" 2>"${ARTIFACT_DIR}/open-console.err"; then
  fail "console open" "snapflow console command failed"
fi
if ! wait_window_title "SnapFlow Console" present 20; then
  fail "console open" "console window did not appear"
fi
pass "console open"

console_probe="${ARTIFACT_DIR}/console-probe.json"
kwin_probe_file "$console_probe" || fail "console geometry" "kwin probe failed"
read -r fx fy fw fh < <(python3 - "$console_probe" <<'PY'
import json, sys
probe = json.load(open(sys.argv[1]))
console = next((w for w in probe.get("windows", []) if w.get("caption") == "SnapFlow Console"), None)
assert console, "console window missing"
g = console["geometry"]
w = min(900.0, max(200.0, float(g["width"]) - 20.0))
h = min(340.0, max(120.0, float(g["height"]) - 20.0))
x = float(g["x"]) + (float(g["width"]) - w) / 2.0
y = float(g["y"]) + (float(g["height"]) - h) / 2.0
print(f"{x:.2f} {y:.2f} {w:.2f} {h:.2f}")
PY
)
move_fixture "$fx" "$fy" "$fw" "$fh"
sleep 0.4
selection_prefix="${ARTIFACT_DIR}/close-selection"
prepare_fixture_selection "$TARGET_NAME" "$selection_prefix" \
  || fail "fixture selection" "could not locate fixture text; see ${selection_prefix}-ocr.err"

if ! timeout 10 "$BIN" console >"${ARTIFACT_DIR}/refocus-console.out" 2>"${ARTIFACT_DIR}/refocus-console.err"; then
  fail "console refocus" "snapflow console command failed"
fi
wait_window_active "SnapFlow Console" 20 || fail "console refocus" "console did not become active"
kwin_probe_file "$console_probe" || fail "console overlap" "kwin probe failed"
if ! python3 - "$console_probe" "$selection_prefix-selection.json" <<'PY'
import json, sys
probe = json.load(open(sys.argv[1]))
selection = json.load(open(sys.argv[2]))["logical"]
console = next((w for w in probe.get("windows", []) if w.get("caption") == "SnapFlow Console"), None)
assert console, "console window missing"
assert console.get("active"), "console is not active"
g = console["geometry"]
assert g["x"] <= selection["x1"] and selection["x2"] <= g["x"] + g["width"], (g, selection)
assert g["y"] <= selection["y1"] and selection["y2"] <= g["y"] + g["height"], (g, selection)
PY
then
  fail "console overlap" "selection is not covered by console window before capture"
fi
pass "console overlap" "selection is behind console before capture"

for iteration in $(seq 1 "$ITERATIONS"); do
  if ! wait_window_title "SnapFlow Console" present 20; then
    fail_soft "iteration ${iteration} console visible" "console window not visible before capture"
  fi
  baseline_presented="$(log_count "overlay Presented received")"
  baseline_done="$(log_count "outcome: done")"
  signal_cli_capture clipboard "$TARGET_NAME" || fail "iteration ${iteration} trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "iteration ${iteration} trigger" "overlay not presented"
  drag_selection "${selection_prefix}-selection.json" >/dev/null 2>&1 \
    || fail "iteration ${iteration} selection" "drag failed"
  python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 \
    || fail "iteration ${iteration} selection" "enter failed"
  wait_log_count "outcome: done" "$baseline_done" 12 \
    || fail "iteration ${iteration} OCR" "OCR did not complete"
  clipboard="$(clipboard_text)"
  if [[ "$clipboard" == *"SnapFlow"* && "$clipboard" == *"Hello"* && "$clipboard" == *"1234567890"* ]]; then
    pass "iteration ${iteration} no close ghost" "OCR read fixture text through hidden console"
  else
    fail_soft "iteration ${iteration} no close ghost" "unexpected clipboard: ${clipboard:0:160}"
  fi
  wait_window_title "SnapFlow Overlay" absent 5 || fail_soft "iteration ${iteration} dismiss" "overlay still visible"
done

prepare_line="$(last_log_line "prepare_hide_own_windows")"
if [[ -n "$prepare_line" ]]; then
  echo "$prepare_line" >"${ARTIFACT_DIR}/prepare-hide-line.txt"
  pass "prepare_hide diag" "$prepare_line"
else
  fail_soft "prepare_hide diag" "no prepare_hide_own_windows diag line found"
fi
{
  plasmashell --version 2>/dev/null || true
  kwin_wayland --version 2>/dev/null || true
  echo "iterations=${ITERATIONS}"
  echo "fixture_text_selection=${selection_prefix}-selection.json"
} >"${ARTIFACT_DIR}/kwin-compat.txt"

finish_with_results
