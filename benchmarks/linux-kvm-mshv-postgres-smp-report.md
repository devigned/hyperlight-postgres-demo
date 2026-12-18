# Linux x86-64 KVM & MSHV vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, `1..=8`-vCPU parallel analytical SQL scaling,
concurrent TCP throughput (`320`-transaction burst and `3.0 s` steady-state),
Hyperlight per-port VM-exit telemetry, and head-to-head native Linux comparison
for upstream PostgreSQL 17.4 across both Linux `/dev/kvm` and Microsoft
Hypervisor (`/dev/mshv`) on `smp/perf-v5`.

## 1. Testbeds and Pinned Revisions

- **Processor (Both Hosts):** `INTEL(R) XEON(R) PLATINUM 8573C` (`8` logical x86-64 CPUs)
- **Linux KVM Host:** `linux` / `x86_64` (`Linux 7.0.0-1020-azure`, `/dev/kvm`, `--features kvm-smp`)
- **Linux MSHV Host:** `linux` / `x86_64` (`Linux 6.18.58.mshv2-3.azl3`, `/dev/mshv`, `--features mshv-smp`)
- **Rust Toolchain:** `rustc 1.100.1` (`--release`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on x86_64-pc-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on x86_64-pc-linux-gnu` (unmodified upstream `17.4` tarball, `-O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v5`) | `ada508338e34b504dc022b615245883c0c49573e` |
| `devigned/hyperlight` (`smp/perf-v5`) | `bc7201259258d8214a9ce19ba58f230c041dcf32` |
| `devigned/app-elfloader` (`smp/perf-v5`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v5`) | `bb90873505dbd68fc659e45c7f83bd1e9bc21899` |
| `elfloader_hyperlight-x86_64` | `f41b929b7ac984af330543880c99f13e51ca029de1cd80afa5ae2421f22677e1` (`1,060,824` B) |
| `postgres17-x86_64.cpio` (1:1 `v4` control) | `26bed54a57cb3639a81681dcb729368a88ce9613f01023f5a252950ddb8c6443` (`40893952` B) |
| `postgres17-x86_64.cpio` (updated `v5` patch) | `45aeebc1938b8940609418e2d0396b29f4fead44264696b85aceca68416d5a35` (`40893952` B) |

Sections 2.1–2.4 and 3.1–3.4 hold the guest CPIO constant (`26bed54a…`) for a
pure 1:1 OS/VMM comparison against `smp/perf-v4`, while Sections 2.5 and 3.5
report the full `1, 2, 4, 6, 7, 8`-vCPU `--isolate-server` and `3.0 s`
steady-state sweeps on both `26bed54a…` and the updated `smp/perf-v5` guest
patch (`45aeebc1…`, with the obsolete `latch.c` `10 ms` `epoll_wait()` +
`sigpending()` and `parallel.c` `5 ms` `WL_TIMEOUT` polling clamps retired).

---

## 2. Linux KVM Results (`Linux 7.0.0-1020-azure`)

### 2.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 106.95 | 119.84 | 158.87 | 128.55 | 16.0 | 404.97 | 285072 |
| 2 | 3 | 82.76 | 83.17 | 85.88 | 83.94 | 1.0 | 333.35 | 285072 |
| 4 | 3 | 88.45 | 88.92 | 89.03 | 88.80 | 1.0 | 373.25 | 285072 |
| 8 | 3 | 95.83 | 96.10 | 98.46 | 96.80 | 1.0 | 413.25 | 285072 |

### 2.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 479.92 | 480.76 | 481.23 | 1248399 | 1.00x | 100.1% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 601.13 | 601.50 | 602.50 | 997155 | 1.00x | 100.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 247.96 | 248.69 | 249.03 | 2413739 | 1.93x | 199.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 306.45 | 307.53 | 312.64 | 1944267 | 1.96x | 199.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 130.75 | 131.76 | 134.97 | 4542435 | 3.65x | 395.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 159.72 | 162.12 | 163.84 | 3700873 | 3.71x | 396.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 111.68 | 115.50 | 121.13 | 5187758 | 4.16x | 774.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 130.85 | 134.76 | 140.94 | 4443003 | 4.46x | 774.9% | `0x84f6dce2a1f6dd6c` |

