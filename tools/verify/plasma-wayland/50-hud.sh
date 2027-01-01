#!/usr/bin/env bash
# Verify bottom-center in-app status HUD window on KDE Plasma Wayland.

SCRIPT_NAME="50-hud"
source "$(dirname "$0")/lib.sh"

HUD_TITLE="SnapFlow Status"

preflight_common
require_command wl-paste
require_command wl-copy

start_resident
save_clipboard
start_fixture

display_prefix="${ARTIFACT_DIR}/hud-displays"
refresh_displays "$display_prefix" || fail "HUD display list" "capture-frame --list failed"
target="$(python3 - "$display_prefix.json" <<'PY'
import json, sys
for display in json.load(open(sys.argv[1]))["displays"]:
    if display.get("name"):
        print(display["name"])
        break
PY
)"
[[ -n "$target" ]] || fail "HUD display list" "no named output found"

read -r fx fy fw fh < <(python3 - "$display_prefix.json" "$target" <<'PY'
import json, sys
d = next(d for d in json.load(open(sys.argv[1]))["displays"] if d.get("name") == sys.argv[2])
b = d["logical"]
w = min(900.0, max(400.0, b["width"] - 120.0))
h = 340.0
x = b["x"] + (b["width"] - w) / 2.0
y = b["y"] + max(60.0, (b["height"] - h) / 3.0)
print(f"{x:.2f} {y:.2f} {w:.2f} {h:.2f}")
PY
)
move_fixture "$fx" "$fy" "$fw" "$fh"
sleep 0.3

probe_active_id() {
  local out="$1"
  kwin_probe_file "$out" || return 1
  python3 - "$out" <<'PY'
import json, sys
print(json.load(open(sys.argv[1])).get("activeId") or "")
PY
}

probe_hud_present() {
  local out="$1"
  kwin_probe_file "$out" || return 1
  python3 - "$out" "$HUD_TITLE" <<'PY'
import json, sys
path, title = sys.argv[1:3]
data = json.load(open(path))
for window in data.get("windows", []):
    if window.get("caption") == title or window.get("captionNormal") == title:
        if (
            not window.get("deleted")
            and not window.get("minimized")
            and not window.get("hidden")
            and window.get("keepAbove")
            and window.get("skipTaskbar")
            and window.get("skipSwitcher")
        ):
            raise SystemExit(0)
raise SystemExit(1)
PY
}

check_hud_probe() {
  local probe_file="$1"
  local display_json="$2"
  local expected_active="$3"
  python3 - "$probe_file" "$display_json" "$RESIDENT_PID" "$HUD_TITLE" "$expected_active" <<'PY'
import json, sys
probe_path, display_path, pid, title, expected_active = sys.argv[1:6]
probe = json.load(open(probe_path))
display = next(
    d for d in json.load(open(display_path))["displays"] if d.get("name")
)
hud = next(
    (
        w
        for w in probe.get("windows", [])
        if w.get("caption") == title or w.get("captionNormal") == title
    ),
    None,
)
assert hud is not None, "HUD window not found"
assert int(hud.get("pid", -1)) == int(pid), hud
assert hud.get("class") == "snapflow", hud
assert not hud.get("deleted") and not hud.get("minimized") and not hud.get("hidden"), hud
assert hud.get("keepAbove"), hud
assert hud.get("skipTaskbar"), hud
assert hud.get("skipSwitcher"), hud
geometry = hud.get("geometry")
assert geometry, hud
bounds = display["logical"]
expected_center = bounds["x"] + bounds["width"] / 2.0
expected_bottom = bounds["y"] + bounds["height"] - 24.0
actual_center = geometry["x"] + geometry["width"] / 2.0
actual_bottom = geometry["y"] + geometry["height"]
assert abs(actual_center - expected_center) <= 3.0, (actual_center, expected_center, geometry)
assert abs(actual_bottom - expected_bottom) <= 3.0, (actual_bottom, expected_bottom, geometry)
assert probe.get("activeId") == expected_active, (probe.get("activeId"), expected_active)
assert probe.get("activeId") != hud.get("id"), "HUD must not become the active window"
PY
}

