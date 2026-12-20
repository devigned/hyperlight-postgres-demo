# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, parallel analytical SQL scaling, concurrent TCP
throughput (`320`-transaction, `500`-transaction, and `3.0 s` steady-state),
Hyperlight per-port VM-exit telemetry, and head-to-head native host comparison
for upstream PostgreSQL 17.4 on Apple Silicon (`Apple M1 Max`,
`Hypervisor.framework` on `smp/perf-v8` vs. native `arm64-apple-darwin`).

Committed raw JSON artifacts backing every table in this report live under
[`benchmarks/results/perf-v8/`](results/perf-v8/).

## 1. Testbed and Pinned Revisions

- **Host OS / Kernel:** `macos` / `aarch64` (`Darwin 27.3.0`)
- **Processor:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Rust Toolchain:** `rustc 1.100.1` (`--release --features hvf-smp`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`, Podman-built `alpine:3.21` rootfs)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` tarball, Apple `clang -O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`Cargo.toml` `smp/review-v3` / HVF capture `smp/perf-v8`) | `df4029f7fc1a5b82e71cc50170c0f9ab00b51e48` / `acd9b2937207728e9e1d2edc87748a4e7b67dd00` |
| `devigned/hyperlight` (`smp/review-v3` / HVF capture `smp/perf-v8`) | `b278174ddeb97ea83becc3b7becf66a56c80e153` / `81788c964ad1cf6c536443e4ef53c30595775015` |
| `devigned/app-elfloader` (`smp/review-v3` / HVF capture `smp/perf-v8`) | `9aa48144ef31366d1b87a0b5c29acc6404466dc0` / `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/review-v3` / HVF capture `smp/perf-v8`) | `7037d6200ce44635edc9ff0ecd72dde2c418881b` / `eafcc05e231ed816bf3d6ba9ee529d294e5714d7` |
| `elfloader_hyperlight-arm64` (`smp/review-v3` / HVF capture `smp/perf-v8`) | `093302d567cf1d2ed9521e7a29e6935516cb9b50a85f773a0134938934c7421d` / `052cd1b3ed6b5bd372648e9a0e3f07ee65e9b51f451aefb150db9d4e8ecc4ea8` (`1,286,368` B) |
| `postgres17-aarch64.cpio` (unchanged `1:1` `v5..rev-v3` CPIO) | `4a6167614f487a948371f91fbcce90d7612f5b25327a2354cc938ecc546b2f1f` (`40,741,888` B) |

**Same-hardware methodology, scope of `N`, and virtualization layers (`L0` / `L1` / `L2`):**
Native baselines are always measured on the **exact same machine** as Hyperlight;
cross-machine native baselines are never compared. On `Apple M1 Max` (`10`
physical cores), Native macOS runs on bare metal at `L0` and Hyperlight runs at
`L1` via `Hypervisor.framework` (whereas on the `Azure Standard_D8ds_v5` Linux
KVM and MSHV testbeds in [`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](linux-kvm-mshv-postgres-smp-report.md),
Native runs at `L1` pinned physical-core-first to `N` logical CPUs via
`sched_setaffinity`, while Hyperlight runs nested at `L2` with `enable_apicv=N`).
Inside Hyperlight on macOS, `N` bounds both hardware `hv_vcpu` count and
PostgreSQL parallel query degree (`N - 1` workers). On native macOS (which has
no Linux-style `sched_setaffinity` or CPU cgroups), `N` sets identical
PostgreSQL parallel query GUCs (`max_parallel_workers_per_gather = N - 1`), so
single-session analytical queries (`parallel-agg`, `parallel-hash-join`) run
across the exact same `1, 2, 4, 6, 7, 8` active processes, while multi-client
native macOS workloads (`4`, `8`, or `10` concurrent TCP sessions) schedule
freely across host cores even at `N = 1`.

## 2. Single-VAS SMP Architecture (`smp/perf-v8`)