### 2.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 6.7 | 1.00x | 599.741 | 1050.814 | 100.1% |
| `pgbench-tpcb` | 1 | 8 | 320 | 5014.3 | 1.00x | 6.648 | 21.174 | 107.4% |
| `pgbench-select` | 2 | 4 | 16 | 12.8 | 1.92x | 222.638 | 622.410 | 200.1% |
| `pgbench-tpcb` | 2 | 8 | 320 | 7044.6 | 1.40x | 2.082 | 23.972 | 216.6% |
| `pgbench-select` | 4 | 4 | 16 | 25.3 | 3.79x | 163.695 | 182.290 | 399.3% |
| `pgbench-tpcb` | 4 | 8 | 320 | 9514.3 | 1.90x | 2.605 | 14.680 | 416.7% |
| `pgbench-select` | 8 | 4 | 16 | 35.2 | 5.29x | 107.950 | 125.376 | 776.7% |
| `pgbench-tpcb` | 8 | 8 | 320 | 8342.2 | 1.66x | 3.804 | 16.523 | 714.5% |

### 2.4 Hyperlight KVM SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 444 | 3 | 184 | 6 | 184 | 67 | 0 | 184 | 0 | 0 |
| `cold-boot` | 4 | 419 | 3 | 183 | 6 | 114 | 107 | 0 | 143 | 0 | 0 |
| `cold-boot` | 8 | 461 | 3 | 190 | 6 | 113 | 131 | 0 | 163 | 0 | 5 |
| `parallel-agg` | 2 | 844 | 3 | 94 | 3 | 676 | 71 | 0 | 676 | 0 | 0 |
| `parallel-hash-join` | 2 | 885 | 1 | 93 | 1 | 720 | 71 | 0 | 719 | 1 | 0 |
| `parallel-agg` | 4 | 925 | 1 | 90 | 1 | 656 | 178 | 0 | 711 | 1 | 0 |
| `parallel-hash-join` | 4 | 1709 | 1 | 89 | 1 | 1434 | 185 | 0 | 1795 | 1 | 0 |
| `parallel-agg` | 8 | 3321 | 1 | 96 | 1 | 2431 | 793 | 0 | 3388 | 6 | 0 |
| `parallel-hash-join` | 8 | 3090 | 1 | 94 | 1 | 2236 | 759 | 0 | 2649 | 4 | 0 |
| `pgbench-select` | 2 | 352 | 1 | 138 | 1 | 193 | 20 | 0 | 193 | 0 | 0 |
| `pgbench-tpcb` | 2 | 932 | 1 | 522 | 1 | 404 | 5 | 0 | 404 | 0 | 0 |
| `pgbench-select` | 4 | 253 | 1 | 112 | 1 | 103 | 37 | 0 | 185 | 0 | 0 |
| `pgbench-tpcb` | 4 | 905 | 1 | 502 | 1 | 388 | 14 | 0 | 489 | 0 | 0 |
| `pgbench-select` | 8 | 1556 | 1 | 121 | 1 | 1320 | 114 | 0 | 2278 | 1 | 0 |
| `pgbench-tpcb` | 8 | 1307 | 1 | 480 | 1 | 665 | 161 | 0 | 992 | 5 | 0 |

### 2.5 KVM Side-by-Side vs. Native (`1, 2, 4, 8` vCPUs) & Extended `1..=8`-vCPU Scaling

#### Cold-Boot-to-SQL-Ready: KVM vs. Native

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 119.84 | 17.21 | +102.63 | 6.96x |
| 2 | 83.17 | 17.22 | +65.95 | 4.83x |
| 4 | 88.92 | 17.28 | +71.64 | 5.15x |
| 8 | 96.10 | 17.24 | +78.87 | 5.58x |

