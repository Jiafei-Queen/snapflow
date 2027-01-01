#!/usr/bin/env bash
# Verify success, empty-text, and failure desktop notifications.

SCRIPT_NAME="50-notifications"
source "$(dirname "$0")/lib.sh"

preflight_common
require_command wl-paste
require_command wl-copy
require_command dbus-monitor
# KDE portals/KWin are already required by preflight_common.

start_resident
save_clipboard

NOTIFY_LOG="${ARTIFACT_DIR}/dbus-notify.log"
: >"$NOTIFY_LOG"
if command -v stdbuf >/dev/null 2>&1; then
  stdbuf -oL -eL dbus-monitor --session \
    "type='method_call',interface='org.freedesktop.Notifications'" \
    >"$NOTIFY_LOG" 2>"${NOTIFY_LOG}.err" &
else
  dbus-monitor --session \
    "type='method_call',interface='org.freedesktop.Notifications'" \
    >"$NOTIFY_LOG" 2>"${NOTIFY_LOG}.err" &
fi
NOTIFY_MONITOR_PID=$!
CLEANUP_PIDS+=("$NOTIFY_MONITOR_PID")
sleep 0.3
if ! kill -0 "$NOTIFY_MONITOR_PID" 2>/dev/null; then
  fail "notification monitor" "dbus-monitor exited; see ${NOTIFY_LOG}.err"
fi

notify_events() {
  python3 "${VERIFY_DIR}/notify_monitor.py" "$NOTIFY_LOG"
}

notify_count() {
  notify_events | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))'
}

close_notification_count() {
  grep -c 'member=CloseNotification' "$NOTIFY_LOG" 2>/dev/null || true
}

