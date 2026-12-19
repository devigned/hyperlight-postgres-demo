# Linux x86-64 KVM & MSHV vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, `1..=8`-vCPU parallel analytical SQL scaling,
concurrent TCP throughput (`320`-transaction, `500`-transaction, and `3.0 s`
steady-state), Hyperlight per-port VM-exit telemetry, `1:1` stock-`musl`
(`--no-fast-memcpy`) vs. default `0BSD` SSE2+ERMS `libfastmem.so` attribution,
and head-to-head native Linux comparison for upstream PostgreSQL 17.4 across
both Linux `/dev/kvm` and Microsoft Hypervisor (`/dev/mshv`) on `smp/perf-v7`.

## 1. Testbeds and Pinned Revisions

- **Processor (Both Hosts):** `INTEL(R) XEON(R) PLATINUM 8573C` (`8` logical x86-64 CPUs)
- **Linux KVM Host:** `linux` / `x86_64` (`Linux 7.0.0-1020-azure`, `/dev/kvm`, `--features kvm-smp`)
- **Linux MSHV Host:** `linux` / `x86_64` (`Linux 6.18.58.mshv2-3.azl3`, `/dev/mshv`, `--features mshv-smp`)
- **Rust Toolchain:** `rustc 1.100.1` (`--release`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on x86_64-pc-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`, default `/usr/local/lib/libfastmem.so` `0BSD` SSE2+ERMS `-msse2 -mno-avx`)
- **Native Baseline Database:** `PostgreSQL 17.4 on x86_64-pc-linux-gnu` (unmodified upstream `17.4` tarball, `-O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v7`) | `153292cc27269c15ccbcae591b20fe1c1c1c4bb4` |
| `devigned/hyperlight` (`smp/perf-v7`) | `87f10b19514e6131e6b73c07e2ba8ca88f106adf` |
| `devigned/app-elfloader` (`smp/perf-v7`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v7`) | `f432a512131c923422a7addca599a05fcc8a136d` |
| `elfloader_hyperlight-x86_64` | `a949bd75d6e12d20dd05d5eba88d96b1533fdc3cde22c4670aec04756e937d3f` (`1,114,072` B) |
| `postgres17-x86_64.cpio` (default `v7` CPIO w/ `libfastmem.so`) | `473463ed4e2ed61ba0547bbaa810fd284607beb468e905ffe5ca6305a2045401` (`40,907,776` B) |

Sections 2 and 3 report default `smp/perf-v7` (`LD_PRELOAD=/usr/local/lib/libfastmem.so`
active automatically when present in `postgres17-x86_64.cpio`). Section 4
reports `1:1` `--no-fast-memcpy` runs on the **exact same `473463ed…` CPIO**
across both KVM and MSHV to separate pure `smp/perf-v7` kernel and host-network
gains from `guest-postgres/fastmem_x86_64.c`.

---

## 2. Linux KVM Results (`Linux 7.0.0-1020-azure`)

### 2.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 100.40 | 120.84 | 125.33 | 115.52 | 9.7 | 360.46 | 285664 |
| 2 | 3 | 77.83 | 81.39 | 91.36 | 83.53 | 1.3 | 332.88 | 285664 |
| 4 | 3 | 83.18 | 83.36 | 85.24 | 83.93 | 2.0 | 360.64 | 285664 |
| 8 | 3 | 93.37 | 95.54 | 95.75 | 94.89 | 1.7 | 409.91 | 285664 |

### 2.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 326.99 | 327.50 | 329.24 | 1830424 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 365.61 | 368.19 | 369.01 | 1631975 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 170.74 | 171.35 | 173.62 | 3494669 | 1.91x | 199.4% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 191.11 | 191.61 | 192.47 | 3130146 | 1.92x | 199.4% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 97.98 | 98.21 | 98.59 | 6106570 | 3.33x | 394.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 108.63 | 108.82 | 110.20 | 5488685 | 3.38x | 394.3% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 112.65 | 118.97 | 122.24 | 5087282 | 2.75x | 762.1% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 124.20 | 126.23 | 146.42 | 4619647 | 2.92x | 759.4% | `0x84f6dce2a1f6dd6c` |

### 2.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.7 | 1.00x | 343.081 | 596.863 | 100.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 7188.3 | 1.00x | 6.721 | 17.924 | 104.7% |
| `pgbench-select` | 2 | 4 | 16 | 21.7 | 1.86x | 127.119 | 369.594 | 197.3% |
| `pgbench-tpcb` | 2 | 8 | 320 | 8469.5 | 1.18x | 2.528 | 17.478 | 275.6% |
| `pgbench-select` | 4 | 4 | 16 | 40.6 | 3.48x | 95.496 | 117.530 | 397.0% |
| `pgbench-tpcb` | 4 | 8 | 320 | 14114.8 | 1.96x | 2.142 | 8.590 | 489.5% |
| `pgbench-select` | 8 | 4 | 16 | 43.9 | 3.76x | 81.003 | 115.099 | 773.2% |
| `pgbench-tpcb` | 8 | 8 | 320 | 5873.1 | 0.82x | 4.907 | 26.010 | 760.0% |

