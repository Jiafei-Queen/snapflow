#!/usr/bin/env bash
# Interactive hotplug verification for Plasma Wayland.
# Requires at least two outputs and a human to plug/unplug or disable an output.

SCRIPT_NAME="20-hotplug"
source "$(dirname "$0")/lib.sh"

TARGET_NAME=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      [[ $# -ge 2 ]] || { echo "--target requires an output name" >&2; exit 2; }
      TARGET_NAME="$2"
      shift 2
      ;;
    -h|--help)
      echo "usage: $0 [--target <output-name>]"
      exit 0
      ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

preflight_common
require_command loginctl
require_command kscreen-doctor

baseline="${ARTIFACT_DIR}/displays-baseline"
refresh_displays "$baseline" || fail "display list" "capture-frame --list failed"
count="$(python3 - "$baseline.json" <<'PY'
import json, sys
print(len(json.load(open(sys.argv[1]))["displays"]))
PY
)"
(( count >= 2 )) || skip_all "multi-output hotplug" "requires at least 2 outputs (found ${count})"
[[ -t 0 ]] || skip_all "multi-output hotplug" "interactive terminal required to plug/unplug outputs"

if [[ -z "$TARGET_NAME" ]]; then
  TARGET_NAME="$(python3 - "$baseline.json" <<'PY'
import json, sys
displays = [d for d in json.load(open(sys.argv[1]))["displays"] if d.get("name")]
print(displays[-1]["name"])
PY
)"
fi
if ! python3 - "$baseline.json" "$TARGET_NAME" <<'PY'
import json, sys
names = {d.get("name") for d in json.load(open(sys.argv[1]))["displays"]}
sys.exit(0 if sys.argv[2] in names else 1)
PY
then
  fail "hotplug target" "output ${TARGET_NAME} is not currently present"
fi

display_present() {
  local json_file="$1"
  local name="$2"
  python3 - "$json_file" "$name" <<'PY'
import json, sys
names = {d.get("name") for d in json.load(open(sys.argv[1]))["displays"]}
raise SystemExit(0 if sys.argv[2] in names else 1)
PY
}

wait_display_state() {
  local name="$1"
  local want_present="$2"
  local timeout_seconds="$3"
  local deadline=$(( $(date +%s%3N) + timeout_seconds * 1000 ))
  local iteration=0
  while (( $(date +%s%3N) < deadline )); do
    local prefix="${ARTIFACT_DIR}/poll-${name//[^A-Za-z0-9_.-]/_}-${iteration}"
    iteration=$((iteration + 1))
    if refresh_displays "$prefix"; then
      if display_present "${prefix}.json" "$name"; then
        [[ "$want_present" == "present" ]] && return 0
      else
        [[ "$want_present" == "absent" ]] && return 0
      fi
    fi
    sleep 0.5
  done
  return 1
}

other_name="$(python3 - "$baseline.json" "$TARGET_NAME" <<'PY'
import json, sys
for display in json.load(open(sys.argv[1]))["displays"]:
    name = display.get("name")
    if name and name != sys.argv[2]:
        print(name)
        break
PY
)"

prompt_enter() {
  local message="$1"
  echo
  echo "$message"
  echo "完成后按 Enter 继续..."
  read -r _
}

start_resident

prompt_enter "请断开/关闭/禁用输出 ${TARGET_NAME}。"
if ! wait_display_state "$TARGET_NAME" absent 60; then
  fail "hotplug idle removal" "${TARGET_NAME} did not disappear from capture-frame --list"
fi
pass "hotplug idle removal" "${TARGET_NAME} removed from list"

missing_png="${ARTIFACT_DIR}/removed-output.png"
if timeout 10 "$BIN" capture-frame --display "$TARGET_NAME" --output "$missing_png" --json \
  >"${ARTIFACT_DIR}/removed-output.out" 2>"${ARTIFACT_DIR}/removed-output.err"; then
  fail_soft "hotplug removed output error" "capture succeeded for removed output"
else
  [[ ! -e "$missing_png" ]] && pass "hotplug removed output error" || fail_soft "hotplug removed output error" "output file was created"
fi

remaining_png="${ARTIFACT_DIR}/remaining-output.png"
if timeout 10 "$BIN" capture-frame --display "$other_name" --output "$remaining_png" --json \
  >"${ARTIFACT_DIR}/remaining-output.json" 2>"${ARTIFACT_DIR}/remaining-output.err"; then
  pass "hotplug remaining output capture" "$other_name"
else
  fail_soft "hotplug remaining output capture" "capture failed for remaining output ${other_name}"
fi

