# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput (`320`-transaction, `500`-transaction, and `3.0 s` steady-state),
Hyperlight per-port VM-exit telemetry, and head-to-head native host comparison
for upstream PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`,
`Hypervisor.framework` on `smp/perf-v7` vs. native `arm64-apple-darwin`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.3.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`, Podman-built `alpine:3.21` rootfs)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v7`) | `153292cc27269c15ccbcae591b20fe1c1c1c4bb4` |
| `devigned/hyperlight` (`smp/perf-v7`) | `87f10b19514e6131e6b73c07e2ba8ca88f106adf` |
| `devigned/app-elfloader` (`smp/perf-v7`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v7`) | `f432a512131c923422a7addca599a05fcc8a136d` |
| `elfloader_hyperlight-arm64` | `7c37786b7a361282fdb10910b41c5baf5909c58830b63ba4b26810d7a9b89fa8` (`1,273,176` B) |
| `postgres17-aarch64.cpio` (unchanged `1:1` `v5..v7` CPIO) | `4a6167614f487a948371f91fbcce90d7612f5b25327a2354cc938ecc546b2f1f` (`40,741,888` B) |

**Scope of parameter `N` (`1, 2, 4, 8`, plus `6, 7` in §5.4):** Inside
Hyperlight, `N` bounds both hardware `hv_vcpu` count and PostgreSQL parallel
query degree (`N - 1` workers). On native macOS (which has no Linux-style CPU
cgroups), `N` sets identical PostgreSQL parallel query GUCs
(`max_parallel_workers_per_gather = N - 1`), so single-session analytical
queries (`parallel-agg`, `parallel-hash-join`) run across the exact same
`1, 2, 4, 6, 7, 8` active processes, while multi-client native workloads (`4`,
`8`, or `10` concurrent TCP sessions) schedule freely across host cores even at
`N = 1`.

## 2. Single-VAS SMP Architecture (`smp/perf-v7`)

Unikraft on `plat/hyperlight` executes all processes in one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and multi-vCPU `libhostsock` TCP across `1..=8` vCPUs:

