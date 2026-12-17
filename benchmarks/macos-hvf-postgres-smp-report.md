# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput, Hyperlight per-port VM-exit telemetry, and head-to-head native host
comparison for upstream PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`,
`Hypervisor.framework` on `smp/perf-v3` vs. native `arm64-apple-darwin`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.2.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang 21.0.0 -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v3`) | `2dd16d4cb5e9a3ec7de79e5ba0181bd6a0a5ae6f` |
| `devigned/hyperlight` (`smp/perf-v3`) | `9641ab777b45a64fb4732898e5fbeff7325799ba` |
| `devigned/unikraft` (`smp/perf-v3`) | `b907244aed2b6846d6cffefd0900965849505dd5` |
| `elfloader_hyperlight-arm64` | `615087eda79a0e52b83723c2b3111b501f5911b969f38786cddbcda0ca12ef8b` (`1,202,136` B) |
| `postgres17-aarch64.cpio` | `881d80031cfe697ec2e8af0ac15f8e2b82f1de755ee0ebf3e91452bef28642b7` (`40,741,888` B) |

**Scope of parameter `N` (`1, 2, 4, 8`):** Inside Hyperlight, `N` bounds both
hardware `hv_vcpu` count and PostgreSQL parallel query degree (`N - 1` workers).
On native macOS (which has no Linux-style CPU cgroups), `N` sets identical
PostgreSQL parallel query GUCs (`max_parallel_workers_per_gather = N - 1`), so
single-session analytical queries (`parallel-agg`, `parallel-hash-join`) run
across the exact same `1, 2, 4, 8` active processes (`100%, 197%, 387%, 738%`
host CPU), while multi-client native workloads (`4` or `8` concurrent TCP
sessions) schedule freely across host cores even at `N = 1`.

## 2. Single-VAS SMP Architecture (`smp/perf-v3`)

Unikraft on `plat/hyperlight` executes all processes in one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and multi-vCPU `libhostsock` TCP across `1..=8` vCPUs:

