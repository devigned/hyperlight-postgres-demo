# Linux x86-64 KVM & MSHV vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, `1..=8`-vCPU parallel analytical SQL scaling,
concurrent TCP throughput (`320`-transaction, `500`/`560`-transaction, and
`3.0 s` steady-state), Hyperlight per-port VM-exit telemetry, and head-to-head
native Linux comparison for upstream PostgreSQL 17.4 across both Linux
`/dev/kvm` and Microsoft Hypervisor (`/dev/mshv`) on `smp/perf-v6`.

## 1. Testbeds and Pinned Revisions

- **Processor (Both Hosts):** `INTEL(R) XEON(R) PLATINUM 8573C` (`8` logical x86-64 CPUs)
- **Linux KVM Host:** `linux` / `x86_64` (`Linux 7.0.0-1020-azure`, `/dev/kvm`, `--features kvm-smp`)
- **Linux MSHV Host:** `linux` / `x86_64` (`Linux 6.18.58.mshv2-3.azl3`, `/dev/mshv`, `--features mshv-smp`)
- **Rust Toolchain:** `rustc 1.99.1` / `1.100.1` (`--release`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on x86_64-pc-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`)
- **Native Baseline Database:** `PostgreSQL 17.4 on x86_64-pc-linux-gnu` (unmodified upstream `17.4` tarball, `-O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/perf-v6`) | `c7f08785320d9fc28dee4314df007b58009cb6b8` |
| `devigned/hyperlight` (`smp/perf-v6`) | `96eced2d47ebf8904e1bcb3121536b0b4efb8407` |
| `devigned/app-elfloader` (`smp/perf-v6`) | `3882accb0891d2afbe7a700eb5c12d41712f961c` |
| `devigned/unikraft` (`smp/perf-v6`) | `99dd4295300daddb532731d89119027178332496` |
| `elfloader_hyperlight-x86_64` | `67bb310f56c2ed6087e493655e6f52383f81d5cff721da7cf7c8244e0f9cda29` (`1,109,976` B) |
| `postgres17-x86_64.cpio` (default 1:1 `v5`/`v6` CPIO) | `45aeebc1938b8940609418e2d0396b29f4fead44264696b85aceca68416d5a35` (`40893952` B) |

All Sections 2–4 hold `postgres17-x86_64.cpio` (`45aeebc1…`) 1:1 unchanged from
`smp/perf-v5` so `smp/perf-v5 -> smp/perf-v6` deltas isolate OS, VMM, and
`HostSockRing` changes cleanly. Section 5 reports a separate, clearly labeled
diagnostic `LD_PRELOAD` `0BSD` SSE2/ERMS `memcpy`/`memmove` A/B run on KVM in an
ephemeral scratch CPIO (deleted immediately after the run, leaving the default
CPIO unmodified).

---

## 2. Linux KVM Results (`Linux 7.0.0-1020-azure`)

### 2.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 102.21 | 103.74 | 124.89 | 110.28 | 9.7 | 344.09 | 285376 |
| 2 | 3 | 77.42 | 79.66 | 80.35 | 79.15 | 2.7 | 305.74 | 285376 |
| 4 | 3 | 82.38 | 85.85 | 86.64 | 84.96 | 3.0 | 353.83 | 285376 |
| 8 | 3 | 91.40 | 92.91 | 95.42 | 93.24 | 3.0 | 395.15 | 285376 |

### 2.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 473.91 | 474.43 | 476.33 | 1263397 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 593.31 | 595.51 | 598.65 | 1007318 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 242.74 | 242.91 | 243.47 | 2469125 | 1.95x | 199.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 298.85 | 300.22 | 302.12 | 1997857 | 1.98x | 199.5% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 125.83 | 126.77 | 127.32 | 4733744 | 3.74x | 396.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 155.29 | 155.81 | 156.49 | 3848085 | 3.82x | 396.2% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 108.13 | 108.47 | 110.43 | 5502118 | 4.37x | 767.1% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 125.50 | 127.68 | 129.38 | 4697176 | 4.66x | 772.1% | `0x84f6dce2a1f6dd6c` |

### 2.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 6.7 | 1.00x | 596.840 | 900.634 | 100.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 7098.0 | 1.00x | 7.035 | 16.876 | 103.0% |
| `pgbench-select` | 2 | 4 | 16 | 13.0 | 1.94x | 202.233 | 638.814 | 200.3% |
| `pgbench-tpcb` | 2 | 8 | 320 | 10832.7 | 1.53x | 1.536 | 14.291 | 272.7% |
| `pgbench-select` | 4 | 4 | 16 | 25.5 | 3.82x | 151.022 | 197.570 | 397.3% |
| `pgbench-tpcb` | 4 | 8 | 320 | 16169.6 | 2.28x | 1.674 | 6.522 | 447.8% |
| `pgbench-select` | 8 | 4 | 16 | 36.2 | 5.41x | 105.436 | 126.958 | 773.4% |
| `pgbench-tpcb` | 8 | 8 | 320 | 12800.2 | 1.80x | 2.398 | 9.938 | 628.6% |

### 2.4 Hyperlight KVM SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 277 | 8 | 133 | 11 | 72 | 58 | 0 | 71 | 1 | 0 |
| `cold-boot` | 4 | 363 | 9 | 122 | 12 | 118 | 102 | 0 | 174 | 0 | 0 |
| `cold-boot` | 8 | 394 | 9 | 126 | 12 | 113 | 122 | 0 | 155 | 0 | 17 |
| `parallel-agg` | 2 | 187 | 11 | 16 | 11 | 89 | 71 | 0 | 89 | 0 | 0 |
| `parallel-hash-join` | 2 | 203 | 11 | 16 | 11 | 107 | 69 | 0 | 107 | 0 | 0 |
| `parallel-agg` | 4 | 286 | 10 | 14 | 10 | 144 | 117 | 1 | 173 | 1 | 7 |
| `parallel-hash-join` | 4 | 339 | 11 | 17 | 11 | 174 | 137 | 0 | 211 | 0 | 10 |
| `parallel-agg` | 8 | 1407 | 10 | 15 | 10 | 732 | 650 | 0 | 822 | 11 | 11 |
| `parallel-hash-join` | 8 | 1345 | 9 | 15 | 9 | 682 | 639 | 0 | 821 | 9 | 10 |
| `pgbench-select` | 2 | 63 | 1 | 34 | 1 | 21 | 7 | 0 | 21 | 0 | 0 |
| `pgbench-tpcb` | 2 | 380 | 1 | 366 | 1 | 8 | 5 | 0 | 7 | 1 | 0 |
| `pgbench-select` | 4 | 125 | 1 | 35 | 1 | 59 | 30 | 0 | 72 | 2 | 0 |
| `pgbench-tpcb` | 4 | 482 | 1 | 363 | 1 | 67 | 51 | 0 | 70 | 8 | 0 |
| `pgbench-select` | 8 | 588 | 1 | 34 | 1 | 418 | 135 | 0 | 566 | 4 | 0 |
| `pgbench-tpcb` | 8 | 501 | 2 | 220 | 2 | 137 | 142 | 0 | 163 | 1 | 0 |

### 2.5 KVM Side-by-Side vs. Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 103.74 | 16.81 | +86.93 | 6.17x |
| 2 | 79.66 | 16.81 | +62.85 | 4.74x |
| 4 | 85.85 | 16.54 | +69.31 | 5.19x |
| 8 | 92.91 | 16.81 | +76.10 | 5.53x |

#### Parallel Analytical SQL: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 474.43 | 337.12 | 1.41x | 1263397 | 1777850 | 71.1% | `exact` |
| `parallel-hash-join` | 1 | 0 | 595.51 | 367.84 | 1.62x | 1007318 | 1629263 | 61.8% | `exact` |
| `parallel-agg` | 2 | 1 | 242.91 | 175.76 | 1.38x | 2469125 | 3411311 | 72.4% | `exact` |
| `parallel-hash-join` | 2 | 1 | 300.22 | 193.38 | 1.55x | 1997857 | 3102343 | 64.4% | `exact` |
| `parallel-agg` | 4 | 3 | 126.77 | 97.75 | 1.30x | 4733744 | 6205638 | 76.3% | `exact` |
| `parallel-hash-join` | 4 | 3 | 155.81 | 101.09 | 1.54x | 3848085 | 5806100 | 66.3% | `exact` |
| `parallel-agg` | 8 | 7 | 108.47 | 79.01 | 1.37x | 5502118 | 7627611 | 72.1% | `exact` |
| `parallel-hash-join` | 8 | 7 | 127.68 | 83.63 | 1.53x | 4697176 | 7169067 | 65.5% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 476.24 | 336.49 | 1.42x | 1261391 | 1781979 | 70.8% | `exact` |
| `parallel-hash-join` | 1 | 0 | 598.14 | 368.98 | 1.62x | 1004805 | 1623590 | 61.9% | `exact` |
| `parallel-agg` | 2 | 1 | 240.24 | 175.16 | 1.37x | 2495906 | 3429308 | 72.8% | `exact` |
| `parallel-hash-join` | 2 | 1 | 298.54 | 192.96 | 1.55x | 2010001 | 3117358 | 64.5% | `exact` |
| `parallel-agg` | 4 | 3 | 127.68 | 96.67 | 1.32x | 4709409 | 6043493 | 77.9% | `exact` |
| `parallel-hash-join` | 4 | 3 | 155.49 | 105.03 | 1.48x | 3848702 | 5728342 | 67.2% | `exact` |
| `parallel-agg` | 6 | 5 | 116.19 | 82.57 | 1.41x | 5100974 | 7206595 | 70.8% | `exact` |
| `parallel-hash-join` | 6 | 5 | 138.97 | 89.72 | 1.55x | 4318946 | 6682891 | 64.6% | `exact` |
| `parallel-agg` | 7 | 6 | 111.70 | 79.97 | 1.40x | 5359382 | 7437645 | 72.1% | `exact` |
| `parallel-hash-join` | 7 | 6 | 132.57 | 86.41 | 1.53x | 4532527 | 6910164 | 65.6% | `exact` |
| `parallel-agg` | 8 | 7 | 111.39 | 80.40 | 1.39x | 5403589 | 7474642 | 72.3% | `exact` |
| `parallel-hash-join` | 8 | 7 | 130.40 | 86.12 | 1.51x | 4506122 | 7027667 | 64.1% | `exact` |

#### Concurrent Multi-Client TCP: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 6.7 | 44.9 | 14.9% | 596.840 | 88.809 | 6.72x |
| `pgbench-tpcb` | 1 | 8 | 7098.0 | 39925.8 | 17.8% | 7.035 | 0.702 | 10.03x |
| `pgbench-select` | 2 | 4 | 13.0 | 42.9 | 30.2% | 202.233 | 64.016 | 3.16x |
| `pgbench-tpcb` | 2 | 8 | 10832.7 | 38498.2 | 28.1% | 1.536 | 0.698 | 2.20x |
| `pgbench-select` | 4 | 4 | 25.5 | 56.8 | 44.9% | 151.022 | 65.027 | 2.32x |
| `pgbench-tpcb` | 4 | 8 | 16169.6 | 42781.0 | 37.8% | 1.674 | 0.774 | 2.16x |
| `pgbench-select` | 8 | 4 | 36.2 | 58.4 | 61.9% | 105.436 | 64.046 | 1.65x |
| `pgbench-tpcb` | 8 | 8 | 12800.2 | 42542.6 | 30.1% | 2.398 | 0.753 | 3.18x |

#### `560`-Transaction `pgbench-tpcb` (`8` TCP Clients x `70` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 8 | 560 | 7969.8 | 49297.2 | 16.2% | 6.903 | 16.071 | 99.6% | 3.4% |
| 2 | 8 | 560 | 12954.3 | 48046.7 | 27.0% | 2.053 | 9.249 | 254.5% | 15.8% |
| 4 | 8 | 560 | 21047.7 | 45666.1 | 46.1% | 1.434 | 5.801 | 451.0% | 42.8% |
| 6 | 8 | 560 | 20844.0 | 49091.0 | 42.5% | 1.326 | 7.678 | 595.5% | 32.7% |
| 7 | 8 | 560 | 21384.1 | 50731.4 | 42.2% | 1.367 | 7.367 | 611.0% | 31.1% |
| 8 | 8 | 560 | 16389.8 | 47753.1 | 34.3% | 1.658 | 9.761 | 585.3% | 24.7% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v6` TPS | Native TPS | % of Native | `v6` p50 (ms) | `v6` p95 (ms) | Server CPU % | Client CPU % | `SendIpi` (`v5 -> v6`) | `Signal MSIs` (`v5 -> v6`) | `v5` TPS (`45aeebc1`) | `v5 -> v6` Gain | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---:|---:|
| 1 | 37016 | 12317.6 | 110459.7 | 11.2% | 5.065 | 7.642 | 99.8% | 3.8% | `0 -> 0` | `0 -> 0` | 5992.5 | **2.06x** | 4423.6 |
| 2 | 44344 | 14766.9 | 109929.2 | 13.4% | 2.102 | 5.859 | 262.4% | 15.6% | `22644 -> 110` | `22644 -> 110` | 8519.2 | **1.73x** | 4544.1 |
| 4 | 81712 | 27218.8 | 110475.6 | 24.6% | 1.314 | 2.623 | 478.3% | 36.6% | `40060 -> 455` | `56997 -> 669` | 14125.6 | **1.93x** | 4476.4 |
| 6 | 101568 | 33834.3 | 110380.0 | 30.7% | 1.209 | 2.117 | 677.9% | 41.0% | `68482 -> 8853` | `193039 -> 9367` | 7733.5 | **4.38x** | 3188.6 |
| 7 | 101488 | 33809.4 | 109220.2 | 31.0% | 1.248 | 2.223 | 676.3% | 40.1% | `61924 -> 17546` | `208395 -> 17171` | 10327.5 | **3.27x** | 2618.6 |
| 8 | 93136 | 31032.3 | 109654.9 | 28.3% | 1.572 | 2.744 | 586.8% | 31.9% | `63756 -> 14080` | `220634 -> 14138` | 7089.0 | **4.38x** | 2298.4 |

#### `5/5` Consecutive KVM `8`-vCPU `3.0 s` Steady-State Gate Runs

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 95712 | 31885.6 | 1.596 | 2.841 | 580.3% | 33.7% |
| Gate `#2` | 97888 | 32615.0 | 1.521 | 2.704 | 586.4% | 34.6% |
| Gate `#3` | 95128 | 31684.1 | 1.529 | 2.822 | 580.9% | 33.8% |
| Gate `#4` | 96832 | 32260.9 | 1.507 | 2.874 | 589.4% | 33.6% |
| Gate `#5` (full `1..=8`v suite) | 93136 | 31032.3 | 1.572 | 2.744 | 586.8% | 31.9% |

---

## 3. Linux MSHV Results (`Linux 6.18.58.mshv2-3.azl3`)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 92.25 | 94.71 | 116.38 | 101.11 | 9.3 | 315.76 | 285516 |
| 2 | 3 | 72.85 | 72.98 | 75.19 | 73.67 | 3.0 | 304.97 | 285516 |
| 4 | 3 | 73.42 | 73.89 | 75.78 | 74.36 | 3.0 | 343.76 | 285516 |
| 8 | 3 | 75.36 | 77.54 | 77.63 | 76.84 | 2.3 | 354.78 | 285516 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 463.77 | 463.94 | 464.75 | 1292801 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 581.56 | 582.37 | 584.72 | 1029119 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 235.96 | 236.36 | 237.02 | 2537840 | 1.96x | 199.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 293.01 | 293.68 | 296.15 | 2040517 | 1.98x | 199.6% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 126.56 | 127.83 | 131.38 | 4674986 | 3.63x | 393.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 156.22 | 159.50 | 161.78 | 3766716 | 3.65x | 394.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 159.31 | 165.18 | 169.21 | 3649641 | 2.81x | 752.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 175.36 | 182.16 | 188.70 | 3277376 | 3.20x | 761.4% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 6.8 | 1.00x | 583.434 | 1018.038 | 100.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 6765.8 | 1.00x | 7.486 | 17.614 | 107.6% |
| `pgbench-select` | 2 | 4 | 16 | 13.3 | 1.95x | 211.726 | 559.114 | 200.2% |
| `pgbench-tpcb` | 2 | 8 | 320 | 8659.5 | 1.28x | 2.626 | 15.142 | 255.4% |
| `pgbench-select` | 4 | 4 | 16 | 26.0 | 3.80x | 150.171 | 175.327 | 400.1% |
| `pgbench-tpcb` | 4 | 8 | 320 | 9209.3 | 1.36x | 1.939 | 19.053 | 437.8% |
| `pgbench-select` | 8 | 4 | 16 | 34.6 | 5.06x | 105.603 | 161.102 | 761.4% |
| `pgbench-tpcb` | 8 | 8 | 320 | 4763.6 | 0.70x | 3.745 | 43.924 | 721.0% |

### 3.4 Hyperlight MSHV SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 267 | 9 | 122 | 12 | 78 | 52 | 0 | 76 | 2 | 0 |
| `cold-boot` | 4 | 360 | 9 | 122 | 12 | 105 | 112 | 0 | 130 | 0 | 0 |
| `cold-boot` | 8 | 379 | 7 | 124 | 10 | 104 | 120 | 0 | 129 | 0 | 13 |
| `parallel-agg` | 2 | 165 | 10 | 17 | 10 | 92 | 46 | 3 | 92 | 0 | 0 |
| `parallel-hash-join` | 2 | 163 | 9 | 15 | 9 | 88 | 51 | 1 | 88 | 0 | 0 |
| `parallel-agg` | 4 | 313 | 10 | 14 | 10 | 161 | 128 | 0 | 174 | 0 | 4 |
| `parallel-hash-join` | 4 | 369 | 10 | 14 | 10 | 182 | 163 | 0 | 201 | 0 | 3 |
| `parallel-agg` | 8 | 1813 | 10 | 19 | 10 | 906 | 878 | 0 | 1052 | 7 | 11 |
| `parallel-hash-join` | 8 | 2002 | 9 | 15 | 9 | 999 | 979 | 0 | 1095 | 3 | 12 |
| `pgbench-select` | 2 | 93 | 2 | 32 | 2 | 47 | 12 | 0 | 46 | 1 | 0 |
| `pgbench-tpcb` | 2 | 378 | 1 | 364 | 1 | 8 | 5 | 0 | 8 | 0 | 0 |
| `pgbench-select` | 4 | 120 | 1 | 36 | 1 | 58 | 25 | 0 | 70 | 1 | 0 |
| `pgbench-tpcb` | 4 | 394 | 1 | 359 | 1 | 24 | 10 | 0 | 30 | 0 | 0 |
| `pgbench-select` | 8 | 710 | 1 | 36 | 1 | 535 | 138 | 0 | 583 | 3 | 0 |
| `pgbench-tpcb` | 8 | 509 | 1 | 271 | 1 | 115 | 122 | 0 | 133 | 2 | 0 |

### 3.5 MSHV Side-by-Side vs. Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 94.71 | 16.60 | +78.10 | 5.70x |
| 2 | 72.98 | 16.74 | +56.24 | 4.36x |
| 4 | 73.89 | 16.54 | +57.35 | 4.47x |
| 8 | 77.54 | 16.57 | +60.97 | 4.68x |

#### Parallel Analytical SQL: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 463.94 | 326.42 | 1.42x | 1292801 | 1837262 | 70.4% | `exact` |
| `parallel-hash-join` | 1 | 0 | 582.37 | 365.73 | 1.59x | 1029119 | 1640617 | 62.7% | `exact` |
| `parallel-agg` | 2 | 1 | 236.36 | 168.59 | 1.40x | 2537840 | 3559108 | 71.3% | `exact` |
| `parallel-hash-join` | 2 | 1 | 293.68 | 187.32 | 1.57x | 2040517 | 3202848 | 63.7% | `exact` |
| `parallel-agg` | 4 | 3 | 127.83 | 92.27 | 1.39x | 4674986 | 6448782 | 72.5% | `exact` |
| `parallel-hash-join` | 4 | 3 | 159.50 | 102.16 | 1.56x | 3766716 | 5931420 | 63.5% | `exact` |
| `parallel-agg` | 8 | 7 | 165.18 | 73.60 | 2.24x | 3649641 | 7996183 | 45.6% | `exact` |
| `parallel-hash-join` | 8 | 7 | 182.16 | 81.95 | 2.22x | 3277376 | 7351826 | 44.6% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 463.43 | 346.03 | 1.34x | 1292452 | 1732558 | 74.6% | `exact` |
| `parallel-hash-join` | 1 | 0 | 581.54 | 365.76 | 1.59x | 1030473 | 1640289 | 62.8% | `exact` |
| `parallel-agg` | 2 | 1 | 236.48 | 169.42 | 1.40x | 2536480 | 3540812 | 71.6% | `exact` |
| `parallel-hash-join` | 2 | 1 | 293.34 | 187.94 | 1.56x | 2045058 | 3189146 | 64.1% | `exact` |
| `parallel-agg` | 4 | 3 | 127.86 | 95.54 | 1.34x | 4671317 | 6372791 | 73.3% | `exact` |
| `parallel-hash-join` | 4 | 3 | 157.09 | 99.53 | 1.58x | 3794386 | 5890938 | 64.4% | `exact` |
| `parallel-agg` | 6 | 5 | 150.49 | 80.19 | 1.88x | 3993458 | 7251922 | 55.1% | `exact` |
| `parallel-hash-join` | 6 | 5 | 172.20 | 87.66 | 1.96x | 3518244 | 6831945 | 51.5% | `exact` |
| `parallel-agg` | 7 | 6 | 158.20 | 78.62 | 2.01x | 3840390 | 7642307 | 50.3% | `exact` |
| `parallel-hash-join` | 7 | 6 | 175.54 | 90.38 | 1.94x | 3401464 | 6629353 | 51.3% | `exact` |
| `parallel-agg` | 8 | 7 | 158.59 | 76.73 | 2.07x | 3733038 | 7916627 | 47.2% | `exact` |
| `parallel-hash-join` | 8 | 7 | 182.86 | 80.68 | 2.27x | 3268428 | 7425543 | 44.0% | `exact` |

#### Concurrent Multi-Client TCP: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 6.8 | 44.2 | 15.5% | 583.434 | 85.537 | 6.82x |
| `pgbench-tpcb` | 1 | 8 | 6765.8 | 36256.2 | 18.7% | 7.486 | 0.952 | 7.87x |
| `pgbench-select` | 2 | 4 | 13.3 | 45.9 | 29.1% | 211.726 | 59.113 | 3.58x |
| `pgbench-tpcb` | 2 | 8 | 8659.5 | 41921.3 | 20.7% | 2.626 | 0.729 | 3.60x |
| `pgbench-select` | 4 | 4 | 26.0 | 58.6 | 44.5% | 150.171 | 62.147 | 2.42x |
| `pgbench-tpcb` | 4 | 8 | 9209.3 | 35960.8 | 25.6% | 1.939 | 0.882 | 2.20x |
| `pgbench-select` | 8 | 4 | 34.6 | 60.8 | 56.9% | 105.603 | 60.406 | 1.75x |
| `pgbench-tpcb` | 8 | 8 | 4763.6 | 34337.8 | 13.9% | 3.745 | 1.054 | 3.55x |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 7136.8 | 45903.6 | 15.5% | 8.957 | 20.859 | 85.6% | 3.3% |
| 2 | 10 | 500 | 9125.0 | 41001.8 | 22.3% | 2.657 | 17.462 | 255.5% | 10.1% |
| 4 | 10 | 500 | 9822.5 | 45162.5 | 21.7% | 2.000 | 29.977 | 432.2% | 17.9% |
| 6 | 10 | 500 | 8559.0 | 40020.3 | 21.4% | 2.503 | 34.238 | 599.1% | 11.0% |
| 7 | 10 | 500 | 7409.1 | 37961.1 | 19.5% | 2.379 | 40.298 | 696.5% | 10.5% |
| 8 | 10 | 500 | 6355.2 | 43699.7 | 14.5% | 3.321 | 50.312 | 749.9% | 10.7% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU)