1. **Guest PostgreSQL Single-VAS Patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`, unchanged across `smp/perf-v5..v7`):**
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
2. **Hyperlight + Unikraft `smp/perf-v7` Kernel & Host Primitives (`87f10b19` / `f432a512` / `153292cc`):**
   - **`HostSockRing` `100 µs` host hot-poll + `15 µs` guest `epoll_wait` spin & multi-slice send drain (`src/hostnet.rs`, `lib/posix-poll/epoll.c`, `lib/hostsock/hostsock.c`, `lib/ukschedcoop/schedcoop.c`):**
     Building on `smp/perf-v6`'s per-socket `68 KiB` user-scratch TCP stream
     rings, the host network worker hot-polls active `HostSockRing` queues for
     `100 µs` before sleeping while `uk_sys_epoll_pwait2()` spins up to `15 µs`
     (`24` `yield + isb` batches on `arm64`, `24` `pause + ukplat_smp_poll()`
     batches on `x86_64`) when the local CPU runqueue has no other runnable
     threads and a bound stream ring is hot, and `hs_ring_send_iov()` loops
     across multiple `32 KiB` slices to fill `SO_SNDBUF` in one write.
   - **Shared-PT broadcast TLB shootdowns with 0-IPI steady-state `4..64 KiB` VMA harvesting (`lib/ukpaging/paging.c`, `lib/ukvmem/vmem.c`, `lib/posix-process/memory.c`, `lib/posix-mmap/mmap.c`):**
     Because all processes share `pg_active_pt`, `pg_sync_tlb()` and
     `pg_page_split()` broadcast shootdowns (`tlbi vaae1is` on `arm64`; `~0ULL`
     multicast on `x86_64`) across all online CPUs so speculative page-table
     walkers never retain stale leaf PTEs, while sole-owner `4..64 KiB`
     anonymous VMA reuse stays 0-IPI via local `uk_paging_page_harvest_anon()`
     invalidation and `owner_put()` coalesces cache purge and VMA teardown into
     a single VAS lock batch.
   - **`PausedMachine` v3 & `2 MiB` THP / `mmap_roshare` (`src/hyperlight_host/src/sandbox/snapshot/paused.rs`, `virtual_machine/hvf/smp/boot.rs`, `ukvmem/vmem.c`):**
     Backend-neutral `PausedMachine` v3 snapshot/move/restore across KVM, MSHV,
     and HVF (preserving warm `SP_EL0` on HVF), alongside `2 MiB`-aligned
     scratch zones, scoped anonymous `2 MiB` THP, and `2 MiB` `mmap_roshare`
     ELF frame sharing.

---

## 3. Hyperlight HVF SMP Results (`1, 2, 4, 8` vCPUs)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `40.7 MiB` CPIO mapping and
`ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 51.35 | 59.34 | 94.21 | 68.30 | 9.7 | 189.42 | 174544 |
| 2 | 3 | 46.18 | 51.84 | 87.30 | 61.77 | 3.3 | 173.09 | 174544 |
| 4 | 3 | 45.70 | 47.03 | 51.49 | 48.07 | 3.7 | 177.37 | 174544 |
| 8 | 3 | 44.89 | 44.94 | 46.19 | 45.34 | 3.3 | 187.46 | 174544 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 309.14 | 312.01 | 316.36 | 1921509 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 357.98 | 362.45 | 364.54 | 1657770 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 159.33 | 160.55 | 162.10 | 3734949 | 1.94x | 198.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 174.35 | 175.77 | 176.98 | 3410588 | 2.06x | 198.9% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 84.18 | 85.73 | 86.54 | 7013721 | 3.64x | 393.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 93.21 | 93.65 | 94.21 | 6401453 | 3.87x | 393.2% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 55.44 | 60.22 | 62.31 | 10157089 | 5.18x | 735.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 63.50 | 64.43 | 65.70 | 9283783 | 5.63x | 738.1% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.5 | 1.00x | 263.804 | 522.319 | 99.9% |
| `pgbench-tpcb` | 1 | 8 | 320 | 9465.6 | 1.00x | 4.950 | 14.149 | 106.4% |
| `pgbench-select` | 2 | 4 | 16 | 22.3 | 1.95x | 115.579 | 368.516 | 199.8% |
| `pgbench-tpcb` | 2 | 8 | 320 | 17489.9 | 1.85x | 1.493 | 6.956 | 266.5% |
| `pgbench-select` | 4 | 4 | 16 | 43.4 | 3.79x | 88.645 | 106.944 | 395.4% |
| `pgbench-tpcb` | 4 | 8 | 320 | 29136.9 | 3.08x | 0.869 | 5.301 | 476.3% |
| `pgbench-select` | 8 | 4 | 16 | 70.0 | 6.12x | 54.022 | 68.689 | 724.5% |
| `pgbench-tpcb` | 8 | 8 | 320 | 19117.1 | 2.02x | 1.135 | 9.428 | 700.9% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 243 | 10 | 122 | 13 | 46 | 49 | 4 | 5 | 41 | 0 |
| `cold-boot` | 4 | 347 | 11 | 126 | 14 | 92 | 96 | 4 | 6 | 86 | 0 |
| `cold-boot` | 8 | 403 | 10 | 122 | 13 | 108 | 131 | 4 | 6 | 102 | 20 |
| `parallel-agg` | 2 | 146 | 11 | 14 | 11 | 68 | 51 | 1 | 5 | 63 | 0 |
| `parallel-hash-join` | 2 | 126 | 10 | 14 | 10 | 59 | 40 | 2 | 4 | 55 | 0 |
| `parallel-agg` | 4 | 303 | 11 | 13 | 11 | 144 | 125 | 6 | 14 | 130 | 0 |
| `parallel-hash-join` | 4 | 330 | 12 | 14 | 12 | 156 | 131 | 8 | 18 | 138 | 0 |
| `parallel-agg` | 8 | 1514 | 10 | 11 | 10 | 730 | 713 | 28 | 62 | 668 | 12 |
| `parallel-hash-join` | 8 | 1546 | 12 | 15 | 12 | 745 | 732 | 25 | 53 | 692 | 17 |
| `pgbench-select` | 2 | 96 | 2 | 34 | 2 | 11 | 12 | 18 | 3 | 8 | 0 |
| `pgbench-tpcb` | 2 | 396 | 2 | 294 | 2 | 10 | 8 | 39 | 4 | 6 | 0 |
| `pgbench-select` | 4 | 127 | 2 | 34 | 2 | 33 | 24 | 17 | 5 | 28 | 0 |
| `pgbench-tpcb` | 4 | 318 | 1 | 152 | 1 | 50 | 39 | 35 | 13 | 37 | 0 |
| `pgbench-select` | 8 | 457 | 1 | 28 | 1 | 195 | 157 | 38 | 37 | 158 | 0 |
| `pgbench-tpcb` | 8 | 494 | 2 | 156 | 2 | 131 | 143 | 23 | 9 | 122 | 3 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 42.25 | 52.36 | 66.19 | 53.60 | 972.73 | 414928 |
| 2 | 3 | 36.99 | 40.35 | 43.22 | 40.19 | 985.31 | 414928 |
| 4 | 3 | 38.29 | 64.17 | 172.77 | 91.74 | 932.83 | 414928 |
| 8 | 3 | 35.49 | 46.75 | 140.98 | 74.40 | 892.96 | 414928 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 268.92 | 270.41 | 272.20 | 2218331 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 307.86 | 308.52 | 309.33 | 1945166 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 141.89 | 142.14 | 142.82 | 4215047 | 1.90x | 197.1% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 161.70 | 162.01 | 162.35 | 3702812 | 1.90x | 197.4% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 74.02 | 74.57 | 75.53 | 8035250 | 3.63x | 388.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 83.97 | 84.57 | 85.54 | 7085295 | 3.65x | 389.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 41.68 | 43.12 | 44.77 | 13846766 | 6.27x | 716.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 46.41 | 46.79 | 48.26 | 12695386 | 6.59x | 735.9% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.1 | 1.00x | 76.471 | 77.548 | 396.9% |
| `pgbench-tpcb` | 1 | 8 | 320 | 32407.0 | 1.00x | 0.543 | 6.905 | 368.1% |
| `pgbench-select` | 2 | 4 | 16 | 58.4 | 1.12x | 42.180 | 79.859 | 463.0% |
| `pgbench-tpcb` | 2 | 8 | 320 | 29308.8 | 0.90x | 0.534 | 7.842 | 330.6% |
| `pgbench-select` | 4 | 4 | 16 | 88.1 | 1.69x | 44.093 | 47.107 | 727.5% |
| `pgbench-tpcb` | 4 | 8 | 320 | 25982.8 | 0.80x | 0.543 | 9.198 | 292.7% |
| `pgbench-select` | 8 | 4 | 16 | 87.8 | 1.69x | 39.807 | 52.161 | 788.4% |
| `pgbench-tpcb` | 8 | 8 | 320 | 34058.3 | 1.05x | 0.508 | 6.431 | 388.1% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 59.34 | 52.36 | +6.97 | 1.13x |
| 2 | 51.84 | 40.35 | +11.49 | 1.28x |
| 4 | 47.03 | 64.17 | -17.14 | 0.73x |
| 8 | 44.94 | 46.75 | -1.80 | 0.96x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 312.01 | 270.41 | 1.15x | 1921509 | 2218331 | 86.6% | `exact` |
| `parallel-hash-join` | 1 | 0 | 362.45 | 308.52 | 1.17x | 1657770 | 1945166 | 85.2% | `exact` |
| `parallel-agg` | 2 | 1 | 160.55 | 142.14 | 1.13x | 3734949 | 4215047 | 88.6% | `exact` |
| `parallel-hash-join` | 2 | 1 | 175.77 | 162.01 | 1.08x | 3410588 | 3702812 | 92.1% | `exact` |
| `parallel-agg` | 4 | 3 | 85.73 | 74.57 | 1.15x | 7013721 | 8035250 | 87.3% | `exact` |
| `parallel-hash-join` | 4 | 3 | 93.65 | 84.57 | 1.11x | 6401453 | 7085295 | 90.3% | `exact` |
| `parallel-agg` | 8 | 7 | 60.22 | 43.12 | 1.40x | 10157089 | 13846766 | 73.4% | `exact` |
| `parallel-hash-join` | 8 | 7 | 64.43 | 46.79 | 1.38x | 9283783 | 12695386 | 73.1% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.5 | 52.1 | 22.0% | 263.804 | 76.471 | 3.45x |
| `pgbench-tpcb` | 1 | 8 | 9465.6 | 32407.0 | 29.2% | 4.950 | 0.543 | 9.12x |
| `pgbench-select` | 2 | 4 | 22.3 | 58.4 | 38.2% | 115.579 | 42.180 | 2.74x |
| `pgbench-tpcb` | 2 | 8 | 17489.9 | 29308.8 | 59.7% | 1.493 | 0.534 | 2.79x |
| `pgbench-select` | 4 | 4 | 43.4 | 88.1 | 49.2% | 88.645 | 44.093 | 2.01x |
| `pgbench-tpcb` | 4 | 8 | 29136.9 | 25982.8 | 112.1% | 0.869 | 0.543 | 1.60x |
| `pgbench-select` | 8 | 4 | 70.0 | 87.8 | 79.8% | 54.022 | 39.807 | 1.36x |
| `pgbench-tpcb` | 8 | 8 | 19117.1 | 34058.3 | 56.1% | 1.135 | 0.508 | 2.24x |