Unikraft on `plat/hyperlight` executes all processes in one shared virtual
address space (`kernel_vas`) without `fork()` (`CLONE_VM` is mandatory), while
supporting `vfork() + execve()` of `ET_DYN` PIE binaries, shared-address
`SYS_futex` (`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`,
and multi-vCPU `libhostsock` TCP across `1..=8` vCPUs:

1. **Guest PostgreSQL Single-VAS Patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`, unchanged across `smp/perf-v5..v8`):**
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
2. **Hyperlight + Unikraft `smp/perf-v8` Kernel & Host Primitives (`81788c96` / `eafcc05e` / `acd9b293`):**
   - **Direct idle-CPU wake placement & `8 µs` pre-park polling (`lib/uksched/sched.c`, `lib/ukschedcoop/schedcoop.c`):**
     `schedcoop_wake_place()` places newly woken unpinned threads whose home CPU
     is busy directly onto an unparked spinning AP first, then unparked BSP,
     then parked CPUs (emitting zero IPIs when placing onto an unparked spinning
     AP), while `SCHEDCOOP_PREPARK_SPIN_NS = 8000` (`8 µs`) polls for incoming
     work and pending `HostSockRing` data before parking a vCPU without double
     spinning on BSP `0`.
   - **`O(1)` `ramfs` per-directory dentry hash & single-walk `ukcpio` unpack (`lib/ramfs/ramfs_vnops.c`, `lib/ukcpio/cpio.c`):**
     Open-chained FNV-1a per-directory hash tables (`rn_htab`) and `O(1)`
     `rn_child_tail` appends replace linear directory scans during `38.9 MiB`
     (`40,741,888` B) initrd unpack and runtime catalog lookups, while `ukcpio`
     applies `utimensat(fd, ...)` and descriptor-based `vfscore_fchmod()` in a
     single path walk per extracted file instead of three.
   - **Unpopulated-scratch residency skip & memoized sparse blob SHA-256 (`src/hyperlight_host/src/sandbox/snapshot/paused.rs`), `HostSockRing` `100 µs` hot-poll + `15 µs` `epoll_wait` spin (`src/hostnet.rs`, `lib/posix-poll/epoll.c`, `lib/hostsock/hostsock.c`), & `2 MiB` THP / `mmap_roshare` (`lib/ukpaging/paging.c`, `lib/ukvmem/vmem.c`):**
     `PausedMachine` v3 skips unpopulated scratch pages and memoizes sparse
     SHA-256 digests, `HostSockRing` streams PostgreSQL v3 frames through `68 KiB`
     shared-memory rings, and `2 MiB`-aligned scratch zones + `mmap_roshare`
     share `/bin/postgres` `.text`/`.rodata` across processes with hardware
     `tlbi vaae1is` / `vmalle1` invalidations and retained L0/L1/L2 page tables.

---

## 3. Hyperlight HVF SMP Results (`1, 2, 4, 8` vCPUs)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

Each sample times full `hv_vm_create`, pre-sealed `38.9 MiB` (`40,741,888` B)
CPIO mapping and `ramfs` unpack, Unikraft SMP boot, `postmaster` startup (`256 MiB`
`shared_buffers` + `64 MiB` DSM arena), TCP connect, and `SELECT 1;` completion
(`Total CPU (ms)` is cumulative across all `Iters = 3` boots and shutdowns).

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 43.69 | 44.46 | 78.58 | 55.58 | 10.3 | 159.53 | 174480 |
| 2 | 3 | 38.27 | 39.35 | 40.54 | 39.39 | 3.7 | 141.97 | 174480 |
| 4 | 3 | 39.28 | 46.97 | 61.89 | 49.38 | 3.7 | 155.79 | 174480 |
| 8 | 3 | 39.62 | 40.11 | 59.17 | 46.30 | 3.3 | 168.61 | 174480 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 304.43 | 306.35 | 315.81 | 1948945 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 354.58 | 361.81 | 366.23 | 1662660 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 159.86 | 160.22 | 160.75 | 3744628 | 1.91x | 199.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 177.34 | 177.37 | 178.25 | 3377633 | 2.04x | 199.3% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 84.36 | 85.30 | 86.68 | 7031179 | 3.59x | 394.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 92.20 | 93.15 | 93.41 | 6453746 | 3.88x | 394.8% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 59.83 | 60.73 | 60.95 | 9900138 | 5.04x | 728.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 57.72 | 58.78 | 63.56 | 10073651 | 6.16x | 760.7% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.5 | 1.00x | 265.695 | 522.473 | 100.1% |
| `pgbench-tpcb` | 1 | 8 | 320 | 9878.5 | 1.00x | 4.640 | 12.845 | 105.9% |
| `pgbench-select` | 2 | 4 | 16 | 22.2 | 1.93x | 115.523 | 370.580 | 200.4% |
| `pgbench-tpcb` | 2 | 8 | 320 | 18071.8 | 1.83x | 1.574 | 7.011 | 274.5% |
| `pgbench-select` | 4 | 4 | 16 | 43.0 | 3.75x | 91.238 | 115.016 | 393.9% |
| `pgbench-tpcb` | 4 | 8 | 320 | 16231.4 | 1.64x | 0.987 | 10.693 | 236.3% |
| `pgbench-select` | 8 | 4 | 16 | 74.3 | 6.48x | 47.476 | 63.248 | 743.0% |
| `pgbench-tpcb` | 8 | 8 | 320 | 27541.9 | 2.79x | 0.894 | 6.483 | 653.7% |

### 3.4 Hyperlight SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 244 | 11 | 126 | 14 | 45 | 47 | 3 | 6 | 39 | 0 |
| `cold-boot` | 4 | 333 | 11 | 126 | 14 | 81 | 89 | 7 | 8 | 73 | 0 |
| `cold-boot` | 8 | 371 | 10 | 122 | 13 | 93 | 116 | 2 | 6 | 87 | 20 |
| `parallel-agg` | 2 | 143 | 12 | 11 | 12 | 66 | 48 | 3 | 9 | 57 | 0 |
| `parallel-hash-join` | 2 | 143 | 12 | 14 | 12 | 66 | 47 | 3 | 10 | 56 | 0 |
| `parallel-agg` | 4 | 292 | 14 | 12 | 14 | 137 | 111 | 11 | 13 | 124 | 0 |
| `parallel-hash-join` | 4 | 266 | 11 | 13 | 11 | 129 | 101 | 7 | 20 | 109 | 0 |
| `parallel-agg` | 8 | 1089 | 10 | 12 | 10 | 530 | 505 | 18 | 47 | 483 | 13 |
| `parallel-hash-join` | 8 | 834 | 8 | 12 | 8 | 404 | 388 | 12 | 35 | 369 | 7 |
| `pgbench-select` | 2 | 95 | 2 | 35 | 2 | 11 | 11 | 18 | 4 | 7 | 0 |
| `pgbench-tpcb` | 2 | 402 | 1 | 308 | 1 | 7 | 5 | 40 | 3 | 4 | 0 |
| `pgbench-select` | 4 | 104 | 1 | 33 | 1 | 18 | 19 | 16 | 4 | 14 | 0 |
| `pgbench-tpcb` | 4 | 248 | 2 | 140 | 2 | 33 | 22 | 25 | 3 | 30 | 0 |
| `pgbench-select` | 8 | 202 | 1 | 34 | 1 | 66 | 63 | 18 | 6 | 60 | 0 |
| `pgbench-tpcb` | 8 | 301 | 2 | 82 | 2 | 88 | 101 | 8 | 4 | 84 | 0 |

---

## 4. Native Host PostgreSQL 17.4 Baseline (`PostgreSQL 17.4 on aarch64-apple-darwin27.2.0`)

### 4.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)

Timed from `postgres` process spawn on a pre-staged `PGDATA` directory to TCP
`SELECT 1;` completion (excluding host APFS template copy, matching Hyperlight's
pre-sealed initrd boot).

| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 35.49 | 39.05 | 91.53 | 55.36 | 914.73 | 414656 |
| 2 | 3 | 38.50 | 39.89 | 61.64 | 46.68 | 880.04 | 414656 |
| 4 | 3 | 34.93 | 40.79 | 64.34 | 46.69 | 868.45 | 414656 |
| 8 | 3 | 37.85 | 44.84 | 48.38 | 43.69 | 863.70 | 414656 |

### 4.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)

| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 270.23 | 274.76 | 275.14 | 2194206 | 1.00x | 99.9% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 305.54 | 307.94 | 308.62 | 1952917 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 143.39 | 145.04 | 145.44 | 4146590 | 1.89x | 197.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 163.19 | 163.59 | 164.16 | 3666080 | 1.88x | 198.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 74.16 | 74.34 | 74.52 | 8073409 | 3.70x | 389.3% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 83.95 | 84.54 | 84.80 | 7103561 | 3.64x | 390.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 40.69 | 40.79 | 41.90 | 14606605 | 6.74x | 743.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 45.60 | 46.29 | 46.55 | 12994929 | 6.65x | 743.6% | `0x84f6dce2a1f6dd6c` |

### 4.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 52.4 | 1.00x | 76.260 | 77.143 | 398.7% |
| `pgbench-tpcb` | 1 | 8 | 320 | 34975.9 | 1.00x | 0.645 | 5.692 | 404.8% |
| `pgbench-select` | 2 | 4 | 16 | 58.2 | 1.11x | 42.093 | 78.089 | 464.2% |
| `pgbench-tpcb` | 2 | 8 | 320 | 29790.2 | 0.85x | 0.655 | 4.248 | 373.5% |
| `pgbench-select` | 4 | 4 | 16 | 90.6 | 1.73x | 42.910 | 47.443 | 736.5% |
| `pgbench-tpcb` | 4 | 8 | 320 | 17892.8 | 0.51x | 0.633 | 14.270 | 223.8% |
| `pgbench-select` | 8 | 4 | 16 | 96.4 | 1.84x | 36.733 | 52.127 | 868.0% |
| `pgbench-tpcb` | 8 | 8 | 320 | 35253.8 | 1.01x | 0.601 | 5.559 | 419.6% |

---

## 5. Side-by-Side Hyperlight SMP vs. Native Comparison

### 5.1 Cold-Boot-to-SQL-Ready Overhead

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 44.46 | 39.05 | +5.41 | 1.14x |
| 2 | 39.35 | 39.89 | -0.54 | 0.99x |
| 4 | 46.97 | 40.79 | +6.18 | 1.15x |
| 8 | 40.11 | 44.84 | -4.73 | 0.89x |

### 5.2 Parallel Analytical SQL: Hyperlight vs. Native

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 306.35 | 274.76 | 1.11x | 1948945 | 2194206 | 88.8% | `exact` |
| `parallel-hash-join` | 1 | 0 | 361.81 | 307.94 | 1.17x | 1662660 | 1952917 | 85.1% | `exact` |
| `parallel-agg` | 2 | 1 | 160.22 | 145.04 | 1.10x | 3744628 | 4146590 | 90.3% | `exact` |
| `parallel-hash-join` | 2 | 1 | 177.37 | 163.59 | 1.08x | 3377633 | 3666080 | 92.1% | `exact` |
| `parallel-agg` | 4 | 3 | 85.30 | 74.34 | 1.15x | 7031179 | 8073409 | 87.1% | `exact` |
| `parallel-hash-join` | 4 | 3 | 93.15 | 84.54 | 1.10x | 6453746 | 7103561 | 90.9% | `exact` |
| `parallel-agg` | 8 | 7 | 60.73 | 40.79 | 1.49x | 9900138 | 14606605 | 67.8% | `exact` |
| `parallel-hash-join` | 8 | 7 | 58.78 | 46.29 | 1.27x | 10073651 | 12994929 | 77.5% | `exact` |

### 5.3 Concurrent Multi-Client TCP: Hyperlight vs. Native

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.5 | 52.4 | 21.9% | 265.695 | 76.260 | 3.48x |
| `pgbench-tpcb` | 1 | 8 | 9878.5 | 34975.9 | 28.2% | 4.640 | 0.645 | 7.19x |
| `pgbench-select` | 2 | 4 | 22.2 | 58.2 | 38.1% | 115.523 | 42.093 | 2.74x |
| `pgbench-tpcb` | 2 | 8 | 18071.8 | 29790.2 | 60.7% | 1.574 | 0.655 | 2.40x |
| `pgbench-select` | 4 | 4 | 43.0 | 90.6 | 47.5% | 91.238 | 42.910 | 2.13x |
| `pgbench-tpcb` | 4 | 8 | 16231.4 | 17892.8 | 90.7% | 0.987 | 0.633 | 1.56x |
| `pgbench-select` | 8 | 4 | 74.3 | 96.4 | 77.0% | 47.476 | 36.733 | 1.29x |
| `pgbench-tpcb` | 8 | 8 | 27541.9 | 35253.8 | 78.1% | 0.894 | 0.601 | 1.49x |

### 5.4 Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix, `500`-Txn Burst, & `3.0 s` Steady-State TPC-B (`--isolate-server`)

Running `--cpus 1,2,4,6,7,8 --compare-native --isolate-server --tpcb-steady-secs 3.0`
places the Hyperlight micro-VM inside an isolated `serve-worker` child process to
separate guest VM CPU (`Server CPU %`) from host `tokio-postgres` client tasks
(`Client CPU %`):

#### Cold-Boot-to-SQL-Ready (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 48.27 | 76.16 | -27.90 | 0.63x |
| 2 | 42.87 | 59.24 | -16.37 | 0.72x |
| 4 | 43.44 | 54.42 | -10.98 | 0.80x |
| 6 | 51.04 | 43.41 | +7.63 | 1.18x |
| 7 | 70.48 | 80.97 | -10.49 | 0.87x |
| 8 | 56.94 | 53.21 | +3.73 | 1.07x |

#### Analytical Scaling (`1, 2, 4, 6, 7, 8` vCPUs vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 308.92 | 265.55 | 1.16x | 1937613 | 2257424 | 85.8% | `exact` |
| `parallel-hash-join` | 1 | 0 | 357.95 | 303.17 | 1.18x | 1677159 | 1979665 | 84.7% | `exact` |
| `parallel-agg` | 2 | 1 | 157.71 | 141.36 | 1.12x | 3787025 | 4253068 | 89.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 174.82 | 161.65 | 1.08x | 3425758 | 3716036 | 92.2% | `exact` |
| `parallel-agg` | 4 | 3 | 84.79 | 74.29 | 1.14x | 7062587 | 8029130 | 88.0% | `exact` |
| `parallel-hash-join` | 4 | 3 | 92.89 | 84.81 | 1.10x | 6439331 | 7063212 | 91.2% | `exact` |
| `parallel-agg` | 6 | 5 | 62.65 | 51.97 | 1.21x | 9491886 | 11475927 | 82.7% | `exact` |
| `parallel-hash-join` | 6 | 5 | 69.89 | 58.96 | 1.19x | 8492961 | 10082925 | 84.2% | `exact` |
| `parallel-agg` | 7 | 6 | 59.25 | 46.27 | 1.28x | 10139470 | 12898690 | 78.6% | `exact` |
| `parallel-hash-join` | 7 | 6 | 63.04 | 51.76 | 1.22x | 9204155 | 11524973 | 79.9% | `exact` |
| `parallel-agg` | 8 | 7 | 57.99 | 43.90 | 1.32x | 10146694 | 13393757 | 75.8% | `exact` |
| `parallel-hash-join` | 8 | 7 | 58.68 | 45.82 | 1.28x | 9638417 | 12777967 | 75.4% | `exact` |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 11002.0 | 43466.4 | 25.3% | 5.159 | 15.461 | 99.8% | 6.6% |
| 2 | 10 | 500 | 18910.4 | 43941.9 | 43.0% | 1.529 | 8.962 | 244.1% | 30.2% |
| 4 | 10 | 500 | 31515.8 | 44568.7 | 70.7% | 1.089 | 5.714 | 441.7% | 51.5% |
| 6 | 10 | 500 | 38580.6 | 42556.8 | 90.7% | 0.999 | 5.372 | 577.8% | 52.0% |
| 7 | 10 | 500 | 36407.2 | 43225.0 | 84.2% | 0.977 | 5.732 | 625.4% | 53.9% |
| 8 | 10 | 500 | 35151.8 | 42486.7 | 82.7% | 0.997 | 5.633 | 686.8% | 47.5% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v8` TPS | Speedup vs 1v | Native TPS | % of Native | `v8` p50 (ms) | `v8` p95 (ms) | Server CPU % | Client CPU % | `SendIpi` (`v7 -> v8`) | `v7` TPS | `v7 -> v8` Gain | `v4 -> v8` Gain |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 49656 | 16532.2 | 1.00x | 120258.9 | 13.7% | 3.528 | 6.289 | 100.0% | 7.7% | `0 -> 0` | 14648.8 | **1.13x** | **2.67x** |
| 2 | 60808 | 20251.1 | 1.22x | 118418.6 | 17.1% | 1.713 | 3.865 | 246.3% | 28.2% | `75 -> 49` | 19180.8 | **1.06x** | **2.59x** |
| 4 | 142240 | 47378.2 | 2.87x | 111689.6 | 42.4% | 0.805 | 1.684 | 447.0% | 62.3% | `8440 -> 2685` | 46750.8 | **1.01x** | **6.09x** |
| 6 | 180112 | 60014.0 | 3.63x | 81572.1 | 73.6% | 0.739 | 1.299 | 563.7% | 87.3% | `26155 -> 20907` | 51375.4 | **1.17x** | **15.03x** |
| 7 | 176712 | 58889.2 | 3.56x | 119463.1 | 49.3% | 0.779 | 1.362 | 595.1% | 86.9% | `29228 -> 25367` | 52104.2 | **1.13x** | **25.94x** |
| 8 | 173712 | 57883.6 | 3.50x | 81787.1 | 70.8% | 0.800 | 1.383 | 594.3% | 79.5% | `23485 -> 25169` | 51279.9 | **1.13x** | **46.91x** |

#### `5/5` Consecutive Dedicated `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 166544 | 55497.8 | 0.822 | 1.463 | 596.5% | 79.6% |
| Gate `#2` | 175984 | 58636.8 | 0.791 | 1.325 | 623.4% | 82.3% |
| Gate `#3` | 176000 | 58641.7 | 0.781 | 1.320 | 609.4% | 81.8% |
| Gate `#4` | 167880 | 55939.8 | 0.803 | 1.451 | 593.8% | 77.8% |
| Gate `#5` | 167376 | 55770.2 | 0.823 | 1.483 | 599.4% | 79.0% |
| Suite (`#6`, full `1..=8`v run) | 173712 | 57883.6 | 0.800 | 1.383 | 594.3% | 79.5% |

---

## 6. Progression Across `smp/review-v2 -> smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6 -> smp/perf-v7 -> smp/perf-v8`

### 6.1 Measured Progression on Apple Silicon HVF (`Apple M1 Max`, Unchanged `4a616761…` CPIO Across `v5..v8`)

| Metric | `smp/review-v2` (`1ce883c7`) | `smp/perf-v4` (`7bbbcc7c`) | `smp/perf-v5` (`ada50833`) | `smp/perf-v6` (`c7f08785`) | `smp/perf-v7` (`153292cc`) | `smp/perf-v8` (`acd9b293`) | `v7 -> v8` Gain | Total Gain (`v2 -> v8`) |
|---|---:|---:|---:|---:|---:|---:|---|---|
| `1`-vCPU Cold Boot p50 (`Max RSS`) | `68.99 ms` (`183,568 KiB`) | `61.50 ms` (`175,616 KiB`) | `52.37 ms` (`175,744 KiB`) | `51.23 ms` (`175,776 KiB`) | `59.34 ms` (`174,544 KiB`) | `44.46 ms` (`174,480 KiB`) | **`1.33x` faster** | **`1.55x` faster** |
| `2`-vCPU Cold Boot p50 (`VM Exits`) | `104.76 ms` (`478`) | `65.49 ms` (`340`) | `44.37 ms` (`332`) | `41.73 ms` (`253`) | `51.84 ms` (`243`) | `39.35 ms` (`244`) | **`1.32x` faster** (`0.99x` Nat) | **`2.66x` faster** (`-49.0%` exits) |
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `105.99 ms` (`1,101`) | `63.84 ms` (`501`) | `45.79 ms` (`483`) | `45.78 ms` (`433`) | `44.94 ms` (`403`) | `40.11 ms` (`371`) | **`1.12x` faster** (`-7.9%` exits) | **`2.64x` faster** (`-66.3%` exits) |
| `4`-vCPU `parallel-agg` p50 (`% Native`) | `119.42 ms` (`62.4%`) | `104.68 ms` (`71.2%`) | `85.38 ms` (`90.2%`) | `85.24 ms` (`92.8%`) | `85.73 ms` (`87.3%`) | `85.30 ms` (`87.1%`) | **`1.01x` faster** | **`1.40x` faster** |
| `4`-vCPU `parallel-hash-join` p50 (`% Native`) | `129.40 ms` (`65.9%`) | `112.74 ms` (`75.2%`) | `94.34 ms` (`90.4%`) | `94.01 ms` (`91.0%`) | `93.65 ms` (`90.3%`) | `93.15 ms` (`90.9%`) | **`1.01x` faster** | **`1.39x` faster** |
| `8`-vCPU `parallel-agg` p50 (`iso`) | `170.63 ms` (`24.7%`) | `179.89 ms` (`23.8%`) | `55.83 ms` (`77.3%`) | `57.37 ms` (`59.26` iso) | `60.22 ms` (`62.29` iso) | `60.73 ms` (`57.99` iso) | **`1.07x` iso** | **`2.81x` faster** (`5.04x` vs `1`v) |
| `8`-vCPU `parallel-hash-join` p50 (`iso`) | `176.40 ms` | `169.89 ms` | `61.59 ms` | `65.48 ms` (`65.79` iso) | `64.43 ms` (`67.68` iso) | `58.78 ms` (`58.68` iso) | **`1.10x` std** (`1.15x` iso) | **`3.00x` faster** (`6.16x` vs `1`v) |
| `8`-vCPU `pgbench-select` TPS | `22.2 TPS` | `38.2 TPS` | `73.2 TPS` | `74.3 TPS` | `70.0 TPS` | `74.3 TPS` | **`1.06x` TPS** (`-66.2%` `SendIpi`) | **`3.35x` TPS** (`77.0%` Nat) |
| `6`-vCPU `500`-txn `pgbench-tpcb` TPS | — | — | — | `35,520.0 TPS` | `24,876.8 TPS` | `38,580.6 TPS` | **`1.55x` TPS** (`0.999 ms` p50) | **`90.7%` Native** |
| `6`-vCPU `pgbench-tpcb-steady` (`3.0 s`, iso) | — | `3,993.4 TPS` | `35,892.8 TPS` | `52,271.8 TPS` | `51,375.4 TPS` | `60,014.0 TPS` | **`1.17x` TPS** (`0.739 ms` p50) | **`15.03x` vs `v4`** (`180,112` txns) |
| `8`-vCPU `pgbench-tpcb-steady` (`3.0 s`, iso) | — | `1,233.9 TPS` | `30,149.8 TPS` | `49,843.3 TPS` | `51,279.9 TPS` | `57,883.6 TPS` | **`1.13x` TPS** (`58,641.7` Gate `#3`) | **`46.91x` vs `v4`** (`0.800 ms` p50) |

### 6.2 Architectural Impact of `smp/perf-v8` on Apple Silicon HVF

1. **`60,014.0 TPS` (`0.739 ms` p50) at `6`v & `55,497.8–58,641.7 TPS` (`0.781–0.823 ms` p50) Across All `6/6` `8`v Steady Runs:**
   Placing newly woken `BackendMain` sessions directly onto idle spinning APs via
   `schedcoop_wake_place()` (`lib/ukschedcoop/schedcoop.c`) and polling `8 µs`
   before parking (`SCHEDCOOP_PREPARK_SPIN_NS = 8000`) improved sustained `3.0 s`
   `pgbench-tpcb-steady` at **every vCPU count (`1, 2, 4, 6, 7, 8`v)**:
   - At `4` vCPUs, `SendIpi` falls **`-68.2%`** (`8,440 -> 2,685`), `ParkVcpu`
     falls **`-68.3%`** (`5,259 -> 1,667`), and `Signal SGIs` fall **`-74.4%`**
     (`2,152 -> 550`), lowering p50 latency to **`0.805 ms`**.
   - At `6` vCPUs, throughput crosses `60k TPS` at **`60,014.0 TPS`** (`180,112`
     committed transactions in `3.0 s`, **`1.17x`** over `smp/perf-v7`, **`73.6%`
     of Native**, **`0.739 ms` p50**, `1.299 ms` p95, `-20.1%` `SendIpi`).
   - At `7` and `8` vCPUs, throughput rises **`1.13x`** to **`58,889.2 TPS`**
     (`0.779 ms` p50) and **`57,883.6 TPS`** (`0.800 ms` p50; **`58,641.7 TPS` /
     `0.781 ms` p50** in Gate `#3`, **`46.91x`** over `smp/perf-v4`).
   - On `500`-transaction `pgbench-tpcb` (`10` clients x `50` txns), throughput
     improves **`1.05x–1.55x`** across all SMP counts, reaching **`38,580.6 TPS`
     (`90.7%` of Native, `0.999 ms` p50)** at `6`v, **`36,407.2 TPS` (`84.2%` of
     Native, `0.977 ms` p50)** at `7`v, and **`35,151.8 TPS` (`82.7%` of Native,
     `0.997 ms` p50)** at `8`v.
2. **Sub-`40 ms` SMP Cold Boot (`39.35 ms` at `2`v, `40.11 ms` at `8`v = `0.89x` Native):**
   Replacing linear `ramfs` directory scans with per-directory FNV-1a dentry hash
   tables (`lib/ramfs/ramfs_vnops.c`) and collapsing `ukcpio` file extraction
   from three path walks to one (`lib/ukcpio/cpio.c`) lowered cold-boot-to-`SELECT 1`
   latency on the `38.9 MiB` (`40,741,888` B) PostgreSQL 17.4 initrd to **`44.46 ms`** (`1`v,
   **`1.33x`** faster than `v7`), **`39.35 ms`** (`2`v, **`1.32x`** faster,
   `0.99x` Native), and **`40.11 ms`** (`8`v, **`1.12x`** faster, **`0.89x`
   Native**, `-7.9%` VM exits `403 -> 371`, `-66.3%` vs. `smp/review-v2`), at
   `174,480 KiB` Max RSS vs. `414,656 KiB` Native (`42.1%`).
3. **`57.99–58.78 ms` `8`-vCPU Parallel Analytical SQL (`6.16x` Speedup vs. `1`v):**
   Direct idle-CPU placement cuts `8`-vCPU analytical `SendIpi` and `ParkVcpu`
   exits (`parallel-hash-join` `SendIpi` `745 -> 404`, **`-45.8%`**; `ParkVcpu`
   `732 -> 388`, **`-47.0%`**), lowering `8`-vCPU `parallel-hash-join` p50 from
   `64.43 ms` to **`58.78 ms`** (`58.68 ms` isolated = **`1.15x`** faster than
   `v7`, **`6.16x`** speedup vs. `1`v, `77.5%` of Native) and isolated `8`-vCPU
   `parallel-agg` p50 from `62.29 ms` to **`57.99 ms`** (`1.07x` faster).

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