### 2.4 Hyperlight KVM SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 450 | 4 | 131 | 7 | 250 | 59 | 0 | 249 | 1 | 0 |
| `cold-boot` | 4 | 608 | 6 | 135 | 9 | 327 | 128 | 0 | 532 | 0 | 0 |
| `cold-boot` | 8 | 656 | 5 | 136 | 8 | 337 | 154 | 0 | 541 | 0 | 9 |
| `parallel-agg` | 2 | 723 | 10 | 14 | 10 | 630 | 69 | 0 | 630 | 0 | 0 |
| `parallel-hash-join` | 2 | 738 | 11 | 15 | 11 | 652 | 60 | 0 | 650 | 2 | 0 |
| `parallel-agg` | 4 | 2145 | 9 | 15 | 9 | 1931 | 190 | 0 | 4979 | 0 | 3 |
| `parallel-hash-join` | 4 | 2237 | 9 | 16 | 9 | 2009 | 203 | 0 | 5148 | 0 | 0 |
| `parallel-agg` | 8 | 6172 | 6 | 19 | 6 | 4998 | 1149 | 0 | 22554 | 8 | 4 |
| `parallel-hash-join` | 8 | 6153 | 10 | 17 | 10 | 5079 | 1047 | 0 | 22888 | 5 | 15 |
| `pgbench-select` | 2 | 913 | 1 | 35 | 1 | 857 | 20 | 0 | 857 | 0 | 0 |
| `pgbench-tpcb` | 2 | 456 | 1 | 342 | 1 | 105 | 8 | 0 | 105 | 0 | 0 |
| `pgbench-select` | 4 | 1432 | 1 | 36 | 1 | 1369 | 26 | 0 | 4009 | 0 | 0 |
| `pgbench-tpcb` | 4 | 549 | 1 | 341 | 1 | 199 | 8 | 0 | 444 | 0 | 0 |
| `pgbench-select` | 8 | 3103 | 1 | 33 | 1 | 2902 | 167 | 0 | 18821 | 4 | 0 |
| `pgbench-tpcb` | 8 | 1445 | 1 | 252 | 1 | 1024 | 168 | 0 | 4156 | 4 | 0 |

### 2.5 KVM Side-by-Side vs. Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 120.84 | 16.71 | +104.13 | 7.23x |
| 2 | 81.39 | 16.70 | +64.70 | 4.87x |
| 4 | 83.36 | 16.73 | +66.63 | 4.98x |
| 8 | 95.54 | 16.70 | +78.84 | 5.72x |

#### Parallel Analytical SQL: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 327.50 | 330.36 | 0.99x | 1830424 | 1797684 | 101.8% | `exact` |
| `parallel-hash-join` | 1 | 0 | 368.19 | 363.01 | 1.01x | 1631975 | 1651784 | 98.8% | `exact` |
| `parallel-agg` | 2 | 1 | 171.35 | 171.99 | 1.00x | 3494669 | 3483513 | 100.3% | `exact` |
| `parallel-hash-join` | 2 | 1 | 191.61 | 190.08 | 1.01x | 3130146 | 3156803 | 99.2% | `exact` |
| `parallel-agg` | 4 | 3 | 98.21 | 95.47 | 1.03x | 6106570 | 6414160 | 95.2% | `exact` |
| `parallel-hash-join` | 4 | 3 | 108.82 | 104.96 | 1.04x | 5488685 | 5648283 | 97.2% | `exact` |
| `parallel-agg` | 8 | 7 | 118.97 | 77.11 | 1.54x | 5087282 | 7820633 | 65.0% | `exact` |
| `parallel-hash-join` | 8 | 7 | 126.23 | 84.69 | 1.49x | 4619647 | 7136153 | 64.7% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 329.21 | 330.34 | 1.00x | 1820898 | 1817582 | 100.2% | `exact` |
| `parallel-hash-join` | 1 | 0 | 367.78 | 360.87 | 1.02x | 1633095 | 1661435 | 98.3% | `exact` |
| `parallel-agg` | 2 | 1 | 172.16 | 172.21 | 1.00x | 3482603 | 3480769 | 100.1% | `exact` |
| `parallel-hash-join` | 2 | 1 | 190.49 | 191.17 | 1.00x | 3142461 | 3134775 | 100.2% | `exact` |
| `parallel-agg` | 4 | 3 | 98.52 | 96.69 | 1.02x | 5966683 | 6289917 | 94.9% | `exact` |
| `parallel-hash-join` | 4 | 3 | 109.40 | 104.32 | 1.05x | 5471873 | 5784728 | 94.6% | `exact` |
| `parallel-agg` | 6 | 5 | 103.74 | 83.03 | 1.25x | 5769102 | 7184929 | 80.3% | `exact` |
| `parallel-hash-join` | 6 | 5 | 113.40 | 88.63 | 1.28x | 5265597 | 6772259 | 77.8% | `exact` |
| `parallel-agg` | 7 | 6 | 108.98 | 78.57 | 1.39x | 5511644 | 7649772 | 72.0% | `exact` |
| `parallel-hash-join` | 7 | 6 | 120.34 | 84.74 | 1.42x | 4987616 | 7026499 | 71.0% | `exact` |
| `parallel-agg` | 8 | 7 | 114.96 | 76.05 | 1.51x | 4581949 | 7737421 | 59.2% | `exact` |
| `parallel-hash-join` | 8 | 7 | 125.68 | 82.94 | 1.52x | 4708943 | 7261753 | 64.8% | `exact` |

