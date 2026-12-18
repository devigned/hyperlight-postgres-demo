# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput (`320`-transaction burst and `3.0 s` steady-state), Hyperlight
per-port VM-exit telemetry, and head-to-head native host comparison for upstream
PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`, `Hypervisor.framework` on
`smp/perf-v5` vs. native `arm64-apple-darwin`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.2.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang 21.0.0 -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v5`) | `ada508338e34b504dc022b615245883c0c49573e` |
| `devigned/hyperlight` (`smp/perf-v5`) | `bc7201259258d8214a9ce19ba58f230c041dcf32` |
| `devigned/app-elfloader` (`smp/perf-v5`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v5`) | `bb90873505dbd68fc659e45c7f83bd1e9bc21899` |
| `elfloader_hyperlight-arm64` | `1a687664e529e12a01abddcd8d133d5aba407b9c0f8c3e779eabfcb6877a4e67` (`1,229,464` B) |
| `postgres17-aarch64.cpio` | `4a6167614f487a948371f91fbcce90d7612f5b25327a2354cc938ecc546b2f1f` (`40,741,888` B) |

**Scope of parameter `N` (`1, 2, 4, 8`, plus `6, 7` in §5.4):** Inside
Hyperlight, `N` bounds both hardware `hv_vcpu` count and PostgreSQL parallel
query degree (`N - 1` workers). On native macOS (which has no Linux-style CPU
cgroups), `N` sets identical PostgreSQL parallel query GUCs
(`max_parallel_workers_per_gather = N - 1`), so single-session analytical
queries (`parallel-agg`, `parallel-hash-join`) run across the exact same
`1, 2, 4, 6, 7, 8` active processes (`100%, 197%, 388%, 566%, 655%, 729%` host
CPU), while multi-client native workloads (`4` or `8` concurrent TCP sessions)
schedule freely across host cores even at `N = 1`.

## 2. Single-VAS SMP Architecture (`smp/perf-v5`)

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
     exits) every `1,024` ticks outside critical/LWLock sections, and
     `ExecParallelCreateReaders()` waits for launched workers to attach
     (`miscadmin.h`, `execParallel.c`, `parallel.c`). Earlier `10 ms`
     `epoll_wait()` + `sigpending()` (`latch.c`) and `5 ms` `WL_TIMEOUT`
     (`parallel.c`) polling slices are retired in `smp/perf-v5`.
2. **Hyperlight + Unikraft `smp/perf-v5` Kernel & Host Primitives (`bc720125` / `bb908735` / `ada50833`):**
   - **Zero-lock `uk_signal_deliver()` fast path & per-table `sigaction` spinlocks (`deliver.c`, `signal.c`):**
     Syscall exit checks `sigqueue.pending != 0` before touching any signal lock
     (eliminating `128` `sigaction_lock` + `64` `tid_lock` acquisitions per
     syscall exit on every vCPU) and isolates `sigaction` state per process
     table.
   - **Immediate SMP `hl_async_enqueue` notification, busy-BSP `0xf4` syscall-exit drain, & signal-vs-`epoll_wait` closure (`signal/{deliver.c,signal.c}`, `ukfile/pollqueue.h`, `uksched/wait.h`):**
     Guest-to-host socket notifications flush immediately under SMP and CPU 0
     drains pending `0xf4` async completions on syscall exit in `plat/hyperlight`
     without waiting to go idle, while `pollqueue` and
     `uk_thread_block_interruptible_until` re-check pending signals atomically
     before block, retiring all guest `latch.c`/`parallel.c` polling timeouts.
   - **Owner-`cpumask`-scoped + ranged `munmap` TLB shootdowns, augmented VMA RB-trees, post-`vfork` AP migration, & SMP lock/table scaling (`vmem.c`, `paging.c`, `execve.c`, `sched.c`, `fdtab.c`, `pipe.c`, `futex.c`, `smp.h`, `x86/smp.c`):**
     Augmented `rb_max_gap` VMA RB-trees and per-owner VMA lists (`vmem.c`) tear
     down owned VMAs in `O(owned)` without scanning shared `kernel_vas`
     mappings; `paging.c` scopes `munmap` TLB shootdowns (`tlbi vaae1is` /
     `invlpg`) to `owner->cpumask` after `execve_ctx_switch` migrates
     post-`vfork` children to an AP (`execve.c`, `sched.c`), retains empty L1
     page tables lazily, and releases physical frames outside the page-table
     lock; `fdtab.c` walks open descriptors via bitmaps, `pipe.c` uses a
     `pipe_node` spinlock with edge-gated `POLLOUT`, `futex.c` aligns `futex_ht`
     to `64`-byte cache lines, and `x86_64` uses a FIFO ticket `uk_smp_lock`
     with hoisted `ukplat_smp_poll_cpu` (`smp.h`, `x86/smp.c`).
   - **Stage-1 `2 MiB` `mmap_roshare`, reader-shared VFS/`ramfs` locks, `fallocbuddy` magazines, & unpinned `G2H[cpu]` TCP (`smp/perf-v3`–`v4`):**
     Read-only `/usr/local/pgsql/bin/postgres` segments share cached frames across
     processes, `dentry`/`ramfs` lookups run shared-reader, per-CPU `32`-frame
     magazines absorb page-table allocations, and `BackendMain` TCP I/O runs
     unpinned across all `0..N-1` vCPUs.

---

## 3. Hyperlight HVF SMP Results (`1, 2, 4, 8` vCPUs)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `40.7 MiB` CPIO mapping and
`ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 50.61 | 52.37 | 52.89 | 51.96 | 25.3 | 174.67 | 175744 |
| 2 | 3 | 43.42 | 44.37 | 45.46 | 44.42 | 3.7 | 167.79 | 175744 |
| 4 | 3 | 42.95 | 44.82 | 49.01 | 45.59 | 3.3 | 179.95 | 175744 |
| 8 | 3 | 44.67 | 45.79 | 46.53 | 45.66 | 3.3 | 191.56 | 175744 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 305.41 | 307.93 | 311.38 | 1945884 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 354.51 | 356.74 | 362.61 | 1675910 | 1.00x | 99.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 158.16 | 159.36 | 159.73 | 3771263 | 1.93x | 198.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 175.60 | 176.51 | 177.37 | 3397980 | 2.02x | 198.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 85.05 | 85.38 | 86.89 | 7006155 | 3.61x | 392.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 93.21 | 94.34 | 94.83 | 6371672 | 3.78x | 393.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 54.64 | 55.83 | 57.61 | 10722853 | 5.52x | 754.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 59.32 | 61.59 | 65.94 | 9685291 | 5.79x | 749.8% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.5 | 1.00x | 343.464 | 353.546 | 99.7% |
| `pgbench-tpcb` | 1 | 8 | 320 | 7359.0 | 1.00x | 4.503 | 16.312 | 112.1% |
| `pgbench-select` | 2 | 4 | 16 | 22.5 | 1.95x | 119.316 | 364.966 | 199.8% |
| `pgbench-tpcb` | 2 | 8 | 320 | 14728.9 | 2.00x | 1.466 | 10.679 | 241.4% |
| `pgbench-select` | 4 | 4 | 16 | 43.0 | 3.72x | 93.613 | 111.121 | 395.3% |
| `pgbench-tpcb` | 4 | 8 | 320 | 18530.4 | 2.52x | 1.466 | 7.487 | 422.9% |
| `pgbench-select` | 8 | 4 | 16 | 73.2 | 6.34x | 49.697 | 64.345 | 734.2% |
| `pgbench-tpcb` | 8 | 8 | 320 | 19483.5 | 2.65x | 1.312 | 8.750 | 737.0% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 332 | 0 | 194 | 14 | 62 | 54 | 3 | 3 | 59 | 0 |
| `cold-boot` | 4 | 399 | 0 | 186 | 13 | 95 | 92 | 3 | 3 | 92 | 0 |
| `cold-boot` | 8 | 483 | 0 | 186 | 13 | 120 | 133 | 8 | 9 | 111 | 20 |
| `parallel-agg` | 2 | 242 | 0 | 94 | 10 | 78 | 53 | 4 | 6 | 72 | 0 |
| `parallel-hash-join` | 2 | 256 | 0 | 103 | 11 | 80 | 54 | 4 | 8 | 72 | 0 |
| `parallel-agg` | 4 | 412 | 0 | 94 | 10 | 165 | 136 | 4 | 12 | 153 | 3 |
| `parallel-hash-join` | 4 | 425 | 0 | 103 | 11 | 164 | 135 | 8 | 17 | 147 | 3 |
| `parallel-agg` | 8 | 1503 | 0 | 96 | 8 | 700 | 672 | 18 | 40 | 660 | 6 |
| `parallel-hash-join` | 8 | 1593 | 0 | 94 | 10 | 751 | 710 | 20 | 57 | 694 | 13 |
| `pgbench-select` | 2 | 206 | 0 | 142 | 3 | 18 | 11 | 16 | 4 | 14 | 0 |
| `pgbench-tpcb` | 2 | 575 | 0 | 524 | 1 | 11 | 7 | 12 | 1 | 10 | 0 |
| `pgbench-select` | 4 | 206 | 0 | 126 | 1 | 28 | 23 | 14 | 0 | 28 | 0 |
| `pgbench-tpcb` | 4 | 578 | 0 | 519 | 1 | 15 | 9 | 13 | 3 | 12 | 0 |
| `pgbench-select` | 8 | 375 | 0 | 150 | 1 | 99 | 91 | 17 | 6 | 93 | 0 |
| `pgbench-tpcb` | 8 | 790 | 0 | 499 | 1 | 141 | 132 | 4 | 7 | 134 | 0 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 40.71 | 41.06 | 48.60 | 43.45 | 936.63 | 416464 |
| 2 | 3 | 39.22 | 39.70 | 41.90 | 40.27 | 933.38 | 416464 |
| 4 | 3 | 41.20 | 42.89 | 45.01 | 43.03 | 928.61 | 416464 |
| 8 | 3 | 47.68 | 48.74 | 54.03 | 50.15 | 921.05 | 416464 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 268.33 | 271.87 | 276.83 | 2209647 | 1.00x | 99.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 307.08 | 309.79 | 311.92 | 1938277 | 1.00x | 99.7% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 140.66 | 141.28 | 142.92 | 4237035 | 1.92x | 196.9% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 162.19 | 163.43 | 165.19 | 3666319 | 1.90x | 197.2% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 74.70 | 76.04 | 80.94 | 7763311 | 3.58x | 379.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 84.56 | 84.90 | 85.74 | 7050032 | 3.65x | 388.7% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 42.49 | 42.84 | 45.11 | 13876562 | 6.35x | 726.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 47.85 | 49.61 | 49.90 | 12205630 | 6.24x | 720.3% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.4 | 1.00x | 76.162 | 76.956 | 397.8% |
| `pgbench-tpcb` | 1 | 8 | 320 | 31975.5 | 1.00x | 0.894 | 5.257 | 441.6% |
| `pgbench-select` | 2 | 4 | 16 | 57.6 | 1.10x | 42.911 | 80.639 | 462.6% |
| `pgbench-tpcb` | 2 | 8 | 320 | 34024.8 | 1.06x | 0.642 | 4.985 | 517.9% |
| `pgbench-select` | 4 | 4 | 16 | 91.4 | 1.74x | 43.166 | 45.321 | 756.5% |
| `pgbench-tpcb` | 4 | 8 | 320 | 30661.9 | 0.96x | 0.713 | 5.109 | 507.9% |
| `pgbench-select` | 8 | 4 | 16 | 95.3 | 1.82x | 40.228 | 47.413 | 860.9% |
| `pgbench-tpcb` | 8 | 8 | 320 | 27093.1 | 0.85x | 0.849 | 5.795 | 355.2% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 52.37 | 41.06 | +11.32 | 1.28x |
| 2 | 44.37 | 39.70 | +4.67 | 1.12x |
| 4 | 44.82 | 42.89 | +1.92 | 1.04x |
| 8 | 45.79 | 48.74 | -2.95 | 0.94x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 307.93 | 271.87 | 1.13x | 1945884 | 2209647 | 88.1% | `exact` |
| `parallel-hash-join` | 1 | 0 | 356.74 | 309.79 | 1.15x | 1675910 | 1938277 | 86.5% | `exact` |
| `parallel-agg` | 2 | 1 | 159.36 | 141.28 | 1.13x | 3771263 | 4237035 | 89.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 176.51 | 163.43 | 1.08x | 3397980 | 3666319 | 92.7% | `exact` |
| `parallel-agg` | 4 | 3 | 85.38 | 76.04 | 1.12x | 7006155 | 7763311 | 90.2% | `exact` |
| `parallel-hash-join` | 4 | 3 | 94.34 | 84.90 | 1.11x | 6371672 | 7050032 | 90.4% | `exact` |
| `parallel-agg` | 8 | 7 | 55.83 | 42.84 | 1.30x | 10722853 | 13876562 | 77.3% | `exact` |
| `parallel-hash-join` | 8 | 7 | 61.59 | 49.61 | 1.24x | 9685291 | 12205630 | 79.4% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.5 | 52.4 | 22.0% | 343.464 | 76.162 | 4.51x |
| `pgbench-tpcb` | 1 | 8 | 7359.0 | 31975.5 | 23.0% | 4.503 | 0.894 | 5.03x |
| `pgbench-select` | 2 | 4 | 22.5 | 57.6 | 39.1% | 119.316 | 42.911 | 2.78x |
| `pgbench-tpcb` | 2 | 8 | 14728.9 | 34024.8 | 43.3% | 1.466 | 0.642 | 2.28x |
| `pgbench-select` | 4 | 4 | 43.0 | 91.4 | 47.0% | 93.613 | 43.166 | 2.17x |
| `pgbench-tpcb` | 4 | 8 | 18530.4 | 30661.9 | 60.4% | 1.466 | 0.713 | 2.06x |
| `pgbench-select` | 8 | 4 | 73.2 | 95.3 | 76.8% | 49.697 | 40.228 | 1.24x |
| `pgbench-tpcb` | 8 | 8 | 19483.5 | 27093.1 | 71.9% | 1.312 | 0.849 | 1.55x |

### 5.4 Extended `1, 2, 4, 6, 7, 8`-vCPU Scaling & `3.0 s` Steady-State TPC-B (`--isolate-server`)

Running `--cpus 1,2,4,6,7,8 --compare-native --isolate-server --tpcb-steady-secs 3.0`
places the Hyperlight micro-VM inside an isolated `serve-worker` child process to
separate guest VM CPU (`Server CPU %`) from the `8` host `tokio-postgres` tasks
(`Client CPU %`), and measures sustained `3.0 s` TPC-B throughput alongside full
`1..=8`-vCPU analytical scaling:

#### Analytical Scaling (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 314.29 | 272.74 | 1.15x | 1877634 | 2199133 | 85.4% | `exact` |
| `parallel-hash-join` | 1 | 0 | 355.91 | 309.99 | 1.15x | 1680680 | 1934075 | 86.9% | `exact` |
| `parallel-agg` | 2 | 1 | 159.51 | 141.57 | 1.13x | 3683103 | 4229554 | 87.1% | `exact` |
| `parallel-hash-join` | 2 | 1 | 175.22 | 164.80 | 1.06x | 3413380 | 3614279 | 94.4% | `exact` |
| `parallel-agg` | 4 | 3 | 86.28 | 74.56 | 1.16x | 6948602 | 8049594 | 86.3% | `exact` |
| `parallel-hash-join` | 4 | 3 | 93.10 | 85.31 | 1.09x | 6435039 | 7014974 | 91.7% | `exact` |
| `parallel-agg` | 6 | 5 | 65.12 | 52.63 | 1.24x | 9162095 | 11426429 | 80.2% | `exact` |
| `parallel-hash-join` | 6 | 5 | 68.52 | 60.18 | 1.14x | 8739168 | 9899706 | 88.3% | `exact` |
| `parallel-agg` | 7 | 6 | 59.68 | 46.65 | 1.28x | 10092014 | 12873497 | 78.4% | `exact` |
| `parallel-hash-join` | 7 | 6 | 62.89 | 52.07 | 1.21x | 9531199 | 11381548 | 83.7% | `exact` |
| `parallel-agg` | 8 | 7 | 59.02 | 42.72 | 1.38x | 10144673 | 14044212 | 72.2% | `exact` |
| `parallel-hash-join` | 8 | 7 | 59.14 | 48.90 | 1.21x | 10084247 | 12342035 | 81.7% | `exact` |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | HL TPS | Speedup vs 1v | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % | v4 Isolated TPS | `v4 -> v5` Gain |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 30304 | 10090.3 | 1.00x | 93938.7 | 10.7% | 3.736 | 6.584 | 99.6% | 17.4% | 6193.5 | **1.63x** |
| 2 | 51984 | 17311.1 | 1.72x | 95633.6 | 18.1% | 1.956 | 4.703 | 211.9% | 28.7% | 7833.9 | **2.21x** |
| 4 | 93672 | 31206.3 | 3.09x | 93263.1 | 33.5% | 1.188 | 2.402 | 409.9% | 59.8% | 7785.7 | **4.01x** |
| 6 | 107728 | 35892.8 | 3.56x | 93095.7 | 38.6% | 1.136 | 2.032 | 577.5% | 82.3% | 3993.4 | **8.99x** |
| 7 | 102424 | 34109.3 | 3.38x | 92865.5 | 36.7% | 1.191 | 2.106 | 647.4% | 83.3% | 2270.3 | **15.02x** |
| 8 | 90536 | 30149.8 | 2.99x | 93773.7 | 32.2% | 1.275 | 2.626 | 679.2% | 69.5% | 1233.9 | **24.44x** |

---

## 6. Progression Across `smp/review-v2` -> `smp/perf-v3` -> `smp/perf-v4` -> `smp/perf-v5` and Residual Bottleneck Analysis

### 6.1 Measured Progression on Apple Silicon HVF (`Apple M1 Max`)

| Metric | `smp/review-v2` (`1ce883c7`) | `smp/perf-v3` (`2dd16d4c`) | `smp/perf-v4` (`7bbbcc7c`) | `smp/perf-v5` (`ada50833`) | `v4 -> v5` Gain | Total Gain (`v2 -> v5`) |
|---|---:|---:|---:|---:|---|---|
| `1`-vCPU Cold Boot p50 (`Max RSS`) | `68.99 ms` (`183,568 KiB`) | `68.35 ms` (`182,528 KiB`) | `61.50 ms` (`175,616 KiB`) | `52.37 ms` (`175,744 KiB`) | **`1.17x` faster** | **`1.32x` faster** (`-7.64 MiB` RSS) |
| `4`-vCPU Cold Boot p50 (`VM Exits`) | `101.36 ms` (`732`) | `66.08 ms` (`489`) | `63.37 ms` (`443`) | `44.82 ms` (`399`) | **`1.41x` faster** (`-9.9%` exits) | **`2.26x` faster** (`-45.5%` exits) |
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `105.99 ms` (`1,101`) | `69.71 ms` (`465`) | `63.84 ms` (`501`) | `45.79 ms` (`483`) | **`1.39x` faster** (`0.94x` Native) | **`2.31x` faster** (`-56.1%` exits) |
| `4`-vCPU `parallel-agg` p50 (`% Native`) | `119.42 ms` (`62.4%`) | `108.15 ms` (`70.0%`) | `104.68 ms` (`71.2%`) | `85.38 ms` (`90.2%`) | **`1.23x` faster** | **`1.40x` faster** (`7.01M rows/s`) |
| `4`-vCPU `parallel-hash-join` p50 (`% Native`) | `129.40 ms` (`65.9%`) | `116.10 ms` (`74.3%`) | `112.74 ms` (`75.2%`) | `94.34 ms` (`90.4%`) | **`1.20x` faster** | **`1.37x` faster** (`6.37M rows/s`) |
| `8`-vCPU `parallel-agg` p50 (`% Native`) | `170.63 ms` (`24.7%`) | `165.31 ms` (`26.1%`) | `179.89 ms` (`23.8%`) | `55.83 ms` (`77.3%`) | **`3.22x` faster** (`-37.1%` exits) | **`3.06x` faster** (`5.52x` vs `1`v) |
| `8`-vCPU `parallel-hash-join` p50 / min | `176.40` / `171.90 ms` | `180.24` / `168.47 ms` | `169.89` / `156.33 ms` | `61.59` / `59.32 ms` | **`2.76x` faster** (`79.4%` Native) | **`2.86x` faster** (`5.79x` vs `1`v) |
| `8`-vCPU `pgbench-select` TPS (`VM Exits`) | `22.2 TPS` (`1,324`) | `27.8 TPS` (`728`) | `38.2 TPS` (`722`) | `73.2 TPS` (`375`) | **`1.92x` TPS** (`-48.1%` exits) | **`3.30x` TPS** (`76.8%` Native) |
| `4`-vCPU `pgbench-tpcb` TPS (`VM Exits`) | `2,913.2 TPS` (`1,148`) | `4,178.8 TPS` (`509`) | `4,303.2 TPS` (`508`) | `18,530.4 TPS` (`578`) | **`4.31x` TPS** (`60.4%` Native) | **`6.36x` TPS** (`1.466 ms` p50) |
| `8`-vCPU `pgbench-tpcb` TPS (`p50`) | `2,679.2 TPS` (`11.539 ms`) | `2,138.3 TPS` (`15.808 ms`) | `2,262.7 TPS` (`12.793 ms`) | `19,483.5 TPS` (`1.312 ms`) | **`8.61x` TPS** (`9.75x` lower p50) | **`7.27x` TPS** (`71.9%` Native) |
| `8`-vCPU `pgbench-tpcb-steady` (`3.0 s`, isolated) | — | — | `1,233.9 TPS` (`26.787 ms`) | `30,149.8 TPS` (`1.275 ms`) | **`24.44x` TPS** (`35,892.8` at `6`v) | **`32.2%` Native** (`38.6%` at `6`v) |

### 6.2 What `smp/perf-v5` Proved and Where the Residual Gap Lives

1. **Why `8`-vCPU `Gather` Dropped `179.89 -> 55.83 ms` (`3.22x`) Without Worker Pooling:**
   In `smp/perf-v4`, `8`-vCPU `parallel-agg` (`179.89 ms`) and `parallel-hash-join`
   (`169.89 ms`) spent `~125 ms` outside tuple scanning across `7` fresh
   `vfork() + execve()` worker lifecycles. `smp/perf-v5` proved that almost all
   of that `~125 ms` lived inside Unikraft kernel lock and VMA contention rather
   than PostgreSQL userspace `InitPostgres()` work:
   - Eliminating the `128` `sigaction_lock` + `64` `tid_lock` acquisitions per
     syscall exit on every vCPU when `sigqueue.pending == 0` (`deliver.c`),
     isolating per-table `sigaction` locks (`signal.c`), maintaining augmented
     `rb_max_gap` VMA RB-trees + per-owner VMA lists (`vmem.c`), scoping ranged
     `munmap` TLB shootdowns (`tlbi vaae1is`) to `owner->cpumask` with lazy L1
     page-table retention and out-of-lock frame release (`paging.c`) after
     post-`vfork` `execve` AP migration (`execve.c`, `sched.c`), walking
     `fdtab` via bitmaps (`fdtab.c`), guarding pipes with `pipe_node` spinlocks
     + edge-gated `POLLOUT` (`pipe.c`), and aligning `futex_ht` to `64`-byte
     cache lines (`futex.c`)
     cut `8`-vCPU `parallel-agg` to **`55.83 ms`** (`54.64 ms` min, **`5.52x`** vs
     `1`v, **`77.3%`** of Native `42.84 ms`) and `parallel-hash-join` to
     **`61.59 ms`** (`59.32 ms` min, **`5.79x`** vs `1`v, **`79.4%`** of Native
     `49.61 ms`), while cutting `Signal SGIs` by **`-92.8%` to `-94.7%`**
     (`758 -> 40` and `788 -> 57`).
   - Even with the unchanged `smp/perf-v4` initrd (`881d8003…`), `smp/perf-v5`
     reaches `64.28 ms` / `66.32 ms` at `8` vCPUs; retiring the obsolete `10 ms`
     `epoll_wait()` + `sigpending()` (`latch.c`) and `5 ms` `WL_TIMEOUT`
     (`parallel.c`) clamps (`4a616761…`) saves another `5–8 ms` (`55.83–59.02 ms`
     and `59.14–61.59 ms`) and lifts `8`-vCPU `pgbench-select` from `65.9` to
     **`73.2–75.9 TPS`** (`76.8%–78.3%` of Native).
   - At `2` and `4` vCPUs, Hyperlight now reaches **`88.1%–94.4%`** of native
     macOS analytical throughput (`85.38 ms` vs `76.04 ms` on `4`v `parallel-agg`;
     `94.34 ms` vs `84.90 ms` on `4`v `parallel-hash-join`), leaving only a
     **`~12–13 ms` per-query gap** at `8` vCPUs from spawning `7` fresh
     `EXEC_BACKEND` workers per `Gather`.
2. **Multi-vCPU OLTP Scaling (`2,262.7 -> 19,483.5 TPS` Burst; `35,892.8 TPS` Sustained):**
   Immediate SMP `hl_async_enqueue` host notification, busy-BSP `0xf4`
   syscall-exit completion draining, and zero-lock `uk_signal_deliver()`
   eliminated the `8`-vCPU OLTP throughput cliff completely:
   - `320`-transaction `pgbench-tpcb` scales monotonically `7,359.0 -> 14,728.9 -> 18,530.4 -> 19,483.5 TPS`
     across `1, 2, 4, 8` vCPUs (**`8.61x` higher** than `smp/perf-v4` at `8`v,
     **`71.9%` of Native**, `1.312 ms` p50).
   - Over a sustained `3.0 s` window (`--isolate-server`), `pgbench-tpcb-steady`
     climbs `10,090.3 -> 17,311.1 -> 31,206.3 -> 35,892.8 TPS` (`107,728`
     committed read-write transactions in `3.0 s` at `6` vCPUs, `1.136 ms` p50,
     `2.032 ms` p95, **`38.6%` of Native** `93,095.7 TPS`).
   - Isolated CPU accounting explains the `6`v -> `8`v plateau on `Apple M1 Max`
     (`8` P-cores + `2` E-cores): at `6` vCPUs, `Server CPU = 577.5%` plus
     `Client CPU = 82.3%` (`Total = 659.8%`) fits inside the `8` performance
     cores; at `8` vCPUs (`30,149.8 TPS`, **`24.44x`** above `smp/perf-v4`
     isolated `1,233.9 TPS`), `8` `hv_vcpu` threads (`679.2%`) plus `8`
     `tokio-postgres` client tasks (`69.5%`) and host `libhostsock` I/O spill
     onto the `2` efficiency cores.
3. **Remaining Optimization Levers:**
   - **Stream socket batching / shared-memory ring (`pgbench-tpcb-steady`):**
     Sustained `6–8`-vCPU TPC-B drives `134,158–161,025` `VirtqNotify` exits in
     `3.0 s` (`~1.5` host roundtrips per committed 5-statement transaction);
     coalescing stream socket notifications across concurrent backends will push
     sustained OLTP closer to native kernel loopback (`93k TPS`).
   - **Warm parallel worker pool (`~12 ms` at `8`-vCPU `Gather`):** Keeping
     initialized `EXEC_BACKEND` workers attached across queries eliminates the
     remaining `~12–13 ms` per-query `vfork + ld-musl + InitPostgres` fixed cost.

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
  --boot-iterations 0 \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/macos-hvf-postgres-smp-isolated.json
```
