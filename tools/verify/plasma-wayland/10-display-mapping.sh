#!/usr/bin/env bash
# Verify output enumeration, capture metadata, pointer targeting, and OCR mapping.

SCRIPT_NAME="10-display-mapping"
source "$(dirname "$0")/lib.sh"

RUN_OCR=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-ocr) RUN_OCR=0; shift ;;
    -h|--help) echo "usage: $0 [--no-ocr]"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

preflight_common
require_command wl-paste
require_command wl-copy
ensure_kwin_probe

baseline="${ARTIFACT_DIR}/displays-baseline"
refresh_displays "$baseline" || fail "display list" "capture-frame --list failed"
display_count="$(python3 - "$baseline.json" <<'PY'
import json, sys
print(len(json.load(open(sys.argv[1]))["displays"]))
PY
)"
(( display_count >= 1 )) || fail "display list" "no outputs returned"
pass "display list" "${display_count} output(s)"

mapfile -t display_names < <(python3 - "$baseline.json" <<'PY'
import json, sys
for display in json.load(open(sys.argv[1]))["displays"]:
    if display.get("name"):
        print(display["name"])
PY
)
(( ${#display_names[@]} >= 1 )) || fail "display names" "outputs had no names"

for name in "${display_names[@]}"; do
  prefix_safe="${name//[^A-Za-z0-9_.-]/_}"
  first="${ARTIFACT_DIR}/display-${prefix_safe}-1"
  second="${ARTIFACT_DIR}/display-${prefix_safe}-2"
  refresh_displays "$first" || fail "display stable ${name}" "list failed"
  refresh_displays "$second" || fail "display stable ${name}" "list failed"
  if python3 - "$first.json" "$second.json" "$name" <<'PY'
import json, sys
a, b, name = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), sys.argv[3]
da = next((d for d in a["displays"] if d.get("name") == name), None)
db = next((d for d in b["displays"] if d.get("name") == name), None)
assert da and db, "display missing"
for key in ("id", "name", "logical", "scale"):
    assert da[key] == db[key], f"{key}: {da[key]} != {db[key]}"
PY
  then
    pass "display metadata stable" "$name"
  else
    fail "display metadata stable" "$name"
  fi

  frame_png="${ARTIFACT_DIR}/frame-${prefix_safe}.png"
  frame_json="${ARTIFACT_DIR}/frame-${prefix_safe}.json"
  if ! "$BIN" capture-frame --display "$name" --output "$frame_png" --json \
    >"$frame_json" 2>"${ARTIFACT_DIR}/frame-${prefix_safe}.err"; then
    fail "capture frame ${name}" "$(cat "${ARTIFACT_DIR}/frame-${prefix_safe}.err")"
  fi
  png_json="${ARTIFACT_DIR}/frame-${prefix_safe}-png.json"
  python3 "${VERIFY_DIR}/png_info.py" "$frame_png" >"$png_json" || fail "frame PNG ${name}" "png_info failed"
  if ! python3 - "$name" "$frame_json" "$png_json" "$first.json" <<'PY'
import json, sys
name, frame_path, png_path, list_path = sys.argv[1:5]
frame = json.load(open(frame_path))
png = json.load(open(png_path))
listed = next(d for d in json.load(open(list_path))["displays"] if d.get("name") == name)
display = frame["display"]
assert display.get("name") == name, display
assert display.get("pixel_size") == [frame["frame"]["width"], frame["frame"]["height"]], display
assert png["width"] == frame["frame"]["width"] and png["height"] == frame["frame"]["height"], png
assert png["alpha_min"] == 255 and png["alpha_max"] == 255, png
assert abs(display["logical_bounds"]["x"] - listed["logical"]["x"]) < 0.01
assert abs(display["logical_bounds"]["width"] - listed["logical"]["width"]) < 0.01
PY
  then
    fail "capture frame ${name}" "metadata or PNG validation failed"
  fi
  pass "capture frame ${name}" "$(python3 - "$frame_json" <<'PY'
import json, sys
f = json.load(open(sys.argv[1]))
print(f"{f['frame']['width']}x{f['frame']['height']}")
PY
)"
done

invalid_name="SnapFlow-Not-A-Display-$$"
invalid_output="${ARTIFACT_DIR}/invalid-display.png"
if timeout 10 "$BIN" capture-frame --display "$invalid_name" --output "$invalid_output" --json \
  >"${ARTIFACT_DIR}/invalid-display.out" 2>"${ARTIFACT_DIR}/invalid-display.err"; then
  fail "invalid display rejected" "capture succeeded for ${invalid_name}"
fi
[[ ! -e "$invalid_output" ]] || fail "invalid display rejected" "output file was created"
pass "invalid display rejected" "no output file"

start_resident
save_clipboard

for name in "${display_names[@]}"; do
  prefix_safe="${name//[^A-Za-z0-9_.-]/_}"
  display_json="${ARTIFACT_DIR}/display-${prefix_safe}-1.json"
  read -r center_x center_y < <(python3 - "$display_json" "$name" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
d = next(d for d in data["displays"] if d.get("name") == sys.argv[2])
b = d["logical"]
print(f"{b['x'] + b['width'] * 0.5:.2f} {b['y'] + b['height'] * 0.35:.2f}")
PY
  )
  python3 "${VERIFY_DIR}/uinput.py" move "$center_x" "$center_y" \
    >"${ARTIFACT_DIR}/move-${prefix_safe}.log" 2>&1 \
    || fail "pointer target ${name}" "uinput move failed"
  cursor_check="${ARTIFACT_DIR}/cursor-${prefix_safe}"
  refresh_displays "$cursor_check" || fail "pointer target ${name}" "list failed after move"
  if ! python3 - "$cursor_check.json" "$name" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
name = sys.argv[2]
d = next(d for d in data["displays"] if d.get("name") == name)
x, y = data["cursor"]
b = d["logical"]
assert b["x"] <= x < b["x"] + b["width"], (x, b)
assert b["y"] <= y < b["y"] + b["height"], (y, b)
PY
  then
    fail "pointer target ${name}" "cursor did not land in output after uinput move"
  fi
  pass "pointer target ${name}"

  baseline_presented="$(log_count "overlay Presented received")"
  signal_cli_capture clipboard || fail "auto target ${name}" "snapflow capture failed"
  if ! wait_log_count "overlay Presented received" "$baseline_presented" 12; then
    fail "auto target ${name}" "overlay not presented"
  fi
  issued_line="$(last_log_line "overlay present issued")"
  if [[ "$issued_line" == *"(${name})"* ]]; then
    pass "auto target ${name}" "selected cursor output"
  else
    fail "auto target ${name}" "expected (${name}), got: ${issued_line}"
  fi
  probe="${ARTIFACT_DIR}/overlay-probe-${prefix_safe}.json"
  kwin_probe_file "$probe" || fail "overlay geometry ${name}" "kwin probe failed"
  if ! python3 - "$probe" "$display_json" "$name" <<'PY'
import json, sys
probe, list_path, name = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), sys.argv[3]
target = next(d for d in list_path["displays"] if d.get("name") == name)["logical"]
overlay = next((w for w in probe.get("windows", []) if w.get("caption") == "SnapFlow Overlay"), None)
assert overlay, "overlay window missing"
assert overlay.get("active"), "overlay not active"
g = overlay["geometry"]
for key in ("x", "y", "width", "height"):
    assert abs(float(g[key]) - float(target[key])) <= 2.0, (key, g, target)
