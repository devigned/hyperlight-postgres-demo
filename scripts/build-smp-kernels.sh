#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Reproducibly build the x86_64 and arm64 Unikraft SMP elfloader kernels matching
# Cargo.lock's `hyperlight-unikraft` revision, verify their byte lengths and
# SHA-256 digests against `src/smp_guest_pin.rs`, and package `.tar.gz` archives.

set -euo pipefail
umask 022

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${OUT_DIR:-${REPO_ROOT}/.build/kernels}"
CARGO_LOCK="${CARGO_LOCK:-${REPO_ROOT}/Cargo.lock}"
HLUK_DIR=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --out-dir)
            OUT_DIR="${2:?missing value for --out-dir}"
            shift 2
            ;;
        --hluk-dir)
            HLUK_DIR="${2:?missing value for --hluk-dir}"
            shift 2
            ;;
        -h|--help)
            echo "usage: $0 [--hluk-dir DIR] [--out-dir DIR]"
            exit 0
            ;;
        *)
            echo "error: unknown option: $1 (expected --hluk-dir DIR or --out-dir DIR)" >&2
            exit 1
            ;;
    esac
done

if [[ -n "${CONTAINER_RUNTIME:-}" ]]; then
    RUNTIME_BIN="${CONTAINER_RUNTIME}"
elif command -v podman >/dev/null 2>&1; then
    RUNTIME_BIN="$(command -v podman)"
elif [[ -x /opt/homebrew/bin/podman ]]; then
    RUNTIME_BIN="/opt/homebrew/bin/podman"
elif [[ -x /opt/podman/bin/podman ]]; then
    RUNTIME_BIN="/opt/podman/bin/podman"
elif command -v docker >/dev/null 2>&1; then
    RUNTIME_BIN="$(command -v docker)"
else
    echo "error: neither podman nor docker found (set CONTAINER_RUNTIME=...)" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/hlpg-smp-kernels.XXXXXX")"