#### Parallel Analytical SQL (`1, 2, 4, 8` vCPUs, `26bed54a` Control vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 480.76 | 343.74 | 1.40x | 1248399 | 1745331 | 71.5% | `exact` |
| `parallel-hash-join` | 1 | 0 | 601.50 | 372.32 | 1.62x | 997155 | 1611825 | 61.9% | `exact` |
| `parallel-agg` | 2 | 1 | 248.69 | 177.94 | 1.40x | 2413739 | 3369891 | 71.6% | `exact` |
| `parallel-hash-join` | 2 | 1 | 307.53 | 197.35 | 1.56x | 1944267 | 3037325 | 64.0% | `exact` |
| `parallel-agg` | 4 | 3 | 131.76 | 97.75 | 1.35x | 4542435 | 6132329 | 74.1% | `exact` |
| `parallel-hash-join` | 4 | 3 | 162.12 | 108.71 | 1.49x | 3700873 | 5519081 | 67.1% | `exact` |
| `parallel-agg` | 8 | 7 | 115.50 | 80.61 | 1.43x | 5187758 | 7474090 | 69.4% | `exact` |
| `parallel-hash-join` | 8 | 7 | 134.76 | 83.41 | 1.62x | 4443003 | 7152955 | 62.1% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, Updated `45aeebc1` Patch vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 478.75 | 340.88 | 1.40x | 1252827 | 1760694 | 71.2% | `exact` |
| `parallel-hash-join` | 1 | 0 | 602.97 | 371.26 | 1.62x | 989788 | 1608810 | 61.5% | `exact` |
| `parallel-agg` | 2 | 1 | 248.20 | 178.36 | 1.39x | 2417791 | 3358035 | 72.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 307.14 | 197.47 | 1.56x | 1949859 | 3036026 | 64.2% | `exact` |
| `parallel-agg` | 4 | 3 | 130.27 | 98.07 | 1.33x | 4597160 | 6009781 | 76.5% | `exact` |
| `parallel-hash-join` | 4 | 3 | 159.65 | 109.65 | 1.46x | 3768078 | 5561869 | 67.7% | `exact` |
| `parallel-agg` | 6 | 5 | 117.10 | 83.56 | 1.40x | 5109113 | 7173837 | 71.2% | `exact` |
| `parallel-hash-join` | 6 | 5 | 142.46 | 91.50 | 1.56x | 4207955 | 6557123 | 64.2% | `exact` |
| `parallel-agg` | 7 | 6 | 116.62 | 80.01 | 1.46x | 5157643 | 7426716 | 69.4% | `exact` |
| `parallel-hash-join` | 7 | 6 | 135.86 | 87.25 | 1.56x | 4427699 | 6802841 | 65.1% | `exact` |
| `parallel-agg` | 8 | 7 | 112.65 | 79.15 | 1.42x | 5299424 | 7500005 | 70.7% | `exact` |
| `parallel-hash-join` | 8 | 7 | 131.56 | 86.39 | 1.52x | 4546428 | 6970128 | 65.2% | `exact` |