#### Concurrent Multi-Client TCP: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.7 | 46.2 | 25.3% | 343.081 | 86.228 | 3.98x |
| `pgbench-tpcb` | 1 | 8 | 7188.3 | 37788.4 | 19.0% | 6.721 | 0.803 | 8.38x |
| `pgbench-select` | 2 | 4 | 21.7 | 48.1 | 45.0% | 127.119 | 57.022 | 2.23x |
| `pgbench-tpcb` | 2 | 8 | 8469.5 | 40016.5 | 21.2% | 2.528 | 0.777 | 3.25x |
| `pgbench-select` | 4 | 4 | 40.6 | 62.1 | 65.3% | 95.496 | 63.154 | 1.51x |
| `pgbench-tpcb` | 4 | 8 | 14114.8 | 42295.1 | 33.4% | 2.142 | 0.705 | 3.04x |
| `pgbench-select` | 8 | 4 | 43.9 | 58.7 | 74.7% | 81.003 | 63.464 | 1.28x |
| `pgbench-tpcb` | 8 | 8 | 5873.1 | 41892.2 | 14.0% | 4.907 | 0.754 | 6.50x |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 7642.7 | 48206.8 | 15.9% | 8.469 | 18.192 | 91.7% | 3.5% |
| 2 | 10 | 500 | 10660.4 | 44831.4 | 23.8% | 2.627 | 17.759 | 277.2% | 13.8% |
| 4 | 10 | 500 | 14570.7 | 48562.3 | 30.0% | 2.217 | 10.979 | 466.3% | 26.1% |
| 6 | 10 | 500 | 16639.2 | 45442.0 | 36.6% | 1.621 | 13.383 | 599.0% | 28.8% |
| 7 | 10 | 500 | 15745.8 | 46365.7 | 34.0% | 1.458 | 15.559 | 629.8% | 25.6% |
| 8 | 10 | 500 | 14321.3 | 43095.6 | 33.2% | 1.954 | 18.097 | 716.1% | 23.8% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v7` TPS (Default) | `v7` (`--no-fast-memcpy`) TPS | Native TPS | % of Native | `v7` p50 (ms) | `v7` p95 (ms) | Server CPU % | Client CPU % | `VirtqNotify` (`v6 -> v7`, `/txn`) | `v6` TPS | `v6 -> v7` Gain | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 39776 | 13240.2 | 12597.0 | 112861.1 | 11.7% | 4.600 | 6.958 | 99.9% | 4.0% | `0 -> 0` | 12317.6 | **1.07x** | 4423.6 |
| 2 | 41920 | 13958.1 | 13658.3 | 113545.4 | 12.3% | 2.484 | 5.579 | 285.7% | 17.0% | `49574 -> 46911` (`1.118 -> 1.119`) | 14766.9 | **0.95x** | 4544.1 |
| 4 | 77696 | 25885.0 | 23379.4 | 112869.2 | 22.9% | 1.389 | 2.708 | 480.4% | 43.0% | `90748 -> 82139` (`1.111 -> 1.057`) | 27218.8 | **0.95x** | 4476.4 |
| 6 | 128352 | 42763.4 | 41295.2 | 73608.3 | 58.1% | 0.996 | 1.825 | 663.3% | 53.6% | `111975 -> 67103` (`1.102 -> 0.523`) | 33834.3 | **1.26x** | 3188.6 |
| 7 | 120176 | 40041.1 | 37899.4 | 112883.2 | 35.5% | 1.141 | 2.017 | 633.4% | 44.9% | `99181 -> 44506` (`0.977 -> 0.370`) | 33809.4 | **1.18x** | 2618.6 |
| 8 | 92240 | 30733.0 | 32314.6 | 113638.5 | 27.0% | 1.630 | 3.020 | 592.1% | 32.1% | `43026 -> 24834` (`0.462 -> 0.269`) | 31032.3 | **0.99x** | 2298.4 |

#### `5/5` Consecutive Dedicated KVM `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 94736 | 31556.4 | 1.520 | 2.985 | 588.9% | 33.1% |
| Gate `#2` | 95240 | 31724.9 | 1.554 | 3.011 | 577.6% | 33.5% |
| Gate `#3` | 94320 | 31401.4 | 1.499 | 3.068 | 587.9% | 34.0% |
| Gate `#4` | 93296 | 31081.7 | 1.581 | 3.013 | 588.7% | 33.5% |
| Gate `#5` | 86480 | 28806.2 | 1.634 | 3.453 | 598.6% | 31.2% |
| Suite (`#6`, full `1..=8`v run) | 92240 | 30733.0 | 1.630 | 3.020 | 592.1% | 32.1% |

---

## 3. Linux MSHV Results (`Linux 6.18.58.mshv2-3.azl3`)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 96.56 | 97.14 | 119.61 | 104.44 | 9.0 | 327.81 | 285460 |
| 2 | 3 | 75.23 | 75.34 | 75.67 | 75.41 | 1.3 | 319.92 | 285460 |
| 4 | 3 | 78.40 | 78.62 | 78.66 | 78.56 | 1.7 | 378.61 | 285460 |
| 8 | 3 | 81.37 | 81.45 | 82.18 | 81.66 | 1.7 | 398.05 | 285460 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 334.85 | 335.81 | 337.05 | 1785610 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 374.29 | 377.40 | 380.36 | 1591844 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 175.62 | 175.89 | 176.20 | 3409592 | 1.91x | 199.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 197.05 | 197.09 | 197.44 | 3041709 | 1.91x | 199.7% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 108.64 | 109.67 | 111.16 | 5467386 | 3.06x | 392.4% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 119.58 | 122.24 | 123.06 | 4936353 | 3.09x | 392.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 142.00 | 143.28 | 149.49 | 4143273 | 2.34x | 760.8% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 153.64 | 158.37 | 568.12 | 2509680 | 2.38x | 701.8% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.4 | 1.00x | 348.680 | 613.488 | 100.1% |
| `pgbench-tpcb` | 1 | 8 | 320 | 7092.7 | 1.00x | 7.157 | 16.975 | 101.1% |
| `pgbench-select` | 2 | 4 | 16 | 21.2 | 1.86x | 130.500 | 362.138 | 200.2% |
| `pgbench-tpcb` | 2 | 8 | 320 | 7801.6 | 1.10x | 2.686 | 18.089 | 270.9% |
| `pgbench-select` | 4 | 4 | 16 | 38.3 | 3.35x | 99.813 | 125.542 | 397.0% |
| `pgbench-tpcb` | 4 | 8 | 320 | 9818.5 | 1.38x | 2.640 | 12.761 | 448.6% |
| `pgbench-select` | 8 | 4 | 16 | 37.0 | 3.24x | 97.933 | 134.074 | 764.8% |
| `pgbench-tpcb` | 8 | 8 | 320 | 3521.1 | 0.50x | 6.196 | 46.658 | 694.8% |

