# Linux x86-64 KVM & MSHV vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, `1..=8`-vCPU parallel analytical SQL scaling,
concurrent TCP throughput (`320`-transaction, `500`-transaction, and `3.0 s`
steady-state), Hyperlight per-port VM-exit telemetry, `1:1` stock-`musl`
(`--no-fast-memcpy`) vs. default `0BSD` SSE2+ERMS `libfastmem.so` attribution,
and head-to-head native Linux comparison for upstream PostgreSQL 17.4 across
both Linux `/dev/kvm` and Microsoft Hypervisor (`/dev/mshv`) on `smp/perf-v8`.

Committed raw JSON artifacts backing every table in this report live under
[`benchmarks/results/perf-v8/`](results/perf-v8/).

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
| `devigned/hyperlight-unikraft` (`smp/perf-v8`) | `acd9b2937207728e9e1d2edc87748a4e7b67dd00` |
| `devigned/hyperlight` (`smp/perf-v8`) | `81788c964ad1cf6c536443e4ef53c30595775015` |
| `devigned/app-elfloader` (`smp/perf-v8`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v8`) | `eafcc05e231ed816bf3d6ba9ee529d294e5714d7` |
| `elfloader_hyperlight-x86_64` | `8ab82ae822d515238367d8fc083a8f465128c5ea7deed29e325cc83eef60b745` (`1,126,360` B) |
| `postgres17-x86_64.cpio` (unchanged `1:1` `v7..v8` CPIO) | `473463ed4e2ed61ba0547bbaa810fd284607beb468e905ffe5ca6305a2045401` (`40,907,776` B) |

Sections 2 and 3 report default `smp/perf-v8` (`LD_PRELOAD=/usr/local/lib/libfastmem.so`
active automatically when present in `postgres17-x86_64.cpio`). Section 4
reports `1:1` `--no-fast-memcpy` runs on the **exact same `473463ed…` CPIO**
across both KVM and MSHV, alongside `smp/perf-v7 -> smp/perf-v8` `SendIpi` and
`Signal MSIs` reductions.

---

## 2. Linux KVM Results (`Linux 7.0.0-1020-azure`)

### 2.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 92.75 | 95.36 | 115.40 | 101.17 | 9.7 | 315.31 | 285172 |
| 2 | 3 | 69.75 | 69.95 | 69.98 | 69.90 | 2.3 | 277.71 | 285172 |
| 4 | 3 | 74.85 | 74.96 | 77.26 | 75.69 | 2.0 | 323.78 | 285172 |
| 8 | 3 | 93.17 | 105.85 | 121.88 | 106.97 | 2.0 | 438.82 | 285172 |

### 2.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 327.27 | 328.13 | 328.97 | 1828821 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 365.72 | 366.11 | 368.09 | 1637087 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 167.03 | 168.12 | 168.76 | 3572504 | 1.95x | 199.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 186.72 | 186.85 | 188.03 | 3205987 | 1.96x | 199.4% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 88.72 | 89.29 | 90.00 | 6718851 | 3.67x | 393.9% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 98.01 | 98.93 | 100.62 | 6057361 | 3.70x | 394.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 83.76 | 85.15 | 88.70 | 6994361 | 3.85x | 754.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 93.13 | 94.42 | 106.55 | 6196433 | 3.88x | 752.5% | `0x84f6dce2a1f6dd6c` |

### 2.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.6 | 1.00x | 342.997 | 346.045 | 100.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 7329.6 | 1.00x | 7.091 | 15.705 | 104.3% |
| `pgbench-select` | 2 | 4 | 16 | 22.4 | 1.93x | 119.301 | 364.046 | 200.4% |
| `pgbench-tpcb` | 2 | 8 | 320 | 11712.0 | 1.60x | 1.635 | 12.387 | 290.9% |
| `pgbench-select` | 4 | 4 | 16 | 42.1 | 3.62x | 92.634 | 108.183 | 398.4% |
| `pgbench-tpcb` | 4 | 8 | 320 | 17060.2 | 2.33x | 1.593 | 6.411 | 470.6% |
| `pgbench-select` | 8 | 4 | 16 | 53.3 | 4.58x | 66.066 | 93.700 | 748.6% |
| `pgbench-tpcb` | 8 | 8 | 320 | 5203.8 | 0.71x | 1.830 | 51.974 | 677.9% |

### 2.4 Hyperlight KVM SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 272 | 7 | 130 | 10 | 77 | 52 | 0 | 77 | 0 | 0 |
| `cold-boot` | 4 | 358 | 6 | 129 | 9 | 119 | 92 | 0 | 162 | 0 | 0 |
| `cold-boot` | 8 | 427 | 6 | 134 | 9 | 136 | 127 | 0 | 175 | 0 | 11 |
| `parallel-agg` | 2 | 140 | 9 | 15 | 9 | 65 | 51 | 0 | 65 | 0 | 0 |
| `parallel-hash-join` | 2 | 130 | 10 | 15 | 10 | 60 | 45 | 0 | 60 | 0 | 0 |
| `parallel-agg` | 4 | 348 | 10 | 14 | 10 | 190 | 134 | 0 | 246 | 1 | 2 |
| `parallel-hash-join` | 4 | 333 | 9 | 16 | 9 | 185 | 123 | 0 | 248 | 0 | 2 |
| `parallel-agg` | 8 | 1290 | 8 | 17 | 8 | 696 | 569 | 0 | 1049 | 3 | 6 |
| `parallel-hash-join` | 8 | 1191 | 6 | 21 | 6 | 633 | 531 | 0 | 1044 | 2 | 6 |
| `pgbench-select` | 2 | 125 | 1 | 33 | 1 | 82 | 9 | 0 | 82 | 0 | 0 |
| `pgbench-tpcb` | 2 | 363 | 1 | 344 | 1 | 11 | 7 | 0 | 11 | 0 | 0 |
| `pgbench-select` | 4 | 239 | 1 | 33 | 1 | 155 | 50 | 0 | 310 | 0 | 0 |
| `pgbench-tpcb` | 4 | 405 | 1 | 317 | 1 | 46 | 41 | 0 | 57 | 0 | 0 |
| `pgbench-select` | 8 | 415 | 1 | 34 | 1 | 283 | 97 | 0 | 1285 | 1 | 0 |
| `pgbench-tpcb` | 8 | 351 | 3 | 86 | 3 | 122 | 140 | 0 | 157 | 2 | 0 |

### 2.5 KVM Side-by-Side vs. Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 95.36 | 16.93 | +78.43 | 5.63x |
| 2 | 69.95 | 16.79 | +53.17 | 4.17x |
| 4 | 74.96 | 16.57 | +58.38 | 4.52x |
| 8 | 105.85 | 16.81 | +89.04 | 6.30x |

#### Parallel Analytical SQL: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 328.13 | 330.06 | 0.99x | 1828821 | 1817907 | 100.6% | `exact` |
| `parallel-hash-join` | 1 | 0 | 366.11 | 360.87 | 1.01x | 1637087 | 1661097 | 98.6% | `exact` |
| `parallel-agg` | 2 | 1 | 168.12 | 172.23 | 0.98x | 3572504 | 3475993 | 102.8% | `exact` |
| `parallel-hash-join` | 2 | 1 | 186.85 | 189.83 | 0.98x | 3205987 | 3160425 | 101.4% | `exact` |
| `parallel-agg` | 4 | 3 | 89.29 | 94.77 | 0.94x | 6718851 | 6355533 | 105.7% | `exact` |
| `parallel-hash-join` | 4 | 3 | 98.93 | 101.12 | 0.98x | 6057361 | 5807945 | 104.3% | `exact` |
| `parallel-agg` | 8 | 7 | 85.15 | 78.03 | 1.09x | 6994361 | 7652951 | 91.4% | `exact` |
| `parallel-hash-join` | 8 | 7 | 94.42 | 81.67 | 1.16x | 6196433 | 7282653 | 85.1% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 326.78 | 330.43 | 0.99x | 1834693 | 1815254 | 101.1% | `exact` |
| `parallel-hash-join` | 1 | 0 | 365.02 | 362.61 | 1.01x | 1643575 | 1652685 | 99.4% | `exact` |
| `parallel-agg` | 2 | 1 | 170.08 | 171.94 | 0.99x | 3481103 | 3481029 | 100.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 188.01 | 190.91 | 0.98x | 3189130 | 3140952 | 101.5% | `exact` |
| `parallel-agg` | 4 | 3 | 90.66 | 97.01 | 0.93x | 6614546 | 6208600 | 106.5% | `exact` |
| `parallel-hash-join` | 4 | 3 | 98.79 | 98.97 | 1.00x | 6061048 | 5984994 | 101.3% | `exact` |
| `parallel-agg` | 6 | 5 | 85.26 | 81.20 | 1.05x | 7037848 | 7388888 | 95.2% | `exact` |
| `parallel-hash-join` | 6 | 5 | 95.32 | 88.18 | 1.08x | 6297201 | 6735730 | 93.5% | `exact` |
| `parallel-agg` | 7 | 6 | 85.02 | 79.83 | 1.06x | 7047582 | 7411504 | 95.1% | `exact` |
| `parallel-hash-join` | 7 | 6 | 94.16 | 84.32 | 1.12x | 6344097 | 7015327 | 90.4% | `exact` |
| `parallel-agg` | 8 | 7 | 83.55 | 75.24 | 1.11x | 7122069 | 7951799 | 89.6% | `exact` |
| `parallel-hash-join` | 8 | 7 | 93.32 | 82.73 | 1.13x | 6384722 | 7233599 | 88.3% | `exact` |

#### Concurrent Multi-Client TCP: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.6 | 46.4 | 25.1% | 342.997 | 85.525 | 4.01x |
| `pgbench-tpcb` | 1 | 8 | 7329.6 | 37389.5 | 19.6% | 7.091 | 0.653 | 10.85x |
| `pgbench-select` | 2 | 4 | 22.4 | 48.7 | 46.0% | 119.301 | 53.307 | 2.24x |
| `pgbench-tpcb` | 2 | 8 | 11712.0 | 43669.8 | 26.8% | 1.635 | 0.820 | 2.00x |
| `pgbench-select` | 4 | 4 | 42.1 | 60.6 | 69.5% | 92.634 | 62.646 | 1.48x |
| `pgbench-tpcb` | 4 | 8 | 17060.2 | 42762.5 | 39.9% | 1.593 | 0.716 | 2.23x |
| `pgbench-select` | 8 | 4 | 53.3 | 58.6 | 91.0% | 66.066 | 61.137 | 1.08x |
| `pgbench-tpcb` | 8 | 8 | 5203.8 | 44057.7 | 11.8% | 1.830 | 0.743 | 2.46x |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 7388.2 | 40766.0 | 18.1% | 8.513 | 20.343 | 103.4% | 6.8% |
| 2 | 10 | 500 | 10553.8 | 42182.8 | 25.0% | 2.136 | 15.686 | 295.5% | 14.7% |
| 4 | 10 | 500 | 18455.7 | 45598.0 | 40.5% | 1.746 | 8.097 | 479.8% | 30.2% |
| 6 | 10 | 500 | 23200.6 | 43439.0 | 53.4% | 1.528 | 6.937 | 649.6% | 37.3% |
| 7 | 10 | 500 | 25578.2 | 43601.0 | 58.7% | 1.421 | 6.707 | 613.9% | 39.4% |
| 8 | 10 | 500 | 24272.8 | 46639.0 | 52.0% | 1.655 | 6.952 | 631.1% | 31.6% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v8` TPS (Default) | `v8` (`--no-fast-memcpy`) TPS | Native TPS | % of Native | `v8` p50 (ms) | `v8` p95 (ms) | Server CPU % | Client CPU % | `Signal MSIs` (`v7 -> v8`) | `v7` TPS | `v7 -> v8` Gain | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 39528 | 13161.7 | 12580.5 | 112228.8 | 11.7% | 4.664 | 7.561 | 100.2% | 3.9% | `0 -> 0` | 13240.2 | **0.99x** | 4423.6 |
| 2 | 42104 | 14022.3 | 13409.8 | 113706.6 | 12.3% | 2.500 | 5.486 | 285.7% | 15.9% | `159 -> 77` | 13958.1 | **1.00x** | 4544.1 |
| 4 | 76224 | 25392.0 | 25125.2 | 112451.6 | 22.6% | 1.419 | 2.730 | 480.4% | 40.0% | `710 -> 452` | 25885.0 | **0.98x** | 4476.4 |
| 6 | 113696 | 37883.6 | 36244.8 | 112642.6 | 33.6% | 1.113 | 1.984 | 669.7% | 45.6% | `10765 -> 4454` | 42763.4 | **0.89x** | 3188.6 |
| 7 | 107680 | 35872.2 | 43299.9 | 112558.5 | 31.9% | 1.243 | 2.198 | 649.6% | 43.8% | `21061 -> 13724` | 40041.1 | **0.90x** | 2618.6 |
| 8 | 106640 | 35520.6 | 33310.3 | 111863.7 | 31.8% | 1.531 | 2.574 | 579.9% | 37.5% | `30299 -> 17179` | 30733.0 | **1.16x** | 2298.4 |

#### `5/5` Consecutive Dedicated KVM `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 104152 | 34690.9 | 1.474 | 2.541 | 584.9% | 35.8% |
| Gate `#2` | 113840 | 37784.4 | 1.356 | 2.418 | 574.9% | 39.3% |
| Gate `#3` | 108664 | 36192.5 | 1.401 | 2.448 | 578.2% | 37.3% |
| Gate `#4` | 103872 | 34588.4 | 1.468 | 2.489 | 576.1% | 36.5% |
| Gate `#5` | 108040 | 35993.3 | 1.476 | 2.561 | 574.7% | 38.7% |
| Suite (`#6`, full `1..=8`v run) | 106640 | 35520.6 | 1.531 | 2.574 | 579.9% | 37.5% |

---

## 3. Linux MSHV Results (`Linux 6.18.58.mshv2-3.azl3`)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 91.08 | 94.05 | 114.90 | 100.01 | 9.0 | 311.28 | 285676 |
| 2 | 3 | 65.67 | 65.96 | 66.34 | 65.99 | 1.7 | 277.50 | 285676 |
| 4 | 3 | 66.66 | 67.68 | 67.89 | 67.41 | 1.0 | 312.77 | 285676 |
| 8 | 3 | 70.40 | 70.54 | 71.29 | 70.74 | 1.7 | 335.06 | 285676 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 332.24 | 333.21 | 333.86 | 1801710 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 369.66 | 370.20 | 371.69 | 1619279 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 169.87 | 170.52 | 182.67 | 3472280 | 1.95x | 199.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 190.61 | 191.44 | 193.33 | 3131098 | 1.93x | 199.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 91.17 | 91.98 | 92.68 | 6526790 | 3.62x | 392.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 102.01 | 102.53 | 108.89 | 5785258 | 3.61x | 392.4% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 87.18 | 87.58 | 90.94 | 6773722 | 3.80x | 752.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 96.26 | 98.03 | 99.02 | 6136979 | 3.78x | 757.9% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.5 | 1.00x | 346.187 | 607.140 | 100.1% |
| `pgbench-tpcb` | 1 | 8 | 320 | 6890.5 | 1.00x | 7.249 | 18.824 | 109.5% |
| `pgbench-select` | 2 | 4 | 16 | 22.1 | 1.92x | 126.907 | 363.439 | 200.6% |
| `pgbench-tpcb` | 2 | 8 | 320 | 8843.0 | 1.28x | 2.678 | 13.436 | 277.2% |
| `pgbench-select` | 4 | 4 | 16 | 42.1 | 3.65x | 94.654 | 107.199 | 399.2% |
| `pgbench-tpcb` | 4 | 8 | 320 | 15941.8 | 2.31x | 1.908 | 6.949 | 481.4% |
| `pgbench-select` | 8 | 4 | 16 | 52.0 | 4.51x | 70.388 | 92.857 | 759.2% |
| `pgbench-tpcb` | 8 | 8 | 320 | 15424.1 | 2.24x | 1.772 | 7.228 | 604.9% |

### 3.4 Hyperlight MSHV SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 291 | 5 | 141 | 8 | 82 | 57 | 1 | 82 | 0 | 0 |
| `cold-boot` | 4 | 359 | 3 | 141 | 6 | 112 | 91 | 0 | 145 | 0 | 0 |
| `cold-boot` | 8 | 443 | 5 | 141 | 8 | 142 | 131 | 0 | 178 | 0 | 9 |
| `parallel-agg` | 2 | 139 | 4 | 20 | 4 | 65 | 50 | 0 | 65 | 0 | 0 |
| `parallel-hash-join` | 2 | 144 | 4 | 20 | 4 | 67 | 53 | 0 | 67 | 0 | 0 |
| `parallel-agg` | 4 | 360 | 6 | 18 | 6 | 207 | 129 | 0 | 273 | 0 | 0 |
| `parallel-hash-join` | 4 | 341 | 7 | 18 | 7 | 194 | 122 | 0 | 261 | 0 | 0 |
| `parallel-agg` | 8 | 1204 | 5 | 21 | 5 | 666 | 512 | 0 | 1069 | 2 | 0 |
| `parallel-hash-join` | 8 | 1205 | 4 | 20 | 4 | 660 | 521 | 0 | 1048 | 0 | 0 |
| `pgbench-select` | 2 | 128 | 1 | 36 | 1 | 74 | 17 | 0 | 74 | 0 | 0 |
| `pgbench-tpcb` | 2 | 360 | 1 | 353 | 1 | 4 | 2 | 0 | 4 | 0 | 0 |
| `pgbench-select` | 4 | 193 | 1 | 35 | 1 | 128 | 29 | 0 | 317 | 0 | 0 |
| `pgbench-tpcb` | 4 | 373 | 1 | 333 | 1 | 21 | 18 | 0 | 26 | 0 | 0 |
| `pgbench-select` | 8 | 445 | 1 | 33 | 1 | 300 | 111 | 0 | 1298 | 0 | 0 |
| `pgbench-tpcb` | 8 | 460 | 2 | 158 | 2 | 139 | 161 | 0 | 168 | 2 | 0 |

### 3.5 MSHV Side-by-Side vs. Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 94.05 | 16.75 | +77.30 | 5.62x |
| 2 | 65.96 | 16.26 | +49.69 | 4.06x |
| 4 | 67.68 | 16.68 | +51.00 | 4.06x |
| 8 | 70.54 | 16.47 | +54.07 | 4.28x |

#### Parallel Analytical SQL: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 333.21 | 328.15 | 1.02x | 1801710 | 1826336 | 98.7% | `exact` |
| `parallel-hash-join` | 1 | 0 | 370.20 | 371.89 | 1.00x | 1619279 | 1613142 | 100.4% | `exact` |
| `parallel-agg` | 2 | 1 | 170.52 | 168.89 | 1.01x | 3472280 | 3545279 | 97.9% | `exact` |
| `parallel-hash-join` | 2 | 1 | 191.44 | 194.78 | 0.98x | 3131098 | 3076366 | 101.8% | `exact` |
| `parallel-agg` | 4 | 3 | 91.98 | 93.98 | 0.98x | 6526790 | 6331263 | 103.1% | `exact` |
| `parallel-hash-join` | 4 | 3 | 102.53 | 111.64 | 0.92x | 5785258 | 5319880 | 108.7% | `exact` |
| `parallel-agg` | 8 | 7 | 87.58 | 76.97 | 1.14x | 6773722 | 7851008 | 86.3% | `exact` |
| `parallel-hash-join` | 8 | 7 | 98.03 | 84.70 | 1.16x | 6136979 | 7058310 | 86.9% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 333.52 | 326.11 | 1.02x | 1798038 | 1837434 | 97.9% | `exact` |
| `parallel-hash-join` | 1 | 0 | 371.66 | 370.71 | 1.00x | 1611958 | 1617521 | 99.7% | `exact` |
| `parallel-agg` | 2 | 1 | 169.71 | 171.91 | 0.99x | 3529733 | 3493228 | 101.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 191.75 | 196.60 | 0.98x | 3131851 | 3049175 | 102.7% | `exact` |
| `parallel-agg` | 4 | 3 | 91.42 | 93.18 | 0.98x | 6557717 | 6458692 | 101.5% | `exact` |
| `parallel-hash-join` | 4 | 3 | 101.58 | 107.54 | 0.94x | 5912768 | 5445431 | 108.6% | `exact` |
| `parallel-agg` | 6 | 5 | 89.17 | 80.90 | 1.10x | 6726879 | 7179601 | 93.7% | `exact` |
| `parallel-hash-join` | 6 | 5 | 98.87 | 90.50 | 1.09x | 6078874 | 6560230 | 92.7% | `exact` |
| `parallel-agg` | 7 | 6 | 88.10 | 78.28 | 1.13x | 6808321 | 7552971 | 90.1% | `exact` |
| `parallel-hash-join` | 7 | 6 | 97.64 | 86.95 | 1.12x | 6106366 | 6879754 | 88.8% | `exact` |
| `parallel-agg` | 8 | 7 | 90.15 | 74.31 | 1.21x | 6558282 | 7913498 | 82.9% | `exact` |
| `parallel-hash-join` | 8 | 7 | 98.87 | 81.44 | 1.21x | 5866077 | 7242070 | 81.0% | `exact` |

#### Concurrent Multi-Client TCP: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.5 | 45.3 | 25.4% | 346.187 | 87.300 | 3.97x |
| `pgbench-tpcb` | 1 | 8 | 6890.5 | 38161.2 | 18.1% | 7.249 | 0.906 | 8.00x |
| `pgbench-select` | 2 | 4 | 22.1 | 49.6 | 44.7% | 126.907 | 61.615 | 2.06x |
| `pgbench-tpcb` | 2 | 8 | 8843.0 | 38777.5 | 22.8% | 2.678 | 0.842 | 3.18x |
| `pgbench-select` | 4 | 4 | 42.1 | 62.6 | 67.2% | 94.654 | 63.309 | 1.50x |
| `pgbench-tpcb` | 4 | 8 | 15941.8 | 42009.8 | 37.9% | 1.908 | 0.797 | 2.39x |
| `pgbench-select` | 8 | 4 | 52.0 | 56.8 | 91.5% | 70.388 | 61.041 | 1.15x |
| `pgbench-tpcb` | 8 | 8 | 15424.1 | 32960.2 | 46.8% | 1.772 | 0.973 | 1.82x |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 7343.6 | 45566.0 | 16.1% | 8.507 | 21.477 | 88.1% | 3.6% |
| 2 | 10 | 500 | 9311.3 | 40036.8 | 23.3% | 2.296 | 19.672 | 279.3% | 11.4% |
| 4 | 10 | 500 | 16268.6 | 36760.0 | 44.3% | 2.148 | 8.480 | 455.5% | 34.9% |
| 6 | 10 | 500 | 17307.0 | 40971.7 | 42.2% | 2.025 | 7.916 | 553.8% | 29.7% |
| 7 | 10 | 500 | 20296.3 | 44750.8 | 45.4% | 1.779 | 7.485 | 649.5% | 35.2% |
| 8 | 10 | 500 | 19548.2 | 43440.6 | 45.0% | 2.076 | 9.064 | 625.5% | 26.4% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v8` TPS (Default) | `v8` (`--no-fast-memcpy`) TPS | Native TPS | % of Native | `v8` p50 (ms) | `v8` p95 (ms) | Server CPU % | Client CPU % | `Signal MSIs` (`v7 -> v8`) | `v7` TPS | `v7 -> v8` Gain | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 37288 | 12409.0 | 11811.6 | 105103.1 | 11.8% | 4.969 | 8.157 | 99.8% | 3.8% | `0 -> 0` | 12405.7 | **1.00x** | 4381.8 |
| 2 | 34416 | 11461.7 | 10970.7 | 69584.6 | 16.5% | 2.580 | 7.864 | 281.7% | 16.0% | `96 -> 47` | 11624.6 | **0.99x** | 3654.8 |
| 4 | 64000 | 21324.3 | 20925.2 | 104428.8 | 20.4% | 1.706 | 3.175 | 476.1% | 35.4% | `710 -> 289` | 21916.7 | **0.97x** | 4126.7 |
| 6 | 98728 | 32891.1 | 31300.9 | 103873.4 | 31.7% | 1.276 | 2.391 | 652.6% | 40.6% | `7504 -> 4119` | 33281.7 | **0.99x** | 3627.0 |
| 7 | 98352 | 32761.2 | 30543.5 | 104701.4 | 31.3% | 1.397 | 2.574 | 617.9% | 45.2% | `17113 -> 12291` | 31965.5 | **1.02x** | 3511.8 |
| 8 | 102232 | 34058.0 | 28397.5 | 103600.0 | 32.9% | 1.411 | 2.601 | 551.7% | 40.9% | `32763 -> 14334` | 26918.4 | **1.27x** | `TIMEOUT (>180s)` |

#### `5/5` Consecutive Dedicated MSHV `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 87840 | 29263.3 | 1.632 | 3.049 | 560.0% | 37.9% |
| Gate `#2` | 92328 | 30749.7 | 1.620 | 2.918 | 567.8% | 39.8% |
| Gate `#3` | 91584 | 30506.2 | 1.596 | 2.873 | 562.3% | 38.7% |
| Gate `#4` | 87488 | 29130.6 | 1.682 | 3.122 | 563.7% | 37.8% |
| Gate `#5` | 93944 | 31291.6 | 1.562 | 2.866 | 555.6% | 39.6% |
| Suite (`#6`, full `1..=8`v run) | 102232 | 34058.0 | 1.411 | 2.601 | 551.7% | 40.9% |

---

## 4. `SendIpi` / `Signal MSIs` Collapse & `1:1` `--no-fast-memcpy` vs. Default `libfastmem.so` (`473463ed…` CPIO)

In `smp/perf-v7`, broadcasting every shared-page-table `munmap` and worker-exit
TLB invalidation across all online CPUs (`~0ULL`) generated `1,926–5,171`
`SendIpi` exits (`5,039–24,040` `Signal MSIs`) per analytical cell and
`1,349–2,924` `SendIpi` exits (`3,953–18,738` `Signal MSIs`) per `pgbench-select`
cell. In `smp/perf-v8`, `unikraft` `eafcc05e` introduces an `x86_64` shared-`CR3`
lazy TLB unmap quarantine (`UK_VMA_FLAG_QUARANTINE`, `<= 64` VMAs / `32 MiB`,
retaining emptied user L0/L1/L2 page tables on `pg_active_pt` so `2 MiB` THP
quarantine unmaps never leave stale remote paging-structure caches, with local
`invlpg`/`ukplat_smp_flush_local()` on sole-owner `mprotect` and piggyback drain
on `pt->sync.full_flush_seq`). Table 4 compares `smp/perf-v7` default against
`smp/perf-v8` `--no-fast-memcpy` and `smp/perf-v8` default on the identical
`473463ed…` CPIO (`--isolate-server`):

| Host | Workload | vCPUs / `N` | `v7` Default (`473463ed`) | `v8` `--no-fast-memcpy` (`473463ed`) | `v8` Default `libfastmem.so` (`473463ed`) | Native `glibc` | `SendIpi` (`v7 -> v8`) | `Signal MSIs` (`v7 -> v8`) | `v8` `% of Native` | Digest Parity |
|---|---|---:|---:|---:|---:|---:|---|---|---:|---|
| KVM | `parallel-agg` (p50) | 1 | 329.21 ms | 464.91 ms | **326.78 ms** | 330.43 ms | `0 -> 0` | `0 -> 0` | **101.1%** | `exact` |
| KVM | `parallel-agg` (p50) | 2 | 172.16 ms | 238.69 ms | **170.08 ms** | 171.94 ms | `670 -> 78` (`-88.4%`) | `670 -> 78` (`-88.4%`) | **100.0%** | `exact` |
| KVM | `parallel-agg` (p50) | 4 | 98.52 ms | 122.61 ms | **90.66 ms** | 97.01 ms | `1926 -> 189` (`-90.2%`) | `5039 -> 248` (`-95.1%`) | **106.5%** | `exact` |
| KVM | `parallel-agg` (p50) | 6 | 103.74 ms | 109.85 ms | **85.26 ms** | 81.20 ms | `3341 -> 374` (`-88.8%`) | `12559 -> 577` (`-95.4%`) | **95.2%** | `exact` |
| KVM | `parallel-agg` (p50) | 7 | 108.98 ms | 106.70 ms | **85.02 ms** | 79.83 ms | `4254 -> 591` (`-86.1%`) | `17552 -> 922` (`-94.7%`) | **95.1%** | `exact` |
| KVM | `parallel-agg` (p50) | 8 | 114.96 ms | 102.96 ms | **83.55 ms** | 75.24 ms | `4978 -> 668` (`-86.6%`) | `22903 -> 1106` (`-95.2%`) | **89.6%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 1 | 367.78 ms | 584.05 ms | **365.02 ms** | 362.61 ms | `0 -> 0` | `0 -> 0` | **99.4%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 2 | 190.49 ms | 293.29 ms | **188.01 ms** | 190.91 ms | `697 -> 81` (`-88.4%`) | `697 -> 81` (`-88.4%`) | **101.5%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 4 | 109.40 ms | 151.04 ms | **98.79 ms** | 98.97 ms | `1997 -> 200` (`-90.0%`) | `5156 -> 251` (`-95.1%`) | **101.3%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 6 | 113.40 ms | 132.24 ms | **95.32 ms** | 88.18 ms | `3521 -> 398` (`-88.7%`) | `13318 -> 621` (`-95.3%`) | **93.5%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 7 | 120.34 ms | 125.60 ms | **94.16 ms** | 84.32 ms | `4331 -> 538` (`-87.6%`) | `18168 -> 855` (`-95.3%`) | **90.4%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 8 | 125.68 ms | 121.22 ms | **93.32 ms** | 82.73 ms | `5171 -> 720` (`-86.1%`) | `23038 -> 1159` (`-95.0%`) | **88.3%** | `exact` |
| KVM | `pgbench-select` (TPS) | 1 | 11.7 | 6.9 | **11.7** | 45.5 | `0 -> 0` | `0 -> 0` | **25.6%** | `exact` |
| KVM | `pgbench-select` (TPS) | 2 | 21.8 | 13.4 | **22.4** | 45.3 | `939 -> 84` (`-91.1%`) | `938 -> 84` (`-91.0%`) | **49.5%** | `exact` |
| KVM | `pgbench-select` (TPS) | 4 | 39.9 | 26.3 | **43.2** | 58.1 | `1437 -> 121` (`-91.6%`) | `4189 -> 287` (`-93.1%`) | **74.3%** | `exact` |
| KVM | `pgbench-select` (TPS) | 6 | 46.0 | 31.9 | **50.2** | 59.2 | `1440 -> 155` (`-89.2%`) | `6713 -> 505` (`-92.5%`) | **84.9%** | `exact` |
| KVM | `pgbench-select` (TPS) | 7 | 48.2 | 34.1 | **53.7** | 60.5 | `1470 -> 197` (`-86.6%`) | `7827 -> 615` (`-92.1%`) | **88.7%** | `exact` |
| KVM | `pgbench-select` (TPS) | 8 | 43.5 | 36.7 | **53.5** | 59.8 | `2924 -> 307` (`-89.5%`) | `18738 -> 1245` (`-93.4%`) | **89.4%** | `exact` |
| MSHV | `parallel-agg` (p50) | 1 | 334.07 ms | 467.69 ms | **333.52 ms** | 326.11 ms | `0 -> 0` | `0 -> 0` | **97.9%** | `exact` |
| MSHV | `parallel-agg` (p50) | 2 | 176.86 ms | 238.04 ms | **169.71 ms** | 171.91 ms | `663 -> 73` (`-89.0%`) | `663 -> 72` (`-89.1%`) | **101.0%** | `exact` |
| MSHV | `parallel-agg` (p50) | 4 | 109.48 ms | 126.63 ms | **91.42 ms** | 93.18 ms | `1960 -> 205` (`-89.5%`) | `5110 -> 265` (`-94.8%`) | **101.5%** | `exact` |
| MSHV | `parallel-agg` (p50) | 6 | 123.79 ms | 114.95 ms | **89.17 ms** | 80.90 ms | `3385 -> 386` (`-88.6%`) | `12828 -> 580` (`-95.5%`) | **93.7%** | `exact` |
| MSHV | `parallel-agg` (p50) | 7 | 131.39 ms | 109.41 ms | **88.10 ms** | 78.28 ms | `4142 -> 505` (`-87.8%`) | `17594 -> 791` (`-95.5%`) | **90.1%** | `exact` |
| MSHV | `parallel-agg` (p50) | 8 | 146.41 ms | 110.01 ms | **90.15 ms** | 74.31 ms | `4972 -> 648` (`-87.0%`) | `23265 -> 1013` (`-95.6%`) | **82.9%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 1 | 376.47 ms | 587.75 ms | **371.66 ms** | 370.71 ms | `0 -> 0` | `0 -> 0` | **99.7%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 2 | 197.18 ms | 297.93 ms | **191.75 ms** | 196.60 ms | `662 -> 69` (`-89.6%`) | `662 -> 69` (`-89.6%`) | **102.7%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 4 | 120.14 ms | 158.35 ms | **101.58 ms** | 107.54 ms | `1996 -> 195` (`-90.2%`) | `5255 -> 266` (`-94.9%`) | **108.6%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 6 | 133.67 ms | 137.46 ms | **98.87 ms** | 90.50 ms | `3487 -> 395` (`-88.7%`) | `13242 -> 609` (`-95.4%`) | **92.7%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 7 | 146.45 ms | 129.76 ms | **97.64 ms** | 86.95 ms | `4281 -> 518` (`-87.9%`) | `18135 -> 850` (`-95.3%`) | **88.8%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 8 | 159.27 ms | 125.85 ms | **98.87 ms** | 81.44 ms | `5133 -> 647` (`-87.4%`) | `24040 -> 1014` (`-95.8%`) | **81.0%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 1 | 11.4 | 6.8 | **11.5** | 44.5 | `0 -> 0` | `0 -> 0` | **25.9%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 2 | 21.3 | 13.1 | **22.0** | 48.4 | `876 -> 86` (`-90.2%`) | `876 -> 86` (`-90.2%`) | **45.4%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 4 | 39.1 | 25.4 | **41.2** | 61.2 | `1349 -> 123` (`-90.9%`) | `3953 -> 297` (`-92.5%`) | **67.3%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 6 | 42.9 | 31.5 | **48.4** | 60.1 | `1514 -> 141` (`-90.7%`) | `7017 -> 451` (`-93.6%`) | **80.5%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 7 | 45.3 | 34.0 | **52.7** | 59.4 | `1457 -> 186` (`-87.2%`) | `7682 -> 619` (`-91.9%`) | **88.7%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 8 | 39.1 | 35.6 | **51.3** | 58.3 | `2744 -> 286` (`-89.6%`) | `17346 -> 1230` (`-92.9%`) | **88.0%** | `exact` |

---

## 5. `smp/perf-v4 -> smp/perf-v6 -> smp/perf-v7 -> smp/perf-v8` Linux Progression & Architectural Findings

### 5.1 Measured `smp/perf-v4 -> smp/perf-v6 -> smp/perf-v7 -> smp/perf-v8` Progression

| Metric | KVM `v4 -> v6 -> v7` | **KVM `v8`** (`v7 -> v8` / `v4 -> v8`) | MSHV `v4 -> v6 -> v7` | **MSHV `v8`** (`v7 -> v8` / `v4 -> v8`) |
|---|---|---|---|---|
| `2`-vCPU Cold Boot p50 | `126.40 -> 79.66 -> 81.39 ms` | **`69.95 ms`** (**`1.16x`** / **`1.81x`**) | `124.24 -> 72.98 -> 75.34 ms` | **`65.96 ms`** (**`1.14x`** / **`1.88x`**) |
| `4`-vCPU Cold Boot p50 | `134.61 -> 85.85 -> 83.36 ms` | **`74.96 ms`** (**`1.11x`** / **`1.80x`**) | `148.29 -> 73.89 -> 78.62 ms` | **`67.68 ms`** (**`1.16x`** / **`2.19x`**) |
| `1`-vCPU `parallel-agg` p50 | `474.54 -> 474.43 -> 327.50 ms` | **`328.13 ms`** (`100.6%` Nat) | `467.82 -> 463.94 -> 335.81 ms` | **`333.21 ms`** (`98.7%` Nat) |
| `4`-vCPU `parallel-agg` p50 | `155.49 -> 126.77 -> 98.21 ms` | **`89.29 ms`** (**`1.10x`**, **`105.7%` Nat**) | `159.69 -> 127.83 -> 109.67 ms` | **`91.98 ms`** (**`1.19x`**, **`103.1%` Nat**) |
| `4`-vCPU `parallel-hash-join` p50 | `188.43 -> 155.81 -> 108.82 ms` | **`98.93 ms`** (**`1.10x`**, **`104.3%` Nat**) | `191.27 -> 159.50 -> 122.24 ms` | **`102.53 ms`** (**`1.19x`**, **`108.7%` Nat**) |
| `8`-vCPU `parallel-agg` p50 | `257.70 -> 108.47 -> 118.97 ms` | **`85.15 ms`** (**`1.40x`** / **`3.03x`**, `91.4%` Nat) | `266.21 -> 165.18 -> 143.28 ms` | **`87.58 ms`** (**`1.64x`** / **`3.04x`**, `86.3%` Nat) |
| `8`-vCPU `parallel-hash-join` p50 | `290.16 -> 127.68 -> 126.23 ms` | **`94.42 ms`** (**`1.34x`** / **`3.07x`**, `85.1%` Nat) | `290.10 -> 182.16 -> 158.37 ms` | **`98.03 ms`** (**`1.62x`** / **`2.96x`**, `86.9%` Nat) |
| `8`-vCPU `pgbench-select` TPS | `22.1 -> 36.2 -> 43.9` | **`53.3 TPS`** (**`1.21x`** / **`2.41x`**, **`91.0%` Nat**) | `19.4 -> 34.6 -> 37.0` | **`52.0 TPS`** (**`1.40x`** / **`2.68x`**, **`91.5%` Nat**) |
| `8`-vCPU `500`-txn `pgbench-tpcb` | `— -> — -> 14,321.3` | **`24,272.8 TPS`** (**`1.69x`**, `52.0%` Nat) | `— -> 6,355.2 -> 9,322.0` | **`19,548.2 TPS`** (**`2.10x`**, `45.0%` Nat) |
| `8`-vCPU `pgbench-tpcb-steady` (`3s`) | `2,298.4 -> 31,032.3 -> 30,733.0` | **`35,520.6 TPS`** (**`1.16x`** / **`15.45x`**, `37,784.4` Gate `#2`) | `TIMEOUT -> 25,767.4 -> 26,918.4` | **`34,058.0 TPS`** (**`1.27x`** / **`10.08x`** vs `v5`) |

### 5.2 Mechanism-Level Attribution Across KVM & MSHV

1. **`x86_64` Shared-`CR3` Lazy TLB Quarantine + Retained L0/L1/L2 THP Page Tables (`-86%` to `-96%` Fewer `SendIpi` & `Signal MSIs`; `101%–109%` of Native at `4`v; `1.62x–1.64x` MSHV `8`v `Gather`):**
   Quarantining sole-owner and exiting worker VMAs until a piggyback global
   flush or `32 MiB` watermark (`lib/ukvmem/vmem.c`, `lib/ukpaging/paging.c`,
   `lib/posix-process/memory.c`) eliminates **`-86.1%` to `-91.6%` of `SendIpi`
   exits** and **`-88.4%` to `-95.8%` of `Signal MSIs`** (`-91.9%` to `-95.8%`
   across `4..=8` vCPUs) across all `2..=8`-vCPU analytical and `pgbench-select`
   cells:
   - At `4` vCPUs, `parallel-agg` and `parallel-hash-join` reach **`89.29 ms`
     (`105.7%` of Native)** and **`98.93 ms` (`104.3%` of Native)** on KVM
     (`106.5%` and `101.3%` isolated) and **`91.98 ms` (`103.1%` of Native)**
     and **`102.53 ms` (`108.7%` of Native)** on MSHV (`101.5%` and `108.6%`
     isolated), **matching or outperforming native host PostgreSQL 17.4**.
   - At `8` vCPUs on KVM, `parallel-agg` and `parallel-hash-join` accelerate
     **`1.34x–1.40x`** over `smp/perf-v7` to **`85.15 ms` (`91.4%` of Native)**
     and **`94.42 ms` (`85.1%` of Native; `83.55 ms` / `93.32 ms` = `89.6%` /
     `88.3%` Native isolated)**.
   - At `8` vCPUs on MSHV, eliminating broadcast TLB shootdowns during `7`-worker
     `EXEC_BACKEND` teardown cuts `ParkVcpu` exits in half (`1,117 -> 485`,
     **`-56.6%`**) and accelerates `parallel-agg` and `parallel-hash-join` by
     **`1.64x` and `1.62x`** (`143.28 -> 87.58 ms` = **`86.3%` of Native**;
     `158.37 -> 98.03 ms` = **`86.9%` of Native**), retiring the nested MSHV
     root-scheduler `Gather` penalty observed in `smp/perf-v6` and `smp/perf-v7`.
2. **Direct Idle-CPU Wake Placement (`schedcoop_wake_place`) + `8 µs` Pre-Park Poll (`91%` of Native `8`v `pgbench-select` & `29.1k–37.8k TPS` `8`v Steady OLTP):**
   - `8`-vCPU `pgbench-select` climbs **`1.21x`** on KVM (`43.9 -> 53.3 TPS` =
     **`91.0%` of Native**) and **`1.40x`** on MSHV (`37.0 -> 52.0 TPS` =
     **`91.5%` of Native**), with `Signal MSIs` dropping **`-92.9%` to `-93.4%`**.
   - `500`-transaction `pgbench-tpcb` (`10` clients x `50` txns) jumps
     **`1.27x–1.69x`** across `4..=8`v on KVM (peaking at **`25,578.2 TPS` /
     `58.7%` Native** at `7`v and **`24,272.8 TPS` / `1.69x`** at `8`v) and
     **`1.38x–2.10x`** across `4..=8`v on MSHV (reaching **`20,296.3 TPS` /
     `1.91x`** at `7`v and **`19,548.2 TPS` / `2.10x`** at `8`v; canonical
     `320`-txn `8`v MSHV jumps **`4.38x`** from `3,521.1` to **`15,424.1 TPS`**).
   - Across all `12/12` `8`-vCPU `3.0 s` `pgbench-tpcb-steady` runs (`5/5`
     dedicated gates + `#6` full suite on each host), KVM delivers
     **`34,588.4–37,784.4 TPS`** (`35,520.6 TPS` in `#6`, **`1.16x`** over `v7`,
     `-43.3%` `Signal MSIs`, while `7`v `--no-fast-memcpy` reaches
     **`43,299.9 TPS`**) and MSHV delivers **`29,130.6–34,058.0 TPS`**
     (`34,058.0 TPS` / `1.411 ms` p50 in `#6`, **`1.27x`** over `v7`, **`-56.2%`
     `Signal MSIs`**).
3. **`O(1)` `ramfs` Dentry Hash + Single-Walk `ukcpio` (`65.4–71.0 ms` MSHV & `70.0–88.8 ms` KVM SMP Cold Boot):**
   Unpacking the `39.0 MiB` (`40,907,776` B) `postgres17-x86_64.cpio` with single-walk
   descriptor `fchmod`/`utimensat` and `O(1)` FNV-1a directory lookups cuts boot
   `SendIpi` exits by **`-59.0%` to `-69.2%`** across `2..=8` vCPUs, lowering
   `2`-vCPU cold boot to **`69.95 ms`** on KVM (**`1.16x`** faster than `v7`)
   and **`65.96 ms`** on MSHV (`65.44–71.02 ms` across all `2..=8`v isolated
   MSHV boots; `71.20–88.80 ms` across all `2..=8`v isolated KVM boots).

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