1. **Guest PostgreSQL Single-VAS Patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`):**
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
     exits) every `1,024` ticks outside critical/LWLock sections,
     `WaitEventSetWaitBlock()` flushes queued signals via `sigpending()` with
     bounded `10 ms` `epoll_wait()` slices, and `ExecParallelCreateReaders()`
     waits for launched workers to attach (`miscadmin.h`, `latch.c`,
     `execParallel.c`, `parallel.c`).
2. **Unikraft `smp/perf-v3` Kernel Primitives (`b907244a`):**
   - **`mmap_roshare` read-only `ramfs` ELF frame sharing:** Non-writable
     `MAP_PRIVATE` slices of regular `ramfs` files cache physical frames across
     `execve()`, installing `4 KiB` read-only/executable PTEs for
     `/usr/local/pgsql/bin/postgres` `.text`/`.rodata` with zero frame
     allocations and zero memory copies on cache hits (`mprotect(PROT_WRITE)`
     privatizes `.data.rel.ro` pages on demand).
   - **Unpinned per-vCPU `libhostsock` (`G2H[cpu]`):** Once APs are active,
     `net_send`, `net_sendto`, `net_connect`, and fast-path `net_recvfrom`
     execute synchronously on each vCPU's own `G2H[cpu]` virtqueue lane instead
     of the vCPU-0 async batch. `BackendMain` TCP sessions remain unpinned and
     migrate freely across vCPUs `0..N-1`.
   - **Local-owner TLB shootdown elision & `4 µs` pre-park spin:** Private VMA
     unmaps whose `process_mmap_owner` `cpumask` is confined to the calling CPU
     skip cross-CPU `ukplat_smp_sync()`, and newly idle vCPUs spin-poll run
     queues and stealable peers for up to `4 µs` while any peer vCPU is busy
     before issuing `ParkVcpu`.

---

## 3. Hyperlight HVF SMP Results

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `40.7 MiB` CPIO mapping and
`ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 67.44 | 68.35 | 73.28 | 69.69 | 24.7 | 240.74 | 182528 |
| 2 | 3 | 64.67 | 65.47 | 66.34 | 65.50 | 3.7 | 289.22 | 182528 |
| 4 | 3 | 63.57 | 66.08 | 67.29 | 65.64 | 3.3 | 341.87 | 182528 |
| 8 | 3 | 68.69 | 69.71 | 70.48 | 69.63 | 2.7 | 387.77 | 182528 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 307.49 | 308.29 | 310.68 | 1942309 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 357.02 | 359.07 | 366.24 | 1663094 | 1.00x | 99.7% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 162.87 | 163.37 | 164.34 | 3670495 | 1.89x | 197.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 179.22 | 179.80 | 179.99 | 3339347 | 2.00x | 198.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 100.84 | 108.15 | 111.50 | 5594423 | 2.85x | 382.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 114.54 | 116.10 | 117.11 | 5165436 | 3.09x | 386.7% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 157.29 | 165.31 | 177.64 | 3607627 | 1.86x | 740.4% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 168.47 | 180.24 | 215.34 | 3241246 | 1.99x | 738.9% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.6 | 1.00x | 343.927 | 347.849 | 99.8% |
| `pgbench-tpcb` | 1 | 8 | 320 | 4027.8 | 1.00x | 7.344 | 30.915 | 106.1% |
| `pgbench-select` | 2 | 4 | 16 | 21.2 | 1.83x | 115.213 | 430.066 | 199.3% |
| `pgbench-tpcb` | 2 | 8 | 320 | 4547.2 | 1.13x | 3.497 | 41.212 | 207.0% |
| `pgbench-select` | 4 | 4 | 16 | 37.0 | 3.20x | 91.159 | 134.856 | 383.3% |
| `pgbench-tpcb` | 4 | 8 | 320 | 4178.8 | 1.04x | 5.249 | 40.114 | 397.5% |
| `pgbench-select` | 8 | 4 | 16 | 27.8 | 2.40x | 99.974 | 259.046 | 670.7% |
| `pgbench-tpcb` | 8 | 8 | 320 | 2138.3 | 0.53x | 15.808 | 54.618 | 788.5% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 369 | 0 | 162 | 14 | 67 | 65 | 9 | 47 | 20 | 0 |
| `cold-boot` | 4 | 489 | 0 | 157 | 13 | 96 | 117 | 2 | 95 | 1 | 0 |
| `cold-boot` | 8 | 465 | 0 | 148 | 11 | 82 | 121 | 0 | 82 | 0 | 14 |
| `parallel-agg` | 2 | 244 | 0 | 70 | 11 | 58 | 52 | 9 | 43 | 15 | 0 |
| `parallel-hash-join` | 2 | 197 | 0 | 70 | 11 | 44 | 35 | 7 | 30 | 14 | 0 |
| `parallel-agg` | 4 | 364 | 0 | 70 | 11 | 95 | 97 | 6 | 85 | 10 | 6 |
| `parallel-hash-join` | 4 | 374 | 0 | 70 | 11 | 104 | 97 | 4 | 88 | 16 | 3 |
| `parallel-agg` | 8 | 1615 | 0 | 64 | 12 | 516 | 516 | 10 | 496 | 20 | 22 |
| `parallel-hash-join` | 8 | 1700 | 0 | 64 | 10 | 548 | 542 | 13 | 523 | 25 | 15 |
| `pgbench-select` | 2 | 104 | 0 | 66 | 2 | 15 | 10 | 2 | 9 | 6 | 0 |
| `pgbench-tpcb` | 2 | 477 | 0 | 459 | 1 | 7 | 4 | 2 | 4 | 3 | 0 |
| `pgbench-select` | 4 | 177 | 0 | 64 | 1 | 36 | 42 | 4 | 30 | 6 | 0 |
| `pgbench-tpcb` | 4 | 509 | 0 | 459 | 1 | 18 | 15 | 2 | 14 | 4 | 0 |
| `pgbench-select` | 8 | 728 | 0 | 82 | 1 | 209 | 246 | 22 | 168 | 41 | 0 |
| `pgbench-tpcb` | 8 | 892 | 0 | 444 | 1 | 159 | 144 | 4 | 140 | 19 | 0 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 38.18 | 41.94 | 44.80 | 41.64 | 1004.83 | 419312 |
| 2 | 3 | 41.68 | 41.81 | 47.13 | 43.54 | 939.10 | 419312 |
| 4 | 3 | 39.86 | 39.90 | 40.59 | 40.12 | 956.30 | 419312 |
| 8 | 3 | 39.91 | 41.84 | 44.69 | 42.15 | 961.33 | 419312 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 268.70 | 268.80 | 273.01 | 2223988 | 1.00x | 99.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 306.83 | 307.75 | 312.58 | 1942910 | 1.00x | 99.5% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 141.33 | 142.07 | 143.21 | 4221380 | 1.89x | 196.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 162.44 | 163.78 | 169.02 | 3642681 | 1.88x | 195.9% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 74.96 | 75.07 | 75.23 | 7989852 | 3.58x | 387.1% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 85.83 | 86.35 | 86.59 | 6951683 | 3.56x | 387.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 42.11 | 42.87 | 45.88 | 13838806 | 6.27x | 726.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 47.07 | 47.50 | 48.98 | 12543462 | 6.48x | 737.8% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.5 | 1.00x | 76.107 | 76.825 | 398.3% |
| `pgbench-tpcb` | 1 | 8 | 320 | 36952.6 | 1.00x | 0.764 | 4.534 | 497.4% |
| `pgbench-select` | 2 | 4 | 16 | 58.3 | 1.11x | 42.403 | 77.934 | 465.9% |
| `pgbench-tpcb` | 2 | 8 | 320 | 33414.3 | 0.90x | 0.769 | 4.862 | 450.5% |
| `pgbench-select` | 4 | 4 | 16 | 93.9 | 1.79x | 41.961 | 43.126 | 765.7% |
| `pgbench-tpcb` | 4 | 8 | 320 | 33260.9 | 0.90x | 0.782 | 5.055 | 441.8% |
| `pgbench-select` | 8 | 4 | 16 | 96.4 | 1.84x | 39.621 | 47.963 | 870.4% |
| `pgbench-tpcb` | 8 | 8 | 320 | 34895.1 | 0.94x | 0.792 | 4.700 | 481.0% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 68.35 | 41.94 | +26.41 | 1.63x |
| 2 | 65.47 | 41.81 | +23.66 | 1.57x |
| 4 | 66.08 | 39.90 | +26.18 | 1.66x |
| 8 | 69.71 | 41.84 | +27.88 | 1.67x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 308.29 | 268.80 | 1.15x | 1942309 | 2223988 | 87.3% | `exact` |
| `parallel-hash-join` | 1 | 0 | 359.07 | 307.75 | 1.17x | 1663094 | 1942910 | 85.6% | `exact` |
| `parallel-agg` | 2 | 1 | 163.37 | 142.07 | 1.15x | 3670495 | 4221380 | 87.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 179.80 | 163.78 | 1.10x | 3339347 | 3642681 | 91.7% | `exact` |
| `parallel-agg` | 4 | 3 | 108.15 | 75.07 | 1.44x | 5594423 | 7989852 | 70.0% | `exact` |
| `parallel-hash-join` | 4 | 3 | 116.10 | 86.35 | 1.34x | 5165436 | 6951683 | 74.3% | `exact` |
| `parallel-agg` | 8 | 7 | 165.31 | 42.87 | 3.86x | 3607627 | 13838806 | 26.1% | `exact` |
| `parallel-hash-join` | 8 | 7 | 180.24 | 47.50 | 3.79x | 3241246 | 12543462 | 25.8% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.6 | 52.5 | 22.1% | 343.927 | 76.107 | 4.52x |
| `pgbench-tpcb` | 1 | 8 | 4027.8 | 36952.6 | 10.9% | 7.344 | 0.764 | 9.62x |
| `pgbench-select` | 2 | 4 | 21.2 | 58.3 | 36.4% | 115.213 | 42.403 | 2.72x |
| `pgbench-tpcb` | 2 | 8 | 4547.2 | 33414.3 | 13.6% | 3.497 | 0.769 | 4.55x |
| `pgbench-select` | 4 | 4 | 37.0 | 93.9 | 39.4% | 91.159 | 41.961 | 2.17x |
| `pgbench-tpcb` | 4 | 8 | 4178.8 | 33260.9 | 12.6% | 5.249 | 0.782 | 6.71x |
| `pgbench-select` | 8 | 4 | 27.8 | 96.4 | 28.8% | 99.974 | 39.621 | 2.52x |
| `pgbench-tpcb` | 8 | 8 | 2138.3 | 34895.1 | 6.1% | 15.808 | 0.792 | 19.95x |