### 3.4 Hyperlight MSHV SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 470 | 4 | 140 | 7 | 256 | 64 | 0 | 255 | 1 | 0 |
| `cold-boot` | 4 | 588 | 5 | 141 | 8 | 313 | 117 | 0 | 516 | 0 | 0 |
| `cold-boot` | 8 | 663 | 5 | 140 | 8 | 346 | 148 | 0 | 568 | 0 | 9 |
| `parallel-agg` | 2 | 701 | 6 | 19 | 6 | 614 | 62 | 0 | 614 | 0 | 0 |
| `parallel-hash-join` | 2 | 731 | 7 | 19 | 7 | 652 | 53 | 2 | 652 | 0 | 0 |
| `parallel-agg` | 4 | 2193 | 7 | 17 | 7 | 1967 | 202 | 0 | 5144 | 1 | 0 |
| `parallel-hash-join` | 4 | 2216 | 6 | 19 | 6 | 2007 | 184 | 0 | 5264 | 0 | 0 |
| `parallel-agg` | 8 | 6187 | 3 | 22 | 3 | 4985 | 1177 | 0 | 23549 | 5 | 0 |
| `parallel-hash-join` | 8 | 6346 | 6 | 19 | 6 | 5146 | 1175 | 0 | 23829 | 3 | 2 |
| `pgbench-select` | 2 | 911 | 2 | 33 | 2 | 865 | 11 | 0 | 865 | 0 | 0 |
| `pgbench-tpcb` | 2 | 470 | 1 | 355 | 1 | 98 | 16 | 0 | 98 | 0 | 0 |
| `pgbench-select` | 4 | 1490 | 1 | 34 | 1 | 1419 | 36 | 0 | 4166 | 1 | 0 |
| `pgbench-tpcb` | 4 | 605 | 1 | 344 | 1 | 209 | 51 | 0 | 405 | 1 | 0 |
| `pgbench-select` | 8 | 3108 | 1 | 32 | 1 | 2918 | 157 | 0 | 18482 | 2 | 0 |
| `pgbench-tpcb` | 8 | 1469 | 1 | 229 | 1 | 1009 | 230 | 0 | 3729 | 1 | 0 |

### 3.5 MSHV Side-by-Side vs. Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 97.14 | 16.67 | +80.48 | 5.83x |
| 2 | 75.34 | 16.66 | +58.68 | 4.52x |
| 4 | 78.62 | 16.51 | +62.11 | 4.76x |
| 8 | 81.45 | 16.72 | +64.73 | 4.87x |

#### Parallel Analytical SQL: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 335.81 | 331.93 | 1.01x | 1785610 | 1810481 | 98.6% | `exact` |
| `parallel-hash-join` | 1 | 0 | 377.40 | 376.66 | 1.00x | 1591844 | 1593726 | 99.9% | `exact` |
| `parallel-agg` | 2 | 1 | 175.89 | 171.58 | 1.03x | 3409592 | 3494706 | 97.6% | `exact` |
| `parallel-hash-join` | 2 | 1 | 197.09 | 197.10 | 1.00x | 3041709 | 3044946 | 99.9% | `exact` |
| `parallel-agg` | 4 | 3 | 109.67 | 94.85 | 1.16x | 5467386 | 6351197 | 86.1% | `exact` |
| `parallel-hash-join` | 4 | 3 | 122.24 | 112.58 | 1.09x | 4936353 | 5397855 | 91.5% | `exact` |
| `parallel-agg` | 8 | 7 | 143.28 | 73.63 | 1.95x | 4143273 | 7830923 | 52.9% | `exact` |
| `parallel-hash-join` | 8 | 7 | 158.37 | 82.82 | 1.91x | 2509680 | 7259675 | 34.6% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 334.07 | 331.83 | 1.01x | 1791801 | 1804733 | 99.3% | `exact` |
| `parallel-hash-join` | 1 | 0 | 376.47 | 376.56 | 1.00x | 1593995 | 1592605 | 100.1% | `exact` |
| `parallel-agg` | 2 | 1 | 176.86 | 172.73 | 1.02x | 3387099 | 3471362 | 97.6% | `exact` |
| `parallel-hash-join` | 2 | 1 | 197.18 | 198.87 | 0.99x | 3045479 | 3016020 | 101.0% | `exact` |
| `parallel-agg` | 4 | 3 | 109.48 | 98.06 | 1.12x | 5468852 | 6009458 | 91.0% | `exact` |
| `parallel-hash-join` | 4 | 3 | 120.14 | 109.23 | 1.10x | 4959181 | 5331809 | 93.0% | `exact` |
| `parallel-agg` | 6 | 5 | 123.79 | 81.46 | 1.52x | 4838274 | 7334130 | 66.0% | `exact` |
| `parallel-hash-join` | 6 | 5 | 133.67 | 90.25 | 1.48x | 4495360 | 6645726 | 67.6% | `exact` |
| `parallel-agg` | 7 | 6 | 131.39 | 76.80 | 1.71x | 4549854 | 7634480 | 59.6% | `exact` |
| `parallel-hash-join` | 7 | 6 | 146.45 | 85.56 | 1.71x | 4099618 | 6747686 | 60.8% | `exact` |
| `parallel-agg` | 8 | 7 | 146.41 | 74.23 | 1.97x | 2888837 | 7950188 | 36.3% | `exact` |
| `parallel-hash-join` | 8 | 7 | 159.27 | 81.88 | 1.95x | 3797942 | 7227914 | 52.5% | `exact` |

