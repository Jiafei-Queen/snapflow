#!/usr/bin/env bash
# Verify StatusNotifierItem properties and DBusMenu actions.

SCRIPT_NAME="40-tray"
source "$(dirname "$0")/lib.sh"

preflight_common
require_command wl-paste
require_command wl-copy

if ! python3 -c 'import dbus' >/dev/null 2>&1; then
  skip_all "tray probe" "python3-dbus is not installed"
fi

start_resident
save_clipboard

probe() {
  python3 "${VERIFY_DIR}/sni_probe.py" --pid "$RESIDENT_PID" "$@"
}

if ! service="$(probe wait --timeout 5)"; then
  fail "SNI service" "could not find SnapFlow StatusNotifierItem"
fi
pass "SNI service" "$service"

snapshot="${ARTIFACT_DIR}/sni-snapshot.json"
if probe snapshot >"$snapshot" 2>"${snapshot}.err"; then
  if python3 - "$snapshot" "$service" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
props = data["properties"]
assert props.get("Id") == "snapflow", props
assert props.get("Title") == "SnapFlow", props
assert "监听中" in props.get("ToolTip", {}).get("description", ""), props
labels = [item["label"] for item in data["layout"] if item["label"]]
for expected in (
    "打开控制台",
    "OCR 到剪贴板",
    "OCR 到翻译窗口",
    "暂停热键",
    "退出 SnapFlow",
):
    assert expected in labels, (expected, labels)
PY
  then
    pass "SNI properties and menu layout"
  else
    fail "SNI properties and menu layout" "unexpected snapshot; see ${snapshot}"
  fi
else
  fail "SNI properties and menu layout" "sni_probe snapshot failed"
fi

menu_has_label() {
  local label="$1"
  local layout_file="${ARTIFACT_DIR}/tray-menu-layout.json"
  if ! probe layout >"$layout_file" 2>/dev/null; then
    return 1
  fi
  python3 - "$label" "$layout_file" <<'PY'
import json, sys
label, path = sys.argv[1], sys.argv[2]
items = json.load(open(path))
raise SystemExit(0 if any(item.get("label") == label for item in items) else 1)
PY
}