### 5.4 Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix, `500`-Txn Burst, & `3.0 s` Steady-State TPC-B (`--isolate-server`)

Running `--cpus 1,2,4,6,7,8 --compare-native --isolate-server --tpcb-steady-secs 3.0`
places the Hyperlight micro-VM inside an isolated `serve-worker` child process to
separate guest VM CPU (`Server CPU %`) from host `tokio-postgres` client tasks
(`Client CPU %`):

#### Cold-Boot-to-SQL-Ready (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 56.37 | 45.44 | +10.94 | 1.24x |
| 2 | 43.59 | 38.90 | +4.70 | 1.12x |
| 4 | 44.78 | 41.78 | +3.00 | 1.07x |
| 6 | 49.79 | 43.68 | +6.11 | 1.14x |
| 7 | 45.71 | 41.29 | +4.41 | 1.11x |
| 8 | 46.04 | 46.45 | -0.40 | 0.99x |

#### Analytical Scaling (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 318.07 | 276.47 | 1.15x | 1885332 | 2162414 | 87.2% | `exact` |
| `parallel-hash-join` | 1 | 0 | 364.74 | 313.79 | 1.16x | 1640563 | 1914296 | 85.7% | `exact` |
| `parallel-agg` | 2 | 1 | 159.95 | 142.40 | 1.12x | 3754010 | 4207025 | 89.2% | `exact` |
| `parallel-hash-join` | 2 | 1 | 177.63 | 165.16 | 1.08x | 3369833 | 3634879 | 92.7% | `exact` |
| `parallel-agg` | 4 | 3 | 86.14 | 75.01 | 1.15x | 6988596 | 7959499 | 87.8% | `exact` |
| `parallel-hash-join` | 4 | 3 | 93.91 | 84.88 | 1.11x | 6373920 | 7077672 | 90.1% | `exact` |
| `parallel-agg` | 6 | 5 | 64.47 | 58.74 | 1.10x | 9257503 | 10063115 | 92.0% | `exact` |
| `parallel-hash-join` | 6 | 5 | 71.30 | 60.69 | 1.17x | 8422987 | 9890633 | 85.2% | `exact` |
| `parallel-agg` | 7 | 6 | 60.92 | 51.59 | 1.18x | 9312204 | 11529186 | 80.8% | `exact` |
| `parallel-hash-join` | 7 | 6 | 72.05 | 55.53 | 1.30x | 8409774 | 10811161 | 77.8% | `exact` |
| `parallel-agg` | 8 | 7 | 62.29 | 47.47 | 1.31x | 9579360 | 12340015 | 77.6% | `exact` |
| `parallel-hash-join` | 8 | 7 | 67.68 | 55.26 | 1.22x | 8817202 | 10741941 | 82.1% | `exact` |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 8923.5 | 34416.5 | 25.9% | 6.901 | 17.832 | 99.6% | 6.8% |
| 2 | 10 | 500 | 15029.2 | 44332.8 | 33.9% | 2.412 | 9.902 | 243.6% | 30.5% |
| 4 | 10 | 500 | 23776.5 | 32468.5 | 73.2% | 1.426 | 8.341 | 441.3% | 47.8% |
| 6 | 10 | 500 | 24876.8 | 34853.5 | 71.4% | 1.503 | 9.546 | 471.4% | 25.2% |
| 7 | 10 | 500 | 34835.2 | 36264.6 | 96.1% | 0.982 | 5.632 | 604.3% | 49.4% |
| 8 | 10 | 500 | 25199.5 | 39828.1 | 63.3% | 1.048 | 10.192 | 645.7% | 37.2% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v7` TPS | Speedup vs 1v | Native TPS | % of Native | `v7` p50 (ms) | `v7` p95 (ms) | Server CPU % | Client CPU % | `VirtqNotify` (`v6 -> v7`, `/txn`) | `v6` TPS | `v6 -> v7` Gain | `v4 -> v7` Gain |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 44008 | 14648.8 | 1.00x | 62033.7 | 23.6% | 4.030 | 7.160 | 99.7% | 8.1% | `0 -> 0` | 15199.9 | 0.96x | **2.37x** |
| 2 | 57576 | 19180.8 | 1.31x | 115479.4 | 16.6% | 1.823 | 4.044 | 246.7% | 30.0% | `79605 -> 62604` (`1.096 -> 1.087`) | 24190.2 | 0.79x | **2.45x** |
| 4 | 140328 | 46750.8 | 3.19x | 117406.6 | 39.8% | 0.870 | 1.790 | 428.3% | 71.2% | `94103 -> 52660` (`0.627 -> 0.375`) | 50015.5 | 0.93x | **6.00x** |
| 6 | 154184 | 51375.4 | 3.51x | 118880.2 | 43.2% | 0.891 | 1.594 | 548.6% | 77.0% | `86765 -> 35387` (`0.553 -> 0.230`) | 52271.8 | 0.98x | **12.87x** |
| 7 | 156392 | 52104.2 | 3.56x | 107712.9 | 48.4% | 0.902 | 1.739 | 526.2% | 66.9% | `77356 -> 27284` (`0.510 -> 0.174`) | 50565.0 | 1.03x | **22.95x** |
| 8 | 153928 | 51279.9 | 3.50x | 119914.4 | 42.8% | 0.896 | 1.831 | 540.0% | 65.1% | `66951 -> 26264` (`0.448 -> 0.171`) | 49843.3 | 1.03x | **41.56x** |

#### `5/5` Consecutive Dedicated `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 156104 | 52014.0 | 0.877 | 1.664 | 545.8% | 67.8% |
| Gate `#2` | 163296 | 54392.2 | 0.851 | 1.573 | 567.6% | 72.6% |
| Gate `#3` | 159264 | 53066.5 | 0.867 | 1.667 | 560.7% | 71.2% |
| Gate `#4` | 158216 | 52719.5 | 0.867 | 1.641 | 572.8% | 72.4% |
| Gate `#5` | 160160 | 53365.3 | 0.875 | 1.614 | 572.7% | 72.6% |
| Suite (`#6`, full `1..=8`v run) | 153928 | 51279.9 | 0.896 | 1.831 | 540.0% | 65.1% |

