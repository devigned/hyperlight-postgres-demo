#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Cargo runner on macOS: Hypervisor.framework requires the ad-hoc
# `com.apple.security.hypervisor` entitlement on the executed binary.
set -Eeuo pipefail

entitlements="$(dirname "$0")/macos-entitlements.plist"
codesign -f -s - --entitlements "${entitlements}" "$1"

demo_bin="$(printenv 'CARGO_BIN_EXE_hyperlight-postgres-demo' || true)"
if [[ -n "${demo_bin}" && -f "${demo_bin}" && ! "${demo_bin}" -ef "$1" ]]; then
  codesign -f -s - --entitlements "${entitlements}" "${demo_bin}"
fi

export RUST_TEST_THREADS="${RUST_TEST_THREADS:-1}"
exec "$@"