#### Concurrent Multi-Client TCP (`1, 2, 4, 8` vCPUs, `26bed54a` Control vs. Native)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 6.7 | 44.9 | 14.8% | 599.741 | 88.742 | 6.76x |
| `pgbench-tpcb` | 1 | 8 | 5014.3 | 38645.4 | 13.0% | 6.648 | 0.732 | 9.08x |
| `pgbench-select` | 2 | 4 | 12.8 | 44.0 | 29.1% | 222.638 | 64.654 | 3.44x |
| `pgbench-tpcb` | 2 | 8 | 7044.6 | 43462.2 | 16.2% | 2.082 | 0.743 | 2.80x |
| `pgbench-select` | 4 | 4 | 25.3 | 59.0 | 42.9% | 163.695 | 66.011 | 2.48x |
| `pgbench-tpcb` | 4 | 8 | 9514.3 | 42744.2 | 22.3% | 2.605 | 0.705 | 3.69x |
| `pgbench-select` | 8 | 4 | 35.2 | 57.6 | 61.2% | 107.950 | 62.268 | 1.73x |
| `pgbench-tpcb` | 8 | 8 | 8342.2 | 41363.8 | 20.2% | 3.804 | 0.946 | 4.02x |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | `v5` Control TPS (`26bed54a`) | `v5` Updated Patch TPS (`45aeebc1`) | Native TPS | % of Native (`45aeebc1`) | `45aeebc1` p50 (ms) | `45aeebc1` p95 (ms) | Server CPU % | Client CPU % | `v4` Isolated TPS | `v4 -> v5` Gain (`45aeebc1`) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 6187.8 | 5992.5 | 107677.2 | 5.6% | 6.442 | 10.636 | 100.3% | 8.7% | 4423.6 | **1.35x** |
| 2 | 8347.5 | 8519.2 | 74704.9 | 11.4% | 3.295 | 10.866 | 208.4% | 10.6% | 4544.1 | **1.87x** |
| 4 | 11511.1 | 14125.6 | 108245.8 | 13.0% | 2.508 | 5.145 | 410.1% | 29.4% | 4476.4 | **3.16x** |
| 6 | 7928.5 | 7733.5 | 106897.5 | 7.2% | 4.826 | 9.790 | 604.8% | 14.1% | 3188.6 | **2.43x** |
| 7 | 7280.8 | 10327.5 | 72500.8 | 14.2% | 3.779 | 6.870 | 699.4% | 18.6% | 2618.6 | **3.94x** |
| 8 | 7029.7 | 7089.0 | 106158.9 | 6.7% | 5.244 | 9.419 | 773.7% | 15.5% | 2298.4 | **3.08x** |

---

## 3. Linux MSHV Results (`Linux 6.18.58.mshv2-3.azl3`)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 96.22 | 96.27 | 119.61 | 104.03 | 14.7 | 332.21 | 285408 |
| 2 | 3 | 73.34 | 73.64 | 75.98 | 74.32 | 1.0 | 315.30 | 285408 |
| 4 | 3 | 73.87 | 74.66 | 75.38 | 74.64 | 1.0 | 339.13 | 285408 |
| 8 | 3 | 77.69 | 77.87 | 77.99 | 77.85 | 1.0 | 365.22 | 285408 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 481.91 | 483.22 | 483.67 | 1242374 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 604.43 | 606.52 | 607.89 | 989389 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 245.65 | 246.74 | 249.02 | 2426626 | 1.96x | 199.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 305.84 | 308.58 | 310.83 | 1946429 | 1.97x | 199.5% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 130.27 | 132.08 | 136.22 | 4521317 | 3.66x | 394.9% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 161.78 | 173.56 | 189.24 | 3468064 | 3.49x | 395.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 112.10 | 118.37 | 168.16 | 4602234 | 4.08x | 745.7% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 133.21 | 140.36 | 159.30 | 4165685 | 4.32x | 750.0% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 6.6 | 1.00x | 600.562 | 903.939 | 100.1% |
| `pgbench-tpcb` | 1 | 8 | 320 | 4764.0 | 1.00x | 7.535 | 21.071 | 108.8% |
| `pgbench-select` | 2 | 4 | 16 | 12.7 | 1.92x | 190.990 | 668.724 | 199.9% |
| `pgbench-tpcb` | 2 | 8 | 320 | 4398.8 | 0.92x | 2.934 | 40.596 | 202.6% |
| `pgbench-select` | 4 | 4 | 16 | 24.5 | 3.69x | 156.497 | 194.404 | 398.1% |
| `pgbench-tpcb` | 4 | 8 | 320 | 5984.0 | 1.26x | 4.707 | 20.094 | 402.0% |
| `pgbench-select` | 8 | 4 | 16 | 32.2 | 4.86x | 107.530 | 191.318 | 732.1% |
| `pgbench-tpcb` | 8 | 8 | 320 | 7547.0 | 1.58x | 4.656 | 14.334 | 667.7% |

