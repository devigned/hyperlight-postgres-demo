# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking.

## Architecture

Unikraft on `plat/hyperlight` (`smp/perf-v3`) is a single-address-space
(`kernel_vas`) unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries (with `mmap_roshare` read-only
`ramfs` ELF frame caching), shared-address `SYS_futex` (`sem_init(pshared=1)`),
`epoll` + `signalfd`, `ramfs`/`hostfs`, and unpinned per-vCPU `libhostsock` TCP
(`G2H[cpu]`) run across `1..=8` vCPUs.

```mermaid
flowchart LR
    Client["psql / tokio-postgres\n127.0.0.1:15432"] <-->|"TCP v3 wire"| HostNet["Hyperlight Host\nhostnet (G2H[0..7]) + hostfs"]
    subgraph VM["Hyperlight SMP Micro-VM (1..8 vCPUs, kernel_vas)"]
        PM["postmaster\nvfork + execve (mmap_roshare)"]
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
  `.text`/`.rodata` physical frames across processes.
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

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`, `smp/perf-v3`)

Full tables, VM-exit counters, `smp/review-v2` -> `smp/perf-v3` comparisons, and
optimization analysis are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `68.35 ms` / `41.94 ms` (`1.63x`) | `65.47 ms` / `41.81 ms` (`1.57x`) | `66.08 ms` / `39.90 ms` (`1.66x`) | `69.71 ms` / `41.84 ms` (`1.67x`) |
| `parallel-agg` (`600k` rows) p50 | `308.29 ms` / `268.80 ms` (`87.3%`) | `163.37 ms` / `142.07 ms` (`87.0%`) | `108.15 ms` / `75.07 ms` (`70.0%`) | `165.31 ms` / `42.87 ms` (`26.1%`) |
| `parallel-hash-join` (`600k` rows) p50 | `359.07 ms` / `307.75 ms` (`85.6%`) | `179.80 ms` / `163.78 ms` (`91.7%`) | `116.10 ms` / `86.35 ms` (`74.3%`) | `180.24 ms` / `47.50 ms` (`25.8%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.6` / `52.5` | `21.2` / `58.3` | `37.0` / `93.9` | `27.8` / `96.4` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `4,027.8` / `36,952.6` | `4,547.2` / `33,414.3` | `4,178.8` / `33,260.9` | `2,138.3` / `34,895.1` |

### Key Takeaways (`smp/perf-v3`)

- **Near-native compute & fast SMP cold boot:** Hyperlight reaches **`85.6%–91.7%`**
  of native analytical throughput at `1–2` vCPUs (`2.00x` scaling at `2`v) and
  **`70.0%–74.3%`** at `4` vCPUs (`5.59M rows/s`, `2.85x–3.09x` vs `1`v), while
  `mmap_roshare` + `G2H[cpu]` sockets cut `2–8`-vCPU micro-VM cold boot to
  **`65.47–69.71 ms`** (`1.52x–1.60x` faster than `smp/review-v2`).
- **Unpinned multi-vCPU TCP scaling:** Routing `libhostsock` sends over
  per-vCPU `G2H[cpu]` lanes unpins `BackendMain` sessions across all vCPUs,
  lifting `4`-vCPU `pgbench-select` by **`1.46x`** (`37.0 TPS`, `91.16 ms` p50,
  `70.5%` of equal-core native) and `2–4`-vCPU `pgbench-tpcb` by
  **`1.43x–1.52x`** (`4,547.2 TPS`, `3.497 ms` p50, `Halt = 1`).
- **Next bottlenecks isolated:** Pooling warm PostgreSQL parallel workers (to
  skip per-query `EXEC_BACKEND` `ld-musl` relocation and `SubPostmasterMain`
  catalog init across `8` vCPUs) and yielding early on contended `s_lock()`
  spinlocks under `8`-client RW OLTP.

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