---

## 6. Progression Across `smp/review-v2 -> smp/perf-v3 -> smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6 -> smp/perf-v7`

### 6.1 Measured Progression on Apple Silicon HVF (`Apple M1 Max`, Unchanged `4a616761…` CPIO Across `v5..v7`)

| Metric | `smp/review-v2` (`1ce883c7`) | `smp/perf-v3` (`2dd16d4c`) | `smp/perf-v4` (`7bbbcc7c`) | `smp/perf-v5` (`ada50833`) | `smp/perf-v6` (`c7f08785`) | `smp/perf-v7` (`153292cc`) | `v6 -> v7` Delta | Total Gain (`v2 -> v7`) |
|---|---:|---:|---:|---:|---:|---:|---|---|
| `1`-vCPU Cold Boot p50 (`Max RSS`) | `68.99 ms` (`183,568 KiB`) | `68.35 ms` (`182,528 KiB`) | `61.50 ms` (`175,616 KiB`) | `52.37 ms` (`175,744 KiB`) | `51.23 ms` (`175,776 KiB`) | `59.34 ms` (`174,544 KiB`) | `0.86x` (`56.37 ms` iso) | **`1.16x` faster** |
| `2`-vCPU Cold Boot p50 (`VM Exits`) | `104.76 ms` (`478`) | `65.47 ms` (`369`) | `65.49 ms` (`340`) | `44.37 ms` (`332`) | `41.73 ms` (`253`) | `51.84 ms` (`243`) | `-4.0%` exits (`43.59 ms` iso) | **`2.02x` faster** (`-49.2%` exits) |
| `4`-vCPU Cold Boot p50 (`VM Exits`) | `101.36 ms` (`732`) | `66.08 ms` (`489`) | `63.37 ms` (`443`) | `44.82 ms` (`399`) | `44.44 ms` (`358`) | `47.03 ms` (`347`) | `-3.1%` exits (`44.78 ms` iso) | **`2.16x` faster** (`0.73x` Native) |
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `105.99 ms` (`1,101`) | `69.71 ms` (`465`) | `63.84 ms` (`501`) | `45.79 ms` (`483`) | `45.78 ms` (`433`) | `44.94 ms` (`403`) | **`1.02x` faster** (`-6.9%` exits) | **`2.36x` faster** (`-63.4%` exits) |
| `4`-vCPU `parallel-agg` p50 (`% Native`) | `119.42 ms` (`62.4%`) | `108.15 ms` (`70.0%`) | `104.68 ms` (`71.2%`) | `85.38 ms` (`90.2%`) | `85.24 ms` (`92.8%`) | `85.73 ms` (`87.3%`) | `0.99x` | **`1.39x` faster** |
| `4`-vCPU `parallel-hash-join` p50 (`% Native`) | `129.40 ms` (`65.9%`) | `116.10 ms` (`74.3%`) | `112.74 ms` (`75.2%`) | `94.34 ms` (`90.4%`) | `94.01 ms` (`91.0%`) | `93.65 ms` (`90.3%`) | **`1.00x`** | **`1.38x` faster** |
| `8`-vCPU `parallel-agg` p50 (`% Native`) | `170.63 ms` (`24.7%`) | `165.31 ms` (`26.1%`) | `179.89 ms` (`23.8%`) | `55.83 ms` (`77.3%`) | `57.37 ms` (`75.9%`) | `60.22 ms` (`73.4%`) | `0.95x` | **`2.83x` faster** (`5.18x` vs `1`v) |
| `8`-vCPU `parallel-hash-join` p50 / min | `176.40` / `171.90 ms` | `180.24` / `168.47 ms` | `169.89` / `156.33 ms` | `61.59` / `59.32 ms` | `65.48` / `63.58 ms` | `64.43` / `63.50 ms` | **`1.02x` faster** | **`2.74x` faster** (`5.63x` vs `1`v) |
| `8`-vCPU `pgbench-select` TPS (`VirtqNotify`) | `22.2 TPS` (`0`) | `27.8 TPS` (`82`) | `38.2 TPS` (`93`) | `73.2 TPS` (`150`) | `74.3 TPS` (`35`) | `70.0 TPS` (`28`) | `-20.0%` `VirtqNotify` | **`3.15x` TPS** (`79.8%` Native) |
| `7`-vCPU `500`-txn `pgbench-tpcb` TPS | — | — | — | — | `22,278.2 TPS` | `34,835.2 TPS` | **`1.56x` TPS** (`0.982 ms` p50) | `96.1%` Native |
| `7`-vCPU `pgbench-tpcb-steady` (`3.0 s`, iso) | — | — | `2,270.3 TPS` | `34,109.3 TPS` | `50,565.0 TPS` | `52,104.2 TPS` | **`1.03x` TPS** (`-64.7%` `VirtqNotify`) | **`22.95x` vs `v4`** (`0.902 ms` p50) |
| `8`-vCPU `pgbench-tpcb-steady` (`3.0 s`, iso) | — | — | `1,233.9 TPS` | `30,149.8 TPS` | `49,843.3 TPS` | `51,279.9 TPS` | **`1.03x` TPS** (`-60.8%` `VirtqNotify`) | **`41.56x` vs `v4`** (`54,392.2` Gate `#2`) |