prompt_enter "请重新连接/启用输出 ${TARGET_NAME}。"
if ! wait_display_state "$TARGET_NAME" present 60; then
  fail "hotplug reconnect" "${TARGET_NAME} did not reappear"
fi
restored="${ARTIFACT_DIR}/displays-restored"
refresh_displays "$restored" || fail "hotplug reconnect" "refresh failed"
if python3 - "$baseline.json" "$restored.json" "$TARGET_NAME" <<'PY'
import json, sys
a = next(d for d in json.load(open(sys.argv[1]))["displays"] if d.get("name") == sys.argv[3])
b = next(d for d in json.load(open(sys.argv[2]))["displays"] if d.get("name") == sys.argv[3])
assert a["id"] == b["id"], (a["id"], b["id"])
PY
then
  pass "hotplug reconnect" "DisplayId stable after reconnect"
else
  fail_soft "hotplug reconnect" "DisplayId changed after reconnect"
fi

prompt_enter "按 Enter 后将在 ${TARGET_NAME} 上打开覆盖层；覆盖层出现后请在 20 秒内断开/关闭 ${TARGET_NAME}。"
baseline_presented="$(log_count "overlay Presented received")"
baseline_done="$(log_count "outcome: done")"
signal_cli_capture clipboard "$TARGET_NAME" || fail "hotplug active overlay" "capture command failed"
if ! wait_log_count "overlay Presented received" "$baseline_presented" 12; then
  fail "hotplug active overlay" "overlay was not presented"
fi
if ! wait_display_state "$TARGET_NAME" absent 30; then
  fail "hotplug active overlay" "timed out waiting for output removal during overlay"
fi
if wait_window_title "SnapFlow Overlay" absent 6; then
  pass "hotplug active overlay closes" "overlay removed after output loss"
else
  fail_soft "hotplug active overlay closes" "overlay still present after output removal"
fi
if (( $(log_count "outcome: done") > baseline_done )); then
  fail_soft "hotplug active overlay cancels OCR" "OCR completed after output removal"
else
  pass "hotplug active overlay cancels OCR" "no OCR result submitted"
fi

prompt_enter "请重新连接/启用输出 ${TARGET_NAME}。"
if ! wait_display_state "$TARGET_NAME" present 60; then
  fail "hotplug restore after overlay" "${TARGET_NAME} did not reappear"
fi
baseline_presented="$(log_count "overlay Presented received")"
signal_cli_capture clipboard "$other_name" || fail "hotplug next trigger" "capture command failed"
if wait_log_count "overlay Presented received" "$baseline_presented" 12; then
  pass "hotplug next trigger" "${other_name} works after hotplug"
  python3 "${VERIFY_DIR}/uinput.py" key esc >/dev/null 2>&1 || true
  wait_window_title "SnapFlow Overlay" absent 5 || true
else
  fail_soft "hotplug next trigger" "overlay did not appear after reconnect"
fi

before_config="${ARTIFACT_DIR}/displays-before-config"
refresh_displays "$before_config" || fail "display config change" "refresh failed"
prompt_enter "可选：修改任意输出的缩放或分辨率（例如 125%）；不测试请直接按 Enter。"
after_config="${ARTIFACT_DIR}/displays-after-config"
refresh_displays "$after_config" || fail "display config change" "refresh failed"
if python3 - "$before_config.json" "$after_config.json" <<'PY'
import json, sys
a = json.load(open(sys.argv[1]))["displays"]
b = json.load(open(sys.argv[2]))["displays"]
def key(displays):
    return sorted((d.get("name"), d.get("id"), d.get("logical"), d.get("scale")) for d in displays)
raise SystemExit(0 if key(a) != key(b) else 1)
PY
then
  changed_name="$(python3 - "$after_config.json" <<'PY'
import json, sys
for display in json.load(open(sys.argv[1]))["displays"]:
    if display.get("name"):
        print(display["name"])
        break
PY
)"
  changed_png="${ARTIFACT_DIR}/after-config-change.png"
  if timeout 10 "$BIN" capture-frame --display "$changed_name" --output "$changed_png" --json \
    >"${ARTIFACT_DIR}/after-config-change.json" 2>"${ARTIFACT_DIR}/after-config-change.err" \
    && python3 - "${ARTIFACT_DIR}/after-config-change.json" <<'PY'
import json, sys
frame = json.load(open(sys.argv[1]))
assert frame["display"]["pixel_size"] == [frame["frame"]["width"], frame["frame"]["height"]]
PY
  then
    pass "display config change" "${changed_name} geometry/scale reflected in new capture"
  else
    fail_soft "display config change" "capture metadata did not follow updated output config"
  fi
else
  mark_skip "display config change" "no scale/resolution change detected"
fi

finish_with_results
