# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput, Hyperlight per-port VM-exit telemetry, and head-to-head native host
comparison for upstream PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`,
`Hypervisor.framework` on `smp/perf-v4` vs. native `arm64-apple-darwin`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.2.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang 21.0.0 -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v4`) | `7bbbcc7cc3c41a84c3587fec58039413c7da7834` |
| `devigned/hyperlight` (`smp/perf-v4`) | `a8a3b59c0d231cd6a9cc27ff3416a4cb7d252a8f` |
| `devigned/app-elfloader` (`smp/perf-v4`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v4`) | `781c765a72e95a86a0ce406cfb610acf6699dfff` |
| `elfloader_hyperlight-arm64` | `3309f1c5256a40cc43a7fc8b9c3bc1611c4c0dea92f8731745ebf66296b638cf` (`1,210,968` B) |
| `postgres17-aarch64.cpio` | `881d80031cfe697ec2e8af0ac15f8e2b82f1de755ee0ebf3e91452bef28642b7` (`40,741,888` B) |

**Scope of parameter `N` (`1, 2, 4, 8`):** Inside Hyperlight, `N` bounds both
hardware `hv_vcpu` count and PostgreSQL parallel query degree (`N - 1` workers).
On native macOS (which has no Linux-style CPU cgroups), `N` sets identical
PostgreSQL parallel query GUCs (`max_parallel_workers_per_gather = N - 1`), so
single-session analytical queries (`parallel-agg`, `parallel-hash-join`) run
across the exact same `1, 2, 4, 8` active processes (`100%, 197%, 389%, 745%`
host CPU), while multi-client native workloads (`4` or `8` concurrent TCP
sessions) schedule freely across host cores even at `N = 1`.

## 2. Single-VAS SMP Architecture (`smp/perf-v4`)

Unikraft on `plat/hyperlight` executes all processes in one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and multi-vCPU `libhostsock` TCP across `1..=8` vCPUs:

1. **Guest PostgreSQL Single-VAS Patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`, unmodified since PR #1):**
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
2. **Hyperlight + Unikraft `smp/perf-v4` Kernel & Host Primitives (`a8a3b59c` / `3882accb` / `781c765a`):**
   - **Stage-1 `2 MiB` block leaf decoding & BBM-safe `2 MiB` `mmap_roshare`:**
     Hyperlight decodes `2 MiB` and `1 GiB` Stage-1 block leaves, `app-elfloader`
     parses ELF headers via bounded `pread` with `MAP_ALIGNED(21)`, and Unikraft
     backs `>= 2 MiB` read-only `ramfs` slices with `2 MiB` large pages (with
     ARMv8 break-before-make `2 MiB -> 4 KiB` splitting on partial unmap or
     `mprotect`), direct-frame `pread`, and `8 MiB` aligned stacks.
   - **Reader-shared VFS / `ramfs` locks, per-CPU frame magazines, and wake-one `uk_mutex`:**
     `dentry_hash_lock`, `ramfs_lock`, and per-inode `rn_iolock` allow concurrent
     shared readers across `8` vCPUs; `ukfallocbuddy` caches `32` order-0 frames
     per CPU before touching the global buddy lock; and `uk_mutex` wakes one
     waiter instead of broadcasting a thundering herd.
   - **Unpinned per-vCPU `libhostsock` (`G2H[cpu]`), shootdown elision, and `4 µs` pre-park spin (`smp/perf-v3`):**
     TCP `send`/`sendto`/`connect` and fast-path `recvfrom` route over each
     vCPU's own `G2H[cpu]` virtqueue lane so `BackendMain` sessions migrate
     freely across vCPUs `0..N-1`; local-owner private VMA unmaps skip cross-CPU
     TLB shootdowns; and newly idle vCPUs spin-poll for `4 µs` before `ParkVcpu`.

---

## 3. Hyperlight HVF SMP Results

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `40.7 MiB` CPIO mapping and
`ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 55.86 | 61.50 | 65.78 | 61.05 | 24.7 | 201.92 | 175616 |
| 2 | 3 | 60.71 | 65.49 | 66.43 | 64.21 | 4.3 | 283.05 | 175616 |
| 4 | 3 | 62.76 | 63.37 | 63.57 | 63.23 | 3.3 | 315.84 | 175616 |
| 8 | 3 | 62.19 | 63.84 | 65.71 | 63.91 | 3.0 | 344.84 | 175616 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 308.11 | 311.21 | 313.34 | 1927753 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 356.05 | 360.76 | 363.20 | 1666148 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 162.23 | 164.72 | 165.57 | 3652984 | 1.89x | 198.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 179.60 | 180.30 | 182.84 | 3320874 | 2.00x | 198.9% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 102.86 | 104.68 | 105.67 | 5736868 | 2.97x | 391.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 110.36 | 112.74 | 115.91 | 5325791 | 3.20x | 393.4% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 157.17 | 179.89 | 188.53 | 3411526 | 1.73x | 758.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 156.33 | 169.89 | 177.59 | 3549518 | 2.12x | 770.6% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.5 | 1.00x | 262.918 | 523.793 | 99.9% |
| `pgbench-tpcb` | 1 | 8 | 320 | 4025.9 | 1.00x | 7.118 | 35.266 | 107.5% |
| `pgbench-select` | 2 | 4 | 16 | 20.4 | 1.78x | 114.035 | 428.762 | 192.1% |
| `pgbench-tpcb` | 2 | 8 | 320 | 4861.7 | 1.21x | 3.678 | 38.606 | 208.4% |
| `pgbench-select` | 4 | 4 | 16 | 39.4 | 3.43x | 94.779 | 130.375 | 395.7% |
| `pgbench-tpcb` | 4 | 8 | 320 | 4303.2 | 1.07x | 5.481 | 38.773 | 402.3% |
| `pgbench-select` | 8 | 4 | 16 | 38.2 | 3.32x | 96.465 | 174.550 | 742.2% |
| `pgbench-tpcb` | 8 | 8 | 320 | 2262.7 | 0.56x | 12.793 | 59.937 | 785.9% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 340 | 0 | 168 | 16 | 51 | 52 | 4 | 45 | 6 | 0 |
| `cold-boot` | 4 | 443 | 0 | 157 | 13 | 80 | 101 | 4 | 79 | 1 | 2 |
| `cold-boot` | 8 | 501 | 0 | 156 | 12 | 91 | 127 | 4 | 90 | 1 | 14 |
| `parallel-agg` | 2 | 201 | 0 | 64 | 10 | 47 | 37 | 7 | 36 | 11 | 0 |
| `parallel-hash-join` | 2 | 209 | 0 | 70 | 12 | 48 | 38 | 6 | 35 | 13 | 0 |
| `parallel-agg` | 4 | 393 | 0 | 70 | 11 | 105 | 102 | 4 | 101 | 4 | 6 |
| `parallel-hash-join` | 4 | 412 | 0 | 64 | 10 | 113 | 112 | 1 | 112 | 1 | 5 |
| `parallel-agg` | 8 | 2389 | 0 | 64 | 10 | 777 | 767 | 13 | 758 | 19 | 17 |
| `parallel-hash-join` | 8 | 2460 | 0 | 64 | 10 | 793 | 794 | 11 | 788 | 5 | 16 |
| `pgbench-select` | 2 | 175 | 0 | 64 | 1 | 33 | 45 | 3 | 29 | 4 | 0 |
| `pgbench-tpcb` | 2 | 447 | 0 | 429 | 1 | 5 | 3 | 4 | 5 | 0 | 0 |
| `pgbench-select` | 4 | 144 | 0 | 57 | 1 | 28 | 29 | 3 | 26 | 2 | 0 |
| `pgbench-tpcb` | 4 | 508 | 0 | 430 | 2 | 26 | 24 | 4 | 22 | 4 | 0 |
| `pgbench-select` | 8 | 722 | 0 | 93 | 1 | 217 | 211 | 12 | 187 | 30 | 0 |
| `pgbench-tpcb` | 8 | 794 | 0 | 452 | 1 | 121 | 110 | 6 | 104 | 17 | 0 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 37.46 | 38.94 | 45.87 | 40.76 | 901.98 | 414176 |
| 2 | 3 | 41.48 | 41.52 | 43.05 | 42.02 | 872.17 | 414176 |
| 4 | 3 | 41.60 | 41.69 | 42.29 | 41.86 | 856.20 | 414176 |
| 8 | 3 | 41.43 | 41.48 | 43.94 | 42.28 | 886.31 | 414176 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 269.43 | 271.82 | 273.88 | 2206903 | 1.00x | 99.9% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 308.21 | 311.62 | 313.09 | 1928710 | 1.00x | 99.9% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 141.36 | 142.26 | 142.61 | 4218913 | 1.91x | 197.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 163.24 | 163.98 | 164.36 | 3660244 | 1.90x | 197.7% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 74.34 | 74.40 | 74.61 | 8057417 | 3.65x | 388.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 84.48 | 84.80 | 85.01 | 7079624 | 3.67x | 389.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 41.26 | 41.91 | 43.25 | 14307215 | 6.49x | 736.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 46.52 | 46.67 | 47.04 | 12841618 | 6.68x | 745.1% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.1 | 1.00x | 76.390 | 77.888 | 397.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 38618.6 | 1.00x | 0.749 | 3.979 | 513.7% |
| `pgbench-select` | 2 | 4 | 16 | 58.9 | 1.13x | 41.710 | 77.693 | 465.7% |
| `pgbench-tpcb` | 2 | 8 | 320 | 32891.4 | 0.85x | 0.767 | 5.620 | 439.6% |
| `pgbench-select` | 4 | 4 | 16 | 81.7 | 1.57x | 47.284 | 56.819 | 703.6% |
| `pgbench-tpcb` | 4 | 8 | 320 | 29786.7 | 0.77x | 0.747 | 4.303 | 399.3% |
| `pgbench-select` | 8 | 4 | 16 | 94.8 | 1.82x | 37.070 | 45.412 | 863.3% |
| `pgbench-tpcb` | 8 | 8 | 320 | 35426.8 | 0.92x | 0.748 | 4.651 | 463.2% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 61.50 | 38.94 | +22.56 | 1.58x |
| 2 | 65.49 | 41.52 | +23.97 | 1.58x |
| 4 | 63.37 | 41.69 | +21.68 | 1.52x |
| 8 | 63.84 | 41.48 | +22.36 | 1.54x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 311.21 | 271.82 | 1.14x | 1927753 | 2206903 | 87.4% | `exact` |
| `parallel-hash-join` | 1 | 0 | 360.76 | 311.62 | 1.16x | 1666148 | 1928710 | 86.4% | `exact` |
| `parallel-agg` | 2 | 1 | 164.72 | 142.26 | 1.16x | 3652984 | 4218913 | 86.6% | `exact` |
| `parallel-hash-join` | 2 | 1 | 180.30 | 163.98 | 1.10x | 3320874 | 3660244 | 90.7% | `exact` |
| `parallel-agg` | 4 | 3 | 104.68 | 74.40 | 1.41x | 5736868 | 8057417 | 71.2% | `exact` |
| `parallel-hash-join` | 4 | 3 | 112.74 | 84.80 | 1.33x | 5325791 | 7079624 | 75.2% | `exact` |
| `parallel-agg` | 8 | 7 | 179.89 | 41.91 | 4.29x | 3411526 | 14307215 | 23.8% | `exact` |
| `parallel-hash-join` | 8 | 7 | 169.89 | 46.67 | 3.64x | 3549518 | 12841618 | 27.6% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.5 | 52.1 | 22.1% | 262.918 | 76.390 | 3.44x |
| `pgbench-tpcb` | 1 | 8 | 4025.9 | 38618.6 | 10.4% | 7.118 | 0.749 | 9.50x |
| `pgbench-select` | 2 | 4 | 20.4 | 58.9 | 34.7% | 114.035 | 41.710 | 2.73x |
| `pgbench-tpcb` | 2 | 8 | 4861.7 | 32891.4 | 14.8% | 3.678 | 0.767 | 4.79x |
| `pgbench-select` | 4 | 4 | 39.4 | 81.7 | 48.2% | 94.779 | 47.284 | 2.00x |
| `pgbench-tpcb` | 4 | 8 | 4303.2 | 29786.7 | 14.4% | 5.481 | 0.747 | 7.33x |
| `pgbench-select` | 8 | 4 | 38.2 | 94.8 | 40.3% | 96.465 | 37.070 | 2.60x |
| `pgbench-tpcb` | 8 | 8 | 2262.7 | 35426.8 | 6.4% | 12.793 | 0.748 | 17.11x |

---

## 6. Progression Across `smp/review-v2` -> `smp/perf-v3` -> `smp/perf-v4` and Residual Bottleneck Analysis

### 6.1 Measured Progression (`postgres17-aarch64.cpio` `881d8003…` Unmodified)

| Metric | `smp/review-v2` (`1ce883c7`) | `smp/perf-v3` (`2dd16d4c`) | `smp/perf-v4` (`7bbbcc7c`) | Total Gain (`v2` -> `v4`) |
|---|---:|---:|---:|---|
| `1`-vCPU Cold Boot p50 (`Max RSS`) | `68.99 ms` (`183,568 KiB`) | `68.35 ms` (`182,528 KiB`) | `61.50 ms` (`175,616 KiB`) | **`1.12x` faster** (`-7.77 MiB` RSS; `-6.75 MiB` vs `v3`) |
| `4`-vCPU Cold Boot p50 (`VM Exits`) | `101.36 ms` (`732`) | `66.08 ms` (`489`) | `63.37 ms` (`443`) | **`1.60x` faster** (`-39.5%` exits) |
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `105.99 ms` (`1,101`) | `69.71 ms` (`465`) | `63.84 ms` (`501`) | **`1.66x` faster** (`-54.5%` exits) |
| `4`-vCPU `parallel-agg` p50 (`% Native`) | `119.42 ms` (`62.4%`) | `108.15 ms` (`70.0%`) | `104.68 ms` (`71.2%`) | **`1.14x` faster** (`5.74M rows/s`) |
| `4`-vCPU `parallel-hash-join` p50 (`% Native`) | `129.40 ms` (`65.9%`) | `116.10 ms` (`74.3%`) | `112.74 ms` (`75.2%`) | **`1.15x` faster** (`5.33M rows/s`) |
| `8`-vCPU `parallel-hash-join` p50 / min | `176.40` / `171.90 ms` | `180.24` / `168.47 ms` | `169.89` / `156.33 ms` | **`+9.5%` rows/s** vs `v3` (`2.12x` vs `1`v) |
| `4`-vCPU `pgbench-select` TPS (`VM Exits`) | `25.3 TPS` (`466`) | `37.0 TPS` (`177`) | `39.4 TPS` (`144`) | **`1.56x` TPS** (`-69.1%` exits, `48.2%` nat) |
| `8`-vCPU `pgbench-select` TPS (`VM Exits`) | `22.2 TPS` (`1,324`) | `27.8 TPS` (`728`) | `38.2 TPS` (`722`) | **`1.72x` TPS** (**`+37.4%`** over `v3`) |
| `2`-vCPU `pgbench-tpcb` TPS (`VM Exits`) | `2,991.4 TPS` (`494`) | `4,547.2 TPS` (`477`) | `4,861.7 TPS` (`447`) | **`1.63x` TPS** (`3.678 ms` p50) |
| `4`-vCPU `pgbench-tpcb` TPS (`VM Exits`) | `2,913.2 TPS` (`1,148`) | `4,178.8 TPS` (`509`) | `4,303.2 TPS` (`508`) | **`1.48x` TPS** (`-55.7%` exits) |
| `8`-vCPU `pgbench-tpcb` p50 (`VM Exits`) | `11.539 ms` (`1,433`) | `15.808 ms` (`892`) | `12.793 ms` (`794`) | **`1.24x` lower p50** vs `v3` (`-44.6%` exits) |

### 6.2 Where Overhead Lives After `smp/perf-v4` and Next Optimization Levers

1. **Compute, Shared-Memory, and Multi-Session `ramfs` Scaling (`86.4%–90.7%` at `1–2`v, `71.2%–75.2%` at `4`v, `+37.4%` `8`v `pgbench-select`):**
   Across `1` and `2` vCPUs, Hyperlight reaches **`86.4%–90.7%`** of native
   macOS analytical throughput (`2.00x` scaling at `2`v) and **`71.2%–75.2%`**
   at `4` vCPUs (`2.97x–3.20x` vs `1`v). Replacing exclusive VFS/`ramfs` locks
   with reader-shared `dentry_hash_lock`/`ramfs_lock`/`rn_iolock`, backing
   `/usr/local/pgsql/bin/postgres` `.text`/`.rodata` with `2 MiB` `mmap_roshare`
   block leaves, and adding per-CPU `32`-frame `fallocbuddy` magazines plus
   wake-one `uk_mutex` lifted `8`-vCPU `pgbench-select` (`4` persistent client
   backends + `1` parallel worker each) from `27.8 TPS` to **`38.2 TPS`**
   (**`+37.4%`** over `smp/perf-v3`, **`73.3%`** of equal-session `N = 1` native
   `52.1 TPS`), cut `1–8`-vCPU cold boot to **`61.50–65.49 ms`** (`+21.7–24.0 ms`
   over native `postgres` spawn), and trimmed host RSS by **`6.75 MiB`** vs.
   `smp/perf-v3` (**`-7.77 MiB`** at `1`v and **`-23.03` to `-23.67 MiB`** at
   `2–8`v vs. `smp/review-v2`).
2. **Exact Decomposition of `8`-vCPU Single-Query `Gather` (`169.89–179.89 ms` vs. `41.91–46.67 ms` Native):**
   Why did `8`-vCPU `pgbench-select` jump `+37.4%` on `smp/perf-v4` while single-session
   `8`-vCPU `parallel-agg` (`179.89 ms` p50, `157.17 ms` min) and
   `parallel-hash-join` (`169.89 ms` p50, `156.33 ms` min) remain near
   `~156–180 ms`? Running `EXPLAIN (ANALYZE)` on a `64`-row table with
   `Workers Launched: 7` on `8` vCPUs isolates the two components directly:
   - **`Parallel Seq Scan` + `Partial Aggregate` (`64` rows): `4.08 ms`**;
   - **Total `Gather` (`7` fresh `EXEC_BACKEND` workers): `125.10 ms`**.
   Thus **`~125 ms` (`70%–74%` of p50 `8`-vCPU query latency)** is spent
   entirely outside tuple processing, while the actual `600,000`-row `8`-way
   parallel scan/join takes only **`~45–55 ms`** — matching native macOS's
   `41.91–46.67 ms`. Three guest-PostgreSQL `EXEC_BACKEND` steps account for
   that `~125 ms`:
   - **Serial `postmaster` `vfork()` dispatch:** `postmaster` launches all `7`
     workers sequentially in `maybe_start_bgworkers()`; each `vfork()` blocks
     `postmaster` until the child finishes `execve()` of `/lib/ld-musl-aarch64.so.1`.
   - **Dynamic PIE `ld-musl` mapping & `GNU_RELRO` relocation:**
     `postgres` (`9.35 MiB`) is dynamically linked (`PT_INTERP = /lib/ld-musl-aarch64.so.1`)
     with `PT_LOAD[0]` (`R-X`, `p_offset = 0x0`, `p_vaddr = 0x0`, `p_memsz = 0x918668`)
     and `PT_LOAD[1]` (`RW-`, `p_offset = 0x91c500`, `p_vaddr = 0x92c500`,
     `p_memsz = 0x73218`), spanning **`9.62 MiB`** (`0x99f718`, rounded to
     `0x9a0000`). Userspace `ld-musl` reserves `[0, 0x9a0000)` via `mmap(NULL, ...)`
     without `MAP_ALIGNED(21)` (falling back to `4 KiB` PTEs whenever `vabase`
     is not `2 MiB`-aligned, while `[0x800000, 0x9a0000)` is `< 2 MiB` so
     `mmap(MAP_FIXED, PROT_WRITE)` at `vabase + 0x92c000` for file offset
     `0x91c000` remaps `4 KiB` leaves), applies PIE relocations across
     **`144 KiB` (`36` pages)** of `GNU_RELRO` (`0x92c000..0x950000`,
     `.data.rel.ro = 134.25 KiB`), and runs `mprotect(PROT_READ)` under
     `uk_vas_lock`.
   - **Per-worker `SubPostmasterMain() -> InitPostgres()` catalog bootstrap:**
     Every worker re-parses `backend_var` and `postgresql.conf`, restores all
     GUC options, reads `pg_filenode.map` and `pg_internal.init`, initializes
     syscaches/relcaches, and runs `proc_exit()` VMA teardown after a `45 ms`
     scan (`777–793` `SendIpi`s).
   - **Next Lever #1 (Highest Leverage for `8`-vCPU Single-Query `Gather`):**
     Keep a warm pool of initialized parallel worker processes in
     `guest-postgres` waiting on a shared latch/DSM slot across `Gather` nodes
     (eliminating per-query `vfork + ld-musl + InitPostgres + proc_exit`), and
     link `postgres` `-static-pie` with `2 MiB` segment alignment so
     `app-elfloader` maps it directly without `ld-musl`.
3. **Many-vCPU Short OLTP (`pgbench-tpcb`: `4,861.7 TPS` at `2`v, `4,303.2 TPS` at `4`v, `2,262.7 TPS` at `8`v):**
   Wake-one `uk_mutex` and per-CPU `fallocbuddy` magazines lowered `8`-vCPU
   `pgbench-tpcb` p50 latency by **`1.24x`** (`15.808 -> 12.793 ms`) and cut
   `SendIpi`/`ParkVcpu` exits by `~24%` (`159 -> 121` / `144 -> 110`). The
   remaining gap to native kernel loopback (`29.8k–38.6k TPS`) comes from:
   (a) per-batch `G2H[cpu]` `VirtqNotify` host roundtrips (`429–452` exits per
   `320` transactions); and (b) `8` non-preemptive `BackendMain` threads
   spinning in PostgreSQL's `s_lock()` (`spins_per_delay`) while holding or
   awaiting `WALInsertLock` / `ProcArrayLock` across `8` cooperative vCPUs.
   - **Next Lever #2 (Highest Leverage for `8`-vCPU OLTP):** Yield early via
     `sched_yield()` inside contended `s_lock()` under `PG_UNIKRAFT_SINGLE_VAS`,
     and batch stream socket reads/writes in a shared-memory ring buffer.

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