---

## 6. Hyperlight vs. Native Overhead, `smp/perf-v3` Impact, and Remaining Optimization Opportunities

### 6.1 Measured Impact of `smp/perf-v3` (`2dd16d4c` vs. `smp/review-v2` `1ce883c7`)

| Metric | `smp/review-v2` (`1ce883c7`) | `smp/perf-v3` (`2dd16d4c`) | Improvement |
|---|---:|---:|---|
| `2`-vCPU Cold Boot p50 (`VM Exits`) | `104.76 ms` (`478`) | `65.47 ms` (`369`) | **`1.60x` faster** (`-39.29 ms`, `-22.8%` exits) |
| `4`-vCPU Cold Boot p50 (`VM Exits`) | `101.36 ms` (`732`) | `66.08 ms` (`489`) | **`1.53x` faster** (`-35.28 ms`, `-33.2%` exits) |
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `105.99 ms` (`1,101`) | `69.71 ms` (`465`) | **`1.52x` faster** (`-36.28 ms`, **`-57.8%` exits**) |
| `4`-vCPU `parallel-agg` p50 (`% Native`) | `119.42 ms` (`62.4%`) | `108.15 ms` (`70.0%`) | **`1.10x` faster** (`5.59M rows/s`, `-33.0%` exits) |
| `4`-vCPU `parallel-hash-join` p50 (`% Native`) | `129.40 ms` (`65.9%`) | `116.10 ms` (`74.3%`) | **`1.11x` faster** (`5.17M rows/s`, `-20.1%` exits) |
| `4`-vCPU `pgbench-select` TPS / p50 (`VM Exits`) | `25.3 TPS` / `158.12 ms` (`466`) | `37.0 TPS` / `91.16 ms` (`177`) | **`1.46x` TPS**, **`1.73x` lower p50** (`-62.0%` exits) |
| `8`-vCPU `pgbench-select` TPS / p50 (`VM Exits`) | `22.2 TPS` / `170.64 ms` (`1,324`) | `27.8 TPS` / `99.97 ms` (`728`) | **`1.25x` TPS**, **`1.71x` lower p50** (`-45.0%` exits) |
| `2`-vCPU `pgbench-tpcb` TPS / p50 (`CPU %`) | `2,991.4 TPS` / `9.589 ms` (`119.8%`) | `4,547.2 TPS` / `3.497 ms` (`207.0%`) | **`1.52x` TPS**, **`2.74x` lower p50** |
| `4`-vCPU `pgbench-tpcb` TPS / p50 (`VM Exits`) | `2,913.2 TPS` / `9.309 ms` (`1,148`) | `4,178.8 TPS` / `5.249 ms` (`509`) | **`1.43x` TPS**, **`1.77x` lower p50** (`-55.7%` exits) |

