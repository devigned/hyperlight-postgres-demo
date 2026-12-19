# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking across macOS HVF, Linux
KVM, and Linux MSHV.

## Architecture

Unikraft on `plat/hyperlight` (`smp/perf-v6`) is a single-address-space
(`kernel_vas`) unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries (with `2 MiB` BBM-safe
`mmap_roshare` ELF frame caching, `2 MiB`-aligned scratch zones + scoped
anonymous `2 MiB` THP, per-owner `4..64 KiB` anonymous VMA/frame recycle caches,
post-switch lazy `owner->cpumask` shrink, deferred zombie VMA reap, augmented
`rb_max_gap` VMA RB-trees + per-owner VMA lists, owner-`cpumask`-scoped + ranged
`munmap` TLB shootdowns with post-`vfork` `execve` AP migration, zero-lock
empty-queue signal delivery, reader-shared `dentry`/`ramfs` locks, per-CPU
`fallocbuddy` magazines, and `x86_64` KVM steal-time / `KVM_HC_SCHED_YIELD` +
MSHV `HvCallNotifyLongSpinWait` PV hints), shared-address `SYS_futex`
(`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`, and unpinned
per-vCPU `libhostsock` TCP (`G2H[cpu]`) backed by `68 KiB` `HostSockRing`
user-scratch stream rings run across `1..=8` vCPUs.

```mermaid
flowchart LR
    Client["psql / tokio-postgres\n127.0.0.1:15432"] <-->|"TCP v3 wire"| HostNet["Hyperlight Host\nHostSockRing (68 KiB/conn) + hostfs"]
    subgraph VM["Hyperlight SMP Micro-VM (1..8 vCPUs, kernel_vas)"]
        PM["postmaster\nvfork + execve (2 MiB mmap_roshare)"]
        BE["BackendMain\nvCPUs 0..7 (unpinned TCP + VMA cache)"]
        PW["ParallelWorkerMain\nvCPUs 0..7"]
        SHM["2 MiB-Aligned Anon Shmem\n+ 64 MiB DSM Arena"]
    end
    HostNet <--> BE
    PM --> BE
    PM --> PW
    BE <--> SHM
    PW <--> SHM
```

The minimal guest patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`)
adapts PostgreSQL 17.4 (`-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`) to single-VAS
SMP without kernel changes:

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

## Prerequisites

- Podman (preferred, auto-selected by `scripts/build-postgres-initrd.sh`) or
  Docker (`linux/arm64` on Apple Silicon; `linux/amd64` on x86-64) to build the
  reproducible `alpine:3.21` `musl` PIE rootfs CPIO.
- Rust `1.100.1` (selected automatically via `rust-toolchain.toml`).
- Platform hypervisor:
  - **macOS (`aarch64`):** `Hypervisor.framework` (`--features hvf-smp`; `.cargo/config.toml` signs binaries with `com.apple.security.hypervisor` automatically).
  - **Linux (`x86_64`):** `/dev/kvm` (`--features kvm-smp`) or `/dev/mshv` (`--features mshv-smp`).
  - **Windows (`x86_64`):** Windows Hypervisor Platform (`--features whp-smp`).
- Pinned SMP `elfloader` kernel ELF (`HLUK_SMP_ARM64_ELF` on macOS Apple Silicon;
  `HLUK_SMP_CPL0_ELF` on Linux/Windows x86-64) when building `*-smp` features.

## Build Guest Initrd and Native Baseline

```sh
# 1. Build patched PostgreSQL 17.4 musl PIE + CPIO initrd (.build/postgres17.cpio)
#    (on x86_64, also builds 0BSD /usr/local/lib/libfastmem.so unless --no-fast-memcpy)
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

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`, `smp/perf-v6`)

Full tables, VM-exit counters, `1, 2, 4, 6, 7, 8`-vCPU steady-state scaling, and
`smp/review-v2 -> smp/perf-v6` progression are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md),
and matched Linux x86-64 `/dev/kvm` and `/dev/mshv` benchmarks (plus the
diagnostic `0BSD` SSE2/ERMS `memcpy` A/B) are in
[`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](benchmarks/linux-kvm-mshv-postgres-smp-report.md).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `51.23 ms` / `47.42 ms` (`1.08x`) | `41.73 ms` / `43.74 ms` (`0.95x`) | `44.44 ms` / `47.70 ms` (`0.93x`) | `45.78 ms` / `44.07 ms` (`1.04x`) |
| `parallel-agg` (`600k` rows) p50 | `311.16 ms` / `271.32 ms` (`87.2%`) | `158.70 ms` / `143.27 ms` (`90.0%`) | `85.24 ms` / `76.99 ms` (`92.8%`) | `57.37 ms` / `43.68 ms` (`75.9%`) |
| `parallel-hash-join` (`600k` rows) p50 | `358.11 ms` / `307.41 ms` (`86.1%`) | `177.85 ms` / `164.02 ms` (`92.6%`) | `94.01 ms` / `85.34 ms` (`91.0%`) | `65.48 ms` / `50.20 ms` (`76.6%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.6` / `52.3` | `22.0` / `58.1` | `43.5` / `84.7` | `74.3` / `94.2` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `10,173.5` / `35,238.2` | `21,390.1` / `35,657.4` | `33,784.7` / `24,363.2` | `18,843.3` / `33,657.9` |

### `smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6` Cross-Platform Progression (`1:1` Unchanged CPIOs)

Rows 1–5 compare canonical `--compare-native` runs; rows 6–7 compare `3.0 s`
`--isolate-server` sustained `pgbench-tpcb-steady` runs (`4a616761…` on `arm64`
HVF; `45aeebc1…` on `x86_64` KVM & MSHV across `v5` and `v6`):

| Metric | macOS HVF (`v4 -> v5 -> v6`) | Linux KVM (`v4 -> v5 -> v6`) | Linux MSHV (`v4 -> v5 -> v6`) |
|---|---|---|---|
| `8`v Cold-boot to `SELECT 1` p50 | `63.84 -> 45.79 -> 45.78 ms` (`42.47 ms` iso) | `154.98 -> 100.34 -> 92.91 ms` (**`1.67x`**) | `152.25 -> 76.72 -> 77.54 ms` (**`1.96x`**) |
| `8`v `parallel-agg` (`600k` rows) p50 | `179.89 -> 55.83 -> 57.37 ms` (`75.9%` Nat) | `257.70 -> 112.65 -> 108.47 ms` (`72.1%` Nat) | `266.21 -> 123.63 -> 165.18 ms` (`4`v: `127.83 ms`) |
| `8`v `parallel-hash-join` (`600k`) p50 | `169.89 -> 61.59 -> 65.48 ms` (`76.6%` Nat) | `290.16 -> 131.56 -> 127.68 ms` (`65.5%` Nat) | `290.10 -> 145.14 -> 182.16 ms` (`4`v: `159.50 ms`) |
| `8`v `pgbench-select` (`4` clients) TPS | `38.2 -> 73.2 -> 74.3 TPS` (`78.9%` Nat) | `22.1 -> 34.3 -> 36.2 TPS` (`61.9%` Nat) | `19.4 -> 33.0 -> 34.6 TPS` (`56.9%` Nat) |
| `4`v `pgbench-tpcb` (`320` txns, RW) TPS | `4,303.2 -> 18,530.4 -> 33,784.7 TPS` (**`1.82x`**) | `3,067.5 -> 10,803.2 -> 16,169.6 TPS` (**`1.50x`**) | `2,448.5 -> 7,370.2 -> 9,209.3 TPS` (**`1.25x`**) |
| `6`v `pgbench-tpcb-steady` (`3.0 s`, iso) | `3,993.4 -> 35,892.8 -> 52,271.8 TPS` (**`1.46x`**) | `3,188.6 -> 7,733.5 -> 33,834.3 TPS` (**`4.38x`**) | `3,627.0 -> 4,749.1 -> 17,437.8 TPS` (**`3.67x`**) |
| `8`v `pgbench-tpcb-steady` (`3.0 s`, iso) | `1,233.9 -> 30,149.8 -> 49,843.3 TPS` (**`1.65x`**, `0.973 ms` p50) | `2,298.4 -> 7,089.0 -> 31,032.3 TPS` (**`4.38x`**, `1.572 ms` p50) | `TIMEOUT -> 3,388.8 -> 25,767.4 TPS` (**`7.60x`**, `1.688 ms` p50) |

### Key Takeaways (`smp/perf-v6`)

- **`50k+ TPS` HVF & `31k–34k TPS` KVM / `25.8k TPS` MSHV Sustained Multi-vCPU OLTP:**
  `68 KiB` `HostSockRing` shared-memory TCP stream rings (`hostsock.c`,
  `hostnet.rs`) plus the per-owner `4..64 KiB` anonymous VMA/frame recycle cache
  (`posix-mmap/mmap.c`) and post-switch lazy `owner->cpumask` shrink
  (`posix-process/memory.c`, `sched.c`) eliminate `-95.0%` to `-99.7%` of
  per-transaction `SendIpi` TLB shootdowns on Linux and `-57.3%` to `-69.8%` of
  per-transaction `VirtqNotify` exits across all three hypervisors — lifting `3.0 s`
  `pgbench-tpcb-steady` to **`52,271.8 TPS`** at `6`v and **`49,843.3 TPS`**
  (`49.1%` of Native, `0.973 ms` p50) at `8`v on Apple Silicon HVF,
  **`33,834.3 TPS`** (`6`v) / **`31,032.3 TPS`** (`8`v, **`4.38x`** over `v5`)
  on Linux KVM, and **`25,767.4 TPS`** (`8`v, **`7.60x`** over `v5`) on Linux
  MSHV while reducing `8`v VM `server_cpu` by `~1.0–1.9` host cores.
- **Near-Native Analytical SQL (`90%–99%` of Native Once `musl` `rep movsq` Is Isolated):**
  Apple Silicon HVF reaches **`90.0%–92.8%`** of Native analytical throughput at
  `2–4` vCPUs and **`75.9%–76.6%`** at `8` vCPUs (`57.37 ms` / `65.48 ms`). On
  `x86_64` Linux KVM, a separate diagnostic `LD_PRELOAD` `0BSD` SSE2/ERMS
  `memcpy`/`memmove` A/B (isolating `musl`'s `rep movsq` without altering the
  default CPIO; see [`benchmarks/linux-kvm-mshv-postgres-smp-report.md` §5](benchmarks/linux-kvm-mshv-postgres-smp-report.md))
  reaches **`98.2%–99.3%` of Native on `1–2` vCPUs**, **`95.6%–96.6%` on `4` vCPUs**,
  **`82.6%–85.7%` on `8`v `Gather`**, and **`91.0%` on `8`v `pgbench-select`**.
- **Sub-`45 ms` HVF & `72–93 ms` Linux SMP Cold Boot at `42%–52%` of Native RSS:**
  `2–8`-vCPU Apple Silicon HVF cold boot to `SELECT 1;` runs in
  **`41.73–45.78 ms`** (`0.93x–1.04x` Native at `175,776 KiB` Max RSS vs.
  `417,424 KiB` Native), while `2–8`-vCPU Linux MSHV and KVM cold boot run in
  **`72.98–77.54 ms`** and **`79.66–92.91 ms`** (`285,376–285,516 KiB` Max RSS
  vs. `552,680–552,788 KiB` Native).

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
