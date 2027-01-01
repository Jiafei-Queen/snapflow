#!/usr/bin/env bash
# Run all non-interactive Plasma Wayland verification suites.

set -uo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
SUITES=(
  "10-display-mapping.sh"
  "40-tray.sh"
  "50-notifications.sh"
  "60-kwin-compat.sh"
  "90-regression.sh"
)

overall=0
for suite in "${SUITES[@]}"; do
  echo
  echo "=== ${suite} ==="
  bash "${DIR}/${suite}"
  status=$?
  if [[ $status -eq 77 ]]; then
    echo "SKIP: ${suite}"
  elif [[ $status -ne 0 ]]; then
    overall=1
  fi
done

echo
echo "Interactive suites run separately:"
echo "  bash ${DIR}/20-hotplug.sh [--target OUTPUT]"
echo "  bash ${DIR}/30-lock-resume.sh [--include-suspend]"

exit "$overall"