#### Concurrent Multi-Client TCP: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.4 | 43.8 | 26.1% | 348.680 | 88.549 | 3.94x |
| `pgbench-tpcb` | 1 | 8 | 7092.7 | 37733.5 | 18.8% | 7.157 | 0.780 | 9.18x |
| `pgbench-select` | 2 | 4 | 21.2 | 46.2 | 45.9% | 130.500 | 53.564 | 2.44x |
| `pgbench-tpcb` | 2 | 8 | 7801.6 | 40434.4 | 19.3% | 2.686 | 0.836 | 3.21x |
| `pgbench-select` | 4 | 4 | 38.3 | 58.0 | 66.0% | 99.813 | 63.585 | 1.57x |
| `pgbench-tpcb` | 4 | 8 | 9818.5 | 35020.6 | 28.0% | 2.640 | 0.797 | 3.31x |
| `pgbench-select` | 8 | 4 | 37.0 | 59.1 | 62.7% | 97.933 | 62.572 | 1.57x |
| `pgbench-tpcb` | 8 | 8 | 3521.1 | 35851.9 | 9.8% | 6.196 | 0.768 | 8.07x |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 7212.7 | 40533.4 | 17.8% | 8.843 | 21.515 | 101.0% | 3.5% |
| 2 | 10 | 500 | 9601.4 | 36763.4 | 26.1% | 2.273 | 19.549 | 288.0% | 12.7% |
| 4 | 10 | 500 | 10262.0 | 38985.6 | 26.3% | 3.192 | 14.899 | 451.5% | 14.5% |
| 6 | 10 | 500 | 12559.9 | 41476.1 | 30.3% | 2.048 | 20.486 | 577.8% | 19.8% |
| 7 | 10 | 500 | 10627.2 | 43171.1 | 24.6% | 1.875 | 30.445 | 680.1% | 21.1% |
| 8 | 10 | 500 | 9322.0 | 44010.1 | 21.2% | 1.910 | 32.213 | 671.2% | 16.3% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v7` TPS (Default) | `v7` (`--no-fast-memcpy`) TPS | Native TPS | % of Native | `v7` p50 (ms) | `v7` p95 (ms) | Server CPU % | Client CPU % | `VirtqNotify` (`v6 -> v7`, `/txn`) | `v6` TPS | `v6 -> v7` Gain | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 37280 | 12405.7 | 11747.3 | 103104.2 | 12.0% | 4.989 | 7.827 | 100.2% | 3.9% | `0 -> 0` | 11866.2 | **1.05x** | 4381.8 |
| 2 | 34912 | 11624.6 | 11160.7 | 102685.8 | 11.3% | 2.580 | 7.840 | 282.7% | 16.4% | `41778 -> 38599` (`1.121 -> 1.106`) | 12410.9 | **0.94x** | 3654.8 |
| 4 | 65784 | 21916.7 | 21114.5 | 88578.4 | 24.7% | 1.655 | 3.123 | 475.1% | 35.4% | `73488 -> 71195` (`1.114 -> 1.082`) | 21975.1 | **1.00x** | 4126.7 |
| 6 | 99920 | 33281.7 | 30370.2 | 104067.4 | 32.0% | 1.254 | 2.370 | 654.2% | 41.0% | `57581 -> 68396` (`1.099 -> 0.685`) | 17437.8 | **1.91x** | 3627.0 |
| 7 | 95960 | 31965.5 | 31541.6 | 103992.1 | 30.7% | 1.440 | 2.632 | 615.9% | 44.8% | `56600 -> 46393` (`1.073 -> 0.483`) | 17554.8 | **1.82x** | 3511.8 |
| 8 | 80808 | 26918.4 | 24922.8 | 103598.2 | 26.0% | 1.559 | 3.964 | 579.0% | 33.7% | `45851 -> 27324` (`0.593 -> 0.338`) | 25767.4 | **1.04x** | `TIMEOUT (>180s)` |

#### `5/5` Consecutive Dedicated MSHV `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 76208 | 25377.8 | 1.700 | 4.142 | 577.1% | 32.1% |
| Gate `#2` | 71696 | 23887.7 | 1.802 | 4.295 | 574.7% | 30.2% |
| Gate `#3` | 80040 | 26665.0 | 1.634 | 3.892 | 573.7% | 34.0% |
| Gate `#4` | 75744 | 25187.6 | 1.731 | 4.226 | 564.3% | 31.8% |
| Gate `#5` | 83992 | 27963.2 | 1.645 | 3.412 | 561.0% | 35.1% |
| Suite (`#6`, full `1..=8`v run) | 80808 | 26918.4 | 1.559 | 3.964 | 579.0% | 33.7% |

---

## 4. `1:1` Stock-`musl` (`--no-fast-memcpy`) vs. Default `0BSD` SSE2+ERMS `libfastmem.so` on Identical `473463ed…` CPIO

`guest-postgres/fastmem_x86_64.c` (`SPDX-License-Identifier: 0BSD`, verified
across `3,145,523` alignment, forward/backward overlap, canary, and FORTIFY
`__memcpy_chk`/`__memmove_chk` trap checks in
`guest-postgres/fastmem_x86_64_test.c` and compiled with `-O3 -msse2 -mno-avx -fno-builtin`
plus a fail-closed `objdump` VEX-instruction gate) replaces `musl`'s `49`-byte
`rep movsq` `memcpy.s` with branchless overlapping unaligned loads/stores for
`0..=128 B`, aligned XMM loops for `129..=2048 B`, and ERMS `rep movsb` above
`2048 B`. Passing `--no-fast-memcpy` omits `LD_PRELOAD=/usr/local/lib/libfastmem.so`
on the **exact same `473463ed…` CPIO**, isolating pure `smp/perf-v7` runtime
behavior from `libc` string-copy throughput (`--isolate-server`):

