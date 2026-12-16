# macOS Apple Silicon HVF — PostgreSQL 17 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput, and Hyperlight per-port VM-exit telemetry for upstream PostgreSQL
17.4 running inside a multi-vCPU Unikraft unikernel on Apple Silicon
`Hypervisor.framework` (`HVF`).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.2.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Compiler:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Guest Database:** `PostgreSQL 17.4` (`aarch64-unknown-linux-musl`, `ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`)
- **Guest Memory:** `768 MiB` (`shared_buffers = 256MB`, `UnikraftDsmArena = 64MB`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` | `1ce883c7b8cc18dfac9bf0e8142e50d4ed99ca87` |
| `devigned/hyperlight` | `f4bcb607e5a6f6f16146c721b1b7d36f2e339919` |
| `devigned/unikraft` (`smp/review-v1`) | `e027c84c` |
| `elfloader_hyperlight-arm64` | `f208243cadcf74dd433ea9f495fedd593bdb18c69035522c153a45bc7acd77dd` (`1,183,768` B) |
| `postgres17-aarch64.cpio` | `881d80031cfe697ec2e8af0ac15f8e2b82f1de755ee0ebf3e91452bef28642b7` (`40,741,888` B) |

## 2. Single-VAS SMP Architecture

Unikraft on `plat/hyperlight` runs all processes inside one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, cross-process
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and `hostsock` TCP across `1..=8` vCPUs. Five mechanisms adapt upstream
PostgreSQL 17.4 to this execution model (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`):

1. **`EXEC_BACKEND` via `vfork() + execv()` (`launch_backend.c`):** `postmaster`
   writes `BackendParameters` before calling `vfork()`, then executes
   `execv(postgres_exec_path, argv)` (or `_exit(1)`) without touching parent
   heap or globals.
2. **Direct Single-VAS Shared Memory (`sysv_shmem.c`):** `postmaster` allocates
   the main shared-memory segment via anonymous `mmap(MAP_SHARED | MAP_ANONYMOUS)`
   and records `UsedShmemSegAddr`. Because `postmaster` outlives all children
   in `kernel_vas`, `PGSharedMemoryReAttach` validates `PGShmemMagic` in place
   with zero syscalls, and `PGSharedMemoryDetach` clears the child pointer
   without `munmap`.
3. **Postmaster-Owned DSM Arena (`dsm_impl.c`):** Unikraft SMP refuses shared
   file VMAs (`-ENODEV`) and tears down child-owned VMAs (`mmap_owner`) on
   process exit. `postmaster` pre-reserves a `64 MiB` anonymous `mmap` arena
   managed by a spinlock-guarded `16 KiB` page bitmap (`UnikraftDsmArena`),
   satisfying `DSM_OP_CREATE`, `DSM_OP_ATTACH`, `DSM_OP_DETACH`, and
   `DSM_OP_DESTROY` in memory with zero `mmap`/`munmap` syscalls or TLB
   shootdowns.
4. **Cooperative Scheduler and Latch Signal Integration (`miscadmin.h`, `latch.c`, `execParallel.c`, `parallel.c`):**
   Unikraft's `ukschedcoop` is non-preemptive, and signals sent from an AP while
   a CPU 0 thread is in userspace (`sys_nr == 0`) are delivered on syscall exit
   rather than `epoll_wait()` entry. `CHECK_FOR_INTERRUPTS()` calls
   `sched_yield()` (`svc #0` in EL1, zero VM exits) every `1,024` ticks when
   `InterruptHoldoffCount == 0 && CritSectionCount == 0`, `WaitEventSetWaitBlock()`
   flushes queued signals via `sigpending()` and bounds each `epoll_wait()`
   slice to `10 ms`, and `ExecParallelCreateReaders()` waits for launched
   workers to attach (`5 ms` bounded latch retry) so the leader does not drain
   `ParallelBlockTableScan` on CPU 0 before APs steal the workers.