cleanup() {
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

if [[ -n "${HLUK_DIR}" ]]; then
    HLUK_ORIG="$(cd "${HLUK_DIR}" && pwd)"
    HLUK_REV="$(git -C "${HLUK_ORIG}" rev-parse HEAD 2>/dev/null || echo "0000000000000000000000000000000000000000")"
    if [[ "${HLUK_COPY_SOURCE:-0}" == "1" || ! -w "${HLUK_ORIG}/kernel" ]]; then
        echo "staging read-only hyperlight-unikraft ${HLUK_ORIG} (${HLUK_REV}) into temp workspace ..."
        HLUK_SRC="${WORK_DIR}/hyperlight-unikraft"
        mkdir -p "${HLUK_SRC}/src" "${HLUK_SRC}/kernel/libs"
        cp -f "${HLUK_ORIG}/src/smp_guest_pin.rs" "${HLUK_SRC}/src/smp_guest_pin.rs"
        [[ ! -f "${HLUK_ORIG}/justfile" ]] || cp -f "${HLUK_ORIG}/justfile" "${HLUK_SRC}/justfile"
        for cfg in "${HLUK_ORIG}"/defconfig-elfloader*; do
            [[ -f "${cfg}" ]] && cp -f "${cfg}" "${HLUK_SRC}/"
        done
        cp -f "${HLUK_ORIG}/kernel/Dockerfile.build" "${HLUK_SRC}/kernel/Dockerfile.build"
        cp -a "${HLUK_ORIG}/kernel/unikraft" "${HLUK_SRC}/kernel/unikraft"
        cp -a "${HLUK_ORIG}/kernel/app-elfloader" "${HLUK_SRC}/kernel/app-elfloader"
        cp -a "${HLUK_ORIG}/kernel/libs/libelf" "${HLUK_SRC}/kernel/libs/libelf"
        rm -rf "${HLUK_SRC}/kernel/unikraft/.git" \
            "${HLUK_SRC}/kernel/app-elfloader/.git" \
            "${HLUK_SRC}/kernel/libs/libelf/.git"
    else
        HLUK_SRC="${HLUK_ORIG}"
        echo "using checked-out hyperlight-unikraft at ${HLUK_SRC} (${HLUK_REV}) ..."
    fi
else
    # Parse the exact hyperlight-unikraft repository URL and 40-hex commit SHA from
    # Cargo.lock so kernel builds never drift when dependencies are updated.
    HLUK_URL="${HLUK_REPO_OVERRIDE:-}"
    HLUK_REV="${HLUK_REV_OVERRIDE:-}"
    if [[ -z "${HLUK_URL}" || -z "${HLUK_REV}" ]]; then
        parsed="$(awk '
            $0 == "[[package]]" { in_pkg = 0 }
            $0 == "name = \"hyperlight-unikraft\"" { in_pkg = 1; next }
            in_pkg && /^source = "git\+/ {
                s = $0
                sub(/^source = "git\+/, "", s)
                sub(/"$/, "", s)
                split(s, parts, "#")
                url = parts[1]
                rev = parts[2]
                sub(/\?.*$/, "", url)
                print url " " rev
                exit
            }
        ' "${CARGO_LOCK}")"
        if [[ -z "${parsed}" ]]; then
            echo "error: could not resolve git source for hyperlight-unikraft in ${CARGO_LOCK}" >&2
            exit 1
        fi
        [[ -n "${HLUK_URL}" ]] || HLUK_URL="${parsed%% *}"
        [[ -n "${HLUK_REV}" ]] || HLUK_REV="${parsed##* }"
    fi

    if [[ ! "${HLUK_REV}" =~ ^[0-9a-f]{40}$ ]]; then
        echo "error: expected 40-hex commit SHA for hyperlight-unikraft, got '${HLUK_REV}'" >&2
        exit 1
    fi

    echo "resolving hyperlight-unikraft ${HLUK_URL} @ ${HLUK_REV} ..."
    HLUK_SRC="${WORK_DIR}/hyperlight-unikraft"
    git init -q "${HLUK_SRC}"
    git -C "${HLUK_SRC}" remote add origin "${HLUK_URL}"
    git -C "${HLUK_SRC}" fetch --depth 1 origin "${HLUK_REV}"
    git -C "${HLUK_SRC}" checkout -q FETCH_HEAD
    git -C "${HLUK_SRC}" submodule update --init --recursive --depth 1 \
        || git -C "${HLUK_SRC}" submodule update --init --recursive
fi

PIN_FILE="${HLUK_SRC}/src/smp_guest_pin.rs"
if [[ ! -f "${PIN_FILE}" ]]; then
    echo "error: missing ${PIN_FILE} in hyperlight-unikraft ${HLUK_REV}" >&2
    exit 1
fi

read_pin_str() {
    local sym="$1"
    tr '\n' ' ' < "${PIN_FILE}" \
        | sed -n "s/.*${sym}[[:space:]]*:[[:space:]]*&str[[:space:]]*=[[:space:]]*\"\([0-9a-f]\{64\}\)\".*/\1/p"
}

read_pin_usize() {
    local sym="$1"
    tr '\n' ' ' < "${PIN_FILE}" \
        | sed -n "s/.*${sym}[[:space:]]*:[[:space:]]*usize[[:space:]]*=[[:space:]]*\([0-9_]*\).*/\1/p" \
        | tr -d '_'
}

WANT_X86_SHA="$(read_pin_str SMP_CPL0_ELF_SHA256)"
WANT_X86_SIZE="$(read_pin_usize SMP_CPL0_ELF_SIZE)"
WANT_ARM_SHA="$(read_pin_str SMP_ARM64_ELF_SHA256)"
WANT_ARM_SIZE="$(read_pin_usize SMP_ARM64_ELF_SIZE)"

if [[ -z "${WANT_X86_SHA}" || -z "${WANT_X86_SIZE}" || -z "${WANT_ARM_SHA}" || -z "${WANT_ARM_SIZE}" ]]; then
    echo "error: failed to parse SMP kernel pins from ${PIN_FILE}" >&2
    exit 1
fi

echo "expected x86_64 SMP ELF: ${WANT_X86_SIZE} bytes, sha256=${WANT_X86_SHA}"
echo "expected arm64  SMP ELF: ${WANT_ARM_SIZE} bytes, sha256=${WANT_ARM_SHA}"

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

STAGE_OUT="${WORK_DIR}/out"
mkdir -p "${STAGE_OUT}"

if [[ "${FORCE_FALLBACK:-0}" != "1" && -f "${HLUK_SRC}/justfile" ]] \
    && grep -Eq '^build-smp-kernel\b' "${HLUK_SRC}/justfile" \
    && command -v just >/dev/null 2>&1; then
    echo "building and verifying SMP kernels via 'just build-smp-kernel && just verify-smp-kernel' (CONTAINER_ENGINE=${RUNTIME_BIN}) ..."
    (
        cd "${HLUK_SRC}"
        CONTAINER_ENGINE="${RUNTIME_BIN}" just build-smp-kernel
        CONTAINER_ENGINE="${RUNTIME_BIN}" just verify-smp-kernel
    )

    FOUND_X86=""
    FOUND_ARM=""
    if [[ -f "${HLUK_SRC}/kernel/.build/elfloader_hyperlight-smp-x86_64" ]]; then
        FOUND_X86="${HLUK_SRC}/kernel/.build/elfloader_hyperlight-smp-x86_64"
    fi
    if [[ -f "${HLUK_SRC}/kernel/.build/elfloader_hyperlight-smp-arm64" ]]; then
        FOUND_ARM="${HLUK_SRC}/kernel/.build/elfloader_hyperlight-smp-arm64"
    fi
    if [[ -z "${FOUND_X86}" || -z "${FOUND_ARM}" ]]; then
        while IFS= read -r candidate; do
            [[ -n "${candidate}" ]] || continue
            digest="$(sha256_file "${candidate}")"
            if [[ "${digest}" == "${WANT_X86_SHA}" && -z "${FOUND_X86}" ]]; then
                FOUND_X86="${candidate}"
            elif [[ "${digest}" == "${WANT_ARM_SHA}" && -z "${FOUND_ARM}" ]]; then
                FOUND_ARM="${candidate}"
            fi
        done < <(find "${HLUK_SRC}" -path "${HLUK_SRC}/.git" -prune -o -type f -size +500k -print)
    fi

    if [[ -z "${FOUND_X86}" || -z "${FOUND_ARM}" ]]; then
        echo "error: could not locate built SMP ELFs matching smp_guest_pin.rs digests under ${HLUK_SRC}" >&2
        exit 1
    fi
    install -m 0755 "${FOUND_X86}" "${STAGE_OUT}/elfloader_hyperlight-smp-x86_64"
    install -m 0755 "${FOUND_ARM}" "${STAGE_OUT}/elfloader_hyperlight-smp-arm64"
else
    if [[ -f "${HLUK_SRC}/defconfig-elfloader.smp" ]]; then
        BASE_CFG="${HLUK_SRC}/defconfig-elfloader.smp"
    else
        BASE_CFG="${WORK_DIR}/defconfig-elfloader.smp"
        {
            cat "${HLUK_SRC}/defconfig-elfloader"
            cat <<'SMP'
CONFIG_HYPERLIGHT_SMP=y
CONFIG_HYPERLIGHT_SMP_SCHED=y
CONFIG_HYPERLIGHT_SMP_CPL0_SYSCALL=y
CONFIG_UKPLAT_CPU_MAXCOUNT=8
CONFIG_DEBUG_SYMBOLS_LVL3=y
CONFIG_OPTIMIZE_NOOMITFP=y
SMP
        } > "${BASE_CFG}"
    fi

    if [[ -f "${HLUK_SRC}/defconfig-elfloader.smp.arm64" ]]; then
        ARM64_CFG="${HLUK_SRC}/defconfig-elfloader.smp.arm64"
    else
        ARM64_CFG="${WORK_DIR}/defconfig-elfloader.smp.arm64"
        {
            cat "${HLUK_SRC}/defconfig-elfloader.arm64"
            printf "CONFIG_ENFORCE_W_XOR_X=y\n"
        } > "${ARM64_CFG}"
    fi

    BUILDER_TAG="hlpg-unikraft-smp-builder:${HLUK_REV:0:12}"
    "${RUNTIME_BIN}" build -q --platform linux/amd64 \
        -t "${BUILDER_TAG}" \
        -f "${HLUK_SRC}/kernel/Dockerfile.build" \
        "${HLUK_SRC}/kernel" >/dev/null

    build_fallback_arch() {
        local arch="$1"
        local out_name="$2"
        local cross=""
        local overlay_args=()
        if [[ "${arch}" == "arm64" ]]; then
            cross="CROSS_COMPILE=aarch64-linux-gnu-"
            overlay_args=(-v "${ARM64_CFG}:/defconfig-overlay:ro")
        fi

        echo "building ${arch} SMP kernel inside reproducible container at /kernel/app-elfloader ..."
        # shellcheck disable=SC2016
        "${RUNTIME_BIN}" run --rm --platform linux/amd64 \
            -v "${HLUK_SRC}/kernel:/kernel-src:ro" \
            -v "${BASE_CFG}:/defconfig-elfloader:ro" \
            -v "${STAGE_OUT}:/out" \
            ${overlay_args[@]+"${overlay_args[@]}"} \
            -e "CROSS=${cross}" \
            -e "TARGET_ARCH=${arch}" \
            -e "OUT_NAME=${out_name}" \
            "${BUILDER_TAG}" bash -euo pipefail -c '
                OUT_OWNER="$(stat -c "%u:%g" /out)"
                rm -rf /kernel
                mkdir -p /kernel/libs /kernel/.build
                cp -a /kernel-src/unikraft /kernel/unikraft
                cp -a /kernel-src/app-elfloader /kernel/app-elfloader
                cp -a /kernel-src/libs/libelf /kernel/libs/libelf
                rm -rf /kernel/unikraft/.git /kernel/app-elfloader/.git /kernel/libs/libelf/.git \
                    /kernel/app-elfloader/workdir

                cd /kernel
                mkdir -p app-elfloader/workdir/libs
                ln -sfn /kernel/unikraft app-elfloader/workdir/unikraft
                ln -sfn /kernel/libs/libelf app-elfloader/workdir/libs/libelf
                ln -sfn /kernel/.build app-elfloader/workdir/build
                { cat /defconfig-elfloader; [ ! -f /defconfig-overlay ] || cat /defconfig-overlay; } > app-elfloader/.config
                cd app-elfloader
                yes "" 2>/dev/null | make $CROSS WITH_LWIP=n olddefconfig >/tmp/uk-cfg.log 2>&1 || true
                make $CROSS WITH_LWIP=n -j"$(nproc)" </dev/null >/tmp/uk-make.log 2>&1 \
                    || { tail -n 80 /tmp/uk-make.log >&2; exit 1; }
                cd /kernel

                if [[ "${TARGET_ARCH}" == "arm64" ]]; then
                    if ! aarch64-linux-gnu-objdump -d .build/elfloader_hyperlight-arm64.dbg \
                        | awk "NF >= 3 { insns++; if (\$0 ~ /msr[[:space:]]+tpidrro_el0/) bad = 1 } END { exit (insns > 0 && !bad) ? 0 : 1 }"; then
                        echo "error: arm64 SMP kernel failed tpidrro_el0 disassembly check" >&2
                        exit 1
                    fi
                fi

                built=".build/elfloader_hyperlight-${TARGET_ARCH}"
                readelf -rW "${built}" \
                    | awk "/There are no relocations in this file\\./ { ok = 1 } END { exit !ok }"
                readelf -lW "${built}" \
                    | awk "\$1==\"LOAD\" { if (\$0 ~ /RWE/ || (\$0 ~ / W/ && \$0 ~ / E/)) exit 1 }"

                install -m 0755 "${built}" "/out/${OUT_NAME}"
                if [[ "${OUT_OWNER}" != "0:0" ]]; then
                    chown "${OUT_OWNER}" "/out/${OUT_NAME}"
                fi
            '
    }

    build_fallback_arch x86_64 elfloader_hyperlight-smp-x86_64
    build_fallback_arch arm64  elfloader_hyperlight-smp-arm64
fi

verify_kernel() {
    local file="$1" want_size="$2" want_sha="$3" label="$4"
    local got_size got_sha
    got_size="$(wc -c < "${file}" | tr -d ' ')"
    got_sha="$(sha256_file "${file}")"
    if [[ "${got_size}" != "${want_size}" || "${got_sha}" != "${want_sha}" ]]; then
        echo "error: ${label} mismatch: got ${got_size} bytes sha256=${got_sha}, expected ${want_size} bytes sha256=${want_sha}" >&2
        exit 1
    fi
    echo "verified ${label}: ${got_size} bytes, sha256=${got_sha}"
}

verify_kernel "${STAGE_OUT}/elfloader_hyperlight-smp-x86_64" "${WANT_X86_SIZE}" "${WANT_X86_SHA}" "elfloader_hyperlight-smp-x86_64"
verify_kernel "${STAGE_OUT}/elfloader_hyperlight-smp-arm64"  "${WANT_ARM_SIZE}" "${WANT_ARM_SHA}" "elfloader_hyperlight-smp-arm64"

mkdir -p "${OUT_DIR}"
install -m 0755 "${STAGE_OUT}/elfloader_hyperlight-smp-x86_64" "${OUT_DIR}/elfloader_hyperlight-smp-x86_64"
install -m 0755 "${STAGE_OUT}/elfloader_hyperlight-smp-arm64"  "${OUT_DIR}/elfloader_hyperlight-smp-arm64"

COPYFILE_DISABLE=1 tar -C "${OUT_DIR}" -czf "${OUT_DIR}/elfloader_hyperlight-smp-x86_64.tar.gz" elfloader_hyperlight-smp-x86_64
COPYFILE_DISABLE=1 tar -C "${OUT_DIR}" -czf "${OUT_DIR}/elfloader_hyperlight-smp-arm64.tar.gz"  elfloader_hyperlight-smp-arm64

echo "packaged:"
echo "  ${OUT_DIR}/elfloader_hyperlight-smp-x86_64.tar.gz"
echo "  ${OUT_DIR}/elfloader_hyperlight-smp-arm64.tar.gz"