PY
  then
    fail "overlay geometry ${name}" "overlay geometry or focus mismatch"
  fi
  pass "overlay geometry ${name}"

  python3 "${VERIFY_DIR}/uinput.py" key esc >/dev/null 2>"${ARTIFACT_DIR}/esc-${prefix_safe}.err" \
    || fail "overlay dismiss ${name}" "uinput esc failed"
  wait_window_title "SnapFlow Overlay" absent 5 || fail "overlay dismiss ${name}" "overlay did not close"
  pass "overlay dismiss ${name}"
done

if (( RUN_OCR == 0 )); then
  mark_skip "fixture OCR mapping" "--no-ocr requested"
elif ! has_ocr_model; then
  mark_skip "fixture OCR mapping" "OCR model not installed"
else
  start_fixture
  for name in "${display_names[@]}"; do
    prefix_safe="${name//[^A-Za-z0-9_.-]/_}"
    display_json="${ARTIFACT_DIR}/display-${prefix_safe}-1.json"
    read -r fx fy fw fh < <(python3 - "$display_json" "$name" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
d = next(d for d in data["displays"] if d.get("name") == sys.argv[2])
b = d["logical"]
w = min(900.0, max(400.0, b["width"] - 80.0))
h = 340.0
x = b["x"] + (b["width"] - w) / 2.0
y = b["y"] + max(60.0, (b["height"] - h) / 3.0)
print(f"{x:.2f} {y:.2f} {w:.2f} {h:.2f}")
PY
    )
    move_fixture "$fx" "$fy" "$fw" "$fh"
    sleep 0.3
    selection_prefix="${ARTIFACT_DIR}/selection-${prefix_safe}"
    prepare_fixture_selection "$name" "$selection_prefix" \
      || fail "OCR mapping ${name}" "could not derive fixture selection; see ${selection_prefix}-ocr.err"
    baseline_presented="$(log_count "overlay Presented received")"
    baseline_done="$(log_count "outcome: done")"
    signal_cli_capture clipboard "$name" || fail "OCR mapping ${name}" "capture command failed"
    if ! wait_log_count "overlay Presented received" "$baseline_presented" 12; then
      fail "OCR mapping ${name}" "overlay not presented"
    fi
    drag_selection "${selection_prefix}-selection.json" >/dev/null 2>"${ARTIFACT_DIR}/drag-${prefix_safe}.err" \
      || fail "OCR mapping ${name}" "drag failed"
    python3 "${VERIFY_DIR}/uinput.py" key enter >/dev/null 2>"${ARTIFACT_DIR}/enter-${prefix_safe}.err" \
      || fail "OCR mapping ${name}" "enter failed"
    if ! wait_log_count "outcome: done" "$baseline_done" 12; then
      fail "OCR mapping ${name}" "OCR did not complete"
    fi
    clipboard="$(clipboard_text)"
    if [[ "$clipboard" == *"SnapFlow"* && "$clipboard" == *"Hello"* && "$clipboard" == *"1234567890"* ]]; then
      pass "OCR mapping ${name}" "selection mapped to fixture text"
    else
      fail "OCR mapping ${name}" "unexpected clipboard: ${clipboard:0:160}"
    fi
    wait_window_title "SnapFlow Overlay" absent 5 || fail "OCR overlay dismiss ${name}" "overlay still visible"
  done
fi

finish_with_results