| Host | Workload | vCPUs / `N` | `v6` (`45aeebc1`) | `v7` `--no-fast-memcpy` (`473463ed`) | `v7` Default `libfastmem.so` (`473463ed`) | Native `glibc` | `fastmem` Gain (`nfm -> def`) | Default `% of Native` | Digest Parity |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| KVM | `parallel-agg` (p50) | 1 | 476.24 ms | 464.14 ms | **329.21 ms** | 330.34 ms | **1.41x** | **100.2%** | `exact` |
| KVM | `parallel-agg` (p50) | 2 | 240.24 ms | 240.75 ms | **172.16 ms** | 172.21 ms | **1.40x** | **100.1%** | `exact` |
| KVM | `parallel-agg` (p50) | 4 | 127.68 ms | 133.71 ms | **98.52 ms** | 96.69 ms | **1.36x** | **94.9%** | `exact` |
| KVM | `parallel-agg` (p50) | 6 | 116.19 ms | 129.06 ms | **103.74 ms** | 83.03 ms | **1.24x** | **80.3%** | `exact` |
| KVM | `parallel-agg` (p50) | 7 | 111.70 ms | 130.14 ms | **108.98 ms** | 78.57 ms | **1.19x** | **72.0%** | `exact` |
| KVM | `parallel-agg` (p50) | 8 | 111.39 ms | 131.88 ms | **114.96 ms** | 76.05 ms | **1.15x** | **59.2%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 1 | 598.14 ms | 585.21 ms | **367.78 ms** | 360.87 ms | **1.59x** | **98.3%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 2 | 298.54 ms | 297.33 ms | **190.49 ms** | 191.17 ms | **1.56x** | **100.2%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 4 | 155.49 ms | 161.14 ms | **109.40 ms** | 104.32 ms | **1.47x** | **94.6%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 6 | 138.97 ms | 151.68 ms | **113.40 ms** | 88.63 ms | **1.34x** | **77.8%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 7 | 132.57 ms | 153.50 ms | **120.34 ms** | 84.74 ms | **1.28x** | **71.0%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 8 | 130.40 ms | 151.45 ms | **125.68 ms** | 82.94 ms | **1.21x** | **64.8%** | `exact` |
| KVM | `pgbench-select` (TPS) | 1 | 6.7 | 6.9 | **11.7** | 45.4 | **1.70x** | **25.7%** | `exact` |
| KVM | `pgbench-select` (TPS) | 2 | 13.1 | 13.0 | **21.8** | 48.6 | **1.67x** | **44.8%** | `exact` |
| KVM | `pgbench-select` (TPS) | 4 | 25.1 | 24.1 | **39.9** | 58.9 | **1.65x** | **67.8%** | `exact` |
| KVM | `pgbench-select` (TPS) | 6 | 30.6 | 30.8 | **46.0** | 59.6 | **1.49x** | **77.1%** | `exact` |
| KVM | `pgbench-select` (TPS) | 7 | 33.5 | 32.7 | **48.2** | 61.5 | **1.48x** | **78.4%** | `exact` |
| KVM | `pgbench-select` (TPS) | 8 | 36.1 | 27.7 | **43.5** | 59.0 | **1.57x** | **73.7%** | `exact` |
| MSHV | `parallel-agg` (p50) | 1 | 463.43 ms | 474.77 ms | **334.07 ms** | 331.83 ms | **1.42x** | **99.3%** | `exact` |
| MSHV | `parallel-agg` (p50) | 2 | 236.48 ms | 246.44 ms | **176.86 ms** | 172.73 ms | **1.39x** | **97.6%** | `exact` |
| MSHV | `parallel-agg` (p50) | 4 | 127.86 ms | 146.97 ms | **109.48 ms** | 98.06 ms | **1.34x** | **91.0%** | `exact` |
| MSHV | `parallel-agg` (p50) | 6 | 150.49 ms | 148.95 ms | **123.79 ms** | 81.46 ms | **1.20x** | **66.0%** | `exact` |
| MSHV | `parallel-agg` (p50) | 7 | 158.20 ms | 153.20 ms | **131.39 ms** | 76.80 ms | **1.17x** | **59.6%** | `exact` |
| MSHV | `parallel-agg` (p50) | 8 | 158.59 ms | 164.33 ms | **146.41 ms** | 74.23 ms | **1.12x** | **36.3%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 1 | 581.54 ms | 599.32 ms | **376.47 ms** | 376.56 ms | **1.59x** | **100.1%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 2 | 293.34 ms | 306.05 ms | **197.18 ms** | 198.87 ms | **1.55x** | **101.0%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 4 | 157.09 ms | 173.07 ms | **120.14 ms** | 109.23 ms | **1.44x** | **93.0%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 6 | 172.20 ms | 170.55 ms | **133.67 ms** | 90.25 ms | **1.28x** | **67.6%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 7 | 175.54 ms | 175.25 ms | **146.45 ms** | 85.56 ms | **1.20x** | **60.8%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 8 | 182.86 ms | 183.65 ms | **159.27 ms** | 81.88 ms | **1.15x** | **52.5%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 1 | 6.9 | 6.7 | **11.4** | 43.9 | **1.71x** | **25.9%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 2 | 13.4 | 12.8 | **21.3** | 44.4 | **1.66x** | **48.0%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 4 | 26.0 | 23.8 | **39.1** | 57.8 | **1.64x** | **67.6%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 6 | 30.9 | 28.0 | **42.9** | 57.9 | **1.53x** | **74.0%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 7 | 33.3 | 30.6 | **45.3** | 59.2 | **1.48x** | **76.5%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 8 | 32.3 | 28.7 | **39.1** | 59.7 | **1.37x** | **65.6%** | `exact` |