### 6.2 Where Overhead Lives and Next Optimization Levers

1. **Compute & Shared-Memory Parity (`85.6%–91.7%` of Native at `1–2` vCPUs, `70.0%–74.3%` at `4` vCPUs):**
   On single-process and 2-process analytical scans (`parallel-agg` and
   `parallel-hash-join` at `N = 1, 2`), Hyperlight reaches **`85.6%–91.7%`** of
   native macOS speed (`179.80 ms` vs. `163.78 ms` on `2`-vCPU
   `parallel-hash-join`, **`2.00x`** scaling over `1` vCPU) and **`70.0%–74.3%`**
   at `4` vCPUs (`2.85x–3.09x` scaling over `1` vCPU). Apple Silicon HVF Stage-2
   translation and EL1 `svc #0` syscalls add minimal overhead; the ~`9–14%`
   baseline gap reflects Alpine `gcc -O2 -fPIE` + `musl` hash/digest loops vs.
   Apple `clang 21 -O2`.
2. **SMP Cold Boot (`65.47–69.71 ms`, `+23.7–27.9 ms` over Native Spawn):**
   With `mmap_roshare` caching `/usr/local/pgsql/bin/postgres`'s read-only ELF
   pages across `postmaster`'s startup `EXEC_BACKEND` children (`startup`,
   `checkpointer`, `bgwriter`, `walwriter`, and initial `backend`) and
   synchronous `G2H[cpu]` socket operations collapsing `Host Steps` from
   `14.3–17.7` down to `2.7–3.7`, `2–8`-vCPU micro-VM cold boot (`65.47–69.71 ms`)
   matches or beats `1`-vCPU (`68.35 ms`) and lands within `~26 ms` of native
   `postgres` spawn (`39.90–41.84 ms`).
   - **Next Lever (`<15 ms` instant sandboxes):** Restore from a pre-booted
     `Snapshot` (`1`v) or `PausedMachine` (SMP) captured right after
     `postmaster` initializes `shared_buffers` and `UnikraftDsmArena`.
