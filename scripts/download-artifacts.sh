#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Download, SHA-256-verify, and unpack prebuilt Hyperlight PostgreSQL 17.4 SMP
# host binaries and guest initrd archives from GitHub Releases with plain `curl`
# (no Rust toolchain, container runtime, or `gh` authentication required).

set -euo pipefail

REPO="${HLPG_REPO:-devigned/hyperlight-postgres-demo}"
VERSION="${HLPG_VERSION:-latest}"
HYPERVISOR="${HLPG_HYPERVISOR:-auto}"
OUT_DIR="${HLPG_OUT_DIR:-}"
BASE_URL="${HLPG_BASE_URL:-}"
WITH_KERNEL=0

usage() {
    cat <<'EOF'
usage: download-artifacts.sh [options]

Options:
  --version <latest|vX.Y.Z>      Release tag to download (default: latest)
  --hypervisor <kvm|mshv|hvf|whp> Override host hypervisor auto-detection
  --out-dir <dir>                Destination directory (default: .build)
  --repo <owner/repo>            GitHub repository (default: devigned/hyperlight-postgres-demo)
  --with-kernel                  Also download the prebuilt SMP elfloader kernel ELF
  -h, --help                     Show this help text
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)
            VERSION="${2:?missing value for --version}"
            shift 2
            ;;
        --hypervisor)
            HYPERVISOR="${2:?missing value for --hypervisor}"
            shift 2
            ;;
        --out-dir)
            OUT_DIR="${2:?missing value for --out-dir}"
            shift 2
            ;;
        --repo)
            REPO="${2:?missing value for --repo}"
            shift 2
            ;;
        --base-url)
            BASE_URL="${2:?missing value for --base-url}"
            shift 2
            ;;
        --with-kernel)
            WITH_KERNEL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [[ -z "${OUT_DIR}" ]]; then
    SCRIPT_SOURCE="${BASH_SOURCE[0]:-}"
    if [[ -n "${SCRIPT_SOURCE}" && -f "${SCRIPT_SOURCE}" ]]; then
        CANDIDATE_ROOT="$(cd "$(dirname "${SCRIPT_SOURCE}")/.." && pwd)"
        if [[ -f "${CANDIDATE_ROOT}/Cargo.toml" ]]; then
            OUT_DIR="${CANDIDATE_ROOT}/.build"
        fi
    fi
    [[ -n "${OUT_DIR}" ]] || OUT_DIR=".build"
fi

OS_RAW="$(uname -s)"
ARCH_RAW="$(uname -m)"

if [[ "${HYPERVISOR}" == "auto" ]]; then
    case "${OS_RAW}-${ARCH_RAW}" in
        Linux-x86_64|Linux-amd64)
            if [[ -e /dev/mshv && ! -e /dev/kvm ]]; then
                HYPERVISOR="mshv"
            else
                HYPERVISOR="kvm"
            fi
            ;;
        Darwin-arm64|Darwin-aarch64)
            HYPERVISOR="hvf"
            ;;
        MINGW*|MSYS*|CYGWIN*)
            echo "on Windows, run PowerShell:" >&2
            echo "  .\\scripts\\download-artifacts.ps1" >&2
            exit 1
            ;;
        *)
            echo "error: unsupported host platform ${OS_RAW}/${ARCH_RAW} (pass --hypervisor kvm|mshv|hvf|whp)" >&2
            exit 1
            ;;
    esac
fi

case "${HYPERVISOR}" in
    kvm)
        HOST_ARCHIVE="hyperlight-postgres-demo-linux-x86_64-kvm.tar.gz"
        INITRD_ARCH="x86_64"
        KERNEL_ARCH="x86_64"
        BIN_NAME="hyperlight-postgres-demo"
        ;;
    mshv)
        HOST_ARCHIVE="hyperlight-postgres-demo-linux-x86_64-mshv.tar.gz"
        INITRD_ARCH="x86_64"
        KERNEL_ARCH="x86_64"
        BIN_NAME="hyperlight-postgres-demo"
        ;;
    hvf)
        HOST_ARCHIVE="hyperlight-postgres-demo-macos-aarch64-hvf.tar.gz"
        INITRD_ARCH="aarch64"
        KERNEL_ARCH="arm64"
        BIN_NAME="hyperlight-postgres-demo"
        ;;
    whp)
        HOST_ARCHIVE="hyperlight-postgres-demo-windows-x86_64-whp.zip"
        INITRD_ARCH="x86_64"
        KERNEL_ARCH="x86_64"
        BIN_NAME="hyperlight-postgres-demo.exe"
        ;;
    *)
        echo "error: invalid --hypervisor '${HYPERVISOR}' (expected kvm, mshv, hvf, or whp)" >&2
        exit 1
        ;;
esac

