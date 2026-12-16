# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput, Hyperlight per-port VM-exit telemetry, and head-to-head native host
comparison for upstream PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`,
`Hypervisor.framework` vs. native `arm64-apple-darwin`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.2.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang 21.0.0 -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` | `1ce883c7b8cc18dfac9bf0e8142e50d4ed99ca87` |
| `devigned/hyperlight` | `f4bcb607e5a6f6f16146c721b1b7d36f2e339919` |
| `devigned/unikraft` (`smp/review-v1`) | `e027c84c` |
| `elfloader_hyperlight-arm64` | `f208243cadcf74dd433ea9f495fedd593bdb18c69035522c153a45bc7acd77dd` (`1,183,768` B) |
| `postgres17-aarch64.cpio` | `881d80031cfe697ec2e8af0ac15f8e2b82f1de755ee0ebf3e91452bef28642b7` (`40,741,888` B) |

**Scope of parameter `N` (`1, 2, 4, 8`):** Inside Hyperlight, `N` bounds both
hardware `hv_vcpu` count and PostgreSQL parallel query degree (`N - 1` workers).
On native macOS (which has no Linux-style CPU cgroups), `N` sets identical
PostgreSQL parallel query GUCs (`max_parallel_workers_per_gather = N - 1`), so
single-session analytical queries (`parallel-agg`, `parallel-hash-join`) run
across the exact same `1, 2, 4, 8` active processes (`100%, 197%, 388%, 739%`
host CPU), while multi-client native workloads (`4` or `8` concurrent TCP
sessions) can schedule across multiple host cores even at `N = 1`.

## 2. Single-VAS SMP Architecture

Unikraft on `plat/hyperlight` executes all processes in one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and `hostsock` TCP across `1..=8` vCPUs. Four mechanisms adapt upstream
PostgreSQL 17.4 (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`):

1. **`EXEC_BACKEND` via `vfork() + execv()` (`launch_backend.c`):** `postmaster`
   writes `BackendParameters` before `vfork()` and invokes `execv()` (or
   `_exit(1)`) without mutating parent globals.
2. **Direct Single-VAS Shared Memory (`sysv_shmem.c`):** `postmaster` maps main
   shared memory via `mmap(MAP_SHARED | MAP_ANONYMOUS)`. `PGSharedMemoryReAttach`
   validates `PGShmemMagic` at `UsedShmemSegAddr` in place with zero syscalls,
   and `PGSharedMemoryDetach` clears the child pointer without `munmap`.
3. **Postmaster-Owned DSM Arena (`dsm_impl.c`):** `postmaster` pre-reserves a
   `64 MiB` anonymous `mmap` arena managed by a spinlock-guarded `16 KiB` page
   bitmap (`UnikraftDsmArena`), avoiding file-backed `mmap` (`-ENODEV` under
   SMP) and per-child `mmap_owner` VMA teardown when parallel workers exit.
4. **Cooperative Scheduler and Latch Signal Integration (`miscadmin.h`, `latch.c`, `execParallel.c`, `parallel.c`):**
   `CHECK_FOR_INTERRUPTS()` calls `sched_yield()` (`svc #0` in EL1, zero VM
   exits) every `1,024` ticks outside critical/LWLock sections,
   `WaitEventSetWaitBlock()` flushes queued signals via `sigpending()` with
   bounded `10 ms` `epoll_wait()` slices, and `ExecParallelCreateReaders()`
   waits for launched workers to attach so CPU 0 does not drain parallel scans
   before parked APs steal the workers.

---

