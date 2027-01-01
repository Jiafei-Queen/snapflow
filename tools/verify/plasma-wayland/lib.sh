#!/usr/bin/env bash
# Shared helpers for Plasma Wayland verification scripts.

set -uo pipefail

VERIFY_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${VERIFY_DIR}/../../.." && pwd)"
SCRIPT_NAME="${SCRIPT_NAME:-$(basename "$0" .sh)}"
SNAPFLOW_VERIFY_BIN="${SNAPFLOW_VERIFY_BIN:-${REPO_ROOT}/target/debug/snapflow}"
BIN="${SNAPFLOW_VERIFY_BIN}"
KPROBE="${REPO_ROOT}/target/debug/examples/kwin_probe"

# Fill in the standard Plasma Wayland environment when launched from a minimal shell.
if [[ -z "${XDG_RUNTIME_DIR:-}" && -d "/run/user/$(id -u)" ]]; then
  export XDG_RUNTIME_DIR="/run/user/$(id -u)"
fi
if [[ -z "${WAYLAND_DISPLAY:-}" && -S "${XDG_RUNTIME_DIR:-/nonexistent}/wayland-0" ]]; then
  export WAYLAND_DISPLAY="wayland-0"
fi
if [[ -z "${XDG_SESSION_TYPE:-}" && -n "${WAYLAND_DISPLAY:-}" ]]; then
  export XDG_SESSION_TYPE="wayland"
fi
if [[ -z "${XDG_CURRENT_DESKTOP:-}" && -n "${WAYLAND_DISPLAY:-}" ]]; then
  export XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP:-KDE}"
fi
if [[ -z "${DBUS_SESSION_BUS_ADDRESS:-}" && -S "${XDG_RUNTIME_DIR:-/nonexistent}/bus" ]]; then
  export DBUS_SESSION_BUS_ADDRESS="unix:path=${XDG_RUNTIME_DIR}/bus"
fi
if [[ -z "${DISPLAY:-}" ]]; then
  for socket in /tmp/.X11-unix/X*; do
    [[ -S "$socket" ]] || continue
    suffix="${socket##*/X}"
    export DISPLAY=":${suffix}"
    break
  done
fi
if [[ -z "${XAUTHORITY:-}" && -n "${XDG_RUNTIME_DIR:-}" ]]; then
  for candidate in "${XDG_RUNTIME_DIR}"/xauth_*; do
    [[ -f "$candidate" ]] || continue
    export XAUTHORITY="$candidate"
    break
  done
fi

if [[ -t 1 ]]; then
  COLOR_RED=$'\033[31m'
  COLOR_GREEN=$'\033[32m'
  COLOR_YELLOW=$'\033[33m'
  COLOR_RESET=$'\033[0m'
else
  COLOR_RED=""
  COLOR_GREEN=""
  COLOR_YELLOW=""
  COLOR_RESET=""
fi

STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
if [[ -z "${SNAPFLOW_VERIFY_ARTIFACTS:-}" ]]; then
  ARTIFACT_DIR="${VERIFY_DIR}/artifacts/$(date +%Y%m%d-%H%M%S)-${SCRIPT_NAME}"
else
  ARTIFACT_DIR="${SNAPFLOW_VERIFY_ARTIFACTS}/${SCRIPT_NAME}"
fi
mkdir -p "$ARTIFACT_DIR"
CASES_FILE="${ARTIFACT_DIR}/cases.tsv"
SUMMARY_FILE="${ARTIFACT_DIR}/summary.json"
LOG="${ARTIFACT_DIR}/snapflow.log"
: >"$CASES_FILE"
: >"$LOG"

PASS_COUNT=0
FAIL_COUNT=0
SKIP_COUNT=0
RESIDENT_PID=""
FIXTURE_PID=""
FIXTURE_TITLE="SnapFlow Verification Fixture"
CLIPBOARD_SAVED=0
CLIPBOARD_FILE="${ARTIFACT_DIR}/clipboard.before"
CLEANUP_PIDS=()

sanitize_detail() {
  printf '%s' "${1:-}" | tr '\t\r\n' '   '
}