wait_menu_label() {
  local label="$1"
  local timeout_seconds="${2:-4}"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    if menu_has_label "$label"; then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

baseline_presented="$(log_count "overlay Presented received")"
if probe click "OCR 到剪贴板" >"${ARTIFACT_DIR}/click-capture.json" 2>&1; then
  if wait_log_count "overlay Presented received" "$baseline_presented" 12; then
    pass "tray capture clipboard" "overlay presented"
  else
    fail_soft "tray capture clipboard" "overlay not presented"
  fi
else
  fail_soft "tray capture clipboard" "click failed"
fi
python3 "${VERIFY_DIR}/uinput.py" key esc >/dev/null 2>&1 || true
wait_window_title "SnapFlow Overlay" absent 5 || true

# Pick up the active clipboard trigger from KGlobalShortcuts.
hotkey=""
if [[ -f "${HOME}/.config/kglobalshortcutsrc" ]]; then
  hotkey="$(awk -F= '
    /^\[snapflow\]$/ { in_section=1; next }
    /^\[/ { in_section=0 }
    in_section && /^ocr_to_clipboard=/ { print $2 }
  ' "${HOME}/.config/kglobalshortcutsrc" | cut -d, -f1 | tr -d '[:space:]')"
fi
if [[ -n "$hotkey" ]]; then
  hotkey_keys="$(python3 - "$hotkey" <<'PY'
import sys
raw = sys.argv[1]
parts = raw.split("+")
mapping = {"ctrl": "ctrl", "control": "ctrl", "alt": "alt", "shift": "shift", "meta": "meta", "logo": "meta"}
out = []
for part in parts:
    lowered = part.lower()
    if lowered in mapping:
        out.append(mapping[lowered])
    else:
        out.append(lowered)
print("+".join(out))
PY
)"
  if probe click "暂停热键" >"${ARTIFACT_DIR}/click-pause.json" 2>&1 && wait_menu_label "恢复热键"; then
    pass "tray pause label" "menu label changed to 恢复热键"
    baseline_after_pause="$(log_count "overlay Presented received")"
    python3 "${VERIFY_DIR}/uinput.py" combo "$hotkey_keys" >/dev/null 2>&1 || true
    sleep 1.0
    if (( $(log_count "overlay Presented received") == baseline_after_pause )); then
      pass "tray pause suppresses hotkey" "$hotkey"
    else
      fail_soft "tray pause suppresses hotkey" "hotkey still triggered overlay"
    fi
  else
    fail_soft "tray pause label" "pause action or label update failed"
  fi
  if probe click "恢复热键" >"${ARTIFACT_DIR}/click-resume.json" 2>&1 && wait_menu_label "暂停热键"; then
    pass "tray resume label" "menu label changed to 暂停热键"
    baseline_after_resume="$(log_count "overlay Presented received")"
    python3 "${VERIFY_DIR}/uinput.py" combo "$hotkey_keys" >/dev/null 2>&1 || true
    if wait_log_count "overlay Presented received" "$baseline_after_resume" 8; then
      pass "tray resume restores hotkey" "$hotkey"
      python3 "${VERIFY_DIR}/uinput.py" key esc >/dev/null 2>&1 || true
      wait_window_title "SnapFlow Overlay" absent 5 || true
    else
      fail_soft "tray resume restores hotkey" "hotkey did not trigger after resume"
    fi
  else
    fail_soft "tray resume label" "resume action or label update failed"
  fi
else
  mark_skip "tray pause/resume" "could not determine active ocr_to_clipboard shortcut"
fi

# While the overlay is visible, capture actions must be ignored and open-console cancels it.
baseline_presented="$(log_count "overlay Presented received")"
probe click "OCR 到剪贴板" >/dev/null 2>&1 || fail "tray open during overlay" "click capture failed"
wait_log_count "overlay Presented received" "$baseline_presented" 12 || fail "tray open during overlay" "overlay not presented"
baseline_ignored="$(log_count "overlay Presented received")"
probe click "OCR 到翻译窗口" >/dev/null 2>&1 || true
sleep 0.5
if (( $(log_count "overlay Presented received") == baseline_ignored )); then
  pass "tray busy capture ignored" "no second overlay created"
else
  fail_soft "tray busy capture ignored" "second overlay was created"
fi
if probe click "打开控制台" >/dev/null 2>&1 && wait_window_title "SnapFlow Overlay" absent 15; then
  pass "tray open console during overlay" "overlay dismissed"
else
  fail_soft "tray open console during overlay" "overlay remained active"
fi
if wait_window_title "SnapFlow Console" present 20; then
  pass "tray open console" "console window appeared"
else
  fail_soft "tray open console" "console window did not appear"
fi

process_alive=1
if probe click "退出 SnapFlow" >"${ARTIFACT_DIR}/click-quit.json" 2>&1; then
  deadline=$(( $(date +%s%3N) + 5000 ))
  while (( $(date +%s%3N) < deadline )); do
    kill -0 "$RESIDENT_PID" 2>/dev/null || { process_alive=0; break; }
    sleep 0.1
  done
else
  fail_soft "tray quit" "click failed"
fi
if (( process_alive == 0 )); then
  pass "tray quit" "process exited"
  dead_pid="$RESIDENT_PID"
  RESIDENT_PID=""
  if busctl --user list --no-legend 2>/dev/null | grep -Fq "org.kde.StatusNotifierItem-${dead_pid}-"; then
    fail_soft "tray quit cleanup" "SNI bus name still present"
  else
    pass "tray quit cleanup" "SNI bus name released"
  fi
  wait_window_title "SnapFlow Overlay" absent 3 && pass "tray quit cleanup overlay" || fail_soft "tray quit cleanup overlay" "overlay remained"
  if compgen -G "${XDG_RUNTIME_DIR}/snapflow-kwin-p${dead_pid}-*" >/dev/null; then
    fail_soft "tray quit cleanup kwin" "KWin temp directory remained"
  else
    pass "tray quit cleanup kwin"
  fi
else
  fail_soft "tray quit" "process did not exit"
fi

finish_with_results
