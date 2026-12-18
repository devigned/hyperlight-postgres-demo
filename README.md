# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking across macOS HVF, Linux
KVM, and Linux MSHV.

## Architecture

Unikraft on `plat/hyperlight` (`smp/perf-v5`) is a single-address-space
(`kernel_vas`) unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries (with `2 MiB` BBM-safe
`mmap_roshare` ELF frame caching, augmented `rb_max_gap` VMA RB-trees +
per-owner VMA lists, owner-`cpumask`-scoped + ranged `munmap` TLB shootdowns
with post-`vfork` `execve` AP migration, lazy L1 page-table retention +
out-of-lock frame release, zero-lock empty-queue signal delivery, bitmap
`fdtab` walks, `pipe_node` spinlocks + edge-gated `POLLOUT`, `64`-byte
cache-aligned `futex_ht`, `x86_64` FIFO ticket `uk_smp_lock` + hoisted
`ukplat_smp_poll_cpu`, reader-shared `dentry`/`ramfs` locks, and per-CPU
`fallocbuddy` magazines), shared-address `SYS_futex` (`sem_init(pshared=1)`),
`epoll` + `signalfd`, `ramfs`/`hostfs`, and unpinned per-vCPU `libhostsock` TCP
(`G2H[cpu]`) with immediate SMP host notification run across `1..=8` vCPUs.

```mermaid
flowchart LR
    Client["psql / tokio-postgres\n127.0.0.1:15432"] <-->|"TCP v3 wire"| HostNet["Hyperlight Host\nhostnet (G2H[0..7]) + hostfs"]
    subgraph VM["Hyperlight SMP Micro-VM (1..8 vCPUs, kernel_vas)"]
        PM["postmaster\nvfork + execve (2 MiB mmap_roshare)"]
        BE["BackendMain\nvCPUs 0..7 (unpinned TCP)"]
        PW["ParallelWorkerMain\nvCPUs 0..7"]
        SHM["Anonymous mmap Shmem\n+ 64 MiB DSM Arena"]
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

- Docker (`linux/arm64` on Apple Silicon; `linux/amd64` on x86-64) to build the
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
client (`client_cpu`) accounting.

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`, `smp/perf-v5`)

Full tables, VM-exit counters, `1, 2, 4, 6, 7, 8`-vCPU steady-state scaling, and
`smp/review-v2` -> `smp/perf-v5` progression are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md),
and matched Linux x86-64 `/dev/kvm` and `/dev/mshv` benchmarks are in
[`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](benchmarks/linux-kvm-mshv-postgres-smp-report.md).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `52.37 ms` / `41.06 ms` (`1.28x`) | `44.37 ms` / `39.70 ms` (`1.12x`) | `44.82 ms` / `42.89 ms` (`1.04x`) | `45.79 ms` / `48.74 ms` (`0.94x`) |
| `parallel-agg` (`600k` rows) p50 | `307.93 ms` / `271.87 ms` (`88.1%`) | `159.36 ms` / `141.28 ms` (`89.0%`) | `85.38 ms` / `76.04 ms` (`90.2%`) | `55.83 ms` / `42.84 ms` (`77.3%`) |
| `parallel-hash-join` (`600k` rows) p50 | `356.74 ms` / `309.79 ms` (`86.5%`) | `176.51 ms` / `163.43 ms` (`92.7%`) | `94.34 ms` / `84.90 ms` (`90.4%`) | `61.59 ms` / `49.61 ms` (`79.4%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.5` / `52.4` | `22.5` / `57.6` | `43.0` / `91.4` | `73.2` / `95.3` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `7,359.0` / `31,975.5` | `14,728.9` / `34,024.8` | `18,530.4` / `30,661.9` | `19,483.5` / `27,093.1` |

### `smp/perf-v4` -> `smp/perf-v5` Cross-Platform `8`-vCPU Progression

Rows 1–5 compare canonical `1, 2, 4, 8`-vCPU `--compare-native` sweeps; row 6
compares `3.0 s` `--isolate-server` steady-state runs (Linux updated-patch
`45aeebc1` numbers are in [`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](benchmarks/linux-kvm-mshv-postgres-smp-report.md)):