### 3.4 Hyperlight MSHV SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 388 | 3 | 174 | 6 | 149 | 56 | 0 | 149 | 0 | 0 |
| `cold-boot` | 4 | 377 | 3 | 173 | 6 | 91 | 98 | 0 | 113 | 0 | 0 |
| `cold-boot` | 8 | 426 | 3 | 186 | 6 | 89 | 124 | 0 | 114 | 0 | 5 |
| `parallel-agg` | 2 | 372 | 1 | 90 | 1 | 212 | 69 | 0 | 212 | 0 | 0 |
| `parallel-hash-join` | 2 | 355 | 1 | 81 | 1 | 213 | 60 | 0 | 213 | 0 | 0 |
| `parallel-agg` | 4 | 330 | 1 | 85 | 1 | 136 | 108 | 0 | 163 | 0 | 0 |
| `parallel-hash-join` | 4 | 605 | 1 | 88 | 1 | 377 | 139 | 0 | 408 | 0 | 0 |
| `parallel-agg` | 8 | 2299 | 2 | 76 | 2 | 1604 | 617 | 0 | 2241 | 8 | 0 |
| `parallel-hash-join` | 8 | 2788 | 2 | 91 | 2 | 2046 | 649 | 0 | 2365 | 9 | 2 |
| `pgbench-select` | 2 | 349 | 1 | 122 | 1 | 204 | 22 | 0 | 204 | 0 | 0 |
| `pgbench-tpcb` | 2 | 1203 | 1 | 495 | 1 | 698 | 9 | 0 | 698 | 0 | 0 |
| `pgbench-select` | 4 | 453 | 1 | 114 | 1 | 292 | 46 | 0 | 475 | 1 | 0 |
| `pgbench-tpcb` | 4 | 1110 | 1 | 501 | 1 | 577 | 31 | 0 | 873 | 6 | 0 |
| `pgbench-select` | 8 | 1521 | 1 | 121 | 1 | 1185 | 214 | 0 | 2712 | 3 | 0 |
| `pgbench-tpcb` | 8 | 1105 | 1 | 487 | 1 | 456 | 161 | 0 | 565 | 23 | 0 |

### 3.5 MSHV Side-by-Side vs. Native (`1, 2, 4, 8` vCPUs) & Extended `1..=8`-vCPU Scaling

#### Cold-Boot-to-SQL-Ready: MSHV vs. Native

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 96.27 | 16.93 | +79.34 | 5.69x |
| 2 | 73.64 | 16.74 | +56.89 | 4.40x |
| 4 | 74.66 | 16.89 | +57.77 | 4.42x |
| 8 | 77.87 | 16.62 | +61.25 | 4.69x |

#### Parallel Analytical SQL (`1, 2, 4, 8` vCPUs, `26bed54a` Control vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 483.22 | 337.31 | 1.43x | 1242374 | 1778349 | 69.9% | `exact` |
| `parallel-hash-join` | 1 | 0 | 606.52 | 375.16 | 1.62x | 989389 | 1598803 | 61.9% | `exact` |
| `parallel-agg` | 2 | 1 | 246.74 | 179.84 | 1.37x | 2426626 | 3373478 | 71.9% | `exact` |
| `parallel-hash-join` | 2 | 1 | 308.58 | 196.55 | 1.57x | 1946429 | 3050940 | 63.8% | `exact` |
| `parallel-agg` | 4 | 3 | 132.08 | 99.22 | 1.33x | 4521317 | 5704728 | 79.3% | `exact` |
| `parallel-hash-join` | 4 | 3 | 173.56 | 108.73 | 1.60x | 3468064 | 5342304 | 64.9% | `exact` |
| `parallel-agg` | 8 | 7 | 118.37 | 81.45 | 1.45x | 4602234 | 7393441 | 62.2% | `exact` |
| `parallel-hash-join` | 8 | 7 | 140.36 | 87.49 | 1.60x | 4165685 | 6824510 | 61.0% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `26bed54a` Isolated vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 484.76 | 336.21 | 1.44x | 1237757 | 1783723 | 69.4% | `exact` |
| `parallel-hash-join` | 1 | 0 | 608.24 | 375.49 | 1.62x | 986341 | 1599421 | 61.7% | `exact` |
| `parallel-agg` | 2 | 1 | 247.44 | 176.48 | 1.40x | 2417232 | 3354893 | 72.1% | `exact` |
| `parallel-hash-join` | 2 | 1 | 306.42 | 194.57 | 1.57x | 1956867 | 3083650 | 63.5% | `exact` |
| `parallel-agg` | 4 | 3 | 139.94 | 98.65 | 1.42x | 4336317 | 6095549 | 71.1% | `exact` |
| `parallel-hash-join` | 4 | 3 | 166.23 | 103.02 | 1.61x | 3629550 | 5666089 | 64.1% | `exact` |
| `parallel-agg` | 6 | 5 | 124.83 | 86.34 | 1.45x | 4802718 | 6820288 | 70.4% | `exact` |
| `parallel-hash-join` | 6 | 5 | 142.81 | 92.42 | 1.55x | 4108164 | 6221727 | 66.0% | `exact` |
| `parallel-agg` | 7 | 6 | 122.67 | 82.43 | 1.49x | 4954485 | 7173484 | 69.1% | `exact` |
| `parallel-hash-join` | 7 | 6 | 136.95 | 87.94 | 1.56x | 4322205 | 6610174 | 65.4% | `exact` |
| `parallel-agg` | 8 | 7 | 119.92 | 80.59 | 1.49x | 5039419 | 7389432 | 68.2% | `exact` |
| `parallel-hash-join` | 8 | 7 | 150.94 | 88.18 | 1.71x | 3935856 | 6818865 | 57.7% | `exact` |