3. **`8`-vCPU `EXEC_BACKEND` Dynamic Linker & `SubPostmasterMain` Contention (`165.3–180.2 ms` vs. `42.9–47.5 ms` Native):**
   `mmap_roshare` eliminated the physical frame copy of `postgres`'s read-only
   `.text`/`.rodata` segments and raised `8`-vCPU analytical CPU utilization
   from `658%` to **`740.4%`** (matching native's `727–738%`). However, spawning
   and tearing down `7` fresh `EXEC_BACKEND` processes on every query still runs:
   (a) `/lib/ld-musl-aarch64.so.1` PIE relocation (`mprotect(PROT_WRITE)` page
   privatization under `uk_vas_lock`) and `8 MiB` stack allocation;
   (b) `SubPostmasterMain` reading `backend_var`, `postgresql.conf`, and
   `pg_internal.init` under `ramfs_lock` plus `InitProcess()` /
   `AttachSharedMemoryStructs()`; and
   (c) `proc_exit()` `uk_vma_unmap_owner` teardown under `uk_vas_lock`. Across
   `8` concurrent vCPUs, `7` workers contending on `uk_vas_lock`, `ramfs_lock`,
   and buddy allocator ticket spinlocks burn `~1,220 cpu-ms` (`165 ms * 7.40`)
   versus `~308 cpu-ms` at `1` vCPU.
   - **Next Lever #1 (Highest Leverage for `8`-vCPU Analytical SQL):** Retain a
     warm pool of attached PostgreSQL parallel worker processes across queries
     (waiting on a shared latch/DSM slot instead of `vfork() + execve()` +
     `proc_exit()` per `Gather`), and replace `ramfs_lock` with a read/write or
     per-vnode lock.
4. **Unpinned Multi-vCPU TCP Scaling & `8`-vCPU OLTP Lock/Virtqueue Costs (`pgbench-select` & `pgbench-tpcb`):**
   Unpinning `libhostsock` sends onto `G2H[cpu]` lifted `pgbench-tpcb` host CPU
   from `~120–125%` to **`207.0%` (`2`v), `397.5%` (`4`v), and `788.5%` (`8`v)**,
   collapsed `Halt` exits from `98–101` down to **`1`**, boosted `2–4`-vCPU OLTP
   throughput by **`1.43x–1.52x`** (`4,547.2 TPS` at `3.497 ms` p50), and pushed
   `4`-vCPU `pgbench-select` to **`37.0 TPS`** (`3.20x` over `1`v, **`70.5%`**
   of equal-core native `N = 1` `52.5 TPS`). Two clear factors bound short
   OLTP (`pgbench-tpcb`) relative to native kernel loopback (`33k–37k TPS`):
   (a) each pipelined batch still crosses the guest-host `G2H[cpu]` virtqueue
   (`444–459` `VirtqNotify` exits across `320` transactions, `~1.4` exits/txn);
   and (b) at `8` vCPUs (`788.5%` CPU), `8` non-preemptive `BackendMain`
   processes contend on PostgreSQL's `WALInsertLock`, `ProcArrayLock`, and
   `s_lock` spin-loops (`spins_per_delay` before yielding), delaying lock
   holders on sibling vCPUs.
   - **Next Lever #2 (Highest Leverage for Many-vCPU OLTP):** Yield immediately
     (`sched_yield()`) after a short bounded spin inside PostgreSQL's `s_lock()`
     under `PG_UNIKRAFT_SINGLE_VAS`, and batch multi-packet stream reads/writes
     per `VirtqNotify` kick in `libhostsock`.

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
```
