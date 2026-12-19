# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking across macOS HVF, Linux
KVM, and Linux MSHV.

## Architecture

Unikraft on `plat/hyperlight` (`smp/perf-v7`) is a single-address-space
(`kernel_vas`) unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries (with `2 MiB` BBM-safe
`mmap_roshare` ELF frame caching, `2 MiB`-aligned scratch zones + scoped
anonymous `2 MiB` THP, sole-owner `4..64 KiB` anonymous VMA/frame recycle caches
with 0-IPI local-harvest reuse, deferred zombie VMA reap, broadcast shared-PT
TLB shootdowns across online CPUs, augmented `rb_max_gap` VMA RB-trees +
per-owner VMA lists, zero-lock empty-queue signal delivery, reader-shared
`dentry`/`ramfs` locks, `PausedMachine` v3 snapshot/move/restore, and `x86_64`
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
        PM["postmaster\nvfork + execve (2 MiB mmap_roshare)"]
        BE["BackendMain\nvCPUs 0..7 (15 us epoll spin + VMA cache)"]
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
  `100%` of the `1–2`-vCPU `musl`-vs-`glibc` analytical SQL gap (pass
  `--no-fast-memcpy` to compare stock `musl` on the exact same CPIO).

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

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`, `smp/perf-v7`)

Full tables, VM-exit counters, `1, 2, 4, 6, 7, 8`-vCPU steady-state scaling, and
`smp/review-v2 -> smp/perf-v7` progression are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md),
and matched Linux x86-64 `/dev/kvm` and `/dev/mshv` benchmarks (including `1:1`
`--no-fast-memcpy` vs. default `0BSD` `libfastmem.so` attribution on the same
CPIO) are in
[`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](benchmarks/linux-kvm-mshv-postgres-smp-report.md).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `59.34 ms` / `52.36 ms` (`1.13x`) | `51.84 ms` / `40.35 ms` (`1.28x`) | `47.03 ms` / `64.17 ms` (`0.73x`) | `44.94 ms` / `46.75 ms` (`0.96x`) |
| `parallel-agg` (`600k` rows) p50 | `312.01 ms` / `270.41 ms` (`86.6%`) | `160.55 ms` / `142.14 ms` (`88.6%`) | `85.73 ms` / `74.57 ms` (`87.3%`) | `60.22 ms` / `43.12 ms` (`73.4%`) |
| `parallel-hash-join` (`600k` rows) p50 | `362.45 ms` / `308.52 ms` (`85.2%`) | `175.77 ms` / `162.01 ms` (`92.1%`) | `93.65 ms` / `84.57 ms` (`90.3%`) | `64.43 ms` / `46.79 ms` (`73.1%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.5` / `52.1` | `22.3` / `58.4` | `43.4` / `88.1` | `70.0` / `87.8` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `9,465.6` / `32,407.0` | `17,489.9` / `29,308.8` | `29,136.9` / `25,982.8` | `19,117.1` / `34,058.3` |

### `smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6 -> smp/perf-v7` Cross-Platform Progression

Rows 1–5 compare canonical `--compare-native` runs; rows 6–7 compare `3.0 s`
`--isolate-server` sustained `pgbench-tpcb-steady` runs (`4a616761…` unchanged
across `v5..v7` on `arm64` HVF; `45aeebc1…` on `v5`/`v6` and `473463ed…` with
default `0BSD` `libfastmem.so` on `v7` `x86_64` KVM & MSHV; see
[`benchmarks/linux-kvm-mshv-postgres-smp-report.md` §4](benchmarks/linux-kvm-mshv-postgres-smp-report.md)
for `1:1` `--no-fast-memcpy` controls):

| Metric | macOS HVF (`v4 -> v5 -> v6 -> v7`) | Linux KVM (`v4 -> v5 -> v6 -> v7`) | Linux MSHV (`v4 -> v5 -> v6 -> v7`) |
|---|---|---|---|
| `8`v Cold-boot to `SELECT 1` p50 | `63.84 -> 45.79 -> 45.78 -> 44.94 ms` (`0.96x` Nat) | `154.98 -> 96.10 -> 92.91 -> 95.54 ms` (`2`v: `81.39 ms`) | `152.25 -> 77.87 -> 77.54 -> 81.45 ms` (`2`v: `75.34 ms`) |
| `4`v `parallel-agg` (`600k` rows) p50 | `104.68 -> 85.38 -> 85.24 -> 85.73 ms` (`87.3%` Nat) | `155.49 -> 131.76 -> 126.77 -> 98.21 ms` (**`95.2%` Nat**) | `159.69 -> 132.08 -> 127.83 -> 109.67 ms` (**`86.1%` Nat**) |
| `4`v `parallel-hash-join` (`600k`) p50 | `112.74 -> 94.34 -> 94.01 -> 93.65 ms` (`90.3%` Nat) | `188.43 -> 162.12 -> 155.81 -> 108.82 ms` (**`97.2%` Nat**) | `191.27 -> 173.56 -> 159.50 -> 122.24 ms` (**`91.5%` Nat**) |
| `8`v `parallel-hash-join` (`600k`) p50 | `169.89 -> 61.59 -> 65.48 -> 64.43 ms` (`73.1%` Nat) | `290.16 -> 134.76 -> 127.68 -> 126.23 ms` (`64.7%` Nat) | `290.10 -> 140.36 -> 182.16 -> 158.37 ms` (**`1.15x`** vs `v6`) |
| `8`v `pgbench-select` (`4` clients) TPS | `38.2 -> 73.2 -> 74.3 -> 70.0 TPS` (`79.8%` Nat) | `22.1 -> 35.2 -> 36.2 -> 43.9 TPS` (**`74.7%` Nat**) | `19.4 -> 32.2 -> 34.6 -> 37.0 TPS` (**`62.7%` Nat**) |
| `6`v `pgbench-tpcb-steady` (`3.0 s`, iso) | `3,993.4 -> 35,892.8 -> 52,271.8 -> 51,375.4 TPS` (`0.891 ms` p50) | `3,188.6 -> 7,928.5 -> 33,834.3 -> 42,763.4 TPS` (**`1.26x`**, `0.996 ms` p50) | `3,627.0 -> 3,866.3 -> 17,437.8 -> 33,281.7 TPS` (**`1.91x`**, `1.254 ms` p50) |
| `8`v `pgbench-tpcb-steady` (`3.0 s`, iso) | `1,233.9 -> 30,149.8 -> 49,843.3 -> 51,279.9 TPS` (`0.896 ms` p50; `54,392.2` Gate `#2`) | `2,298.4 -> 7,029.7 -> 31,032.3 -> 30,733.0 TPS` (`31,724.9` Gate `#2`; `32,314.6` `nfm`) | `TIMEOUT -> 3,378.1 -> 25,767.4 -> 26,918.4 TPS` (`1.559 ms` p50; `27,963.2` Gate `#5`) |

### Key Takeaways (`smp/perf-v7`)

- **Sub-Millisecond Sustained OLTP (`51.3k–54.4k TPS` HVF, `42.8k TPS` KVM, `33.3k TPS` MSHV):**
  `100 µs` host `HostSockRing` hot-polling (`src/hostnet.rs`) plus `15 µs` guest
  `epoll_wait` spin (`lib/posix-poll/epoll.c`, `lib/hostsock/hostsock.c`) cut
  per-transaction `VirtqNotify` exits by **`-37.7%` to `-65.8%`** across `6–8`
  vCPUs over `smp/perf-v6` — lifting `3.0 s` `pgbench-tpcb-steady` to
  **`51,279.9–54,392.2 TPS` (`0.851–0.896 ms` p50)** at `8`v on Apple Silicon
  HVF, **`42,763.4 TPS` (`0.996 ms` p50, `1.26x` over `v6`)** at `6`v on Linux
  KVM, and **`33,281.7 TPS` (`1.91x` over `v6`)** at `6`v / **`26,918.4–27,963.2 TPS`**
  at `8`v on Linux MSHV (`18/18` `8`-vCPU `3.0 s` runs passed across HVF, KVM,
  and MSHV).
- **`97.6%–101.8%` of Native `x86_64` Analytical SQL with Default `0BSD` `libfastmem.so`:**
  Shipping `guest-postgres/fastmem_x86_64.c` (`0BSD` VEX-free SSE2+ERMS
  `memcpy`/`memmove`, verified across `3,145,523` overlap/alignment/canary/trap
  checks) by default on `x86_64` closes `100%` of the `1–2`-vCPU `musl`-vs-`glibc`
  gap (**`327.50 ms` = `101.8%` Native** on `1`v KVM; **`377.40 ms` = `99.9%`
  Native** on `1`v MSHV; **`86.1%–97.2%` Native** at `4`v, `91.0%–94.9%` isolated),
  while `--no-fast-memcpy` preserves 1-command A/B comparisons on the identical
  CPIO.
- **Fast SMP Cold Boot (`43.59–59.34 ms` HVF, `73.83–97.14 ms` MSHV, `78.27–120.84 ms` KVM) at `42%–52%` of Canonical Native RSS:**
  `8`-vCPU Apple Silicon HVF cold boot to `SELECT 1;` runs in **`44.94 ms`**
  (`0.96x` Native at `174,544 KiB` Max RSS vs. `414,928 KiB` Native), while
  `2–8`-vCPU Linux MSHV and KVM cold boot run in **`73.83–81.45 ms`** and
  **`78.27–96.12 ms`** (`285,460–285,664 KiB` Max RSS vs. `552,340–553,192 KiB`
  canonical Native).

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