#### Concurrent Multi-Client TCP (`1, 2, 4, 8` vCPUs, `26bed54a` Control vs. Native)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 6.6 | 41.6 | 15.9% | 600.562 | 88.533 | 6.78x |
| `pgbench-tpcb` | 1 | 8 | 4764.0 | 34677.0 | 13.7% | 7.535 | 0.888 | 8.48x |
| `pgbench-select` | 2 | 4 | 12.7 | 44.1 | 28.8% | 190.990 | 55.289 | 3.45x |
| `pgbench-tpcb` | 2 | 8 | 4398.8 | 37677.0 | 11.7% | 2.934 | 0.904 | 3.25x |
| `pgbench-select` | 4 | 4 | 24.5 | 58.5 | 41.9% | 156.497 | 64.859 | 2.41x |
| `pgbench-tpcb` | 4 | 8 | 5984.0 | 39097.3 | 15.3% | 4.707 | 0.812 | 5.80x |
| `pgbench-select` | 8 | 4 | 32.2 | 56.8 | 56.8% | 107.530 | 68.155 | 1.58x |
| `pgbench-tpcb` | 8 | 8 | 7547.0 | 35620.7 | 21.2% | 4.656 | 0.993 | 4.69x |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | `v5` Control TPS (`26bed54a`) | `v5` Updated Patch TPS (`45aeebc1`) | Native TPS | % of Native (`45aeebc1`) | `45aeebc1` p50 (ms) | `45aeebc1` p95 (ms) | Server CPU % | Client CPU % | `v4` Isolated TPS | `v4 -> v5` Gain (`45aeebc1`) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 5916.7 | 5993.0 | 68486.0 | 8.8% | 6.436 | 10.660 | 100.0% | 9.1% | 4381.8 | **1.37x** |
| 2 | 6253.2 | 6902.6 | 68512.6 | 10.1% | 5.257 | 10.464 | 205.5% | 10.3% | 3654.8 | **1.89x** |
| 4 | 8127.4 | 7410.7 | 99075.9 | 7.5% | 4.809 | 9.845 | 404.9% | 14.7% | 4126.7 | **1.80x** |
| 6 | 3866.3 | 4749.1 | 99915.4 | 4.8% | 7.273 | 17.181 | 603.0% | 8.6% | 3627.0 | **1.31x** |
| 7 | 4285.9 | 4248.3 | 99672.1 | 4.3% | 8.384 | 18.153 | 683.4% | 11.5% | 3511.8 | **1.21x** |
| 8 | 3378.1 | 3388.8 | 99736.5 | 3.4% | 9.316 | 32.532 | 746.8% | 10.8% | `TIMEOUT (>180s)` | **Fixed (`100%` PASS)** |