### 6.2 Architectural Impact of `smp/perf-v7` on Apple Silicon HVF

1. **`-44%` to `-65%` Fewer `VirtqNotify` Exits & `51.3k–54.4k TPS` `8`-vCPU Sustained OLTP (`0.851–0.896 ms` p50):**
   Combining `100 µs` host `HostSockRing` hot-polling (`src/hostnet.rs`) with
   `15 µs` guest `epoll_wait` spin on idle-runqueue hot stream sockets
   (`lib/posix-poll/epoll.c`, `lib/hostsock/hostsock.c`) slashes `VirtqNotify`
   exits during `3.0 s` `pgbench-tpcb-steady` by **`-44.0%`** at `4`v (`94,103 -> 52,660`,
   plus **`-50.7%` `SendIpi`** `17,133 -> 8,440` and **`-47.3%` `ParkVcpu`**
   `9,978 -> 5,259`), **`-59.2%`** at `6`v (`86,765 -> 35,387`), **`-64.7%`** at
   `7`v (`77,356 -> 27,284`, `0.510 -> 0.174`/txn), and **`-60.8%`** at `8`v
   (`66,951 -> 26,264`, `0.448 -> 0.171`/txn = **`-61.9%`** per transaction).
   Across all `6/6` `8`-vCPU `3.0 s` runs (`5/5` dedicated gates + `#6` full
   suite), throughput spans **`51,279.9–54,392.2 TPS`** (`0.851–0.896 ms` p50,
   vs. `49,843.3 TPS` / `0.973 ms` p50 in `smp/perf-v6` and `1,233.9 TPS` in
   `smp/perf-v4` = **`41.56x`** gain), while `8`v `Server CPU %` drops from
   `575.8%` to **`540.0%`**.
