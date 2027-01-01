#!/usr/bin/env bash
set -euo pipefail

# SnapFlow Linux 用户级开发集成安装脚本。
# 将 snapflow.desktop 与应用图标安装至 XDG_DATA_HOME（默认 ~/.local/share），
# 并使用 desktop-file-validate 校验桌面文件，便于验证 KDE 受限接口与桌面集成。

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
TEMPLATE="${REPO_ROOT}/assets/linux/snapflow.desktop"

DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
BIN_PATH=""
UNINSTALL=0

usage() {
    cat <<'EOF'
Usage: tools/package/linux-install-user.sh [OPTIONS]

Options:
  --bin <path>       Path to the snapflow binary (default: target/release/snapflow or target/debug/snapflow)
  --data-dir <dir>   Target XDG data directory (default: $XDG_DATA_HOME or ~/.local/share)
  --uninstall        Remove installed user-level desktop entry and icons
  -h, --help         Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --bin)
            [[ $# -ge 2 ]] || { echo "Error: --bin requires a path" >&2; exit 2; }
            BIN_PATH="$2"
            shift 2
            ;;
        --data-dir)
            [[ $# -ge 2 ]] || { echo "Error: --data-dir requires a directory" >&2; exit 2; }
            DATA_DIR="$2"
            shift 2
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

APPS_DIR="${DATA_DIR}/applications"
ICONS_DIR="${DATA_DIR}/icons/hicolor"
DESKTOP_DEST="${APPS_DIR}/snapflow.desktop"

if [[ "${UNINSTALL}" -eq 1 ]]; then
    rm -f "${DESKTOP_DEST}"
    for size in 16 24 32 48 64 128 256 512; do
        rm -f "${ICONS_DIR}/${size}x${size}/apps/snapflow.png"
    done
    rm -f "${ICONS_DIR}/scalable/apps/snapflow.svg"
    rm -f "${ICONS_DIR}/symbolic/apps/snapflow-symbolic.svg"
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "${APPS_DIR}" >/dev/null 2>&1 || true
    fi
    echo "Removed SnapFlow user desktop integration from ${DATA_DIR}"
    exit 0
fi

if [[ -z "${BIN_PATH}" ]]; then
    if [[ -x "${REPO_ROOT}/target/release/snapflow" ]]; then
        BIN_PATH="${REPO_ROOT}/target/release/snapflow"
    elif [[ -x "${REPO_ROOT}/target/debug/snapflow" ]]; then
        BIN_PATH="${REPO_ROOT}/target/debug/snapflow"
    else
        BIN_PATH="${REPO_ROOT}/target/debug/snapflow"
    fi
fi

if [[ "${BIN_PATH}" != /* ]]; then
    BIN_PATH="$(pwd)/${BIN_PATH}"
fi

# 按 FreeDesktop Desktop Entry 规范转义 Exec 参数。
escape_desktop_exec() {
    local arg="$1"
    if [[ -z "${arg}" || "${arg}" =~ [[:space:]\"\'\\\>\<\~\|\&\;\$\*\?\#\(\)\`] ]]; then
        arg="${arg//\\/\\\\}"
        arg="${arg//\"/\\\"}"
        arg="${arg//\`/\\\`}"
        arg="${arg//\$/\\\$}"
        arg="\"${arg}\""
    fi
    arg="${arg//%/%%}"
    arg="${arg//\\/\\\\}"
    printf '%s' "${arg}"
}

ESCAPED_BIN="$(escape_desktop_exec "${BIN_PATH}")"

mkdir -p "${APPS_DIR}"
TMP_DESKTOP="$(mktemp "${APPS_DIR}/.snapflow.XXXXXX.desktop")"
trap 'rm -f "${TMP_DESKTOP}"' EXIT

while IFS= read -r line; do
    if [[ "${line}" == Exec=* ]]; then
        printf 'Exec=%s desktop start\n' "${ESCAPED_BIN}" >> "${TMP_DESKTOP}"
    else
        printf '%s\n' "${line}" >> "${TMP_DESKTOP}"
    fi
done < "${TEMPLATE}"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "${TMP_DESKTOP}"
else
    echo "Warning: desktop-file-validate not found; skipping validation" >&2
fi

mv -f "${TMP_DESKTOP}" "${DESKTOP_DEST}"
chmod 0644 "${DESKTOP_DEST}"

for size in 16 24 32 48 64 128 256 512; do
    src="${REPO_ROOT}/assets/icons/app/linux/${size}.png"
    if [[ -f "${src}" ]]; then
        mkdir -p "${ICONS_DIR}/${size}x${size}/apps"
        install -m 0644 "${src}" "${ICONS_DIR}/${size}x${size}/apps/snapflow.png"
    fi
done

if [[ -f "${REPO_ROOT}/assets/icons/src/snapflow-light.svg" ]]; then
    mkdir -p "${ICONS_DIR}/scalable/apps"
    install -m 0644 "${REPO_ROOT}/assets/icons/src/snapflow-light.svg" "${ICONS_DIR}/scalable/apps/snapflow.svg"
fi

if [[ -f "${REPO_ROOT}/assets/icons/src/snapflow-tray-template.svg" ]]; then
    mkdir -p "${ICONS_DIR}/symbolic/apps"
    install -m 0644 "${REPO_ROOT}/assets/icons/src/snapflow-tray-template.svg" "${ICONS_DIR}/symbolic/apps/snapflow-symbolic.svg"
fi

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${APPS_DIR}" >/dev/null 2>&1 || true
fi

if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -f "${ICONS_DIR}/index.theme" ]]; then
    gtk-update-icon-cache -q -t -f "${ICONS_DIR}" >/dev/null 2>&1 || true
fi

echo "Installed SnapFlow desktop entry: ${DESKTOP_DEST}"
echo "Exec target: ${BIN_PATH}"
