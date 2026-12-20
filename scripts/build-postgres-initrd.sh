#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build upstream PostgreSQL 17.4 as an aarch64/x86_64 musl PIE with EXEC_BACKEND
# and single-VAS shared memory/DSM patches, initialize PGDATA, and pack a newc
# CPIO initrd for Hyperlight + Unikraft SMP.

set -euo pipefail

ENABLE_FAST_MEMCPY=1
if [[ "${NO_FAST_MEMCPY:-0}" == "1" ]]; then
    ENABLE_FAST_MEMCPY=0
fi
while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-fast-memcpy)
            ENABLE_FAST_MEMCPY=0
            shift
            ;;
        -h|--help)
            echo "usage: $0 [--no-fast-memcpy]"
            exit 0
            ;;
        *)
            echo "error: unknown option: $1 (expected --no-fast-memcpy)" >&2
            exit 1
            ;;
    esac
done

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

HOST_ARCH="$(uname -m)"
case "${TARGET_ARCH:-$HOST_ARCH}" in
    arm64|aarch64)
        DOCKER_PLATFORM="linux/arm64"
        ARCH_TAG="aarch64"
        ;;
    x86_64|amd64)
        DOCKER_PLATFORM="linux/amd64"
        ARCH_TAG="x86_64"
        ;;
    *)
        echo "unsupported target architecture: ${TARGET_ARCH:-$HOST_ARCH}" >&2
        exit 1
        ;;
esac

BUILD_DIR="${BUILD_DIR:-${REPO_ROOT}/.build}"
SRC_CACHE="${PG_SRC_CACHE:-${BUILD_DIR}/src}"
OUT_CPIO="${OUT_CPIO:-${BUILD_DIR}/postgres17-${ARCH_TAG}.cpio}"
OUT_SYMLINK="${BUILD_DIR}/postgres17.cpio"
OUT_PGDATA_TEMPLATE="${BUILD_DIR}/pgdata-template"

if [[ "${FORCE_REBUILD:-0}" != "1" && -f "${OUT_CPIO}" && -d "${OUT_PGDATA_TEMPLATE}" ]]; then
    CACHE_MATCH=1
    if [[ "${ARCH_TAG}" == "x86_64" ]] && command -v cpio >/dev/null 2>&1; then
        HAS_FASTMEM=0
        if cpio -it --quiet < "${OUT_CPIO}" 2>/dev/null | awk '$0 == "usr/local/lib/libfastmem.so" || $0 == "./usr/local/lib/libfastmem.so" { found = 1 } END { exit !found }'; then
            HAS_FASTMEM=1
        fi
        if [[ "${HAS_FASTMEM}" != "${ENABLE_FAST_MEMCPY}" ]]; then
            CACHE_MATCH=0
        fi
    fi
    if [[ "${CACHE_MATCH}" == "1" ]]; then
        ln -sf "$(basename "${OUT_CPIO}")" "${OUT_SYMLINK}"
        echo "initrd already built: ${OUT_CPIO} ($(wc -c < "${OUT_CPIO}" | tr -d ' ') bytes)"
        exit 0
    fi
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
RUNTIME_NAME="$(basename "${RUNTIME_BIN}")"

echo "building PostgreSQL ${PG_VERSION} (${DOCKER_PLATFORM}) initrd via ${RUNTIME_NAME} alpine:3.21 ..."

