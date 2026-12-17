# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking.

## Architecture

Unikraft on `plat/hyperlight` (`smp/perf-v4`) is a single-address-space
(`kernel_vas`) unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries (with `2 MiB` BBM-safe
`mmap_roshare` ELF frame caching, reader-shared `dentry`/`ramfs` locks, per-CPU
`fallocbuddy` frame magazines, and wake-one `uk_mutex`), shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`, and
unpinned per-vCPU `libhostsock` TCP (`G2H[cpu]`) run across `1..=8` vCPUs.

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
- **Cooperative SMP scheduling (`miscadmin.h`, `latch.c`, `execParallel.c`, `parallel.c`):**
  periodic `sched_yield()` in `CHECK_FOR_INTERRUPTS()`, `sigpending()` signal
  flushing with `10 ms` bounded `epoll_wait()` slices, and worker-attach
  synchronization let Unikraft's cooperative scheduler (`ukschedcoop`) distribute
  both `BackendMain` sessions and `ParallelWorkerMain` workers across all vCPUs.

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
(`--backend both`).

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`, `smp/perf-v4`)

Full tables, VM-exit counters, `smp/review-v2` -> `smp/perf-v3` -> `smp/perf-v4`
progression, and optimization analysis are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `61.50 ms` / `38.94 ms` (`1.58x`) | `65.49 ms` / `41.52 ms` (`1.58x`) | `63.37 ms` / `41.69 ms` (`1.52x`) | `63.84 ms` / `41.48 ms` (`1.54x`) |
| `parallel-agg` (`600k` rows) p50 | `311.21 ms` / `271.82 ms` (`87.4%`) | `164.72 ms` / `142.26 ms` (`86.6%`) | `104.68 ms` / `74.40 ms` (`71.2%`) | `179.89 ms` / `41.91 ms` (`23.8%`) |
| `parallel-hash-join` (`600k` rows) p50 | `360.76 ms` / `311.62 ms` (`86.4%`) | `180.30 ms` / `163.98 ms` (`90.7%`) | `112.74 ms` / `84.80 ms` (`75.2%`) | `169.89 ms` / `46.67 ms` (`27.6%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.5` / `52.1` | `20.4` / `58.9` | `39.4` / `81.7` | `38.2` / `94.8` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `4,025.9` / `38,618.6` | `4,861.7` / `32,891.4` | `4,303.2` / `29,786.7` | `2,262.7` / `35,426.8` |

### Key Takeaways (`smp/perf-v4`)

- **Near-native compute & `~61–65 ms` cold boot (`1–8` vCPUs):** Hyperlight
  reaches **`86.4%–90.7%`** of native analytical throughput at `1–2` vCPUs
  (`2.00x` scaling at `2`v) and **`71.2%–75.2%`** at `4` vCPUs (`5.74M rows/s`,
  `2.97x–3.20x` vs `1`v), while `2 MiB` `mmap_roshare` + `G2H[cpu]` sockets bring
  `1–8`-vCPU micro-VM cold boot to **`61.50–65.49 ms`** (`1.60x–1.66x` faster
  `4–8`v boot than `smp/review-v2`; `-7.77 MiB` `1`v / `-23.03` to `-23.67 MiB`
  `2–8`v host RSS vs. `smp/review-v2`, `-6.75 MiB` vs. `smp/perf-v3`).
- **Multi-session `8`-vCPU scaling (`+37.4%` over `smp/perf-v3`):** Reader-shared
  `dentry`/`ramfs` locks, per-CPU `fallocbuddy` magazines, wake-one `uk_mutex`,
  and unpinned `G2H[cpu]` TCP lift `8`-vCPU `pgbench-select` from `22.2 -> 27.8 -> 38.2 TPS`
  (**`1.72x`** total gain, `73.3%` of equal-session `N = 1` native) and `2–4`-vCPU
  `pgbench-tpcb` to **`4,861.7 TPS` / `4,303.2 TPS`** (`1.48x–1.63x` over
  `smp/review-v2`).
- **Remaining `8`-vCPU bottlenecks isolated to guest PostgreSQL & OLTP spinlocks:**
  A `64`-row `7`-worker `EXPLAIN (ANALYZE)` probe shows **`~125 ms`** of
  `8`-vCPU single-query `Gather` (`169.89–179.89 ms`) is spent in serial
  `postmaster` `vfork()` + dynamic `ld-musl` PIE relocation + `InitPostgres()`
  catalog bootstrap, while the `600k`-row `8`-way scan itself takes only
  **`~45–55 ms`** (matching native's `41.91–46.67 ms`). Warm parallel worker
  pooling in `guest-postgres` and early `sched_yield()` in contended `s_lock()`
  spinlocks are the next levers.

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