INITRD_FILE="postgres17-${INITRD_ARCH}.cpio"
INITRD_ARCHIVE="${INITRD_FILE}.tar.gz"
KERNEL_FILE="elfloader_hyperlight-smp-${KERNEL_ARCH}"
KERNEL_ARCHIVE="${KERNEL_FILE}.tar.gz"

if [[ ! "${REPO}" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] \
    || [[ "${REPO}" == "."/* || "${REPO}" == ".."/* || "${REPO}" == */"." || "${REPO}" == */".." ]]; then
    echo "error: invalid --repo '${REPO}' (expected owner/repo)" >&2
    exit 1
fi

TAG=""
if [[ "${VERSION}" != "latest" ]]; then
    case "${VERSION}" in
        v*) TAG="${VERSION}" ;;
        *)  TAG="v${VERSION}" ;;
    esac
    if [[ ! "${TAG}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z._-]+)?$ ]] \
        || [[ "${TAG}" == *".."* ]]; then
        echo "error: invalid --version '${VERSION}' (expected 'latest' or semver tag such as v0.1.0)" >&2
        exit 1
    fi
fi

if [[ -z "${BASE_URL}" ]]; then
    if [[ "${VERSION}" == "latest" ]]; then
        BASE_URL="https://github.com/${REPO}/releases/latest/download"
    else
        BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
    fi
fi
BASE_URL="${BASE_URL%/}"

if LC_ALL=C printf '%s' "${BASE_URL}" | grep -Eq '[[:space:][:cntrl:]?#\\]'; then
    echo "error: invalid --base-url '${BASE_URL}' (contains whitespace, control, query, fragment, or backslash characters)" >&2
    exit 1
fi
case "${BASE_URL}" in
    https://*|file:///*) ;;
    http://*)
        echo "error: insecure cleartext --base-url '${BASE_URL}' (only https:// and file:/// are permitted)" >&2
        exit 1
        ;;
    *)
        echo "error: invalid --base-url '${BASE_URL}' (expected https:// or file:///)" >&2
        exit 1
        ;;
esac
URL_REST="${BASE_URL#*://}"
if [[ "${BASE_URL}" == https://* ]]; then
    URL_HOST="${URL_REST%%/*}"
    if [[ -z "${URL_HOST}" || "${URL_HOST}" == "." || "${URL_HOST}" == ".." ]]; then
        echo "error: invalid host in --base-url '${BASE_URL}'" >&2
        exit 1
    fi
fi
if [[ "/${URL_REST}/" == *"/../"* || "/${URL_REST}/" == *"/./"* ]]; then
    echo "error: dot-segment traversal is not allowed in --base-url '${BASE_URL}'" >&2
    exit 1
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/hlpg-dl.XXXXXX")"
cleanup() {
    rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

fetch_asset() {
    local asset="$1"
    local url="${BASE_URL}/${asset}"
    local dst="${TMP_DIR}/${asset}"
    echo "downloading ${url} ..."
    if [[ "${url}" == file://* ]]; then
        curl -fsSL -g --proto '=https,file' -o "${dst}" "${url}"
        return 0
    fi
    local http_code
    http_code="$(curl -sSL -g --proto '=https,file' --proto-redir '=https' -w '%{http_code}' -o "${dst}" "${url}")" || {
        echo "error: curl failed while fetching ${url}" >&2
        exit 1
    }
    if [[ "${http_code}" != "200" ]]; then
        rm -f "${dst}"
        if [[ "${http_code}" == "404" && "${VERSION}" == "latest" ]]; then
            echo "error: ${url} returned HTTP 404 (no published release found in ${REPO}; pass --version <tag> or build from source)" >&2
        else
            echo "error: failed to download ${url} (HTTP ${http_code})" >&2
        fi
        exit 1
    fi
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}' | tr 'A-F' 'a-f'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}' | tr 'A-F' 'a-f'
    else
        echo "error: neither sha256sum nor shasum found to verify downloads" >&2
        exit 1
    fi
}

verify_asset_sha256() {
    local asset="$1"
    local sums_file="${TMP_DIR}/SHA256SUMS"
    local want got
    want="$(awk -v target="${asset}" '
        NF >= 2 {
            name = $2
            sub(/^\*/, "", name)
            sub(/^\.\//, "", name)
            if (name == target) {
                print tolower($1)
                exit
            }
        }
    ' "${sums_file}")"
    if [[ ! "${want}" =~ ^[0-9a-f]{64}$ ]]; then
        echo "error: no valid 64-hex SHA-256 entry for '${asset}' in SHA256SUMS" >&2
        exit 1
    fi
    got="$(sha256_file "${TMP_DIR}/${asset}")"
    if [[ "${got}" != "${want}" ]]; then
        echo "error: SHA-256 mismatch for ${asset}: expected ${want}, got ${got}" >&2
        exit 1
    fi
    echo "verified ${asset} (sha256=${got})"
}

fetch_asset "SHA256SUMS"
fetch_asset "${HOST_ARCHIVE}"
verify_asset_sha256 "${HOST_ARCHIVE}"

fetch_asset "${INITRD_ARCHIVE}"
verify_asset_sha256 "${INITRD_ARCHIVE}"

if [[ "${WITH_KERNEL}" == "1" ]]; then
    fetch_asset "${KERNEL_ARCHIVE}"
    verify_asset_sha256 "${KERNEL_ARCHIVE}"
fi

STAGE_HOST="${TMP_DIR}/unpack-host"
STAGE_INITRD="${TMP_DIR}/unpack-initrd"
mkdir -p "${STAGE_HOST}" "${STAGE_INITRD}" "${OUT_DIR}"

if [[ "${HOST_ARCHIVE}" == *.zip ]]; then
    if command -v unzip >/dev/null 2>&1; then
        unzip -q "${TMP_DIR}/${HOST_ARCHIVE}" -d "${STAGE_HOST}"
    else
        tar -xf "${TMP_DIR}/${HOST_ARCHIVE}" -C "${STAGE_HOST}"
    fi
else
    tar -xzf "${TMP_DIR}/${HOST_ARCHIVE}" -C "${STAGE_HOST}"
fi

tar -xzf "${TMP_DIR}/${INITRD_ARCHIVE}" -C "${STAGE_INITRD}"

if [[ ! -f "${STAGE_HOST}/${BIN_NAME}" ]]; then
    echo "error: ${HOST_ARCHIVE} did not contain ${BIN_NAME}" >&2
    exit 1
fi
if [[ ! -f "${STAGE_INITRD}/${INITRD_FILE}" ]]; then
    echo "error: ${INITRD_ARCHIVE} did not contain ${INITRD_FILE}" >&2
    exit 1
fi

install -m 0755 "${STAGE_HOST}/${BIN_NAME}" "${OUT_DIR}/${BIN_NAME}"
mv -f "${STAGE_INITRD}/${INITRD_FILE}" "${OUT_DIR}/${INITRD_FILE}"
chmod 0644 "${OUT_DIR}/${INITRD_FILE}"
ln -sfn "${INITRD_FILE}" "${OUT_DIR}/postgres17.cpio"

if [[ -f "${STAGE_HOST}/macos-entitlements.plist" ]]; then
    cp -f "${STAGE_HOST}/macos-entitlements.plist" "${OUT_DIR}/macos-entitlements.plist"
fi

if [[ "${WITH_KERNEL}" == "1" ]]; then
    STAGE_KERNEL="${TMP_DIR}/unpack-kernel"
    mkdir -p "${STAGE_KERNEL}"
    tar -xzf "${TMP_DIR}/${KERNEL_ARCHIVE}" -C "${STAGE_KERNEL}"
    install -m 0755 "${STAGE_KERNEL}/${KERNEL_FILE}" "${OUT_DIR}/${KERNEL_FILE}"
fi

if [[ "${OS_RAW}" == "Darwin" && "${HYPERVISOR}" == "hvf" ]]; then
    xattr -dr com.apple.quarantine "${OUT_DIR}/${BIN_NAME}" 2>/dev/null || true
    ENT_PLIST="${OUT_DIR}/macos-entitlements.plist"
    if [[ ! -f "${ENT_PLIST}" ]]; then
        cat > "${ENT_PLIST}" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.hypervisor</key>
    <true/>
</dict>
</plist>
PLIST
    fi
    codesign -f -s - --entitlements "${ENT_PLIST}" "${OUT_DIR}/${BIN_NAME}" >/dev/null
fi

BIN_DISPLAY="${OUT_DIR}/${BIN_NAME}"
INITRD_DISPLAY="${OUT_DIR}/${INITRD_FILE}"

if [[ "${OS_RAW}" == "Linux" && "${HYPERVISOR}" == "kvm" && -e /dev/kvm && ! -w /dev/kvm ]]; then
    echo "note: /dev/kvm is not writable by $(id -un); grant access (e.g. sudo usermod -aG kvm $(id -un))"
fi

cat <<EOF

Ready in ${OUT_DIR}:
  binary: ${BIN_DISPLAY}
  initrd: ${INITRD_DISPLAY}

Run a 4-vCPU PostgreSQL 17.4 server:
  ${BIN_DISPLAY} serve --cpus 4 --port 15432

Connect from another terminal with psql:
  psql -h 127.0.0.1 -p 15432 -U postgres

Or run a one-shot parallel SQL query:
  ${BIN_DISPLAY} sql --cpus 4 -q "SELECT version(), current_setting('max_parallel_workers_per_gather');"
EOF