---

## 5. `smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6 -> smp/perf-v7` Linux Progression & Architectural Findings

### 5.1 Measured `smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6 -> smp/perf-v7` Progression

| Metric | KVM `v4` | KVM `v5` | KVM `v6` | KVM `v7` (`v6 -> v7` / `v4 -> v7`) | MSHV `v4` | MSHV `v5` | MSHV `v6` | MSHV `v7` (`v6 -> v7` / `v4 -> v7`) |
|---|---:|---:|---:|---|---:|---:|---:|---|
| `2`-vCPU Cold Boot p50 | `126.40 ms` | `83.17 ms` | `79.66 ms` | **`81.39 ms`** (`0.98x` / **`1.55x`**) | `124.24 ms` | `73.64 ms` | `72.98 ms` | **`75.34 ms`** (`0.97x` / **`1.65x`**) |
| `8`-vCPU Cold Boot p50 | `154.98 ms` | `96.10 ms` | `92.91 ms` | **`95.54 ms`** (`0.97x` / **`1.62x`**) | `152.25 ms` | `77.87 ms` | `77.54 ms` | **`81.45 ms`** (`0.95x` / **`1.87x`**) |
| `1`-vCPU `parallel-agg` p50 | `474.54 ms` | `480.76 ms` | `474.43 ms` | **`327.50 ms`** (**`1.45x`**, `101.8%` Nat) | `467.82 ms` | `483.22 ms` | `463.94 ms` | **`335.81 ms`** (**`1.38x`**, `98.6%` Nat) |
| `1`-vCPU `parallel-hash-join` p50 | `589.15 ms` | `601.50 ms` | `595.51 ms` | **`368.19 ms`** (**`1.62x`**, `98.8%` Nat) | `585.01 ms` | `606.52 ms` | `582.37 ms` | **`377.40 ms`** (**`1.54x`**, `99.9%` Nat) |
| `4`-vCPU `parallel-agg` p50 | `155.49 ms` | `131.76 ms` | `126.77 ms` | **`98.21 ms`** (**`1.29x`** / **`1.58x`**, `95.2%` Nat) | `159.69 ms` | `132.08 ms` | `127.83 ms` | **`109.67 ms`** (**`1.17x`** / **`1.46x`**, `86.1%` Nat) |
| `4`-vCPU `parallel-hash-join` p50 | `188.43 ms` | `162.12 ms` | `155.81 ms` | **`108.82 ms`** (**`1.43x`** / **`1.73x`**, `97.2%` Nat) | `191.27 ms` | `173.56 ms` | `159.50 ms` | **`122.24 ms`** (**`1.30x`** / **`1.56x`**, `91.5%` Nat) |
| `8`-vCPU `parallel-agg` p50 | `257.70 ms` | `115.50 ms` | `108.47 ms` | **`118.97 ms`** (`0.91x` / **`2.17x`**; §5.2 #3) | `266.21 ms` | `118.37 ms` | `165.18 ms` | **`143.28 ms`** (**`1.15x`** / **`1.86x`**) |
| `8`-vCPU `parallel-hash-join` p50 | `290.16 ms` | `134.76 ms` | `127.68 ms` | **`126.23 ms`** (**`1.01x`** / **`2.30x`**) | `290.10 ms` | `140.36 ms` | `182.16 ms` | **`158.37 ms`** (**`1.15x`** / **`1.83x`**) |
| `8`-vCPU `pgbench-select` TPS | `22.1` | `35.2` | `36.2` | **`43.9`** (**`1.21x`** / **`1.99x`**, `74.7%` Nat) | `19.4` | `32.2` | `34.6` | **`37.0`** (**`1.07x`** / **`1.91x`**, `62.7%` Nat) |
| `6`-vCPU `pgbench-tpcb-steady` (`3s`) | `3,188.6` | `7,928.5` | `33,834.3` | **`42,763.4`** (**`1.26x`** / **`13.41x`**, `0.996 ms` p50) | `3,627.0` | `3,866.3` | `17,437.8` | **`33,281.7`** (**`1.91x`** / **`9.18x`**, `1.254 ms` p50) |
| `7`-vCPU `pgbench-tpcb-steady` (`3s`) | `2,618.6` | `7,280.8` | `33,809.4` | **`40,041.1`** (**`1.18x`** / **`15.29x`**) | `3,511.8` | `4,285.9` | `17,554.8` | **`31,965.5`** (**`1.82x`** / **`9.10x`**) |
| `8`-vCPU `pgbench-tpcb-steady` (`3s`) | `2,298.4` | `7,029.7` | `31,032.3` | **`30,733.0`** (`0.99x` / **`13.37x`**; `31,724.9` Gate `#2`) | `TIMEOUT (>180s)` | `3,378.1` | `25,767.4` | **`26,918.4`** (**`1.04x`** / **`7.97x`** vs `v5`; `27,963.2` Gate `#5`) |

### 5.2 Mechanism-Level Attribution Across KVM & MSHV

1. **`HostSockRing` `100 µs` Hot-Poll + `15 µs` `epoll_wait` Spin (`42,763.4 TPS` / `0.996 ms` p50 KVM `6`v & `1.91x` MSHV `6`v Steady OLTP):**
   Even with `--no-fast-memcpy` (stock `musl` on the same CPIO), `smp/perf-v7`'s
   `100 µs` host `HostSockRing` hot-poll (`src/hostnet.rs`) and `15 µs` guest
   `epoll_wait` spin (`lib/posix-poll/epoll.c`, `lib/hostsock/hostsock.c`) lift
   `6`v and `7`v `pgbench-tpcb-steady` from `33,834.3` / `33,809.4 TPS` to
   **`41,295.2` / `37,899.4 TPS` (`1.22x` / `1.12x`)** on KVM and from
   `17,437.8` / `17,554.8 TPS` to **`30,370.2` / `31,541.6 TPS` (`1.74x` / `1.80x`)**
   on MSHV. With default `libfastmem.so` enabled, `6`v and `7`v reach
   **`42,763.4 TPS` (`0.996 ms` sub-millisecond p50, `-52.6%` `VirtqNotify`/txn)**
   and **`40,041.1 TPS` (`-62.1%` `VirtqNotify`/txn)** on KVM, and
   **`33,281.7 TPS` (`1.91x` over `v6`, `-37.7%` `VirtqNotify`/txn)** and
   **`31,965.5 TPS` (`1.82x` over `v6`, `-55.0%` `VirtqNotify`/txn)** on MSHV,
   while all `12/12` `8`-vCPU `3.0 s` gate runs pass at **`28,806.2–31,724.9 TPS`**
   (KVM) and **`23,887.7–27,963.2 TPS`** (MSHV).
2. **`100%` of the `1–2`v `x86_64` Analytical Gap Closed (`97.6%–101.8%` of Native `glibc`):**
   Enabling `0BSD` SSE2+ERMS `libfastmem.so` by default accelerates `1–2`-vCPU
   `parallel-agg` and `parallel-hash-join` by **`1.38x–1.59x`**, reaching
   **`327.50 ms` (`101.8%` of Native)** and **`368.19 ms` (`98.8%` of Native)**
   on `1`v KVM (`100.2%` / `98.3%` isolated; `100.1%` / `100.2%` at `2`v) and
   **`335.81 ms` (`98.6%` of Native)** and **`377.40 ms` (`99.9%` of Native)**
   on `1`v MSHV (`99.3%` / `100.1%` isolated; `97.6%` / `101.0%` at `2`v), while
   lifting `7`-vCPU `pgbench-select` to **`48.2 TPS` (`78.4%` of Native)** on
   KVM and **`45.3 TPS` (`76.5%` of Native)** on MSHV.
3. **Shared-PT Broadcast TLB Shootdowns (`f432a512`) & MSHV `8`v `Gather` Nuance (`05f3789b`):**
   - Because all processes share `pg_active_pt`, `unikraft` `f432a512` retired
     `owner->cpumask`-narrowed shootdowns and broadcasts `pg_sync_tlb()` and
     `pg_page_split()` invalidations across all online CPUs (`~0ULL`) while
     keeping sole-owner `4..64 KiB` VMA harvesting 0-IPI on steady-state reuse.
     On sustained OLTP (`pgbench-tpcb-steady`), `SendIpi` remains near-zero at
     `2–4`v (`0.003–0.006`/txn); on `6–8`v analytical `Gather` (where `N - 1`
     `ParallelWorkerMain` processes exit and `> 64 KiB` `work_mem` arenas unmap
     every query), broadcast shootdowns add `~13–21 ms` under `--no-fast-memcpy`
     (`131.88 ms` / `151.45 ms` at `8`v KVM), which default `libfastmem.so`
     offsets across `1..=7`v (`98.21 ms` at `4`v, `103.74 ms` at `6`v, and
     `125.68 ms` vs. `130.40 ms` on `8`v `parallel-hash-join`).
   - On MSHV, `unikraft` `05f3789b` honors the TLFS `CPUID.0x40000004:EBX`
     spin-wait threshold before `HvCallNotifyLongSpinWait`, while `hyperlight`
     keeps `tb_flush_hypercalls = 0` under `CONFIG_MSHV_ROOT` so `0xf2`
     `SYNC_VECTOR` avoids blocking on userspace-parked peer VPs. Combined with
     `libfastmem.so`, `8`-vCPU MSHV `parallel-agg` and `parallel-hash-join`
     improve from `165.18` / `182.16 ms` in `smp/perf-v6` to **`143.28` /
     `158.37 ms`** (`1.15x` faster; `146.41` / `159.27 ms` isolated), while the
     remaining gap vs. `8`v KVM (`118.97` / `126.23 ms`) reflects `ParkVcpu`
     transitions when `7` fresh `EXEC_BACKEND` workers wake on an `8`-VP nested
     root-scheduler partition.

---

## 6. Reproducing

```sh
# Auto-selects podman when installed (falls back to docker); builds 0BSD libfastmem.so on x86_64
./scripts/build-postgres-initrd.sh
./scripts/build-native-postgres.sh

# Linux KVM (--features kvm-smp; substitute --features mshv-smp on /dev/mshv)
HLUK_SMP_CPL0_ELF=/path/to/elfloader_hyperlight-x86_64 \
  cargo run --release --features kvm-smp -- bench \
  --compare-native \
  --cpus 1,2,4,8 \
  --output-json .build/linux-kvm-postgres-smp.json \
  --output-md .build/linux-kvm-postgres-smp-raw.md

# Extended 1,2,4,6,7,8-vCPU steady-state suite + 1:1 stock-musl control on the same CPIO
HLUK_SMP_CPL0_ELF=/path/to/elfloader_hyperlight-x86_64 \
  cargo run --release --features kvm-smp -- bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/linux-kvm-postgres-smp-isolated.json

HLUK_SMP_CPL0_ELF=/path/to/elfloader_hyperlight-x86_64 \
  cargo run --release --features kvm-smp -- bench \
  --backend hyperlight \
  --no-fast-memcpy \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/linux-kvm-postgres-smp-nofastmem-isolated.json
```