5. **Worker Launch Amortization and BSP Socket Pinning:** Under SMP, Unikraft's
   `do_mmap_private_copy()` copies the `postgres` PIE segments (~`17 ms` per
   worker) during each `execve()`, yielding parallel query latency
   $T(N) \approx c \cdot (N - 1) + T(1)/N$. Asynchronous socket sends
   (`hl_hcall_async_int("net_send_async")` in `hostsock`) set `UK_THREADF_PINNED`
   on TCP-writing `BackendMain` sessions, keeping wire-protocol frontends on
   vCPU 0 while unpinned `ParallelWorkerMain` workers execute across APs `1..7`
   with zero `VirtqNotify` host calls.

## 3. Measured Results

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample measures full VM creation (`hv_vm_create`), pre-sealed `40.7 MiB`
CPIO mapping, Unikraft SMP boot, `postmaster` initialization (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), loopback TCP `connect()`, and PostgreSQL
v3 `SELECT 1;` completion (`Total CPU (ms)` is cumulative host user+sys CPU
across all `Iters = 3` cold boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 70.36 | 71.67 | 72.90 | 71.64 | 21.0 | 249.54 | 183552 |
| 2 | 3 | 104.56 | 106.08 | 107.72 | 106.12 | 18.3 | 443.23 | 192960 |
| 4 | 3 | 113.32 | 114.61 | 114.68 | 114.20 | 11.3 | 533.04 | 201280 |
| 8 | 3 | 111.97 | 115.20 | 116.02 | 114.40 | 15.0 | 522.38 | 201280 |

### 3.2 Parallel Analytical SQL Scaling (`600,000` Rows)

- `parallel-agg`: `Finalize GroupAggregate` -> `Gather` -> `Partial HashAggregate` -> `Parallel Seq Scan` over `600,000` cached rows (`bench_events`).
- `parallel-hash-join`: `Finalize GroupAggregate` -> `Gather` -> `Parallel Hash Join` (`bench_events` $\bowtie$ `2,048`-row `bench_dims`).
- Every vCPU configuration produces the identical 64-bit result digest (`0x8b52ed594e44de67` and `0x84f6dce2a1f6dd6c`) with **zero `VirtqNotify` exits** during query execution. At `4` vCPUs (`3` workers), p50 query latency drops by **`2.60x`** (`parallel-agg`, `120.82 ms`, `4.94M rows/s`) and **`2.71x`** (`parallel-hash-join`, `134.86 ms`, `4.46M rows/s`); at `8` vCPUs (`7` workers, `645.5–654.9%` host CPU), per-query `EXEC_BACKEND` `vfork + execve` (`7` worker spawns) dominates the ~`45 ms` 8-way scan phase.

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 312.59 | 313.85 | 321.72 | 1903437 | 1.00x | 99.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 363.60 | 365.29 | 367.65 | 1641724 | 1.00x | 99.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 168.61 | 169.73 | 173.82 | 3521045 | 1.85x | 195.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 186.34 | 187.78 | 188.84 | 3197750 | 1.95x | 195.4% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 119.17 | 120.82 | 123.80 | 4940416 | 2.60x | 358.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 133.63 | 134.86 | 135.24 | 4461507 | 2.71x | 360.3% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 158.93 | 168.11 | 172.06 | 3583113 | 1.87x | 645.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 169.99 | 183.63 | 196.18 | 3286226 | 1.99x | 654.9% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

- `pgbench-select`: `4` concurrent `tokio-postgres` TCP clients querying disjoint `120,000`-row shards with parallel worker dispatch (`2.37x` aggregate TPS at `4` vCPUs, `27.0` vs `11.4 TPS`; p50 latency drops from `350.70 ms` at `1`v to `148.79 ms` at `4`v, `2.36x` faster, `343.4%` host CPU at `4`v and `415.8%` at `8`v).
- `pgbench-tpcb`: `8` concurrent `tokio-postgres` TCP clients executing pipelined 4-table TPC-B read-write transactions (`UPDATE pgbench_accounts`, `UPDATE pgbench_tellers`, `UPDATE pgbench_branches`, `INSERT INTO pgbench_history`) with verified MVCC balance conservation (`2,615.0–3,845.4 TPS`). Because each `pq_flush()` calls `net_send_async` (`UK_THREADF_PINNED` on vCPU 0), short non-parallel OLTP roundtrips serialize on vCPU 0 while incurring cross-vCPU `SendIpi`/`ParkVcpu` transitions when idle APs are enabled.

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.4 | 1.00x | 350.701 | 353.657 | 99.7% |
| `pgbench-tpcb` | 1 | 8 | 320 | 3845.4 | 1.00x | 8.152 | 33.736 | 107.1% |
| `pgbench-select` | 2 | 4 | 16 | 17.5 | 1.53x | 227.826 | 231.192 | 192.6% |
| `pgbench-tpcb` | 2 | 8 | 320 | 2615.0 | 0.68x | 10.480 | 49.587 | 119.9% |
| `pgbench-select` | 4 | 4 | 16 | 27.0 | 2.37x | 148.791 | 150.757 | 343.4% |
| `pgbench-tpcb` | 4 | 8 | 320 | 3175.3 | 0.83x | 8.227 | 49.763 | 173.8% |
| `pgbench-select` | 8 | 4 | 16 | 21.5 | 1.88x | 164.521 | 220.769 | 415.8% |
| `pgbench-tpcb` | 8 | 8 | 320 | 2803.9 | 0.73x | 8.665 | 48.211 | 423.7% |

### 3.4 Hyperlight HVF SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 478 | 0 | 64 | 83 | 100 | 115 | 10 | 97 | 3 | 0 |
| `cold-boot` | 4 | 781 | 0 | 80 | 57 | 194 | 225 | 14 | 183 | 11 | 10 |
| `cold-boot` | 8 | 1103 | 0 | 64 | 68 | 288 | 343 | 30 | 276 | 12 | 191 |
| `parallel-agg` | 2 | 300 | 0 | 0 | 67 | 76 | 75 | 6 | 72 | 4 | 0 |
| `parallel-hash-join` | 2 | 254 | 0 | 0 | 68 | 60 | 63 | 3 | 58 | 2 | 13 |
| `parallel-agg` | 4 | 535 | 0 | 0 | 71 | 157 | 156 | 7 | 137 | 20 | 106 |
| `parallel-hash-join` | 4 | 568 | 0 | 0 | 63 | 171 | 163 | 19 | 146 | 25 | 80 |
| `parallel-agg` | 8 | 1835 | 0 | 0 | 58 | 571 | 628 | 22 | 547 | 24 | 221 |
| `parallel-hash-join` | 8 | 1783 | 0 | 0 | 59 | 553 | 611 | 18 | 533 | 20 | 234 |
| `pgbench-select` | 2 | 145 | 0 | 0 | 27 | 37 | 43 | 3 | 35 | 2 | 2 |
| `pgbench-tpcb` | 2 | 504 | 0 | 51 | 102 | 113 | 127 | 10 | 101 | 12 | 0 |
| `pgbench-select` | 4 | 448 | 0 | 0 | 25 | 139 | 156 | 10 | 115 | 24 | 28 |
| `pgbench-tpcb` | 4 | 1219 | 0 | 93 | 94 | 324 | 345 | 39 | 305 | 19 | 0 |
| `pgbench-select` | 8 | 1268 | 0 | 9 | 26 | 355 | 517 | 16 | 338 | 17 | 62 |
| `pgbench-tpcb` | 8 | 1639 | 0 | 239 | 98 | 418 | 439 | 20 | 414 | 4 | 378 |

## 4. Reproducing

```sh
./scripts/build-postgres-initrd.sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --cpus 1,2,4,8 \
  --output-json .build/macos-hvf-postgres-smp.json \
  --output-md benchmarks/macos-hvf-postgres-smp-report.md
```