wait_hud_present() {
  local seconds="${1:-8}"
  local out="${ARTIFACT_DIR}/hud-probe-present.json"
  local deadline=$(( $(date +%s%3N) + seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    if probe_hud_present "$out"; then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

# 1. Failure HUD via a missing display in the resident instance.
active_before="$(probe_active_id "${ARTIFACT_DIR}/hud-active-before-error.json")"
if timeout 10 "$BIN" capture --display "SnapFlow-NoSuch-Display-$$" \
  >"${ARTIFACT_DIR}/error-trigger.out" 2>"${ARTIFACT_DIR}/error-trigger.err"; then
  :
else
  mark_skip "error HUD trigger" "instance capture command failed before reaching the app"
fi
if wait_hud_present 8; then
  if check_hud_probe "${ARTIFACT_DIR}/hud-probe-present.json" "${display_prefix}.json" "$active_before"; then
    pass "error HUD window" "bottom-center placement, flags, and focus verified"
  else
    fail_soft "error HUD window" "unexpected HUD geometry or focus state"
  fi
  sleep 1.2
  if probe_hud_present "${ARTIFACT_DIR}/hud-error-still.json"; then
    pass "error HUD stays visible" "still present after 1.2s"
  else
    fail_soft "error HUD stays visible" "error HUD disappeared too early"
  fi
else
  fail_soft "error HUD window" "SnapFlow Status window not observed"
fi
wait_window_title "$HUD_TITLE" absent 7 || fail_soft "error HUD expires" "HUD window did not close"

if ! has_ocr_model; then
  mark_skip "success HUD" "OCR model not installed"
  mark_skip "empty HUD" "OCR model not installed"
else
  selection_prefix="${ARTIFACT_DIR}/hud-success-selection"
  prepare_fixture_selection "$target" "$selection_prefix" \
    || fail "success HUD selection" "could not locate fixture text; see ${selection_prefix}-ocr.err"

  # 2. Success HUD.
  active_before="$(probe_active_id "${ARTIFACT_DIR}/hud-active-before-success.json")"
  baseline_presented="$(log_count "overlay Presented received")"
  baseline_done="$(log_count "outcome: done")"
  signal_cli_capture clipboard "$target" || fail "success HUD trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "success HUD trigger" "overlay not presented"
  drag_selection "${selection_prefix}-selection.json" >/dev/null 2>&1 || fail "success HUD selection" "drag failed"
  python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 || fail "success HUD selection" "enter failed"
  wait_log_count "outcome: done" "$baseline_done" 12 \
    || fail "success HUD selection" "OCR did not complete"
  if wait_hud_present 8; then
    if check_hud_probe "${ARTIFACT_DIR}/hud-probe-present.json" "${display_prefix}.json" "$active_before"; then
      pass "success HUD window" "bottom-center placement, flags, and focus verified"
    else
      fail_soft "success HUD window" "unexpected HUD geometry or focus state"
    fi
    sleep 1.7
    if probe_hud_present "${ARTIFACT_DIR}/hud-success-still.json"; then
      pass "success HUD stays visible" "still present after about 2s"
    else
      fail_soft "success HUD stays visible" "success HUD disappeared too early"
    fi
  else
    fail_soft "success HUD window" "SnapFlow Status window not observed"
  fi
  wait_window_title "$HUD_TITLE" absent 6 || fail_soft "success HUD expires" "HUD window did not close"
  wait_window_title "SnapFlow Overlay" absent 5 || true

  # 3. Empty-text HUD.
  blank_selection="${ARTIFACT_DIR}/hud-empty-selection"
  prepare_fixture_blank_selection "$target" "$blank_selection" \
    || fail "empty HUD selection" "could not compute blank fixture area"
  printf 'snapflow-hud-sentinel' | timeout 3 wl-copy >/dev/null 2>&1 || true
  active_before="$(probe_active_id "${ARTIFACT_DIR}/hud-active-before-empty.json")"
  baseline_presented="$(log_count "overlay Presented received")"
  baseline_no_text="$(log_count "outcome: no text")"
  signal_cli_capture clipboard "$target" || fail "empty HUD trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "empty HUD trigger" "overlay not presented"
  drag_selection "${blank_selection}-selection.json" >/dev/null 2>&1 || fail "empty HUD selection" "drag failed"
  python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 || fail "empty HUD selection" "enter failed"
  wait_log_count "outcome: no text" "$baseline_no_text" 12 \
    || fail_soft "empty HUD outcome" "no-text path not reached"
  if wait_hud_present 8; then
    if check_hud_probe "${ARTIFACT_DIR}/hud-probe-present.json" "${display_prefix}.json" "$active_before"; then
      pass "empty HUD window" "bottom-center placement, flags, and focus verified"
    else
      fail_soft "empty HUD window" "unexpected HUD geometry or focus state"
    fi
  else
    fail_soft "empty HUD window" "SnapFlow Status window not observed"
  fi
  if [[ "$(clipboard_text)" == "snapflow-hud-sentinel" ]]; then
    pass "empty HUD keeps clipboard" "clipboard unchanged"
  else
    fail_soft "empty HUD keeps clipboard" "clipboard content changed"
  fi
  wait_window_title "$HUD_TITLE" absent 6 || fail_soft "empty HUD expires" "HUD window did not close"
  wait_window_title "SnapFlow Overlay" absent 5 || true
fi

finish_with_results