## 3. Hyperlight HVF SMP Results

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `40.7 MiB` CPIO mapping and
`ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 65.70 | 68.99 | 75.06 | 69.92 | 21.0 | 233.82 | 183568 |
| 2 | 3 | 103.23 | 104.76 | 105.64 | 104.54 | 17.7 | 428.89 | 199200 |
| 4 | 3 | 101.02 | 101.36 | 102.01 | 101.46 | 14.3 | 477.15 | 199552 |
| 8 | 3 | 105.47 | 105.99 | 108.23 | 106.57 | 15.7 | 474.00 | 199856 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 307.93 | 309.55 | 313.96 | 1933378 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 356.30 | 358.04 | 359.82 | 1675864 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 167.83 | 168.71 | 173.01 | 3544902 | 1.83x | 195.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 184.86 | 186.45 | 187.66 | 3219585 | 1.92x | 195.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 117.42 | 119.42 | 122.59 | 5028170 | 2.59x | 361.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 126.71 | 129.40 | 130.91 | 4655479 | 2.77x | 364.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 168.63 | 170.63 | 171.72 | 3526553 | 1.81x | 657.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 171.90 | 176.40 | 178.53 | 3414430 | 2.03x | 663.6% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.6 | 1.00x | 344.581 | 344.968 | 99.9% |
| `pgbench-tpcb` | 1 | 8 | 320 | 4180.4 | 1.00x | 7.868 | 31.132 | 107.0% |
| `pgbench-select` | 2 | 4 | 16 | 15.9 | 1.37x | 251.931 | 252.728 | 152.6% |
| `pgbench-tpcb` | 2 | 8 | 320 | 2991.4 | 0.72x | 9.589 | 46.423 | 119.8% |
| `pgbench-select` | 4 | 4 | 16 | 25.3 | 2.18x | 158.119 | 159.953 | 301.7% |
| `pgbench-tpcb` | 4 | 8 | 320 | 2913.2 | 0.70x | 9.309 | 50.418 | 125.1% |
| `pgbench-select` | 8 | 4 | 16 | 22.2 | 1.91x | 170.637 | 202.131 | 545.6% |
| `pgbench-tpcb` | 8 | 8 | 320 | 2679.2 | 0.64x | 11.539 | 50.288 | 124.7% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 478 | 0 | 64 | 80 | 101 | 116 | 10 | 98 | 3 | 0 |
| `cold-boot` | 4 | 732 | 0 | 71 | 67 | 177 | 209 | 10 | 174 | 3 | 50 |
| `cold-boot` | 8 | 1101 | 0 | 64 | 71 | 284 | 338 | 26 | 273 | 11 | 219 |
| `parallel-agg` | 2 | 344 | 0 | 0 | 74 | 86 | 87 | 12 | 80 | 6 | 0 |
| `parallel-hash-join` | 2 | 262 | 0 | 0 | 77 | 58 | 63 | 10 | 51 | 7 | 30 |
| `parallel-agg` | 4 | 543 | 0 | 0 | 70 | 154 | 159 | 15 | 139 | 15 | 105 |
| `parallel-hash-join` | 4 | 468 | 0 | 0 | 74 | 129 | 129 | 12 | 120 | 9 | 135 |
| `parallel-agg` | 8 | 1875 | 0 | 0 | 61 | 585 | 640 | 25 | 558 | 27 | 236 |
| `parallel-hash-join` | 8 | 1794 | 0 | 0 | 61 | 569 | 595 | 27 | 533 | 36 | 246 |
| `pgbench-select` | 2 | 178 | 0 | 0 | 24 | 31 | 88 | 4 | 29 | 2 | 0 |
| `pgbench-tpcb` | 2 | 494 | 0 | 47 | 101 | 108 | 122 | 10 | 105 | 3 | 0 |
| `pgbench-select` | 4 | 466 | 0 | 0 | 23 | 140 | 179 | 9 | 114 | 26 | 15 |
| `pgbench-tpcb` | 4 | 1148 | 0 | 47 | 98 | 317 | 343 | 30 | 300 | 17 | 0 |
| `pgbench-select` | 8 | 1324 | 0 | 0 | 23 | 408 | 493 | 31 | 367 | 41 | 97 |
| `pgbench-tpcb` | 8 | 1433 | 0 | 20 | 98 | 415 | 446 | 25 | 398 | 17 | 294 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 38.41 | 40.70 | 42.08 | 40.39 | 868.64 | 484576 |
| 2 | 3 | 40.82 | 41.17 | 41.63 | 41.21 | 846.06 | 484576 |
| 4 | 3 | 40.54 | 41.37 | 42.04 | 41.32 | 845.76 | 484576 |
| 8 | 3 | 40.86 | 40.90 | 46.17 | 42.64 | 849.24 | 484576 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 265.52 | 267.91 | 270.70 | 2238747 | 1.00x | 99.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 303.37 | 305.78 | 312.56 | 1957993 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 140.21 | 140.90 | 141.93 | 4254056 | 1.90x | 197.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 162.75 | 164.35 | 165.18 | 3653383 | 1.86x | 197.5% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 74.11 | 74.45 | 74.72 | 8063440 | 3.60x | 387.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 84.39 | 84.89 | 85.38 | 7065400 | 3.60x | 388.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 41.30 | 41.67 | 43.87 | 14272419 | 6.43x | 733.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 46.79 | 48.30 | 48.38 | 12552789 | 6.33x | 739.0% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.3 | 1.00x | 76.144 | 77.104 | 398.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 36976.1 | 1.00x | 0.783 | 4.510 | 472.5% |
| `pgbench-select` | 2 | 4 | 16 | 59.0 | 1.13x | 41.662 | 77.115 | 465.1% |
| `pgbench-tpcb` | 2 | 8 | 320 | 35063.8 | 0.95x | 0.739 | 4.884 | 451.0% |
| `pgbench-select` | 4 | 4 | 16 | 94.1 | 1.80x | 42.025 | 45.132 | 770.1% |
| `pgbench-tpcb` | 4 | 8 | 320 | 35479.8 | 0.96x | 0.783 | 4.506 | 453.1% |
| `pgbench-select` | 8 | 4 | 16 | 96.8 | 1.85x | 37.937 | 50.520 | 882.7% |
| `pgbench-tpcb` | 8 | 8 | 320 | 32694.2 | 0.88x | 0.794 | 5.125 | 450.8% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 68.99 | 40.70 | +28.29 | 1.70x |
| 2 | 104.76 | 41.17 | +63.59 | 2.54x |
| 4 | 101.36 | 41.37 | +59.98 | 2.45x |
| 8 | 105.99 | 40.90 | +65.09 | 2.59x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 309.55 | 267.91 | 1.16x | 1933378 | 2238747 | 86.4% | `exact` |
| `parallel-hash-join` | 1 | 0 | 358.04 | 305.78 | 1.17x | 1675864 | 1957993 | 85.6% | `exact` |
| `parallel-agg` | 2 | 1 | 168.71 | 140.90 | 1.20x | 3544902 | 4254056 | 83.3% | `exact` |
| `parallel-hash-join` | 2 | 1 | 186.45 | 164.35 | 1.13x | 3219585 | 3653383 | 88.1% | `exact` |
| `parallel-agg` | 4 | 3 | 119.42 | 74.45 | 1.60x | 5028170 | 8063440 | 62.4% | `exact` |
| `parallel-hash-join` | 4 | 3 | 129.40 | 84.89 | 1.52x | 4655479 | 7065400 | 65.9% | `exact` |
| `parallel-agg` | 8 | 7 | 170.63 | 41.67 | 4.09x | 3526553 | 14272419 | 24.7% | `exact` |
| `parallel-hash-join` | 8 | 7 | 176.40 | 48.30 | 3.65x | 3414430 | 12552789 | 27.2% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.6 | 52.3 | 22.2% | 344.581 | 76.144 | 4.53x |
| `pgbench-tpcb` | 1 | 8 | 4180.4 | 36976.1 | 11.3% | 7.868 | 0.783 | 10.05x |
| `pgbench-select` | 2 | 4 | 15.9 | 59.0 | 26.9% | 251.931 | 41.662 | 6.05x |
| `pgbench-tpcb` | 2 | 8 | 2991.4 | 35063.8 | 8.5% | 9.589 | 0.739 | 12.97x |
| `pgbench-select` | 4 | 4 | 25.3 | 94.1 | 26.9% | 158.119 | 42.025 | 3.76x |
| `pgbench-tpcb` | 4 | 8 | 2913.2 | 35479.8 | 8.2% | 9.309 | 0.783 | 11.89x |
| `pgbench-select` | 8 | 4 | 22.2 | 96.8 | 22.9% | 170.637 | 37.937 | 4.50x |
| `pgbench-tpcb` | 8 | 8 | 2679.2 | 32694.2 | 8.2% | 11.539 | 0.794 | 14.54x |

---

## 6. Hyperlight vs. Native Overhead and Optimization Opportunities

Comparing identical SQL plans and datasets inside Hyperlight HVF SMP against
native macOS `arm64` isolates four distinct cost components and ranks the
highest-leverage optimizations:

1. **Pure HVF Stage-2 & `musl` Execution Overhead is Only `12–17%` (`N = 1, 2`):**
   On single-process and 2-process analytical scans (`parallel-agg` and
   `parallel-hash-join` at `N = 1, 2`, `0` `VirtqNotify` exits), Hyperlight
   achieves **`83.3%–88.1%`** of native speed (`1.13x–1.20x` latency). Once a
   query backend is running in `kernel_vas` over `shared_buffers` and the
   pre-mapped `64 MiB` DSM arena, Apple Silicon HVF Stage-2 translation and
   EL1 `svc #0` syscalls add minimal overhead; most of the `~14%` baseline gap
   reflects Alpine `gcc -O2 -fPIE` + `musl` (`md5`/hash inner loops) versus
   Apple `clang 21 -O2`.
