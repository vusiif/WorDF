#!/usr/bin/env bash
# WorDF automated release packaging script for POSIX systems (Linux / macOS).
# Builds optimized release binaries, bundles documentation, and computes SHA-256 checksums.
# License: GPL-3.0-or-later

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${PROJECT_ROOT}"

FLAVOR="${1:-all}"
case "${FLAVOR}" in
    all|default|lite) ;;
    *)
        echo "Error: Invalid flavor '${FLAVOR}'. Expected one of: all, default, lite." >&2
        exit 1
        ;;
esac

VERSION=$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' Cargo.toml | head -n1 | tr -d '\r')
if [ -z "${VERSION}" ]; then
    echo "Error: Failed to parse package version from Cargo.toml" >&2
    exit 1
fi

DIST_DIR="${PROJECT_ROOT}/dist"
TARGET_DIR="${CARGO_TARGET_DIR:-${PROJECT_ROOT}/target}"
OS_NAME="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH_NAME="$(uname -m)"

rm -rf "${DIST_DIR}"
mkdir -p "${DIST_DIR}"

echo "=================================================="
echo " WorDF Release Packager - v${VERSION} (${OS_NAME}-${ARCH_NAME})"
echo "=================================================="

package_flavor() {
    local flavor="$1"
    local suffix="$2"
    shift 2
    local build_cmd=(cargo build --release --locked)
    if [ "$#" -gt 0 ]; then
        build_cmd+=("$@")
    fi

    echo ""
    echo ">> Building [${flavor}] flavor: ${build_cmd[*]}..."
    "${build_cmd[@]}"

    local bin_path="${TARGET_DIR}/release/wordf"
    if [ ! -f "${bin_path}" ]; then
        echo "Error: Release binary not found at ${bin_path}" >&2
        exit 1
    fi

    local stage_dir="${DIST_DIR}/stage_${flavor}"
    local third_party_dir="${stage_dir}/THIRD_PARTY_LICENSES"
    mkdir -p "${third_party_dir}"

    cp "${bin_path}" "${stage_dir}/wordf"
    chmod +x "${stage_dir}/wordf"
    cp "${PROJECT_ROOT}/README.md" "${stage_dir}/README.md"
    cp "${PROJECT_ROOT}/LICENSE" "${stage_dir}/LICENSE"
    cp "${PROJECT_ROOT}/patches/docxide-pdf/LICENSE" "${third_party_dir}/docxide-pdf-APACHE-2.0.txt"

    if [ "${suffix}" = "full" ]; then
        cp "${PROJECT_ROOT}/assets/fonts/OFL.txt" "${third_party_dir}/LXGW-WenKai-Lite-OFL-1.1.txt"
        cp "${PROJECT_ROOT}/assets/fonts/NOTICE.txt" "${third_party_dir}/LXGW-WenKai-Lite-NOTICE.txt"
    fi

    local archive_name="wordf-${suffix}-v${VERSION}-${OS_NAME}-${ARCH_NAME}.tar.gz"
    local archive_path="${DIST_DIR}/${archive_name}"

    echo ">> Creating archive: ${archive_name}..."
    tar -czf "${archive_path}" -C "${stage_dir}" wordf README.md LICENSE THIRD_PARTY_LICENSES
    rm -rf "${stage_dir}"

    local hash=""
    if command -v sha256sum >/dev/null 2>&1; then
        hash=$(sha256sum "${archive_path}" | awk '{print $1}')
    elif command -v shasum >/dev/null 2>&1; then
        hash=$(shasum -a 256 "${archive_path}" | awk '{print $1}')
    else
        echo "Error: Neither sha256sum nor shasum is available to compute SHA-256 checksums." >&2
        exit 1
    fi

    echo ">> Package ready: ${archive_name} SHA256: ${hash}"
    printf '%s  %s\n' "${hash}" "${archive_name}" >> "${DIST_DIR}/SHA256SUMS.txt"
}

if [ "${FLAVOR}" = "all" ] || [ "${FLAVOR}" = "default" ]; then
    package_flavor "default" "full"
fi

if [ "${FLAVOR}" = "all" ] || [ "${FLAVOR}" = "lite" ]; then
    package_flavor "lite" "lite" "--no-default-features"
fi

echo ""
echo "=================================================="
echo " Distribution packages generated in: ${DIST_DIR}"
ls -la "${DIST_DIR}"
echo ""
echo "SHA256SUMS:"
cat "${DIST_DIR}/SHA256SUMS.txt"
echo "=================================================="
