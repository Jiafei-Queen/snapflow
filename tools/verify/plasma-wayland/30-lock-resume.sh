#!/usr/bin/env bash
# Interactive lock/resume verification. Unlocking still requires the real password.

SCRIPT_NAME="30-lock-resume"
source "$(dirname "$0")/lib.sh"

INCLUDE_SUSPEND=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --include-suspend) INCLUDE_SUSPEND=1; shift ;;
    -h|--help)
      echo "usage: $0 [--include-suspend]"
      exit 0
      ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

preflight_common
require_command loginctl
require_command systemctl

resolve_session_id() {
  local candidate
  if [[ -n "${XDG_SESSION_ID:-}" ]] \
    && [[ "$(loginctl show-session "$XDG_SESSION_ID" -p Type --value 2>/dev/null)" == "wayland" ]] \
    && [[ "$(loginctl show-session "$XDG_SESSION_ID" -p Seat --value 2>/dev/null)" != "" ]]; then
    printf '%s\n' "$XDG_SESSION_ID"
    return 0
  fi
  # 从 SSH/远程 shell 运行时 XDG_SESSION_ID 指向远程 tty 会话；
  # 需要找到同一用户的图形 Wayland 会话，才能通过 logind 触发锁屏。
  while read -r candidate _seat; do
    [[ -n "$candidate" ]] || continue
    if [[ "$(loginctl show-session "$candidate" -p Type --value 2>/dev/null)" == "wayland" ]] \
      && [[ "$(loginctl show-session "$candidate" -p Active --value 2>/dev/null)" == "yes" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done < <(loginctl list-sessions --no-legend 2>/dev/null \
    | awk -v user="$(id -un)" '$3 == user && $4 != "-" { print $1, $4 }')
  return 1
}

SESSION_ID="$(resolve_session_id 2>/dev/null || true)"
[[ -n "$SESSION_ID" ]] || skip_all "lock session" "could not resolve logind session id"
locked_hint() {
  loginctl show-session "$SESSION_ID" -p LockedHint --value 2>/dev/null | tr -d '\r\n' || true
}
[[ "$(locked_hint)" == "no" ]] || skip_all "lock session" "session is not currently unlocked (LockedHint=$(locked_hint))"

wait_locked_state() {
  local expected="$1"
  local timeout_seconds="$2"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    [[ "$(locked_hint)" == "$expected" ]] && return 0
    sleep 0.15
  done
  return 1
}

lock_session() {
  loginctl lock-session "$SESSION_ID"
}

wait_for_unlock() {
  local timeout_seconds="${SNAPFLOW_VERIFY_UNLOCK_TIMEOUT:-180}"
  echo "请手动解锁锁屏界面；脚本会等待 LockedHint=no（最多 ${timeout_seconds}s）..."
  if wait_locked_state no "$timeout_seconds"; then
    return 0
  fi
  return 1
}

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
[[ -n "$TARGET_NAME" ]] || fail "display list" "no named output"

start_resident

check_capture_after_unlock() {
  local label="$1"
  local baseline_presented
  baseline_presented="$(log_count "overlay Presented received")"
  if ! signal_cli_capture clipboard "$TARGET_NAME"; then
    fail_soft "${label}" "snapflow capture failed"
    return
  fi
  if ! wait_log_count "overlay Presented received" "$baseline_presented" 12; then
    fail_soft "${label}" "overlay was not presented"
    return
  fi
  python3 "${VERIFY_DIR}/uinput.py" key esc >/dev/null 2>&1 || true
  wait_window_title "SnapFlow Overlay" absent 5 || fail_soft "${label}" "overlay did not close"
  pass "${label}" "${TARGET_NAME} triggers after unlock"
}

# 1. Idle lock -> unlock, and locked capture rejection.
echo
echo "场景 1：空闲锁屏。锁屏后请等待脚本执行锁屏期间采集检查，然后手动解锁。"
lock_session
if ! wait_locked_state yes 15; then
  fail_soft "lock event" "LockedHint did not become yes within 15s"
else
  pass "lock event" "logind LockedHint=yes"
  locked_png="${ARTIFACT_DIR}/locked-capture.png"
  if timeout 10 "$BIN" capture-frame --display "$TARGET_NAME" --output "$locked_png" --json \
    >"${ARTIFACT_DIR}/locked-capture.out" 2>"${ARTIFACT_DIR}/locked-capture.err"; then
    locked_rc=0
  else
    locked_rc=$?
  fi
  if (( locked_rc != 0 )) && [[ ! -e "$locked_png" ]] && grep -Eqi '锁屏|锁定|locked' \
    "${ARTIFACT_DIR}/locked-capture.out" "${ARTIFACT_DIR}/locked-capture.err"; then
    pass "locked capture rejected" "exit=${locked_rc}, explicit locked error"
  else
    fail_soft "locked capture rejected" "exit=${locked_rc}, output_exists=$([[ -e "$locked_png" ]] && echo yes || echo no)"
  fi
fi
if wait_for_unlock; then
  pass "unlock event" "logind LockedHint=no"
else
  fail "unlock event" "timed out waiting for unlock"
fi
kill -0 "$RESIDENT_PID" 2>/dev/null && pass "resident alive after unlock" || fail_soft "resident alive after unlock" "process exited"
check_capture_after_unlock "trigger after idle lock"

# 2. Lock while overlay is visible.
echo
echo "场景 2：覆盖层显示中锁屏。请先不要操作；锁屏后脚本会等待，解锁后继续。"
baseline_presented="$(log_count "overlay Presented received")"
baseline_done="$(log_count "outcome: done")"
signal_cli_capture clipboard "$TARGET_NAME" || fail "overlay lock" "capture command failed"
if ! wait_log_count "overlay Presented received" "$baseline_presented" 12; then
  fail "overlay lock" "overlay was not presented"
fi
lock_session
if ! wait_locked_state yes 15; then
  fail_soft "overlay lock" "LockedHint did not become yes"
fi
if wait_window_title "SnapFlow Overlay" absent 6; then
  pass "overlay dismissed on lock" "no overlay window visible"
else
  fail_soft "overlay dismissed on lock" "overlay still present during lock"
fi
if (( $(log_count "outcome: done") > baseline_done )); then
  fail_soft "overlay lock no OCR" "OCR completed after lock"
else
  pass "overlay lock no OCR" "no result submitted"
fi
if wait_for_unlock; then
  pass "unlock after overlay lock" "LockedHint=no"
else
  fail "unlock after overlay lock" "timed out waiting for unlock"
fi
if wait_window_title "SnapFlow Overlay" absent 5; then
  pass "overlay dismissed after unlock" "no stale overlay"
else
  fail_soft "overlay dismissed after unlock" "stale overlay remained after unlock"
  python3 "${VERIFY_DIR}/uinput.py" key esc >/dev/null 2>&1 || true
  wait_window_title "SnapFlow Overlay" absent 5 || true
fi
check_capture_after_unlock "trigger after overlay lock"

mark_skip "OCR pending lock" "timing-dependent; deterministic state-machine unit tests cover this path"

if (( INCLUDE_SUSPEND == 1 )); then
  echo
  echo "场景 3：挂起/恢复。警告：即将挂起整台机器，请确保可以接受。"
  if systemctl suspend; then
    echo "系统已请求挂起；恢复后请解锁。脚本等待 LockedHint=no..."
    if wait_locked_state no "${SNAPFLOW_VERIFY_UNLOCK_TIMEOUT:-300}"; then
      check_capture_after_unlock "trigger after suspend resume"
    else
      fail_soft "suspend resume" "timed out waiting for unlocked resume"
    fi
  else
    fail_soft "suspend resume" "systemctl suspend failed"
  fi
else
  mark_skip "suspend resume" "pass --include-suspend on a machine safe to suspend"
fi

finish_with_results