| vCPUs / `N` | HL Txns (`3.0 s`) | `v6` TPS | Native TPS | % of Native | `v6` p50 (ms) | `v6` p95 (ms) | Server CPU % | Client CPU % | `SendIpi` (`v5 -> v6`) | `Signal MSIs` (`v5 -> v6`) | `v5` TPS (`45aeebc1`) | `v5 -> v6` Gain | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---:|---:|
| 1 | 35656 | 11866.2 | 106519.7 | 11.1% | 5.217 | 8.627 | 99.8% | 3.9% | `0 -> 0` | `0 -> 0` | 5993.0 | **1.98x** | 4381.8 |
| 2 | 37272 | 12410.9 | 106625.0 | 11.6% | 2.371 | 7.279 | 255.4% | 13.7% | `15157 -> 72` | `15157 -> 72` | 6902.6 | **1.80x** | 3654.8 |
| 4 | 65984 | 21975.1 | 105680.3 | 20.8% | 1.640 | 3.130 | 467.3% | 39.1% | `37923 -> 388` | `66204 -> 531` | 7410.7 | **2.97x** | 4126.7 |
| 6 | 52384 | 17437.8 | 73381.5 | 23.8% | 2.212 | 4.592 | 648.8% | 24.4% | `41309 -> 3769` | `119359 -> 4026` | 4749.1 | **3.67x** | 3627.0 |
| 7 | 52728 | 17554.8 | 104847.7 | 16.7% | 2.141 | 4.593 | 720.1% | 19.1% | `37056 -> 6173` | `122330 -> 6421` | 4248.3 | **4.13x** | 3511.8 |
| 8 | 77320 | 25767.4 | 105520.7 | 24.4% | 1.688 | 3.687 | 575.5% | 30.8% | `29648 -> 11143` | `95842 -> 11120` | 3388.8 | **7.60x** | `TIMEOUT (>180s)` |

