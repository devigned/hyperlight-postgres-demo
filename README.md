# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking across macOS HVF, Linux
KVM, and Linux MSHV.

## Architecture

Unikraft on `plat/hyperlight` (`smp/perf-v8`) is a single-address-space
(`kernel_vas`) unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries (with `2 MiB` BBM-safe
`mmap_roshare` ELF frame caching, `2 MiB`-aligned scratch zones + scoped
anonymous `2 MiB` THP, sole-owner `4..64 KiB` anonymous VMA/frame recycle
caches, `x86_64` shared-`CR3` lazy TLB unmap quarantine + retained L0/L1/L2 THP
page tables, `schedcoop_wake_place` direct idle-CPU wake placement + `8 µs`
pre-park polling, `O(1)` `ramfs` FNV-1a dentry hash tables + single-walk
`ukcpio` extraction, `PausedMachine` v3 with unpopulated-scratch residency skip
and memoized sparse SHA-256, zero-lock empty-queue signal delivery, and `x86_64`
KVM steal-time / `KVM_HC_SCHED_YIELD` + MSHV TLFS-threshold
`HvCallNotifyLongSpinWait` PV hints), shared-address `SYS_futex`
(`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`, and unpinned
per-vCPU `libhostsock` TCP (`G2H[cpu]`) backed by `68 KiB` `HostSockRing`
user-scratch stream rings (`100 µs` host hot-poll + `15 µs` guest `epoll_wait`
spin) run across `1..=8` vCPUs.

```mermaid
flowchart LR
    Client["psql / tokio-postgres\n127.0.0.1:15432"] <-->|"TCP v3 wire"| HostNet["Hyperlight Host\nHostSockRing (68 KiB/conn, 100 us hot-poll) + hostfs"]
    subgraph VM["Hyperlight SMP Micro-VM (1..8 vCPUs, kernel_vas)"]
        PM["postmaster\nvfork + execve (2 MiB mmap_roshare + O(1) ramfs)"]
        BE["BackendMain\nvCPUs 0..7 (idle-CPU wake + TLB quarantine)"]
        PW["ParallelWorkerMain\nvCPUs 0..7"]
        SHM["2 MiB-Aligned Anon Shmem\n+ 64 MiB DSM Arena"]
    end
    HostNet <--> BE
    PM --> BE
    PM --> PW
    BE <--> SHM
    PW <--> SHM
```

The minimal guest adaptations (`guest-postgres/`) configure PostgreSQL 17.4
(`-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`) for single-VAS SMP:

- **`vfork() + execv()` child launch (`launch_backend.c`):** `postmaster`
  serializes `BackendParameters` before `vfork()` and invokes `execv()` without
  mutating parent state, while Unikraft's `mmap_roshare` shares `/bin/postgres`
  `.text`/`.rodata` physical frames (`2 MiB` block leaves) across processes.
- **Zero-syscall `PGSharedMemoryReAttach` (`sysv_shmem.c`):** `postmaster`
  maps main shared memory with `mmap(MAP_SHARED | MAP_ANONYMOUS)`; child
  processes access `UsedShmemSegAddr` directly in `kernel_vas` and never
  `munmap` parent mappings on exit.
- **Pre-mapped DSM arena (`dsm_impl.c`):** `postmaster` reserves a `64 MiB`
  anonymous `mmap` arena managed by a spinlock-guarded `16 KiB` page bitmap,
  avoiding file-backed `mmap` (`-ENODEV` under SMP) and per-child `mmap_owner`
  VMA teardown when parallel workers exit.
- **Cooperative SMP scheduling (`miscadmin.h`, `execParallel.c`, `parallel.c`):**
  periodic `sched_yield()` in `CHECK_FOR_INTERRUPTS()` and worker-attach
  synchronization let Unikraft's cooperative scheduler (`ukschedcoop`) distribute
  both `BackendMain` sessions and `ParallelWorkerMain` workers across all vCPUs
  without guest `epoll_wait()` or `WaitLatch()` polling workarounds.
- **Default `0BSD` `x86_64` SSE2+ERMS `libfastmem.so` (`guest-postgres/fastmem_x86_64.c`):**
  replaces `musl`'s `49`-byte `rep movsq` `memcpy.s` on `x86_64` guests with
  VEX-free (`-msse2 -mno-avx`) branchless unaligned SSE2 loads/stores (`<= 128 B`),
  aligned XMM loops (`129..=2048 B`), and ERMS `rep movsb` (`> 2048 B`), closing
  `100%` of the `1–4`-vCPU `musl`-vs-`glibc` analytical SQL gap (pass
  `--no-fast-memcpy` to compare stock `musl` on the exact same CPIO).

## Quickstart (Prebuilt Artifacts)

Run PostgreSQL 17.4 inside Hyperlight SMP without installing Rust, Podman, or
Docker. The bootstrap scripts detect your OS, architecture, and hypervisor
(`hvf` on Apple Silicon macOS, `kvm` or `mshv` on x86-64 Linux, `whp` on x86-64
Windows), verify every archive against `SHA256SUMS`, sign the binary on macOS,
and unpack into `.build/`.

### macOS (`aarch64` HVF) & Linux (`x86_64` KVM / MSHV)

From a checkout of this repository:

```sh
./scripts/download-artifacts.sh
./.build/hyperlight-postgres-demo serve --cpus 4 --port 15432
```

Or on any machine without cloning the repository (for example macOS Apple
Silicon; substitute `linux-x86_64-kvm` or `linux-x86_64-mshv` and
`postgres17-x86_64.cpio.tar.gz` on Linux):

```sh
(
  set -euo pipefail
  BASE="https://github.com/devigned/hyperlight-postgres-demo/releases/latest/download"
  curl -fsSLO "${BASE}/SHA256SUMS"
  curl -fsSLO "${BASE}/hyperlight-postgres-demo-macos-aarch64-hvf.tar.gz"
  curl -fsSLO "${BASE}/postgres17-aarch64.cpio.tar.gz"
  grep -E ' (hyperlight-postgres-demo-macos-aarch64-hvf|postgres17-aarch64\.cpio)\.tar\.gz$' SHA256SUMS > SHA256SUMS.sub
  test "$(wc -l < SHA256SUMS.sub | tr -d ' ')" = "2"
  shasum -a 256 -c SHA256SUMS.sub
  tar -xzf hyperlight-postgres-demo-macos-aarch64-hvf.tar.gz
  tar -xzf postgres17-aarch64.cpio.tar.gz
  xattr -dr com.apple.quarantine ./hyperlight-postgres-demo 2>/dev/null || true
  codesign -f -s - --entitlements ./macos-entitlements.plist ./hyperlight-postgres-demo
  ./hyperlight-postgres-demo sql --cpus 4 -q "SELECT version(), current_setting('max_parallel_workers_per_gather');"
)
```

### Windows (`x86_64` WHP, PowerShell)

```powershell
.\scripts\download-artifacts.ps1
.\.build\hyperlight-postgres-demo.exe serve --cpus 4 --port 15432
```

---

## Build from Source

### Prerequisites

- Podman (preferred, auto-selected by `scripts/build-postgres-initrd.sh`) or
  Docker (`linux/arm64` on Apple Silicon; `linux/amd64` on x86-64) to build the
  reproducible `alpine:3.21` `musl` PIE rootfs CPIO.
- Rust `1.100.1` (selected automatically via `rust-toolchain.toml`).
- Platform hypervisor:
  - **macOS (`aarch64`):** `Hypervisor.framework` (`--features hvf-smp`; `.cargo/config.toml` signs binaries with `com.apple.security.hypervisor` automatically).
  - **Linux (`x86_64`):** `/dev/kvm` (`--features kvm-smp`) or `/dev/mshv` (`--features mshv-smp`).
  - **Windows (`x86_64`):** Windows Hypervisor Platform (`--features whp-smp`).
- Pinned SMP `elfloader` kernel ELF (`HLUK_SMP_ARM64_ELF` on macOS Apple Silicon;
  `HLUK_SMP_CPL0_ELF` on Linux/Windows x86-64) when building `*-smp` features
  (download prebuilt kernels with `./scripts/download-artifacts.sh --with-kernel`
  or build reproducibly from source with `./scripts/build-smp-kernels.sh`).

### Build Guest Initrd and Native Baseline

```sh
# 1. Build patched PostgreSQL 17.4 musl PIE + CPIO initrd (.build/postgres17.cpio)
#    (auto-selects podman over docker; builds 0BSD /usr/local/lib/libfastmem.so on x86_64 unless --no-fast-memcpy)
./scripts/build-postgres-initrd.sh

# 2. Optional: build unmodified native PostgreSQL 17.4 (.build/native-pg17) for --compare-native
#    (or install `postgresql@17` via Homebrew / system packages)
./scripts/build-native-postgres.sh
```

## Usage

### 1. Live TCP Server (`serve`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- serve --cpus 4 --port 15432
```

Connect from another terminal with standard `psql`:

```sh
psql -h 127.0.0.1 -p 15432 -U postgres
```

Mount a persistent host directory via `hostfs` with `--pgdata ./my-pgdata --durable-sync`
(protected by an exclusive `.hlpg.lock` file lock and `full_page_writes = on`).
Press `Ctrl-C` to run `CHECKPOINT`, shut down the micro-VM, and print VM-exit
telemetry.

### 2. One-Shot or Interactive SQL (`sql`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- sql \
  --cpus 4 \
  --query "SELECT version(), current_setting('max_parallel_workers_per_gather');"
```

Omit `--query` for an interactive `hlpg>` prompt.

### 3. Multi-vCPU & Side-by-Side Native Benchmark Suite (`bench`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --compare-native \
  --cpus 1,2,4,8 \
  --output-json .build/macos-hvf-postgres-smp.json \
  --output-md .build/macos-hvf-postgres-smp-raw.md
```

Pass `--backend hyperlight` (default), `--backend native`, or `--compare-native`
(`--backend both`). Add `--tpcb-steady-secs 3.0 --isolate-server` to measure
sustained TPC-B throughput with isolated VM process (`server_cpu`) vs. benchmark
client (`client_cpu`) accounting. On `x86_64`, `serve`, `sql`, and `bench`
preload `/usr/local/lib/libfastmem.so` (`guest-postgres/fastmem_x86_64.c`,
`0BSD` SSE2+ERMS `memcpy`/`memmove`) automatically when present in the initrd;
pass `--no-fast-memcpy` to run stock `musl` on the same CPIO.

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`, `smp/perf-v8`)