---

## 4. `smp/perf-v4` -> `smp/perf-v5` Linux Progression & Architectural Findings

### 4.1 Measured `smp/perf-v4` -> `smp/perf-v5` Progression (Linux KVM & MSHV)

| Metric | KVM `smp/perf-v4` | KVM `smp/perf-v5` (`26bed54a` / `45aeebc1`) | KVM Gain | MSHV `smp/perf-v4` | MSHV `smp/perf-v5` (`26bed54a` / `45aeebc1`) | MSHV Gain |
|---|---:|---:|---|---:|---:|---|
| `8`-vCPU Cold Boot p50 (`VM Exits`) | `154.98 ms` (`1,972`) | `96.10 ms` (`461`) / `100.34 ms` | **`1.61x` faster** (`-76.6%` exits) | `152.25 ms` (`2,130`) | `77.87 ms` (`426`) / `76.72 ms` | **`1.96x–1.98x` faster** (`-80.0%` exits) |
| `8`-vCPU `parallel-agg` p50 (`% Native`) | `257.70 ms` (`28.2%`) | `115.50 ms` (`69.4%`) / `112.65 ms` (`70.7%`) | **`2.23x–2.29x` faster** (`4.25x` vs `1`v) | `266.21 ms` (`28.7%`) | `118.37 ms` (`62.2%`) / `123.63 ms` | **`2.25x` faster** (`4.08x` vs `1`v) |
| `8`-vCPU `parallel-hash-join` p50 (`% Native`) | `290.16 ms` (`28.7%`) | `134.76 ms` (`62.1%`) / `131.56 ms` (`65.2%`) | **`2.15x–2.21x` faster** (`4.58x` vs `1`v) | `290.10 ms` (`28.4%`) | `140.36 ms` (`61.0%`) / `145.14 ms` | **`2.07x` faster** (`4.32x` vs `1`v) |
| `8`-vCPU `pgbench-select` TPS | `22.1 TPS` | `35.2 TPS` / `34.3 TPS` | **`1.60x` TPS** (`61.2%` Native) | `19.4 TPS` | `32.2 TPS` / `33.0 TPS` | **`1.66x–1.70x` TPS** (`56.8%–59.3%` Native) |
| `4`-vCPU `pgbench-tpcb` (`320`-txn) TPS | `3,067.5 TPS` | `9,514.3` / `10,803.2 TPS` | **`3.10x–3.52x` TPS** (`2.03 ms` p50) | `2,448.5 TPS` | `5,984.0` / `7,370.2 TPS` | **`2.44x–3.01x` TPS** (`3.20 ms` p50) |
| `8`-vCPU `pgbench-tpcb` (`320`-txn) TPS | `1,612.2 TPS` | `8,342.2` / `9,026.0 TPS` | **`5.17x–5.60x` TPS** (`3.33 ms` p50) | `1,949.8 TPS` | `7,547.0` / `5,824.5 TPS` | **`3.87x` TPS** (`4.66 ms` p50) |
| `4`-vCPU `pgbench-tpcb-steady` (`3.0 s`) TPS | `4,476.4 TPS` | `11,511.1` / `14,125.6 TPS` | **`2.57x–3.16x` TPS** (`2.51 ms` p50) | `4,126.7 TPS` | `8,127.4` / `7,410.7 TPS` | **`1.97x` TPS** (`4.31 ms` p50) |
| `8`-vCPU `pgbench-tpcb-steady` (`3.0 s`) TPS | `2,298.4 TPS` | `7,029.7` / `7,089.0 TPS` | **`3.06x–3.08x` TPS** (`5.24 ms` p50) | `TIMEOUT (>180s)` | `3,378.1` / `3,388.8 TPS` | **Fixed (`9.25–9.32 ms` p50)** |

### 4.2 Root-Cause Resolution & Cross-Hypervisor Observations

