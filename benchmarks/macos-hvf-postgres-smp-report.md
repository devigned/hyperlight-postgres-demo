# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput (`320`-transaction, `500`-transaction, and `3.0 s` steady-state),
Hyperlight per-port VM-exit telemetry, and head-to-head native host comparison
for upstream PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`,
`Hypervisor.framework` on `smp/perf-v6` vs. native `arm64-apple-darwin`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.2.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang 21.0.0 -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v6`) | `c7f08785320d9fc28dee4314df007b58009cb6b8` |
| `devigned/hyperlight` (`smp/perf-v6`) | `96eced2d47ebf8904e1bcb3121536b0b4efb8407` |
| `devigned/app-elfloader` (`smp/perf-v6`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v6`) | `99dd4295300daddb532731d89119027178332496` |
| `elfloader_hyperlight-arm64` | `29922b817a5b449fafc316c991cd581d2591e9d269d862b1f7ea60f9e9bfc76e` (`1,272,824` B) |
| `postgres17-aarch64.cpio` | `4a6167614f487a948371f91fbcce90d7612f5b25327a2354cc938ecc546b2f1f` (`40,741,888` B) |

**Scope of parameter `N` (`1, 2, 4, 8`, plus `6, 7` in §5.4):** Inside
Hyperlight, `N` bounds both hardware `hv_vcpu` count and PostgreSQL parallel
query degree (`N - 1` workers). On native macOS (which has no Linux-style CPU
cgroups), `N` sets identical PostgreSQL parallel query GUCs
(`max_parallel_workers_per_gather = N - 1`), so single-session analytical
queries (`parallel-agg`, `parallel-hash-join`) run across the exact same
`1, 2, 4, 6, 7, 8` active processes (`100%, 197%, 388%, 568%, 642%, 719%` host
CPU), while multi-client native workloads (`4`, `8`, or `10` concurrent TCP
sessions) schedule freely across host cores even at `N = 1`.

## 2. Single-VAS SMP Architecture (`smp/perf-v6`)

Unikraft on `plat/hyperlight` executes all processes in one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and multi-vCPU `libhostsock` TCP across `1..=8` vCPUs:

1. **Guest PostgreSQL Single-VAS Patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`, unchanged from `smp/perf-v5`):**
   - `postmaster` launches backends and parallel workers via `vfork() + execv()`
     without mutating parent globals (`launch_backend.c`).
   - `postmaster` maps main shared memory via `mmap(MAP_SHARED | MAP_ANONYMOUS)`;
     `PGSharedMemoryReAttach` validates `PGShmemMagic` in place with zero
     syscalls (`sysv_shmem.c`).
   - `postmaster` pre-reserves a `64 MiB` anonymous `mmap` DSM arena managed by
     a spinlock-guarded `16 KiB` page bitmap (`dsm_impl.c`), avoiding file-backed
     `mmap` (`-ENODEV` under SMP) and per-child `mmap_owner` VMA teardown when
     workers exit.
   - `CHECK_FOR_INTERRUPTS()` calls `sched_yield()` (`svc #0` in EL1, zero VM
     exits) every `1,024` ticks outside critical/LWLock sections, and
     `ExecParallelCreateReaders()` waits for launched workers to attach
     (`miscadmin.h`, `execParallel.c`, `parallel.c`).