| `8`-vCPU Metric | macOS HVF (`v4 -> v5`) | Linux KVM (`v4 -> v5`, `26bed54a`) | Linux MSHV (`v4 -> v5`, `26bed54a`) |
|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `63.84 -> 45.79 ms` (**`1.39x`**, `0.94x` Native) | `154.98 -> 96.10 ms` (**`1.61x`**, `-76.6%` exits) | `152.25 -> 77.87 ms` (**`1.96x`**, `-80.0%` exits) |
| `parallel-agg` (`600k` rows) p50 | `179.89 -> 55.83 ms` (**`3.22x`**, `77.3%` Native) | `257.70 -> 115.50 ms` (**`2.23x`**, `69.4%` Native) | `266.21 -> 118.37 ms` (**`2.25x`**, `62.2%` Native) |
| `parallel-hash-join` (`600k` rows) p50 | `169.89 -> 61.59 ms` (**`2.76x`**, `79.4%` Native) | `290.16 -> 134.76 ms` (**`2.15x`**, `62.1%` Native) | `290.10 -> 140.36 ms` (**`2.07x`**, `61.0%` Native) |
| `pgbench-select` (`4` TCP clients) TPS | `38.2 -> 73.2 TPS` (**`1.92x`**, `76.8%` Native) | `22.1 -> 35.2 TPS` (**`1.60x`**, `61.2%` Native) | `19.4 -> 32.2 TPS` (**`1.66x`**, `56.8%` Native) |
| `pgbench-tpcb` (`320` txns, RW) TPS | `2,262.7 -> 19,483.5 TPS` (**`8.61x`**, `71.9%` Native) | `1,612.2 -> 8,342.2 TPS` (**`5.17x`**, `20.2%` Native) | `1,949.8 -> 7,547.0 TPS` (**`3.87x`**, `21.2%` Native) |
| `pgbench-tpcb-steady` (`3.0 s`, isolated) | `1,233.9 -> 30,149.8 TPS` (**`24.44x`**; `35,892.8` at `6`v) | `2,298.4 -> 7,029.7 TPS` (**`3.06x`**; `14,125.6` at `4`v) | `TIMEOUT -> 3,378.1 TPS` (**Fixed**; `8,127.4` at `4`v) |

### Key Takeaways (`smp/perf-v5`)

- **Monotonic `1 -> 8`-vCPU analytical scaling (`77%–94%` of Native on HVF):**
  Zero-lock empty-queue `uk_signal_deliver()`, per-table `sigaction` spinlocks,
  augmented `rb_max_gap` VMA RB-trees + per-owner VMA lists (`vmem.c`),
  owner-`cpumask`-scoped + ranged `munmap` TLB shootdowns with lazy L1
  page-table retention (`paging.c`), and post-`vfork` `execve` AP migration
  (`execve.c`, `sched.c`) eliminate the `8`-vCPU `Gather` bottleneck across all
  three hypervisors:
  Apple Silicon HVF reaches **`88.1%–94.4%`** of native analytical throughput at
  `2–4` vCPUs and **`77.3%–79.4%`** at `8` vCPUs (`55.83 ms` `parallel-agg`,
  **`5.52x`** vs `1`v; `61.59 ms` `parallel-hash-join`, **`5.79x`** vs `1`v),
  while Linux KVM and MSHV match Native's `4.1x–4.6x` `8`-core scaling ratio
  (**`2.07x–2.29x` faster** than `smp/perf-v4`).
- **Sub-`46 ms` SMP micro-VM cold boot (`0.94x` Native at `8`v HVF):** `2–8`-vCPU
  Apple Silicon HVF cold boot to `SELECT 1;` drops to **`44.37–45.79 ms`** p50
  (`175,744 KiB` Max RSS vs. `416,464 KiB` Native), while Linux MSHV and KVM
  `2–8`-vCPU cold boot drop to **`73.64–77.87 ms`** and **`83.17–96.10 ms`**
  (`-75.4%` to `-80.9%` VM exits).
- **Order-of-magnitude multi-vCPU OLTP throughput:** Immediate SMP
  `hl_async_enqueue` host notification and busy-BSP `0xf4` syscall-exit draining
  lift `8`-vCPU HVF `pgbench-tpcb` **`8.61x`** (`2,262.7 -> 19,483.5 TPS`,
  `71.9%` of Native) and sustained `3.0 s` `pgbench-tpcb-steady` to
  **`35,892.8 TPS`** at `6` vCPUs (`107,728` txns in `3.0 s`, `1.14 ms` p50) and
  **`30,149.8 TPS`** at `8` vCPUs (`24.44x` above `smp/perf-v4` isolated).

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