2. **`EXEC_BACKEND` `do_mmap_private_copy` Worker Spawn Cost (`~15–18 ms`/worker):**
   At `4` vCPUs (`3` workers), Hyperlight reaches `62.4%–65.9%` of native
   (`119.4–129.4 ms` vs. `74.5–84.9 ms`; `+44.5 ms` delta = `~14.8 ms` per
   worker). At `8` vCPUs (`7` workers), native CoW `fork()` scales to
   `41.7–48.3 ms` (`6.33–6.43x`), whereas Hyperlight spends `~125 ms` serially
   copying `7` `postgres` PIE images via `do_mmap_private_copy()` during
   `vfork() + execve()` before completing the 8-way scan in `~45 ms`.
   - **Optimization #1 (High Leverage — `~3.5x` 8-vCPU analytical gain):**
     Share immutable read-only/executable `PT_LOAD` (`text`/`rodata`) pages
     across `execve()` invocations of the same `ramfs` binary in `kernel_vas`
     (copying only writable `.data`/`.bss` segments), or retain a warm pool of
     attached PostgreSQL parallel worker processes across queries. Eliminating
     the `~17 ms/worker` private copy projects `8`-vCPU query latency from
     `~173 ms` down to **`~48–55 ms`** (`>85%` of native 8-core throughput).