# shellcheck disable=SC2016
"${RUNTIME_BIN}" run --rm \
    --platform "${DOCKER_PLATFORM}" \
    -v "${REPO_ROOT}/guest-postgres:/guest-postgres:ro" \
    -v "${SRC_CACHE}:/src-cache:ro" \
    -v "${BUILD_DIR}:/out" \
    -e "PG_VERSION=${PG_VERSION}" \
    -e "ARCH_TAG=${ARCH_TAG}" \
    -e "ENABLE_FAST_MEMCPY=${ENABLE_FAST_MEMCPY}" \
    docker.io/library/alpine:3.21 /bin/sh -eu -c '
        OUT_OWNER="$(stat -c '\''%u:%g'\'' /out)"
        apk add --no-cache build-base bison flex perl linux-headers cpio su-exec binutils >/dev/null

        mkdir -p /work /stage/rootfs
        tar -xjf "/src-cache/postgresql-${PG_VERSION}.tar.bz2" -C /work
        cd "/work/postgresql-${PG_VERSION}"

        for p in /guest-postgres/patches/*.patch; do
            echo "applying $(basename "$p") ..."
            patch -p1 < "$p"
        done

        CPPFLAGS="-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS" \
        CFLAGS="-O2 -pipe -fPIE" \
        LDFLAGS_EX="-pie" \
        ./configure \
            --prefix=/usr/local/pgsql \
            --without-icu \
            --without-readline \
            --without-zlib \
            --without-openssl \
            --without-ldap \
            --without-pam \
            --without-gssapi \
            --without-systemd \
            USE_UNNAMED_POSIX_SEMAPHORES=1 >/tmp/pg-configure.log

        JOBS="$(nproc)"
        make -j"${JOBS}" >/tmp/pg-make.log || { tail -n 80 /tmp/pg-make.log >&2; exit 1; }
        make install-strip >/tmp/pg-install.log || { tail -n 80 /tmp/pg-install.log >&2; exit 1; }

        if ! readelf -h /usr/local/pgsql/bin/postgres | grep -q "DYN"; then
            echo "error: /usr/local/pgsql/bin/postgres is not an ET_DYN PIE" >&2
            readelf -h /usr/local/pgsql/bin/postgres >&2
            exit 1
        fi

        addgroup -S postgres 2>/dev/null || true
        adduser -S -D -H -G postgres postgres 2>/dev/null || true
        mkdir -p /stage/pgdata
        chown postgres:postgres /stage/pgdata
        chmod 0700 /stage/pgdata

        su-exec postgres /usr/local/pgsql/bin/initdb \
            -D /stage/pgdata \
            -U postgres \
            --encoding=UTF8 \
            --locale=C \
            --wal-segsize=1 \
            --no-sync \
            -A trust >/tmp/pg-initdb.log || { cat /tmp/pg-initdb.log >&2; exit 1; }

        cat >> /stage/pgdata/pg_hba.conf <<EOF
host    all             all             0.0.0.0/0               trust
host    all             all             ::/0                    trust
EOF

        cat >> /stage/pgdata/postgresql.conf <<EOF

# Hyperlight + Unikraft SMP single-VAS defaults
listen_addresses = '\''127.0.0.1'\''
port = 5432
unix_socket_directories = '\'''\''
max_connections = 32
shared_buffers = 256MB
work_mem = 8MB
maintenance_work_mem = 16MB
min_dynamic_shared_memory = 16MB
dynamic_shared_memory_type = posix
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
timezone = '\''UTC'\''
log_timezone = '\''UTC'\''
logging_collector = off
log_min_messages = warning
EOF

        mkdir -p \
            /stage/pgdata/pg_stat_tmp \
            /stage/pgdata/base/pgsql_tmp \
            /stage/rootfs/bin \
            /stage/rootfs/lib \
            /stage/rootfs/usr/lib \
            /stage/rootfs/usr/local/lib \
            /stage/rootfs/usr/local/pgsql/bin \
            /stage/rootfs/usr/local/pgsql/lib \
            /stage/rootfs/usr/local/pgsql/share/timezone \
            /stage/rootfs/etc \
            /stage/rootfs/tmp \
            /stage/rootfs/var/tmp \
            /stage/rootfs/run/postgresql

        if [ "${ARCH_TAG}" = "x86_64" ] && [ "${ENABLE_FAST_MEMCPY}" = "1" ]; then
            echo "building /usr/local/lib/libfastmem.so (0BSD x86_64 SSE2+ERMS) ..."
            gcc -O3 -msse2 -mno-avx -fno-builtin -fPIC -shared \
                -Wl,-Bsymbolic -Wl,-soname,libfastmem.so \
                /guest-postgres/fastmem_x86_64.c \
                -o /stage/rootfs/usr/local/lib/libfastmem.so
            strip --strip-unneeded /stage/rootfs/usr/local/lib/libfastmem.so
            if ! objdump -d /stage/rootfs/usr/local/lib/libfastmem.so \
                | awk -F'\''\t'\'' '\''NF >= 3 { insns++; if ($3 ~ /^v[a-z0-9]/) bad = 1 } END { exit (insns > 0 && !bad) ? 0 : 1 }'\''; then
                echo "error: empty disassembly or unexpected VEX-prefixed instruction in libfastmem.so" >&2
                exit 1
            fi
            chmod 0755 /stage/rootfs/usr/local/lib/libfastmem.so
        fi

        cp -a /usr/local/pgsql/bin/postgres /stage/rootfs/usr/local/pgsql/bin/postgres
        ln -sf /usr/local/pgsql/bin/postgres /stage/rootfs/bin/postgres

        if [ -f /usr/local/pgsql/lib/plpgsql.so ]; then
            cp -a /usr/local/pgsql/lib/plpgsql.so /stage/rootfs/usr/local/pgsql/lib/
        fi
        if [ -f /usr/local/pgsql/lib/dict_snowball.so ]; then
            cp -a /usr/local/pgsql/lib/dict_snowball.so /stage/rootfs/usr/local/pgsql/lib/
        fi

        for f in postgres.bki system_constraints.sql system_functions.sql system_views.sql \
                 information_schema.sql sql_features.txt snowball_create.sql; do
            if [ -f "/usr/local/pgsql/share/$f" ]; then
                cp -a "/usr/local/pgsql/share/$f" /stage/rootfs/usr/local/pgsql/share/
            fi
        done
        cp -a /usr/local/pgsql/share/timezonesets /stage/rootfs/usr/local/pgsql/share/
        for tz in UTC GMT posixrules; do
            if [ -e "/usr/local/pgsql/share/timezone/$tz" ]; then
                cp -a "/usr/local/pgsql/share/timezone/$tz" /stage/rootfs/usr/local/pgsql/share/timezone/
            fi
        done

        # Copy musl dynamic loader and any linked shared libraries.
        cp -a /lib/ld-musl-*.so.1 /stage/rootfs/lib/
        ldd /usr/local/pgsql/bin/postgres | awk '\''/=> \// { print $3 }'\'' | while read -r so; do
            case "$so" in
                /lib/ld-musl-*.so.1) ;;
                /lib/*) cp -a "$so" /stage/rootfs/lib/ ;;
                *) cp -a "$so" /stage/rootfs/usr/lib/ ;;
            esac
        done

        cat > /stage/rootfs/etc/passwd <<EOF
root:x:0:0:postgres:/pgdata:/bin/sh
postgres:x:70:70:postgres:/pgdata:/bin/sh
EOF
        cat > /stage/rootfs/etc/group <<EOF
root:x:0:root
postgres:x:70:postgres
EOF
        cat > /stage/rootfs/etc/hosts <<EOF
127.0.0.1 localhost
::1 localhost
EOF

        # Save a host-usable PGDATA template before changing rootfs ownership to 0:0.
        rm -rf /out/pgdata-template
        cp -a /stage/pgdata /out/pgdata-template
        chmod -R u=rwX,go= /out/pgdata-template

        cp -a /stage/pgdata /stage/rootfs/pgdata
        chown -R 0:0 /stage/rootfs
        chmod 0700 /stage/rootfs/pgdata /stage/rootfs/run/postgresql
        chmod 1777 /stage/rootfs/tmp /stage/rootfs/var/tmp

        (
            cd /stage/rootfs
            find . -mindepth 1 | sed '\''s|^\./||'\'' | LC_ALL=C sort | cpio -o -H newc --quiet > "/out/postgres17-${ARCH_TAG}.cpio.tmp"
        )
        mv "/out/postgres17-${ARCH_TAG}.cpio.tmp" "/out/postgres17-${ARCH_TAG}.cpio"
        chown -R "${OUT_OWNER}" /out/pgdata-template "/out/postgres17-${ARCH_TAG}.cpio"
    '

chmod 0700 "${OUT_PGDATA_TEMPLATE}"
ln -sf "$(basename "${OUT_CPIO}")" "${OUT_SYMLINK}"
SIZE_BYTES="$(wc -c < "${OUT_CPIO}" | tr -d ' ')"
if command -v shasum >/dev/null 2>&1; then
    CPIO_SHA="$(shasum -a 256 "${OUT_CPIO}" | awk '{print $1}')"
else
    CPIO_SHA="$(sha256sum "${OUT_CPIO}" | awk '{print $1}')"
fi
echo "built ${OUT_CPIO} (${SIZE_BYTES} bytes, sha256=${CPIO_SHA})"