wait_notify_count() {
  local minimum="$1"
  local timeout_seconds="${2:-8}"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    local count
    count="$(notify_count 2>/dev/null || echo 0)"
    if (( count > minimum )); then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

check_latest_notify() {
  local mode="$1"
  local expected_substring="${2:-}"
  notify_events >"${ARTIFACT_DIR}/notify-events.json" || return 1
  python3 - "$mode" "$expected_substring" "${ARTIFACT_DIR}/notify-events.json" <<'PY'
import json, sys
mode, expected, path = sys.argv[1:4]
entries = json.load(open(path))
assert entries, "no Notify calls captured"
entry = entries[-1]
assert "error" not in entry, entry
assert entry["app_name"] == "SnapFlow", entry
assert entry["app_icon"] == "snapflow", entry
assert entry["desktop_entry"] == "snapflow", entry
if mode == "success":
    assert entry["summary"] == "SnapFlow", entry
    assert entry["body"].startswith("已复制"), entry
    assert entry["urgency"] == 1, entry
elif mode == "empty":
    assert entry["summary"] == "SnapFlow", entry
    assert entry["body"] == "未识别到文字", entry
    assert entry["urgency"] == 0, entry
elif mode == "error":
    assert entry["summary"] == "SnapFlow — 提示", entry
    assert entry["urgency"] == 1, entry
    assert expected in entry["body"], (expected, entry["body"])
else:
    raise AssertionError(f"unknown mode {mode}")
PY
}

# 1. Failure notification via a missing display in the resident instance.
printf 'snapflow-notify-sentinel' | timeout 3 wl-copy >/dev/null 2>&1 || true
baseline_notifies="$(notify_count)"
if timeout 10 "$BIN" capture --display "SnapFlow-NoSuch-Display-$$" \
  >"${ARTIFACT_DIR}/error-trigger.out" 2>"${ARTIFACT_DIR}/error-trigger.err"; then
  :
else
  mark_skip "error notification trigger" "instance capture command failed before reaching the app"
fi
if wait_notify_count "$baseline_notifies" 10; then
  if check_latest_notify error "采集失败"; then
    pass "error notification payload" "summary/body/urgency verified"
  else
    fail_soft "error notification payload" "unexpected notification payload; see ${ARTIFACT_DIR}/notify-events.json"
  fi
else
  fail_soft "error notification payload" "no Notify call observed"
fi
if [[ "$(clipboard_text)" == "snapflow-notify-sentinel" ]]; then
  pass "error notification keeps clipboard" "clipboard unchanged"
else
  fail_soft "error notification keeps clipboard" "clipboard content changed"
fi

if ! has_ocr_model; then
  mark_skip "success notification" "OCR model not installed"
  mark_skip "empty notification" "OCR model not installed"
else
  start_fixture
  baseline="${ARTIFACT_DIR}/notify-displays"
  refresh_displays "$baseline" || fail "notification display list" "capture-frame --list failed"
  target="$(python3 - "$baseline.json" <<'PY'
import json, sys
for display in json.load(open(sys.argv[1]))["displays"]:
    if display.get("name"):
        print(display["name"])
        break
PY
)"
  read -r fx fy fw fh < <(python3 - "$baseline.json" "$target" <<'PY'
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
  selection_prefix="${ARTIFACT_DIR}/notify-success-selection"
  prepare_fixture_selection "$target" "$selection_prefix" \
    || fail "success notification selection" "could not locate fixture text; see ${selection_prefix}-ocr.err"

  # 2. Success notification.
  baseline_notifies="$(notify_count)"
  baseline_presented="$(log_count "overlay Presented received")"
  baseline_done="$(log_count "outcome: done")"
  signal_cli_capture clipboard "$target" || fail "success notification trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "success notification trigger" "overlay not presented"
  drag_selection "${selection_prefix}-selection.json" >/dev/null 2>&1 || fail "success notification selection" "drag failed"
  python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 || fail "success notification selection" "enter failed"
  wait_log_count "outcome: done" "$baseline_done" 12 \
    || fail "success notification selection" "OCR did not complete"
  if wait_notify_count "$baseline_notifies" 8; then
    if check_latest_notify success ""; then
      pass "success notification payload" "summary/body/urgency verified"
    else
      fail_soft "success notification payload" "unexpected payload; see ${ARTIFACT_DIR}/notify-events.json"
    fi
  else
    fail_soft "success notification payload" "no Notify call observed"
  fi
  close_baseline="$(close_notification_count)"
  sleep 2.2
  if [[ "$(close_notification_count)" == "$close_baseline" ]]; then
    pass "success notification stays server-managed" "no CloseNotification after app HUD timer"
  else
    fail_soft "success notification stays server-managed" "app closed notification before server timeout"
  fi
  wait_window_title "SnapFlow Overlay" absent 5 || true

  # 3. Empty-text notification.
  blank_selection="${ARTIFACT_DIR}/notify-empty-selection"
  prepare_fixture_blank_selection "$target" "$blank_selection" \
    || fail "empty notification selection" "could not compute blank fixture area"
  printf 'snapflow-notify-sentinel' | timeout 3 wl-copy >/dev/null 2>&1 || true
  baseline_notifies="$(notify_count)"
  baseline_presented="$(log_count "overlay Presented received")"
  baseline_no_text="$(log_count "outcome: no text")"
  signal_cli_capture clipboard "$target" || fail "empty notification trigger" "capture command failed"
  wait_log_count "overlay Presented received" "$baseline_presented" 12 \
    || fail "empty notification trigger" "overlay not presented"
  drag_selection "${blank_selection}-selection.json" >/dev/null 2>&1 || fail "empty notification selection" "drag failed"
  python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>&1 || fail "empty notification selection" "enter failed"
  if ! wait_log_count "outcome: no text" "$baseline_no_text" 12; then
    fail_soft "empty notification outcome" "no-text path not reached"
  fi
  if wait_notify_count "$baseline_notifies" 8; then
    if check_latest_notify empty ""; then
      pass "empty notification payload" "summary/body/urgency verified"
    else
      fail_soft "empty notification payload" "unexpected payload; see ${ARTIFACT_DIR}/notify-events.json"
    fi
  else
    fail_soft "empty notification payload" "no Notify call observed"
  fi
  if [[ "$(clipboard_text)" == "snapflow-notify-sentinel" ]]; then
    pass "empty notification keeps clipboard" "clipboard unchanged"
  else
    fail_soft "empty notification keeps clipboard" "clipboard content changed"
  fi
  wait_window_title "SnapFlow Overlay" absent 5 || true
fi

mark_skip "notification unavailable fallback" "covered by deterministic unit tests; not stopping Plasma notifications"

finish_with_results