record() {
  local status="$1"
  local name="$2"
  local detail
  detail="$(sanitize_detail "${3:-}")"
  printf '%s\t%s\t%s\n' "$status" "$name" "$detail" >>"$CASES_FILE"
  case "$status" in
    PASS) PASS_COUNT=$((PASS_COUNT + 1)) ;;
    FAIL) FAIL_COUNT=$((FAIL_COUNT + 1)) ;;
    SKIP) SKIP_COUNT=$((SKIP_COUNT + 1)) ;;
  esac
}

print_result() {
  local status="$1"
  local name="$2"
  local detail="${3:-}"
  local color=""
  case "$status" in
    PASS) color="$COLOR_GREEN" ;;
    FAIL) color="$COLOR_RED" ;;
    SKIP) color="$COLOR_YELLOW" ;;
  esac
  if [[ -n "$detail" ]]; then
    printf '%s[%s]%s %s — %s\n' "$color" "$status" "$COLOR_RESET" "$name" "$detail"
  else
    printf '%s[%s]%s %s\n' "$color" "$status" "$COLOR_RESET" "$name"
  fi
}

pass() {
  record PASS "$1" "${2:-}"
  print_result PASS "$1" "${2:-}"
}

fail_soft() {
  record FAIL "$1" "${2:-}"
  print_result FAIL "$1" "${2:-}" >&2
}

finish_with_results() {
  if (( FAIL_COUNT > 0 )); then
    finish 1
  fi
  finish 0
}

mark_skip() {
  record SKIP "$1" "${2:-}"
  print_result SKIP "$1" "${2:-}"
}

write_summary() {
  local code="$1"
  python3 - "$CASES_FILE" "$SUMMARY_FILE" "$code" "$SCRIPT_NAME" "$ARTIFACT_DIR" "$STARTED_AT" <<'PY'
import csv
import datetime
import json
import pathlib
import sys

cases_path, summary_path, code, script, artifacts, started = sys.argv[1:7]
cases = []
counts = {"PASS": 0, "FAIL": 0, "SKIP": 0}
with open(cases_path, newline="") as handle:
    for row in csv.reader(handle, delimiter="\t"):
        if len(row) < 2:
            continue
        status, name = row[0], row[1]
        detail = row[2] if len(row) > 2 else ""
        cases.append({"status": status, "name": name, "detail": detail})
        counts[status] = counts.get(status, 0) + 1
code_int = int(code)
if counts["FAIL"]:
    overall = "FAIL"
elif code_int == 77 and counts["PASS"] == 0:
    overall = "SKIP"
else:
    overall = "PASS"
payload = {
    "script": script,
    "status": overall,
    "exit_code": code_int,
    "started_at": started,
    "finished_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "counts": counts,
    "artifacts": artifacts,
    "cases": cases,
}
pathlib.Path(summary_path).write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n")
print(f"Summary: {summary_path} ({overall}: {counts['PASS']} pass, {counts['FAIL']} fail, {counts['SKIP']} skip)")
PY
}