Full tables, VM-exit counters, `1, 2, 4, 6, 7, 8`-vCPU steady-state scaling, and
`smp/review-v2 -> smp/perf-v8` progression are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md),
matched Linux x86-64 `/dev/kvm` and `/dev/mshv` benchmarks (including `1:1`
`--no-fast-memcpy` vs. default `0BSD` `libfastmem.so` attribution) are in
[`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](benchmarks/linux-kvm-mshv-postgres-smp-report.md),
and committed raw JSON outputs for all three hypervisors live in
[`benchmarks/results/perf-v8/`](benchmarks/results/perf-v8/).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `44.46 ms` / `39.05 ms` (`1.14x`) | `39.35 ms` / `39.89 ms` (`0.99x`) | `46.97 ms` / `40.79 ms` (`1.15x`) | `40.11 ms` / `44.84 ms` (`0.89x`) |
| `parallel-agg` (`600k` rows) p50 | `306.35 ms` / `274.76 ms` (`88.8%`) | `160.22 ms` / `145.04 ms` (`90.3%`) | `85.30 ms` / `74.34 ms` (`87.1%`) | `60.73 ms` / `40.79 ms` (`67.8%`) |
| `parallel-hash-join` (`600k` rows) p50 | `361.81 ms` / `307.94 ms` (`85.1%`) | `177.37 ms` / `163.59 ms` (`92.1%`) | `93.15 ms` / `84.54 ms` (`90.9%`) | `58.78 ms` / `46.29 ms` (`77.5%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.5` / `52.4` | `22.2` / `58.2` | `43.0` / `90.6` | `74.3` / `96.4` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `9,878.5` / `34,975.9` | `18,071.8` / `29,790.2` | `16,231.4` / `17,892.8` | `27,541.9` / `35,253.8` |

### `smp/perf-v4 -> smp/perf-v6 -> smp/perf-v7 -> smp/perf-v8` Cross-Platform Progression

Rows 1–5 compare canonical `--compare-native` runs; rows 6–7 compare `3.0 s`
`--isolate-server` sustained `pgbench-tpcb-steady` runs (`4a616761…` unchanged
across `v5..v8` on `arm64` HVF; `45aeebc1…` on `v5`/`v6` and `473463ed…`
unchanged across `v7..v8` on `x86_64` KVM & MSHV):

| Metric | macOS HVF (`v4 -> v6 -> v7 -> v8`) | Linux KVM (`v4 -> v6 -> v7 -> v8`) | Linux MSHV (`v4 -> v6 -> v7 -> v8`) |
|---|---|---|---|
| `2`v Cold-boot to `SELECT 1` p50 | `65.49 -> 41.73 -> 51.84 -> 39.35 ms` (**`0.99x` Nat**) | `126.40 -> 79.66 -> 81.39 -> 69.95 ms` (**`1.16x`** vs `v7`) | `124.24 -> 72.98 -> 75.34 -> 65.96 ms` (**`1.14x`** vs `v7`) |
| `4`v `parallel-agg` (`600k` rows) p50 | `104.68 -> 85.24 -> 85.73 -> 85.30 ms` (`87.1%` Nat) | `155.49 -> 126.77 -> 98.21 -> 89.29 ms` (**`105.7%` Nat**) | `159.69 -> 127.83 -> 109.67 -> 91.98 ms` (**`103.1%` Nat**) |
| `4`v `parallel-hash-join` (`600k`) p50 | `112.74 -> 94.01 -> 93.65 -> 93.15 ms` (`90.9%` Nat) | `188.43 -> 155.81 -> 108.82 -> 98.93 ms` (**`104.3%` Nat**) | `191.27 -> 159.50 -> 122.24 -> 102.53 ms` (**`108.7%` Nat**) |
| `8`v `parallel-hash-join` (`600k`) p50 | `169.89 -> 65.48 -> 64.43 -> 58.78 ms` (**`1.10x`** vs `v7`, `77.5%` Nat) | `290.16 -> 127.68 -> 126.23 -> 94.42 ms` (**`1.34x`** vs `v7`, `85.1%` Nat) | `290.10 -> 182.16 -> 158.37 -> 98.03 ms` (**`1.62x`** vs `v7`, `86.9%` Nat) |
| `8`v `pgbench-select` (`4` clients) TPS | `38.2 -> 74.3 -> 70.0 -> 74.3 TPS` (`77.0%` Nat) | `22.1 -> 36.2 -> 43.9 -> 53.3 TPS` (**`91.0%` Nat**) | `19.4 -> 34.6 -> 37.0 -> 52.0 TPS` (**`91.5%` Nat**) |
| `6`v `pgbench-tpcb-steady` (`3.0 s`, iso) | `3,993.4 -> 52,271.8 -> 51,375.4 -> 60,014.0 TPS` (**`0.739 ms` p50**, `73.6%` Nat) | `3,188.6 -> 33,834.3 -> 42,763.4 -> 37,883.6 TPS` (`7`v `nfm`: `43,299.9`) | `3,627.0 -> 17,437.8 -> 33,281.7 -> 32,891.1 TPS` (`1.276 ms` p50) |
| `8`v `pgbench-tpcb-steady` (`3.0 s`, iso) | `1,233.9 -> 49,843.3 -> 51,279.9 -> 57,883.6 TPS` (**`1.13x`**, `58,641.7` Gate `#3`) | `2,298.4 -> 31,032.3 -> 30,733.0 -> 35,520.6 TPS` (**`1.16x`**, `37,784.4` Gate `#2`) | `TIMEOUT -> 25,767.4 -> 26,918.4 -> 34,058.0 TPS` (**`1.27x`**, `1.411 ms` p50) |

### Key Takeaways (`smp/perf-v8`)

- **`60,014 TPS` (`0.739 ms` p50) HVF & `29.1k–37.8k TPS` `8`-vCPU Linux Sustained OLTP (`18/18` `8`v Runs Pass):**
  `schedcoop_wake_place()` direct idle-CPU wake placement and `8 µs` pre-park
  polling (`lib/ukschedcoop/schedcoop.c`) lift Apple Silicon HVF `3.0 s`
  `pgbench-tpcb-steady` across every vCPU count to **`60,014.0 TPS` (`0.739 ms`
  p50, `73.6%` Native)** at `6`v and **`55,497.8–58,641.7 TPS` (`0.781–0.823 ms`
  p50)** across all `6/6` `8`v runs (`1.13x` over `smp/perf-v7`, `46.91x` over
  `smp/perf-v4`), while `8`-vCPU Linux steady OLTP rises **`1.16x`** on KVM
  (`34,588.4–37,784.4 TPS`) and **`1.27x`** on MSHV (`29,130.6–34,058.0 TPS`,
  `-56.2%` `Signal MSIs`).
- **`-86%` to `-96%` Fewer `x86_64` `SendIpi` / `Signal MSIs` (`101%–109%` of Native at `4`v; `1.62x–1.64x` MSHV `8`v `Gather`):**
  `x86_64` shared-`CR3` lazy TLB unmap quarantine (`lib/ukvmem/vmem.c`,
  `lib/ukpaging/paging.c`) + default `0BSD` `libfastmem.so` reach
  **`101.3%–108.7%` of Native `glibc`** across `4`-vCPU `parallel-agg` and
  `parallel-hash-join` on both KVM and MSHV, accelerate `8`-vCPU analytical SQL
  by **`1.34x–1.40x`** on KVM (`85.15` / `94.42 ms`, `91.4%` / `85.1%` Native)
  and **`1.62x–1.64x`** on MSHV (`87.58` / `98.03 ms`, `86.3%` / `86.9%` Native),
  and lift `8`-vCPU `pgbench-select` to **`91.0%–91.5%` of Native** (`53.3` /
  `52.0 TPS`).
- **Sub-`40 ms` HVF & `65–70 ms` Linux SMP Cold Boot (`O(1)` `ramfs` + Single-Walk `ukcpio`):**
  Per-directory FNV-1a dentry hash tables (`lib/ramfs`) and single-walk `ukcpio`
  extraction lower `2`-vCPU and `8`-vCPU Apple Silicon HVF cold boot to
  **`39.35 ms` (`0.99x` Native)** and **`40.11 ms` (`0.89x` Native)** at
  `174,480 KiB` Max RSS (`42.1%` of Native), and lower
  `2`-vCPU Linux MSHV and KVM cold boot to **`65.96 ms`** (`65.44–71.02 ms`
  across `2..=8`v isolated) and **`69.95 ms`** (`-59.0%` to `-69.2%` boot
  `SendIpi` exits).

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