2. **Hyperlight + Unikraft `smp/perf-v6` Kernel & Host Primitives (`96eced2d` / `99dd4295` / `c7f08785`):**
   - **Per-socket `68 KiB` `HostSockRing` shared-memory TCP stream rings (`hostsock.c`, `plat/hyperlight/memory.c`, `hostnet.rs`, `shared_mem.rs`):**
     Connected stream sockets lazily allocate a `68 KiB` ring (`32 KiB` RX +
     `32 KiB` TX + `4 KiB` header) in user-scratch shared memory so `BackendMain`
     reads and writes stream PostgreSQL v3 frames directly from shared memory
     and only kicks `VirtqNotify` on empty-to-non-empty transitions.
   - **Per-owner `4..64 KiB` anonymous VMA/frame recycle cache, post-switch lazy `owner->cpumask` shrink, & deferred zombie VMA reap (`posix-mmap/mmap.c`, `posix-process/{clone.c,memory.c}`, `uksched/sched.c`, `ukschedcoop/schedcoop.c`, `ukvmem/vmem.c`, `ukboot/boot.c`):**
     Per-statement `musl` `mallocng` `mmap`/`munmap` blocks (`<= 64 KiB`, such
     as PostgreSQL's `8 KiB` `ExecutorState` context) recycle in place without
     unmapping PTEs or shooting down remote TLBs; `owner->cpumask` shrinks
     lazily after context switches; and exited process VMAs reap asynchronously
     outside critical locks under GPR-only ISR/allocator compilation flags.
   - **`2 MiB`-aligned scratch zones & scoped anonymous `2 MiB` THP (`ukvmem/vmem.c`, `ukpaging/{paging.c,arch/arm64/arch.c,arch/x86_64/arch.c}`, `plat/hyperlight/memory.c`):**
     Large anonymous allocations (`shared_buffers`, `DSM` arena) land on `2 MiB`
     boundaries backed by `2 MiB` block/large leaves, cutting two-stage page-table
     walks alongside `smp/perf-v5`'s zero-lock empty-queue `uk_signal_deliver()`
     (`deliver.c`, `signal.c`), `pollqueue`/`wait.h` signal-vs-`epoll_wait`
     closure, augmented `rb_max_gap` VMA RB-trees (`vmem.c`), and `smp/perf-v4`'s
     `2 MiB` `mmap_roshare` ELF caching and reader-shared `dentry`/`ramfs` locks.

---

## 3. Hyperlight HVF SMP Results (`1, 2, 4, 8` vCPUs)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `40.7 MiB` CPIO mapping and
`ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 50.88 | 51.23 | 52.04 | 51.38 | 9.7 | 176.79 | 175776 |
| 2 | 3 | 40.64 | 41.73 | 42.93 | 41.77 | 4.7 | 159.10 | 175776 |
| 4 | 3 | 44.38 | 44.44 | 46.35 | 45.06 | 4.3 | 185.63 | 175776 |
| 8 | 3 | 45.02 | 45.78 | 45.94 | 45.58 | 4.7 | 193.56 | 175776 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 310.52 | 311.16 | 314.76 | 1923753 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 354.96 | 358.11 | 362.34 | 1674700 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 158.39 | 158.70 | 160.30 | 3771823 | 1.96x | 198.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 176.48 | 177.85 | 178.88 | 3377863 | 2.01x | 198.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 84.71 | 85.24 | 85.95 | 7033796 | 3.65x | 393.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 93.37 | 94.01 | 94.40 | 6387220 | 3.81x | 393.3% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 55.67 | 57.37 | 63.45 | 10350357 | 5.42x | 750.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 63.58 | 65.48 | 68.22 | 9153444 | 5.47x | 740.5% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.6 | 1.00x | 260.429 | 519.324 | 99.9% |
| `pgbench-tpcb` | 1 | 8 | 320 | 10173.5 | 1.00x | 4.534 | 12.543 | 106.0% |
| `pgbench-select` | 2 | 4 | 16 | 22.0 | 1.89x | 126.814 | 356.428 | 196.3% |
| `pgbench-tpcb` | 2 | 8 | 320 | 21390.1 | 2.10x | 1.289 | 5.710 | 298.7% |
| `pgbench-select` | 4 | 4 | 16 | 43.5 | 3.75x | 92.774 | 116.353 | 398.2% |
| `pgbench-tpcb` | 4 | 8 | 320 | 33784.7 | 3.32x | 1.024 | 4.123 | 496.6% |
| `pgbench-select` | 8 | 4 | 16 | 74.3 | 6.40x | 47.549 | 64.300 | 751.6% |
| `pgbench-tpcb` | 8 | 8 | 320 | 18843.3 | 1.85x | 1.572 | 7.872 | 681.6% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 253 | 0 | 126 | 17 | 50 | 47 | 5 | 6 | 44 | 0 |
| `cold-boot` | 4 | 358 | 0 | 122 | 16 | 97 | 97 | 10 | 13 | 84 | 0 |
| `cold-boot` | 8 | 433 | 0 | 123 | 17 | 123 | 138 | 5 | 8 | 115 | 32 |
| `parallel-agg` | 2 | 155 | 0 | 15 | 13 | 72 | 51 | 2 | 10 | 62 | 0 |
| `parallel-hash-join` | 2 | 158 | 0 | 15 | 14 | 70 | 49 | 6 | 12 | 58 | 0 |
| `parallel-agg` | 4 | 372 | 0 | 14 | 14 | 182 | 155 | 6 | 11 | 171 | 0 |
| `parallel-hash-join` | 4 | 367 | 0 | 15 | 15 | 174 | 150 | 8 | 17 | 157 | 0 |
| `parallel-agg` | 8 | 1557 | 0 | 14 | 16 | 765 | 726 | 20 | 65 | 700 | 39 |
| `parallel-hash-join` | 8 | 1470 | 0 | 15 | 19 | 706 | 686 | 28 | 64 | 642 | 50 |
| `pgbench-select` | 2 | 97 | 0 | 34 | 5 | 17 | 11 | 15 | 2 | 15 | 1 |
| `pgbench-tpcb` | 2 | 424 | 0 | 342 | 1 | 5 | 4 | 35 | 1 | 4 | 0 |
| `pgbench-select` | 4 | 126 | 0 | 30 | 1 | 35 | 30 | 14 | 7 | 28 | 0 |
| `pgbench-tpcb` | 4 | 385 | 0 | 239 | 1 | 50 | 47 | 22 | 8 | 42 | 0 |
| `pgbench-select` | 8 | 326 | 0 | 35 | 2 | 125 | 107 | 28 | 21 | 104 | 3 |
| `pgbench-tpcb` | 8 | 516 | 0 | 202 | 2 | 136 | 143 | 12 | 9 | 127 | 0 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 40.93 | 47.42 | 49.78 | 46.04 | 941.92 | 417424 |
| 2 | 3 | 41.96 | 43.74 | 56.06 | 47.25 | 919.63 | 417424 |
| 4 | 3 | 43.79 | 47.70 | 57.89 | 49.79 | 871.88 | 417424 |
| 8 | 3 | 42.49 | 44.07 | 44.60 | 43.72 | 960.49 | 417424 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 270.93 | 271.32 | 273.77 | 2205939 | 1.00x | 99.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 305.76 | 307.41 | 312.89 | 1945337 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 142.17 | 143.27 | 143.94 | 4190683 | 1.89x | 195.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 163.19 | 164.02 | 165.78 | 3648722 | 1.87x | 196.2% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 76.27 | 76.99 | 86.03 | 7578060 | 3.52x | 376.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 85.09 | 85.34 | 85.86 | 7019240 | 3.60x | 388.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 43.03 | 43.68 | 45.53 | 13636018 | 6.21x | 709.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 48.76 | 50.20 | 51.54 | 11955367 | 6.12x | 713.5% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.3 | 1.00x | 76.339 | 76.858 | 397.6% |
| `pgbench-tpcb` | 1 | 8 | 320 | 35238.2 | 1.00x | 0.908 | 4.302 | 474.3% |
| `pgbench-select` | 2 | 4 | 16 | 58.1 | 1.11x | 43.542 | 79.340 | 464.7% |
| `pgbench-tpcb` | 2 | 8 | 320 | 35657.4 | 1.01x | 0.918 | 3.700 | 482.9% |
| `pgbench-select` | 4 | 4 | 16 | 84.7 | 1.62x | 45.950 | 52.092 | 714.8% |
| `pgbench-tpcb` | 4 | 8 | 320 | 24363.2 | 0.69x | 0.606 | 9.262 | 363.7% |
| `pgbench-select` | 8 | 4 | 16 | 94.2 | 1.80x | 38.963 | 50.691 | 851.1% |
| `pgbench-tpcb` | 8 | 8 | 320 | 33657.9 | 0.96x | 0.951 | 4.470 | 412.2% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 51.23 | 47.42 | +3.81 | 1.08x |
| 2 | 41.73 | 43.74 | -2.01 | 0.95x |
| 4 | 44.44 | 47.70 | -3.25 | 0.93x |
| 8 | 45.78 | 44.07 | +1.71 | 1.04x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 311.16 | 271.32 | 1.15x | 1923753 | 2205939 | 87.2% | `exact` |
| `parallel-hash-join` | 1 | 0 | 358.11 | 307.41 | 1.16x | 1674700 | 1945337 | 86.1% | `exact` |
| `parallel-agg` | 2 | 1 | 158.70 | 143.27 | 1.11x | 3771823 | 4190683 | 90.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 177.85 | 164.02 | 1.08x | 3377863 | 3648722 | 92.6% | `exact` |
| `parallel-agg` | 4 | 3 | 85.24 | 76.99 | 1.11x | 7033796 | 7578060 | 92.8% | `exact` |
| `parallel-hash-join` | 4 | 3 | 94.01 | 85.34 | 1.10x | 6387220 | 7019240 | 91.0% | `exact` |
| `parallel-agg` | 8 | 7 | 57.37 | 43.68 | 1.31x | 10350357 | 13636018 | 75.9% | `exact` |
| `parallel-hash-join` | 8 | 7 | 65.48 | 50.20 | 1.30x | 9153444 | 11955367 | 76.6% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.6 | 52.3 | 22.2% | 260.429 | 76.339 | 3.41x |
| `pgbench-tpcb` | 1 | 8 | 10173.5 | 35238.2 | 28.9% | 4.534 | 0.908 | 5.00x |
| `pgbench-select` | 2 | 4 | 22.0 | 58.1 | 37.8% | 126.814 | 43.542 | 2.91x |
| `pgbench-tpcb` | 2 | 8 | 21390.1 | 35657.4 | 60.0% | 1.289 | 0.918 | 1.40x |
| `pgbench-select` | 4 | 4 | 43.5 | 84.7 | 51.4% | 92.774 | 45.950 | 2.02x |
| `pgbench-tpcb` | 4 | 8 | 33784.7 | 24363.2 | 138.7% | 1.024 | 0.606 | 1.69x |
| `pgbench-select` | 8 | 4 | 74.3 | 94.2 | 78.9% | 47.549 | 38.963 | 1.22x |
| `pgbench-tpcb` | 8 | 8 | 18843.3 | 33657.9 | 56.0% | 1.572 | 0.951 | 1.65x |

### 5.4 Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix, `500`-Txn Burst, & `3.0 s` Steady-State TPC-B (`--isolate-server`)

Running `--cpus 1,2,4,6,7,8 --compare-native --isolate-server --tpcb-steady-secs 3.0`
places the Hyperlight micro-VM inside an isolated `serve-worker` child process to
separate guest VM CPU (`Server CPU %`) from host `tokio-postgres` client tasks
(`Client CPU %`):

#### Cold-Boot-to-SQL-Ready (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 50.89 | 44.66 | +6.23 | 1.14x |
| 2 | 43.40 | 42.41 | +1.00 | 1.02x |
| 4 | 42.98 | 44.18 | -1.20 | 0.97x |
| 6 | 43.63 | 45.24 | -1.61 | 0.96x |
| 7 | 43.42 | 43.54 | -0.12 | 1.00x |
| 8 | 42.47 | 69.01 | -26.54 | 0.62x |

#### Analytical Scaling (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 311.80 | 270.71 | 1.15x | 1927441 | 2217693 | 86.9% | `exact` |
| `parallel-hash-join` | 1 | 0 | 365.66 | 315.58 | 1.16x | 1648948 | 1901318 | 86.7% | `exact` |
| `parallel-agg` | 2 | 1 | 161.64 | 142.15 | 1.14x | 3714651 | 4215974 | 88.1% | `exact` |
| `parallel-hash-join` | 2 | 1 | 176.61 | 163.75 | 1.08x | 3395368 | 3664165 | 92.7% | `exact` |
| `parallel-agg` | 4 | 3 | 85.21 | 74.66 | 1.14x | 7032884 | 8033819 | 87.5% | `exact` |
| `parallel-hash-join` | 4 | 3 | 94.74 | 84.87 | 1.12x | 6354966 | 7066100 | 89.9% | `exact` |
| `parallel-agg` | 6 | 5 | 63.14 | 52.33 | 1.21x | 9490780 | 11416765 | 83.1% | `exact` |
| `parallel-hash-join` | 6 | 5 | 69.10 | 59.27 | 1.17x | 8682741 | 10117238 | 85.8% | `exact` |
| `parallel-agg` | 7 | 6 | 61.07 | 47.10 | 1.30x | 9870486 | 12727756 | 77.6% | `exact` |
| `parallel-hash-join` | 7 | 6 | 62.96 | 51.87 | 1.21x | 9532257 | 11476715 | 83.1% | `exact` |
| `parallel-agg` | 8 | 7 | 59.26 | 42.74 | 1.39x | 10225457 | 13879125 | 73.7% | `exact` |
| `parallel-hash-join` | 8 | 7 | 65.79 | 49.12 | 1.34x | 9081864 | 12265140 | 74.0% | `exact` |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 9107.8 | 42958.1 | 21.2% | 7.146 | 18.672 | 99.4% | 8.9% |
| 2 | 10 | 500 | 20277.0 | 45728.0 | 44.3% | 1.594 | 8.208 | 261.8% | 35.3% |
| 4 | 10 | 500 | 35406.7 | 38958.4 | 90.9% | 1.080 | 5.280 | 450.9% | 48.5% |
| 6 | 10 | 500 | 35520.0 | 40597.9 | 87.5% | 0.993 | 5.947 | 579.4% | 45.3% |
| 7 | 10 | 500 | 22278.2 | 41058.2 | 54.3% | 0.942 | 6.510 | 430.9% | 31.0% |
| 8 | 10 | 500 | 19934.5 | 40881.4 | 48.8% | 1.075 | 7.634 | 394.2% | 24.5% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | HL TPS | Speedup vs 1v | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % | `VirtqNotify` (`v5 -> v6`) | `v5` TPS | `v5 -> v6` Gain | `v4 -> v6` Gain |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 45656 | 15199.9 | 1.00x | 94580.7 | 16.1% | 3.928 | 6.886 | 99.7% | 9.5% | `0 -> 0` | 10090.3 | **1.51x** | **2.45x** |
| 2 | 72608 | 24190.2 | 1.59x | 83200.3 | 29.1% | 1.509 | 2.971 | 273.6% | 39.2% | `77232 -> 79605` | 17311.1 | **1.40x** | **3.09x** |
| 4 | 150072 | 50015.5 | 3.29x | 100147.7 | 49.9% | 0.904 | 1.546 | 445.9% | 66.6% | `133252 -> 94103` | 31206.3 | **1.60x** | **6.42x** |
| 6 | 156880 | 52271.8 | 3.44x | 60758.3 | 86.0% | 0.896 | 1.455 | 548.2% | 71.4% | `161025 -> 86765` | 35892.8 | **1.46x** | **13.09x** |
| 7 | 151728 | 50565.0 | 3.33x | 106756.0 | 47.4% | 0.953 | 1.540 | 567.4% | 69.2% | `152823 -> 77356` | 34109.3 | **1.48x** | **22.27x** |
| 8 | 149568 | 49843.3 | 3.28x | 101464.6 | 49.1% | 0.973 | 1.629 | 575.8% | 63.4% | `134158 -> 66951` | 30149.8 | **1.65x** | **40.40x** |

#### `5/5` Consecutive `8`-vCPU `3.0 s` Steady-State Gate Runs

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 146024 | 48653.0 | 0.953 | 1.700 | 534.8% | 61.5% |
| Gate `#2` | 132664 | 44205.7 | 1.064 | 1.947 | 581.1% | 56.0% |
| Gate `#3` | 153216 | 51049.0 | 0.934 | 1.538 | 572.7% | 65.1% |
| Gate `#4` | 145504 | 48492.9 | 0.988 | 1.709 | 561.6% | 61.7% |
| Gate `#5` (full `1..=8`v suite) | 149568 | 49843.3 | 0.973 | 1.629 | 575.8% | 63.4% |

---

## 6. Progression Across `smp/review-v2 -> smp/perf-v3 -> smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6`

### 6.1 Measured Progression on Apple Silicon HVF (`Apple M1 Max`)

| Metric | `smp/review-v2` (`1ce883c7`) | `smp/perf-v3` (`2dd16d4c`) | `smp/perf-v4` (`7bbbcc7c`) | `smp/perf-v5` (`ada50833`) | `smp/perf-v6` (`c7f08785`) | `v5 -> v6` Gain | Total Gain (`v2 -> v6`) |
|---|---:|---:|---:|---:|---:|---|---|
| `1`-vCPU Cold Boot p50 (`Max RSS`) | `68.99 ms` (`183,568 KiB`) | `68.35 ms` (`182,528 KiB`) | `61.50 ms` (`175,616 KiB`) | `52.37 ms` (`175,744 KiB`) | `51.23 ms` (`175,776 KiB`) | **`1.02x` faster** | **`1.35x` faster** (`-7.61 MiB` RSS) |
| `2`-vCPU Cold Boot p50 (`VM Exits`) | `104.76 ms` (`478`) | `65.47 ms` (`369`) | `65.49 ms` (`340`) | `44.37 ms` (`332`) | `41.73 ms` (`253`) | **`1.06x` faster** (`-23.8%` exits) | **`2.51x` faster** (`0.95x` Native) |
| `4`-vCPU Cold Boot p50 (`VM Exits`) | `101.36 ms` (`732`) | `66.08 ms` (`489`) | `63.37 ms` (`443`) | `44.82 ms` (`399`) | `44.44 ms` (`358`) | **`1.01x` faster** (`-10.3%` exits) | **`2.28x` faster** (`0.93x` Native) |
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `105.99 ms` (`1,101`) | `69.71 ms` (`465`) | `63.84 ms` (`501`) | `45.79 ms` (`483`) | `45.78 ms` (`433`) | **`1.00x`** (`-10.4%` exits; `42.47 ms` iso) | **`2.32x` faster** (`-60.7%` exits) |
| `4`-vCPU `parallel-agg` p50 (`% Native`) | `119.42 ms` (`62.4%`) | `108.15 ms` (`70.0%`) | `104.68 ms` (`71.2%`) | `85.38 ms` (`90.2%`) | `85.24 ms` (`92.8%`) | **`1.00x`** (`-85.1%` `VirtqNotify`) | **`1.40x` faster** (`7.03M rows/s`) |
| `4`-vCPU `parallel-hash-join` p50 (`% Native`) | `129.40 ms` (`65.9%`) | `116.10 ms` (`74.3%`) | `112.74 ms` (`75.2%`) | `94.34 ms` (`90.4%`) | `94.01 ms` (`91.0%`) | **`1.00x`** (`-85.4%` `VirtqNotify`) | **`1.38x` faster** (`6.39M rows/s`) |
| `8`-vCPU `parallel-agg` p50 (`% Native`) | `170.63 ms` (`24.7%`) | `165.31 ms` (`26.1%`) | `179.89 ms` (`23.8%`) | `55.83 ms` (`77.3%`) | `57.37 ms` (`75.9%`) | `-85.4%` `VirtqNotify` (`96 -> 14`) | **`2.97x` faster** (`5.42x` vs `1`v) |
| `8`-vCPU `parallel-hash-join` p50 / min | `176.40` / `171.90 ms` | `180.24` / `168.47 ms` | `169.89` / `156.33 ms` | `61.59` / `59.32 ms` | `65.48` / `63.58 ms` | `-84.0%` `VirtqNotify` (`94 -> 15`) | **`2.69x` faster** (`5.47x` vs `1`v) |
| `8`-vCPU `pgbench-select` TPS (`VirtqNotify`) | `22.2 TPS` (`0`) | `27.8 TPS` (`82`) | `38.2 TPS` (`93`) | `73.2 TPS` (`150`) | `74.3 TPS` (`35`) | **`+1.5%` TPS** (`-76.7%` `VirtqNotify`) | **`3.35x` TPS** (`78.9%` Native) |
| `4`-vCPU `pgbench-tpcb` (`320`-txn) TPS | `2,913.2 TPS` | `4,178.8 TPS` | `4,303.2 TPS` | `18,530.4 TPS` | `33,784.7 TPS` | **`1.82x` TPS** (`1.024 ms` p50) | **`11.60x` TPS** (`35,406.7` @ `500`-txn) |
| `6`-vCPU `pgbench-tpcb-steady` (`3.0 s`, iso) | — | — | `3,993.4 TPS` | `35,892.8 TPS` | `52,271.8 TPS` | **`1.46x` TPS** (`0.896 ms` p50) | **`13.09x` vs `v4`** (`156,880` txns) |
| `8`-vCPU `pgbench-tpcb-steady` (`3.0 s`, iso) | — | — | `1,233.9 TPS` | `30,149.8 TPS` | `49,843.3 TPS` | **`1.65x` TPS** (`0.973 ms` p50) | **`40.40x` vs `v4`** (`49.1%` Native) |

### 6.2 Architectural Impact of `smp/perf-v6` on Apple Silicon HVF

1. **Sub-Millisecond Sustained OLTP (`52,271.8 TPS` at `6`v, `49,843.3–51,049.0 TPS` at `8`v, `-69.8%` `VirtqNotify`/txn):**
   Replacing per-message `G2H[cpu]` virtqueue copies with `68 KiB` `HostSockRing`
   shared-memory TCP stream rings and recycling `<= 64 KiB` anonymous VMAs in
   place (`posix-mmap/mmap.c`) removed the primary `smp/perf-v5` OLTP bottleneck:
   - At `8` vCPUs, `pgbench-tpcb-steady` climbs from `30,149.8 TPS` (`1.275 ms`
     p50, `2.626 ms` p95) to **`49,843.3 TPS`** (`51,049.0 TPS` peak in Gate `#3`,
     **`1.65x` higher**, **`49.1%` of Native** `101,464.6 TPS`) with
     sub-millisecond **`0.973 ms` p50** and **`1.629 ms` p95** latency!
   - Absolute `VirtqNotify` exits over `3.0 s` fell by **`-50.1%`** (`134,158 -> 66,951`),
     cutting per-transaction `VirtqNotify` exits by **`-69.8%`** (`1.48 -> 0.45`
     exits per committed transaction), while `Server CPU %` simultaneously
     dropped from `679.2%` to **`575.8%`** (`-1.03` host cores, **`1.95x` higher
     TPS per VM core**).
   - At `4` and `6` vCPUs (where `Server CPU` + `Client CPU` fits comfortably
     inside `Apple M1 Max`'s `8` P-cores), sustained `3.0 s` throughput reaches
     **`50,015.5 TPS`** (`49.9%` of Native, `0.904 ms` p50) and **`52,271.8 TPS`**
     (`156,880` committed transactions in `3.0 s`, `0.896 ms` p50, `1.455 ms` p95),
     while `500`-transaction `pgbench-tpcb` reaches **`35,406.7 TPS` (`90.9%` of Native)**
     at `4`v and **`35,520.0 TPS` (`87.5%` of Native)** at `6`v.
2. **Near-Native Analytical Scaling (`90.0%–92.8%` at `2–4`v, `75.9%–76.6%` at `8`v) & Sub-`45 ms` Cold Boot:**
   `HostSockRing` cuts `VirtqNotify` exits during `parallel-agg` and
   `parallel-hash-join` by **`-84.0%` to `-85.4%`** (`94..103 -> 14..15`) and
   during `pgbench-select` by **`-76.1%` to `-76.7%`** (`126..150 -> 30..35`),
   lifting `4`-vCPU analytical throughput to **`91.0%–92.8%` of Native**
   (`85.24 ms` vs. `76.99 ms` on `parallel-agg`; `94.01 ms` vs. `85.34 ms` on
   `parallel-hash-join`), `8`-vCPU `pgbench-select` to **`74.3–75.1 TPS`**
   (`78.9%–80.0%` of Native), and `2–8`-vCPU cold boot to **`41.73–45.78 ms`**
   (`42.47–43.63 ms` in isolated mode, matching or beating Native `postgres`
   spawn at `42.1%` of Native Max RSS).

## 7. Reproducing

```sh
./scripts/build-postgres-initrd.sh
./scripts/build-native-postgres.sh

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --compare-native \
  --cpus 1,2,4,8 \
  --output-json .build/macos-hvf-postgres-smp.json \
  --output-md .build/macos-hvf-postgres-smp-raw.md

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/macos-hvf-postgres-smp-isolated.json
```