cleanup_all() {
  set +e
  if declare -F script_cleanup >/dev/null 2>&1; then
    script_cleanup >/dev/null 2>&1 || true
  fi
  for pid in "${CLEANUP_PIDS[@]:-}"; do
    [[ -n "$pid" ]] || continue
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  if [[ -n "${FIXTURE_PID:-}" ]]; then
    kill "$FIXTURE_PID" 2>/dev/null || true
    wait "$FIXTURE_PID" 2>/dev/null || true
    FIXTURE_PID=""
  fi
  if [[ -n "${RESIDENT_PID:-}" ]]; then
    kill "$RESIDENT_PID" 2>/dev/null || true
    for _ in $(seq 1 30); do
      kill -0 "$RESIDENT_PID" 2>/dev/null || break
      sleep 0.05
    done
    kill -9 "$RESIDENT_PID" 2>/dev/null || true
    wait "$RESIDENT_PID" 2>/dev/null || true
    if [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
      rm -rf "${XDG_RUNTIME_DIR}/snapflow-kwin-p${RESIDENT_PID}-"* 2>/dev/null || true
    fi
    RESIDENT_PID=""
  fi
  if [[ "$CLIPBOARD_SAVED" -eq 1 && -f "$CLIPBOARD_FILE" ]]; then
    if command -v wl-copy >/dev/null 2>&1; then
      if [[ -s "$CLIPBOARD_FILE" ]]; then
        timeout 2 wl-copy <"$CLIPBOARD_FILE" >/dev/null 2>&1 || true
      else
        timeout 2 wl-copy --clear >/dev/null 2>&1 || true
      fi
    fi
    CLIPBOARD_SAVED=0
  fi
}

write_failure_summary_on_exit() {
  local code=$?
  trap - EXIT INT TERM
  cleanup_all
  if [[ ! -f "$SUMMARY_FILE" ]]; then
    if [[ "$code" -eq 0 ]]; then
      record SKIP "script" "script exited without finish()"
    else
      record FAIL "script" "script exited unexpectedly with code ${code}"
      if [[ -s "$LOG" ]]; then
        echo "--- tail ${LOG} ---" >&2
        tail -40 "$LOG" >&2 || true
      fi
    fi
    write_summary "$code" >/dev/null 2>&1 || true
  fi
  exit "$code"
}

trap write_failure_summary_on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

finish() {
  local code="${1:-0}"
  if [[ ! -f "$SUMMARY_FILE" ]]; then
    write_summary "$code"
  fi
  exit "$code"
}

fail() {
  local name="$1"
  local detail="${2:-}"
  record FAIL "$name" "$detail"
  print_result FAIL "$name" "$detail" >&2
  if [[ -s "$LOG" ]]; then
    echo "--- tail ${LOG} ---" >&2
    tail -40 "$LOG" >&2 || true
  fi
  finish 1
}

skip_all() {
  local name="$1"
  local detail="$2"
  record SKIP "$name" "$detail"
  print_result SKIP "$name" "$detail"
  finish 77
}

require_command() {
  local command="$1"
  local reason="${2:-required}"
  command -v "$command" >/dev/null 2>&1 || skip_all preflight "${command} not found (${reason})"
}

assert_contains() {
  local haystack="$1"
  local needle="$2"
  local name="$3"
  if [[ "$haystack" == *"$needle"* ]]; then
    pass "$name"
  else
    fail "$name" "expected to contain '${needle}'"
  fi
}

assert_equal() {
  local actual="$1"
  local expected="$2"
  local name="$3"
  if [[ "$actual" == "$expected" ]]; then
    pass "$name"
  else
    fail "$name" "expected '${expected}', got '${actual}'"
  fi
}

preflight_common() {
  [[ -x "$BIN" ]] || skip_all preflight "SnapFlow binary not executable: $BIN (set SNAPFLOW_VERIFY_BIN)"
  [[ "${XDG_SESSION_TYPE:-}" == "wayland" ]] || skip_all preflight "XDG_SESSION_TYPE is not wayland"
  [[ -n "${WAYLAND_DISPLAY:-}" ]] || skip_all preflight "WAYLAND_DISPLAY is not set"
  [[ "${XDG_CURRENT_DESKTOP:-}" == *KDE* ]] || skip_all preflight "XDG_CURRENT_DESKTOP does not contain KDE"
  require_command python3
  require_command dbus-send
  require_command busctl
  if ! "$BIN" capture-frame --list >"${ARTIFACT_DIR}/preflight-displays.txt" 2>"${ARTIFACT_DIR}/preflight-displays.err"; then
    skip_all preflight "capture-frame --list failed: $(cat "${ARTIFACT_DIR}/preflight-displays.err")"
  fi
  {
    echo "script=${SCRIPT_NAME}"
    echo "started_at=${STARTED_AT}"
    echo "binary=${BIN}"
    echo "xdg_session_type=${XDG_SESSION_TYPE:-}"
    echo "xdg_current_desktop=${XDG_CURRENT_DESKTOP:-}"
    echo "wayland_display=${WAYLAND_DISPLAY:-}"
    echo "xdg_runtime_dir=${XDG_RUNTIME_DIR:-}"
    echo "kernel=$(uname -srm)"
    echo "plasmashell=$(plasmashell --version 2>/dev/null || true)"
    echo "kwin_wayland=$(kwin_wayland --version 2>/dev/null || true)"
    if command -v dpkg-query >/dev/null 2>&1; then
      dpkg-query -W -f='xdg-desktop-portal-kde=${Version}\n' xdg-desktop-portal-kde 2>/dev/null || true
      dpkg-query -W -f='xdg-desktop-portal=${Version}\n' xdg-desktop-portal 2>/dev/null || true
    fi
    echo "capture_list:"
    sed 's/^/  /' "${ARTIFACT_DIR}/preflight-displays.txt"
  } >"${ARTIFACT_DIR}/env.txt"
}

refresh_displays() {
  local prefix="$1"
  "$BIN" capture-frame --list >"${prefix}.txt" 2>"${prefix}.err" || return 1
  python3 "${VERIFY_DIR}/capture_list.py" <"${prefix}.txt" >"${prefix}.json"
}

log_count() {
  local pattern="$1"
  if [[ ! -f "$LOG" ]]; then
    echo 0
    return
  fi
  grep -Fc -- "$pattern" "$LOG" 2>/dev/null || true
}

wait_log_count() {
  local pattern="$1"
  local minimum="$2"
  local timeout_seconds="${3:-10}"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    if (( $(log_count "$pattern") > minimum )); then
      return 0
    fi
    sleep 0.05
  done
  return 1
}

wait_log_contains() {
  local pattern="$1"
  local timeout_seconds="${2:-10}"
  wait_log_count "$pattern" 0 "$timeout_seconds"
}

start_resident() {
  if pgrep -x snapflow >/dev/null 2>&1; then
    fail "resident start" "SnapFlow is already running; stop existing instances first"
  fi
  : >"$LOG"
  setsid env SNAPFLOW_DIAG=1 "$BIN" run >>"$LOG" 2>&1 &
  RESIDENT_PID=$!
  local deadline=$(( $(date +%s%3N) + 30000 ))
  while (( $(date +%s%3N) < deadline )); do
    if ! kill -0 "$RESIDENT_PID" 2>/dev/null; then
      fail "resident start" "SnapFlow exited during startup"
    fi
    if grep -Fq "[diag] resident ready" "$LOG"; then
      sleep 0.2
      pass "resident start" "pid=${RESIDENT_PID}"
      return 0
    fi
    sleep 0.1
  done
  fail "resident start" "timed out waiting for resident ready log"
}

stop_resident() {
  if [[ -z "${RESIDENT_PID:-}" ]]; then
    return 0
  fi
  local pid="$RESIDENT_PID"
  kill "$pid" 2>/dev/null || true
  for _ in $(seq 1 40); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.05
  done
  kill -9 "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  RESIDENT_PID=""
  if [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
    rm -rf "${XDG_RUNTIME_DIR}/snapflow-kwin-p${pid}-"* 2>/dev/null || true
  fi
}

save_clipboard() {
  if ! command -v wl-paste >/dev/null 2>&1; then
    return 0
  fi
  if timeout 2 wl-paste --no-newline >"$CLIPBOARD_FILE" 2>/dev/null; then
    CLIPBOARD_SAVED=1
  else
    : >"$CLIPBOARD_FILE"
    CLIPBOARD_SAVED=1
  fi
}

clipboard_text() {
  timeout 3 wl-paste --no-newline 2>/dev/null || true
}

wait_clipboard() {
  local expected="$1"
  local timeout_seconds="${2:-8}"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    if [[ "$(clipboard_text)" == "$expected" ]]; then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

ensure_kwin_probe() {
  if [[ ! -x "$KPROBE" || "${REPO_ROOT}/examples/kwin_probe.rs" -nt "$KPROBE" ]]; then
    if ! cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" --quiet --example kwin_probe >"${ARTIFACT_DIR}/kwin-probe-build.log" 2>&1; then
      fail "kwin_probe build" "cargo build --example kwin_probe failed; see ${ARTIFACT_DIR}/kwin-probe-build.log"
    fi
  fi
}

kwin_probe() {
  ensure_kwin_probe
  "$KPROBE" "$@"
}

kwin_probe_file() {
  local path="$1"
  shift
  kwin_probe "$@" >"$path" 2>"${path}.err" || return 1
}

kwin_has_window() {
  local title="$1"
  local probe_file="$2"
  python3 - "$title" "$probe_file" <<'PY'
import json, sys
title, path = sys.argv[1:3]
data = json.load(open(path))
for window in data.get("windows", []):
    if window.get("caption") == title or window.get("captionNormal") == title:
        if not window.get("deleted") and not window.get("minimized"):
            raise SystemExit(0)
raise SystemExit(1)
PY
}

require_fixture_env() {
  if ! python3 -c 'import tkinter' >/dev/null 2>&1; then
    skip_all fixture "python3 tkinter is not available"
  fi
  [[ -n "${DISPLAY:-}" ]] || skip_all fixture "DISPLAY is not set for the Tk fixture"
}

start_fixture() {
  require_fixture_env
  local geometry="${1:-980x360+140+120}"
  python3 "${VERIFY_DIR}/fixture.py" --geometry "$geometry" --title "$FIXTURE_TITLE" \
    >"${ARTIFACT_DIR}/fixture.log" 2>&1 &
  FIXTURE_PID=$!
  local deadline=$(( $(date +%s%3N) + 8000 ))
  local out="${ARTIFACT_DIR}/fixture-probe.json"
  while (( $(date +%s%3N) < deadline )); do
    if ! kill -0 "$FIXTURE_PID" 2>/dev/null; then
      fail "fixture start" "fixture exited; see ${ARTIFACT_DIR}/fixture.log"
    fi
    if kwin_probe_file "$out" && python3 - "$FIXTURE_PID" "$FIXTURE_TITLE" "$out" <<'PY'
import json, sys
pid, title, path = int(sys.argv[1]), sys.argv[2], sys.argv[3]
data = json.load(open(path))
for window in data.get("windows", []):
    if int(window.get("pid", -1)) == pid and (
        window.get("caption") == title or window.get("captionNormal") == title
    ):
        raise SystemExit(0)
raise SystemExit(1)
PY
    then
      pass "fixture start" "pid=${FIXTURE_PID}"
      return 0
    fi
    sleep 0.1
  done
  fail "fixture start" "timed out waiting for fixture window"
}

move_fixture() {
  local x="$1"
  local y="$2"
  local width="$3"
  local height="$4"
  [[ -n "${FIXTURE_PID:-}" ]] || fail "fixture move" "fixture is not running"
  ensure_kwin_probe
  if ! "$KPROBE" move-window "$FIXTURE_PID" "$FIXTURE_TITLE" "$x" "$y" "$width" "$height" \
    >"${ARTIFACT_DIR}/fixture-move.json" 2>&1; then
    fail "fixture move" "could not move fixture to ${x},${y} ${width}x${height}"
  fi
}

signal_cli_capture() {
  local action="${1:-clipboard}"
  local display="${2:-}"
  local args=("$BIN" capture "--action" "$action")
  if [[ -n "$display" ]]; then
    args+=("--display" "$display")
  fi
  timeout 10 "${args[@]}"
}

last_log_line() {
  local pattern="$1"
  if [[ ! -f "$LOG" ]]; then
    return 1
  fi
  grep -F -- "$pattern" "$LOG" | tail -n 1 || true
}

prepare_fixture_selection() {
  local display="$1"
  local prefix="$2"
  if ! "$BIN" capture-frame --display "$display" --output "${prefix}.png" --json \
    >"${prefix}-capture.json" 2>"${prefix}-capture.err"; then
    return 1
  fi
  if ! "$BIN" ocr "${prefix}.png" --json >"${prefix}-ocr.json" 2>"${prefix}-ocr.err"; then
    return 1
  fi
  python3 - "${prefix}-capture.json" "${prefix}-ocr.json" "${prefix}-selection.json" <<'PY'
import json
import sys

capture_path, ocr_path, output_path = sys.argv[1:4]
capture = json.load(open(capture_path))
ocr = json.load(open(ocr_path))
display = capture["display"]
bounds = display["logical_bounds"]
frame = capture["frame"]
markers = ("snapflow", "hello", "second", "ocr test", "你好")

def matches(text):
    lowered = text.strip().lower()
    return any(marker in lowered for marker in markers)

rects = []
for block in ocr.get("blocks", []):
    if not matches(block.get("text", "")):
        continue
    quad = block.get("quad") or []
    if len(quad) < 3:
        continue
    xs = [float(point[0]) for point in quad]
    ys = [float(point[1]) for point in quad]
    rects.append((min(xs), min(ys), max(xs), max(ys)))

if not rects:
    texts = [block.get("text", "") for block in ocr.get("blocks", [])]
    raise SystemExit(f"fixture text not found in OCR output; blocks={texts!r}")

pad = 4.0
left = max(0.0, min(rect[0] for rect in rects) - pad)
top = max(0.0, min(rect[1] for rect in rects) - pad)
right = min(float(frame["width"] - 1), max(rect[2] for rect in rects) + pad)
bottom = min(float(frame["height"] - 1), max(rect[3] for rect in rects) + pad)

scale_x = float(bounds["width"]) / float(frame["width"])
scale_y = float(bounds["height"]) / float(frame["height"])
logical = {
    "x1": float(bounds["x"]) + left * scale_x,
    "y1": float(bounds["y"]) + top * scale_y,
    "x2": float(bounds["x"]) + right * scale_x,
    "y2": float(bounds["y"]) + bottom * scale_y,
}
pixel = {"x1": left, "y1": top, "x2": right, "y2": bottom}
json.dump(
    {"display": display, "frame": frame, "pixel": pixel, "logical": logical},
    open(output_path, "w"),
    ensure_ascii=False,
    indent=2,
)
PY
}

prepare_fixture_blank_selection() {
  local prefix="$2"
  local probe="${ARTIFACT_DIR}/fixture-blank-probe.json"
  [[ -n "${FIXTURE_PID:-}" ]] || return 1
  ensure_kwin_probe
  "$KPROBE" >"$probe" 2>"${probe}.err" || return 1
  python3 - "$FIXTURE_PID" "$FIXTURE_TITLE" "$probe" "${prefix}-selection.json" <<'PY'
import json
import sys

pid, title, probe_path, output_path = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
probe = json.load(open(probe_path))
geometry = None
for window in probe.get("windows", []):
    if int(window.get("pid", -1)) != pid:
        continue
    if window.get("caption") != title and window.get("captionNormal") != title:
        continue
    geometry = window.get("geometry")
    break
if not geometry:
    raise SystemExit("fixture window not found")
bounds = geometry
logical = {
    "x1": float(bounds["x"]) + 20.0,
    "y1": float(bounds["y"]) + float(bounds["height"]) - 60.0,
    "x2": float(bounds["x"]) + 140.0,
    "y2": float(bounds["y"]) + float(bounds["height"]) - 20.0,
}
json.dump({"logical": logical, "geometry": geometry}, open(output_path, "w"), indent=2)
PY
}

selection_field() {
  local selection_file="$1"
  local field="$2"
  python3 - "$selection_file" "$field" <<'PY'
import json, sys
path, field = sys.argv[1:3]
data = json.load(open(path))["logical"]
value = data[field]
print(f"{value:.2f}")
PY
}

drag_selection() {
  local selection_file="$1"
  local x1 y1 x2 y2
  x1="$(selection_field "$selection_file" x1)"
  y1="$(selection_field "$selection_file" y1)"
  x2="$(selection_field "$selection_file" x2)"
  y2="$(selection_field "$selection_file" y2)"
  python3 "${VERIFY_DIR}/uinput.py" drag "$x1" "$y1" "$x2" "$y2"
}

has_ocr_model() {
  local root="${SNAPFLOW_MODEL_DIR:-${XDG_CONFIG_HOME:-${HOME}/.config}/snapflow/models/pp-ocrv6-small/1.0.0}"
  [[ -d "$root" ]]
}

wait_window_active() {
  local title="$1"
  local timeout_seconds="${2:-8}"
  local out="${ARTIFACT_DIR}/kwin-active-probe.json"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    if kwin_probe_file "$out" && python3 - "$title" "$out" <<'PY'
import json, sys
title, path = sys.argv[1:3]
data = json.load(open(path))
for window in data.get("windows", []):
    if window.get("caption") == title or window.get("captionNormal") == title:
        if window.get("active") and not window.get("deleted") and not window.get("minimized"):
            raise SystemExit(0)
raise SystemExit(1)
PY
    then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

wait_window_title() {
  local title="$1"
  local present="$2"
  local timeout_seconds="${3:-8}"
  local out="${ARTIFACT_DIR}/kwin-window-probe-${title//[^A-Za-z0-9]/_}.json"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  while (( $(date +%s%3N) < deadline )); do
    if kwin_probe_file "$out"; then
      if kwin_has_window "$title" "$out"; then
        [[ "$present" == "present" ]] && return 0
      else
        [[ "$present" == "absent" ]] && return 0
      fi
    fi
    sleep 0.1
  done
  return 1
}