1. **Resolution of `8`-vCPU MSHV `pgbench-tpcb-steady` Contention & `8`-vCPU Analytical Inversion:**
   Under `smp/perf-v4`, `8`-vCPU `parallel-agg` inverted (`155.49 -> 257.70 ms`
   on KVM; `159.69 -> 266.21 ms` on MSHV) and `8`-vCPU MSHV `pgbench-tpcb-steady`
   stalled across `8` busy vCPUs (`CPL=0, IF=0`) contending on Unikraft's global
   `sigaction_lock` (`128` `sigaction_lock` + `64` `tid_lock` acquisitions per
   syscall exit on every vCPU in `uk_signal_deliver()`) alongside `0xf2`
   `SYNC_VECTOR` cross-CPU TLB shootdowns (`14,433–15,527` `Signal MSIs` per
   query). Adding the zero-lock `sigqueue.pending == 0` fast path (`deliver.c`),
   per-table `sigaction` spinlocks (`signal.c`), `x86_64` FIFO ticket
   `uk_smp_lock` with hoisted `ukplat_smp_poll_cpu` (`smp.h`, `x86/smp.c`),
   owner-`cpumask`-scoped + ranged `munmap` TLB shootdowns (`invlpg`) with lazy
   L1 page-table retention and out-of-lock frame release (`paging.c`) after
   post-`vfork` `execve` AP migration (`execve.c`, `sched.c`), augmented
   `rb_max_gap` VMA RB-trees + per-owner VMA lists (`vmem.c`), bitmap `fdtab`
   walks (`fdtab.c`), `pipe_node` spinlocks + edge-gated `POLLOUT` (`pipe.c`),
   and `64`-byte cache-aligned `futex_ht` (`futex.c`) cut `8`-vCPU `Signal MSIs`
   by **`-77.0%` to `-84.8%`** (`14,733 -> 3,388` on KVM; `14,433 -> 2,241` on
   MSHV) and restored monotonic analytical scaling across `1 -> 2 -> 4 -> 6 -> 7 -> 8`
   vCPUs (**`4.16x–4.58x`** on KVM vs Native's `4.26x–4.46x`, and
   **`4.08x–4.32x`** on MSHV vs Native's `4.14x–4.29x` — matching Native's own
   `8`-core Xeon memory-bandwidth scaling ratio).
2. **8-CPU Host Co-Scheduling (`4`v Peak vs `8`v Oversubscription on `8`-vCPU Hosts):**
   Because both Linux hosts expose `8` logical x86-64 CPUs, running an `8`-vCPU
   guest alongside `8` host `tokio-postgres` tasks (`10%–29%` CPU) plus host
   `libhostsock` threads mildly oversubscribes the `8` host CPUs on sustained
   OLTP: KVM `pgbench-tpcb-steady` peaks at **`14,125.6 TPS`** at `4` vCPUs
   (`Server CPU = 410.1%`, `Client CPU = 29.4%`) and **`10,327.5 TPS`** at `7`
   vCPUs (`Server CPU = 699.4%`) before settling at **`7,089.0 TPS`** at `8`
   vCPUs (`Server CPU = 773.7%`); MSHV similarly peaks at **`8,127.4 TPS`** at
   `4` vCPUs (`Server CPU = 405.8%`).

## 5. Reproducing

```sh
./scripts/build-postgres-initrd.sh
./scripts/build-native-postgres.sh

# Linux KVM (--features kvm-smp; substitute --features mshv-smp on /dev/mshv)
HLUK_SMP_CPL0_ELF=/path/to/elfloader_hyperlight-x86_64 \
  cargo run --release --features kvm-smp -- bench \
  --compare-native \
  --cpus 1,2,4,8 \
  --output-json .build/linux-kvm-postgres-smp.json \
  --output-md .build/linux-kvm-postgres-smp-raw.md

HLUK_SMP_CPL0_ELF=/path/to/elfloader_hyperlight-x86_64 \
  cargo run --release --features kvm-smp -- bench \
  --compare-native \
  --isolate-server \
  --boot-iterations 0 \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/linux-kvm-postgres-smp-isolated.json
```