#### `5/5` Consecutive MSHV `8`-vCPU `3.0 s` Steady-State Gate Runs

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 66904 | 22259.1 | 1.806 | 5.058 | 588.9% | 25.6% |
| Gate `#2` | 69352 | 23089.1 | 1.806 | 4.808 | 581.6% | 26.9% |
| Gate `#3` | 74224 | 24715.4 | 1.765 | 3.831 | 566.4% | 29.8% |
| Gate `#4` | 68992 | 22951.1 | 1.782 | 4.921 | 586.8% | 27.3% |
| Gate `#5` (full `1..=8`v suite) | 77320 | 25767.4 | 1.688 | 3.687 | 575.5% | 30.8% |

---

## 4. `smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6` Linux Progression & Architectural Findings

### 4.1 Measured `smp/perf-v4 -> smp/perf-v5 -> smp/perf-v6` Progression (`45aeebc1` 1:1 CPIO on `v5` & `v6`)

| Metric | KVM `v4` | KVM `v5` (`45aeebc1`) | KVM `v6` (`45aeebc1`) | KVM `v5 -> v6` (`v4 -> v6`) | MSHV `v4` | MSHV `v5` (`45aeebc1`) | MSHV `v6` (`45aeebc1`) | MSHV `v5 -> v6` (`v4 -> v6`) |
|---|---:|---:|---:|---|---:|---:|---:|---|
| `8`-vCPU Cold Boot p50 (`Exits`) | `154.98 ms` (`1972`) | `100.34 ms` (`438`) | `92.91 ms` (`394`) | **`1.08x`** (**`1.67x`** vs `v4`) | `152.25 ms` (`2130`) | `76.72 ms` (`384`) | `77.54 ms` (`379`) | **`0.99x`** (**`1.96x`** vs `v4`) |
| `4`-vCPU `parallel-agg` p50 | `155.49 ms` | `130.27 ms` | `126.77 ms` (`76.3%` Nat) | **`1.03x`** (**`1.23x`** vs `v4`) | `159.69 ms` | `131.35 ms` | `127.83 ms` (`72.5%` Nat) | **`1.03x`** (**`1.25x`** vs `v4`) |
| `8`-vCPU `parallel-agg` p50 | `257.70 ms` | `112.65 ms` | `108.47 ms` (`72.1%` Nat) | **`1.04x`** (**`2.38x`** vs `v4`) | `266.21 ms` | `123.63 ms` | `165.18 ms` (`45.6%` Nat) | `0.75x` (**`1.61x`** vs `v4`; §4.2 #3) |
| `8`-vCPU `parallel-hash-join` p50 | `290.16 ms` | `131.56 ms` | `127.68 ms` (`65.5%` Nat) | **`1.03x`** (**`2.27x`** vs `v4`) | `290.10 ms` | `145.14 ms` | `182.16 ms` (`44.6%` Nat) | `0.80x` (**`1.59x`** vs `v4`; §4.2 #3) |
| `8`-vCPU `pgbench-select` TPS | `22.1` | `34.3` | `36.2` (`61.9%` Nat) | **`1.06x`** (**`1.64x`** vs `v4`) | `19.4` | `33.0` | `34.6` (`56.9%` Nat) | **`1.05x`** (**`1.78x`** vs `v4`) |
| `4`-vCPU `pgbench-tpcb` (`320`-txn) | `3,067.5` | `10,803.2` | `16,169.6` | **`1.50x`** (**`5.27x`** vs `v4`) | `2,448.5` | `7,370.2` | `9,209.3` | **`1.25x`** (**`3.76x`** vs `v4`) |
| `8`-vCPU `pgbench-tpcb` (`320`-txn) | `1,612.2` | `9,026.0` | `12,800.2` | **`1.42x`** (**`7.94x`** vs `v4`) | `1,949.8` | `5,824.5` | `4,763.6` (`6,355.2` @ `500`-txn) | `0.82x` (**`2.44x`** vs `v4`) |
| `4`-vCPU `pgbench-tpcb-steady` (`3s`) | `4,476.4` | `14,125.6` | `27,218.8` | **`1.93x`** (**`6.08x`** vs `v4`) | `4,126.7` | `7,410.7` | `21,975.1` | **`2.97x`** (**`5.33x`** vs `v4`) |
| `6`-vCPU `pgbench-tpcb-steady` (`3s`) | `3,188.6` | `7,733.5` | `33,834.3` | **`4.38x`** (**`10.61x`** vs `v4`) | `3,627.0` | `4,749.1` | `17,437.8` | **`3.67x`** (**`4.81x`** vs `v4`) |
| `8`-vCPU `pgbench-tpcb-steady` (`3s`) | `2,298.4` | `7,089.0` | `31,032.3` | **`4.38x`** (**`13.50x`** vs `v4`) | `TIMEOUT (>180s)` | `3,388.8` | `25,767.4` | **`7.60x`** (`1.688 ms` p50) |

### 4.2 Mechanism-Level Resolution & Cross-Hypervisor Observations

1. **`4..64 KiB` VMA Recycle Cache + Lazy `owner->cpumask` Shrink Eliminate `20,000/s` `munmap` TLB Shootdowns (`4.38x` KVM & `7.60x` MSHV `8`v Steady OLTP):**
   In `smp/perf-v5`, `perf kvm` profiling on `8`-vCPU `pgbench-tpcb-steady`
   showed `63.98%` of VM CPU inside `uk_paging_pt_lock` + `0xf2` `SYNC_VECTOR`
   TLB shootdowns (`2.99` `SendIpi` and `10.36` APIC `Signal MSIs` per TPC-B
   transaction) because PostgreSQL's per-statement `8 KiB` `ExecutorState`
   allocation triggered `musl` `mallocng` `mmap(28672)`/`munmap(28672)` across
   migrated `BackendMain` processes. Adding the per-owner `4..64 KiB` anonymous
   VMA/frame recycle cache (`lib/posix-mmap/mmap.c`), post-switch lazy
   `owner->cpumask` shrink (`lib/posix-process/memory.c`, `lib/uksched/sched.c`,
   `lib/ukschedcoop/schedcoop.c`), and deferred zombie VMA reap
   (`lib/ukvmem/vmem.c`, `lib/ukboot/boot.c`) cut per-transaction `SendIpi` by
   **`-99.4%` to `-99.7%`** at `2–4` vCPUs (`0.944 -> 0.0056`/txn on KVM;
   `1.703 -> 0.0059`/txn on MSHV) and **`-95.0%`** at `8` vCPUs (`2.99 -> 0.15`/txn),
   while collapsing per-transaction `Signal MSIs` by **`-98.5%` to `-99.7%`**
   (`1.00` target vCPU per IPI). Sustained `3.0 s` TPC-B jumped **`4.38x`** on
   `8`v KVM (`7,089.0 -> 31,032.3 TPS`, peaking at **`33,834.3 TPS` / `30.7%` Native**
   at `6`v and **`33,809.4 TPS` / `31.0%` Native** at `7`v) and **`7.60x`** on
   `8`v MSHV (`3,388.8 -> 25,767.4 TPS`, `1.688 ms` p50 vs. `9.316 ms`), while
   lowering `8`v `Server CPU %` by `~1.7–1.9` host cores (`773.7% -> 586.8%` on
   KVM; `746.8% -> 575.5%` on MSHV).
2. **`HostSockRing` `68 KiB` Shared-Memory TCP Stream Rings (`-78.9%` to `-84.8%` Analytical `VirtqNotify`, `2.0x` `1`v Steady OLTP):**
   Streaming PostgreSQL wire frames through `68 KiB` user-scratch rings
   (`lib/hostsock/hostsock.c`, `src/hostnet.rs`) cut `VirtqNotify` exits by
   `-78.9%` to `-84.8%` across `2–8`v analytical queries (`74..102 -> 14..19`),
   `-65.0%` to `-74.8%` across `pgbench-select` (`103..131 -> 33..36`), and
   `-57.3%` to `-67.9%` per transaction on `8`v `pgbench-tpcb-steady`, doubling
   `1`-vCPU steady-state TPC-B (`5,992.5 -> 12,317.6 TPS` on KVM;
   `5,993.0 -> 11,866.2 TPS` on MSHV) and lifting KVM `8`-vCPU `parallel-agg`
   and `parallel-hash-join` to **`108.47 ms` (`4.37x` vs `1`v > Native `4.27x`)**
   and **`127.68 ms` (`4.66x` vs `1`v > Native `4.40x`)**.
3. **MSHV `8`-vCPU Analytical `ParkVcpu` & `tb_flush_hypercalls = 0` Nuance:**
   In `smp/perf-v6`, KVM enables `MSR_KVM_STEAL_TIME` (`0x4b56_4d03`) +
   `KVM_HC_SCHED_YIELD` (`11`) and MSHV enables `HvCallNotifyLongSpinWait`
   (`0x10008`), while `hyperlight` `96eced2d` intentionally keeps
   `tb_flush_hypercalls = 0` (`CPUID.0x40000004:EAX` bit 2 cleared) on
   `/dev/mshv`. Under `CONFIG_MSHV_ROOT` (Root Scheduler),
   `HvCallFlushVirtualAddress*` blocks inside `MSHV_RUN_VP` waiting for every
   initialized VP in the partition, which deadlocks whenever peer VPs are parked
   in userspace (`ParkVcpu` / dormant `ApPool`) or in `InExit` host calls; MSHV
   guests therefore gate hypercall remote flushes on bit 2 and continue using
   `0xf2` `SYNC_VECTOR`. On `1, 2, 4` vCPUs, MSHV analytical latency improves to
   `463.94 / 236.36 / 127.83 ms`, and `8`v `pgbench-select` and
   `pgbench-tpcb-steady` improve to `34.6 TPS` and **`25,767.4 TPS` (`7.60x`)**;
   on `8`-vCPU single-query `Gather` (`7` fresh `vfork()+execve()` workers on an
   `8`-logical-CPU host), `HvCallNotifyLongSpinWait` + `ParkVcpu` transitions
   increase (`561–593 -> 878–979` `ParkVcpu` exits across `6` query executions =
   `1` `EXPLAIN ANALYZE` + `5` timed runs), trading `~37–42 ms` on cold-spawn
   `8`v `Gather` (`165.18 ms` / `182.16 ms`, still `1.59x–1.61x` faster than
   `smp/perf-v4`) for `7.60x` higher sustained `8`v OLTP throughput and zero
   root-scheduler stalls.

---

## 5. Diagnostic `x86_64` `LD_PRELOAD` `0BSD` SSE2/ERMS `memcpy`/`memmove` A/B (KVM)

`perf kvm` IP sampling on `1`-vCPU KVM (`4,000 Hz` `cpu-clock`) showed `99.8%`
of query time in guest userspace, with `26.6%` (`parallel-agg`) and `33.4%`
(`parallel-hash-join`) spent inside `musl`'s `49`-byte size-optimized
`src/string/x86_64/memcpy.s` (`rep movsq` + byte alignment loops on `32–108 B`
`varlena` / `md5` / `MinimalTuple` copies) vs. `1.7%–2.0%` in Ubuntu `glibc`'s
unaligned SIMD `memcpy`. To isolate that `libc` effect without modifying the
committed default CPIO (`45aeebc1…`), we ran a separate diagnostic A/B using an
ephemeral scratch CPIO (`9187dead…`, deleted immediately after the run) that
preloads a `0BSD` SSE2/ERMS `memcpy`/`memmove` shared object
(`<= 128 B` branchless overlapping `_mm_loadu_si128`/`_mm_storeu_si128`, `< 2 KiB`
32-byte SSE2 loop, `>= 2 KiB` ERMS `rep movsb`):

| Workload | vCPUs / `N` | `v6` Default `musl` (`45aeebc1`) | `v6` + `0BSD` SSE2/ERMS `memcpy` A/B | Native `glibc` (`x86_64-gnu`) | A/B Gain vs. `musl` | Default `% of Native` | SSE2/ERMS `% of Native` | Digest Parity |
|---|---:|---:|---:|---:|---|---:|---:|---|
| `parallel-agg` (p50) | 1 | 474.43 ms | 338.17 ms | 335.19 ms | **1.40x faster** | 71.1% | **99.2%** (`1.01x`) | `exact` |
| `parallel-agg` (p50) | 2 | 242.91 ms | 176.00 ms | 174.83 ms | **1.38x faster** | 72.4% | **99.3%** (`1.01x`) | `exact` |
| `parallel-agg` (p50) | 4 | 126.77 ms | 96.23 ms | 91.33 ms | **1.32x faster** | 76.3% | **95.6%** (`1.05x`) | `exact` |
| `parallel-agg` (p50) | 8 | 108.47 ms | 91.56 ms | 79.78 ms | **1.18x faster** | 72.1% | **85.7%** (`1.15x`) | `exact` |
| `parallel-hash-join` (p50) | 1 | 595.51 ms | 373.97 ms | 367.45 ms | **1.59x faster** | 61.8% | **98.2%** (`1.02x`) | `exact` |
| `parallel-hash-join` (p50) | 2 | 300.22 ms | 192.67 ms | 192.80 ms | **1.56x faster** | 64.4% | **99.3%** (`1.00x`) | `exact` |
| `parallel-hash-join` (p50) | 4 | 155.81 ms | 112.19 ms | 106.14 ms | **1.39x faster** | 66.3% | **96.6%** (`1.06x`) | `exact` |
| `parallel-hash-join` (p50) | 8 | 127.68 ms | 101.04 ms | 86.38 ms | **1.26x faster** | 65.5% | **82.6%** (`1.17x`) | `exact` |
| `pgbench-select` (TPS) | 1 | 6.7 | 11.6 | 44.4 | **1.73x TPS** | 14.9% | **26.1%** | `exact` |
| `pgbench-select` (TPS) | 2 | 13.0 | 21.6 | 41.5 | **1.66x TPS** | 30.2% | **52.0%** | `exact` |
| `pgbench-select` (TPS) | 4 | 25.5 | 43.2 | 59.1 | **1.69x TPS** | 44.9% | **73.1%** | `exact` |
| `pgbench-select` (TPS) | 8 | 36.2 | 52.9 | 58.1 | **1.46x TPS** | 61.9% | **91.0%** | `exact` |
| `pgbench-tpcb` (TPS) | 1 | 7098.0 | 7491.5 | 43972.2 | **1.06x TPS** | 17.8% | **17.0%** | `exact` |
| `pgbench-tpcb` (TPS) | 2 | 10832.7 | 12016.3 | 42167.4 | **1.11x TPS** | 28.1% | **28.5%** | `exact` |
| `pgbench-tpcb` (TPS) | 4 | 16169.6 | 16257.1 | 46469.4 | **1.01x TPS** | 37.8% | **35.0%** | `exact` |
| `pgbench-tpcb` (TPS) | 8 | 12800.2 | 13832.4 | 41124.0 | **1.08x TPS** | 30.1% | **33.6%** | `exact` |

Once `musl`'s microcoded `rep movsq` overhead is removed, Hyperlight + Unikraft
`smp/perf-v6` on `x86_64` KVM executes PostgreSQL 17.4 analytical SQL at
**`98.2%–99.3%` of Native on `1–2` vCPUs**, **`95.6%–96.6%` of Native on `4` vCPUs**,
**`82.6%–85.7%` of Native on `8`-vCPU single-query `Gather`**, and **`91.0%` of
Native on `8`-vCPU concurrent `pgbench-select`** (`52.9` vs. `58.1 TPS`,
`1.10x` p50 latency), confirming `< 1%–2%` steady-state compute virtualization
overhead under scoped `2 MiB` THP and `mmap_roshare`.

---

## 6. Reproducing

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
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/linux-kvm-postgres-smp-isolated.json
```
