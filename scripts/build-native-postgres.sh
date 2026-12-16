#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build unmodified upstream PostgreSQL 17.4 natively on the host (macOS clang or
# Linux cc) into .build/native-pg17 and initialize .build/native-pgdata-template
# with matching GUC defaults for apples-to-apples comparison against Hyperlight.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEFAULT_PG_VERSION="17.4"
DEFAULT_PG_SHA256="c4605b73fea11963406699f949b966e5d173a7ee0ccaef8938dec0ca8a995fe7"
PG_VERSION="${PG_VERSION:-${DEFAULT_PG_VERSION}}"
PG_TARBALL="postgresql-${PG_VERSION}.tar.bz2"
PG_URL="https://ftp.postgresql.org/pub/source/v${PG_VERSION}/${PG_TARBALL}"
if [[ -z "${PG_SHA256:-}" ]]; then
    if [[ "${PG_VERSION}" != "${DEFAULT_PG_VERSION}" ]]; then
        echo "error: set PG_SHA256 when overriding PG_VERSION=${PG_VERSION}" >&2
        exit 1
    fi
    PG_SHA256="${DEFAULT_PG_SHA256}"
fi

BUILD_DIR="${BUILD_DIR:-${REPO_ROOT}/.build}"
SRC_CACHE="${PG_SRC_CACHE:-${BUILD_DIR}/src}"
PREFIX="${NATIVE_PG_PREFIX:-${BUILD_DIR}/native-pg17}"
OUT_TEMPLATE="${NATIVE_PGDATA_TEMPLATE:-${BUILD_DIR}/native-pgdata-template}"
WORK_DIR="${BUILD_DIR}/native-pg-work"

if [[ "${FORCE_REBUILD:-0}" != "1" && -x "${PREFIX}/bin/postgres" && -d "${OUT_TEMPLATE}" ]]; then
    echo "native PostgreSQL already built: ${PREFIX}/bin/postgres"
    exit 0
fi

mkdir -p "${BUILD_DIR}" "${SRC_CACHE}"

TARBALL_PATH="${SRC_CACHE}/${PG_TARBALL}"
if [[ ! -f "${TARBALL_PATH}" ]]; then
    echo "downloading ${PG_URL} ..."
    curl -fsSL -o "${TARBALL_PATH}.tmp" "${PG_URL}"
    mv "${TARBALL_PATH}.tmp" "${TARBALL_PATH}"
fi

if command -v shasum >/dev/null 2>&1; then
    GOT_SHA="$(shasum -a 256 "${TARBALL_PATH}" | awk '{print $1}')"
else
    GOT_SHA="$(sha256sum "${TARBALL_PATH}" | awk '{print $1}')"
fi
if [[ "${GOT_SHA}" != "${PG_SHA256}" ]]; then
    echo "tarball SHA-256 mismatch: expected ${PG_SHA256}, got ${GOT_SHA}" >&2
    exit 1
fi

JOBS="$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)"
echo "building native PostgreSQL ${PG_VERSION} into ${PREFIX} (${JOBS} jobs) ..."

rm -rf "${WORK_DIR}" "${PREFIX}"
mkdir -p "${WORK_DIR}"
tar -xjf "${TARBALL_PATH}" --strip-components=1 -C "${WORK_DIR}"

(
    cd "${WORK_DIR}"
    CFLAGS="-O2 -pipe" \
    ./configure \
        --prefix="${PREFIX}" \
        --without-icu \
        --without-readline \
        --without-zlib \
        --without-openssl \
        --without-ldap \
        --without-pam \
        --without-gssapi \
        --without-systemd >"${BUILD_DIR}/native-pg-configure.log"
    make -j"${JOBS}" >"${BUILD_DIR}/native-pg-make.log" || {
        tail -n 80 "${BUILD_DIR}/native-pg-make.log" >&2
        exit 1
    }
    make install-strip >"${BUILD_DIR}/native-pg-install.log" || {
        tail -n 80 "${BUILD_DIR}/native-pg-install.log" >&2
        exit 1
    }
)
rm -rf "${WORK_DIR}"

rm -rf "${OUT_TEMPLATE}"
mkdir -p "${OUT_TEMPLATE}"
chmod 0700 "${OUT_TEMPLATE}"

"${PREFIX}/bin/initdb" \
    -D "${OUT_TEMPLATE}" \
    -U postgres \
    --encoding=UTF8 \
    --locale=C \
    --wal-segsize=1 \
    --no-sync \
    -A trust >"${BUILD_DIR}/native-pg-initdb.log"

cat >> "${OUT_TEMPLATE}/postgresql.conf" <<'EOF'

# Apples-to-apples Hyperlight comparison defaults
listen_addresses = '127.0.0.1'
port = 5432
unix_socket_directories = ''
max_connections = 32
shared_buffers = 256MB
work_mem = 8MB
maintenance_work_mem = 16MB
min_dynamic_shared_memory = 16MB
max_worker_processes = 16
max_parallel_workers = 8
max_parallel_workers_per_gather = 4
parallel_setup_cost = 0
parallel_tuple_cost = 0
min_parallel_table_scan_size = 0
min_parallel_index_scan_size = 0
fsync = off
synchronous_commit = off
full_page_writes = off
autovacuum = off
timezone = 'UTC'
log_timezone = 'UTC'
logging_collector = off
log_min_messages = warning
EOF

echo "${PREFIX}/bin/postgres" > "${OUT_TEMPLATE}/.hlpg-native-origin"
chmod 0700 "${OUT_TEMPLATE}"
echo "built native PostgreSQL ${PG_VERSION}: ${PREFIX}/bin/postgres (template: ${OUT_TEMPLATE})"