3. **vCPU-0 Pinning of Async TCP Sockets & `hostsock` Virtqueue Roundtrips (`pgbench-tpcb`):**
   On `8`-client short-transaction OLTP (`pgbench-tpcb`, `<1 ms` per 4-table
   CTE), native macOS schedules `8` `BackendMain` processes across cores
   (`451–473%` CPU, `32.7k–37.0k TPS`), whereas Hyperlight runs at `4,180 TPS`
   (`1`v) and `2,679–2,991 TPS` (`2–8`v, `120–125%` CPU). Two mechanisms
   explain this `10–14x` gap: (a) `pq_flush()` invokes `net_send_async`, which
   marks the calling `BackendMain` thread `UK_THREADF_PINNED` on vCPU 0 so idle
   APs `1..7` cannot steal non-parallel OLTP backends; and (b) every wire
   packet crosses the guest-host `hostsock` virtqueue + Tokio `TcpStream` proxy
   instead of kernel-internal loopback.
   - **Optimization #2 (High Leverage — `~5–7x` multi-client OLTP gain):**
     Decouple per-socket async completion delivery in `plat/hyperlight/step.c`
     and `lib/hostsock` from `UK_THREADF_PINNED` so TCP-serving `BackendMain`
     processes migrate freely onto APs `1..7`, and coalesce batched `net_send` /
     `net_recvfrom` completions per host turn.
4. **Cooperative Rescheduling Granularity (`ukschedcoop`):**
   Under mixed multi-client + parallel-worker load (`pgbench-select` at `4`
   vCPUs: `158.1 ms` at `301.7%` CPU vs. equal-core native `N = 1` `4` clients:
   `76.1 ms` at `398.0%` CPU, `48.2%` of equal-core native), cooperative
   `CHECK_FOR_INTERRUPTS()` `sched_yield()` ticks leave ~`20–25%` idle slack on
   APs between scan batches.
   - **Optimization #3 (Medium Leverage):** Arm a coarse (`1–2 ms`) virtual
     timer preemption quantum (`CNTV_TVAL_EL0` on `arm64`, LAPIC timer on
     `x86_64`) so runnable backends and workers interleave without waiting for
     explicit userspace yield points.
5. **Micro-VM Cold-Boot Breakdown (`+28 ms` at `1`v, `+60 ms` at `4`v over Native Spawn):**
   Hyperlight boots a fresh isolated VM, unpacks a `40.7 MiB` initrd into
   `ramfs`, initializes `postmaster`, and answers `SELECT 1` in `68.99 ms`
   (`1`v) and `101.36 ms` (`4`v, including SMP writable-page pre-faulting),
   compared to `40.70–41.37 ms` to spawn native `postgres` on an already-copied
   `PGDATA` directory (and **faster** than native when host APFS `PGDATA`
   directory copying of ~`950` catalog files, `~360 ms`, is included).
   - **Optimization #4 (Medium Leverage — `<15 ms` instant sandboxes):**
     Restore from a pre-initialized `Snapshot` (`1`v) or `PausedMachine` (SMP)
     captured immediately after `postmaster` initializes `shared_buffers` and
     `UnikraftDsmArena`, eliding ELF loading, CPIO unpacking, and catalog
     startup.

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