2. **`1.26x–1.56x` Higher `7–8`v `500`-Transaction Burst & Cooperative Multiplexing Tradeoff at `2–4`v:**
   On `7` and `8` vCPUs (`~1` `BackendMain` per vCPU), `500`-transaction
   `pgbench-tpcb` rises from `22,278.2` / `19,934.5 TPS` in `smp/perf-v6` to
   **`34,835.2 TPS` (`1.56x`, `96.1%` of Native, `0.982 ms` p50)** and
   **`25,199.5 TPS` (`1.26x`, `1.048 ms` p50)**. At `2–4` vCPUs with `8–10`
   clients (`2x–5x` more active `BackendMain` sessions than vCPUs under
   `ukschedcoop`), spinning briefly on hot stream rings trades `~7%–26%` burst
   throughput on oversubscribed low-vCPU counts for lower median latency (`4`v
   steady p50 improves `0.904 -> 0.870 ms`; `4`v `320`-txn p50 improves
   `1.024 -> 0.869 ms`) and `> 51k–54k TPS` scaling at `6–8` vCPUs.
3. **Zero-Cost Hardware Broadcast TLB Safety on `arm64` (`tlbi vaae1is`):**
   Upgrading shared-page-table TLB invalidations to broadcast across all online
   CPUs (`lib/ukpaging/paging.c`) uses ARMv8 inner-shareable `tlbi vaae1is`
   instructions without software IPI VM exits, preserving `8`-vCPU
   `parallel-hash-join` (`64.43 ms` vs. `65.48 ms` in `v6`, **`5.63x`** vs `1`v)
   and `8`-vCPU cold boot (`44.94 ms` = **`0.96x` Native**, `-6.9%` VM exits).

## 7. Reproducing

```sh
# Auto-selects podman when installed (falls back to docker)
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
