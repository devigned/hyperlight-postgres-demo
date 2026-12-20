# Linux x86-64 KVM & MSHV vs. Native — PostgreSQL 17.4 SMP Benchmark Report

Measured cold-boot latency, `1..=8`-vCPU parallel analytical SQL scaling,
concurrent TCP throughput (`320`-transaction, `500`-transaction, and `3.0 s`
steady-state), Hyperlight per-port VM-exit telemetry, `1:1` stock-`musl`
(`--no-fast-memcpy`) vs. default `0BSD` SSE2+ERMS `libfastmem.so` attribution,
and head-to-head matched-`N`-CPU native Linux comparison for upstream
PostgreSQL 17.4 across both Linux `/dev/kvm` and Microsoft Hypervisor
(`/dev/mshv`) on `smp/review-v3`.

Committed raw JSON artifacts backing every table in this report live under
[`benchmarks/results/perf-v8/`](results/perf-v8/).

## 1. Testbeds, Pinned Revisions, & Matched-`N`-CPU Methodology

- **Processor (Both Hosts):** `INTEL(R) XEON(R) PLATINUM 8573C` (`Azure Standard_D8ds_v5`: `4` physical cores / `8` SMT hardware threads)
- **Linux KVM Host:** `linux` / `x86_64` (`Linux 7.0.0-1020-azure`, `/dev/kvm`, `--features kvm-smp`)
- **Linux MSHV Host:** `linux` / `x86_64` (`Linux 6.18.58.mshv2-3.azl3`, `/dev/mshv`, `--features mshv-smp`)
- **Rust Toolchain:** `rustc 1.100.1` (`--release`)
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on x86_64-pc-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`, default `/usr/local/lib/libfastmem.so` `0BSD` SSE2+ERMS `-msse2 -mno-avx`)
- **Native Baseline Database:** `PostgreSQL 17.4 on x86_64-pc-linux-gnu` (unmodified upstream `17.4` tarball, `-O2`, identical `--without-*` flags)
- **Matched Engine Configuration:** `768 MiB` memory budget (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

### Same-Hardware, Matched-`N`-CPU Methodology & Virtualization Layer

1. **Same-hardware, physical-core-first `sched_setaffinity` parity (`src/native.rs`):**
   Every `--compare-native` cell runs Native Linux PostgreSQL 17.4 on the **exact
   same machine** immediately alongside Hyperlight; cross-machine native
   baselines are never compared. On Linux, `NativePostgresServer` inspects
   `/sys/devices/system/cpu/cpu<id>/topology/{physical_package_id,core_id}` and
   applies `sched_setaffinity(2)` in `pre_exec` to pin `postmaster` and all
   forked `BackendMain`, `ParallelWorkerMain`, `walwriter`, and `checkpointer`
   processes to `N` logical CPUs **physical-core-first** (`N=1 -> [0]`,
   `N=2 -> [0,2]`, `N=4 -> [0,2,4,6]`, `N=6 -> [0,1,2,3,4,6]`,
   `N=7 -> [0,1,2,3,4,5,6]`, `N=8 -> [0..=7]`), matching Hyperlight's `N`-vCPU
   compute budget (`Native Server CPU %` bounded to `97.9%–98.2%` at `N=1`,
   `197.5%` at `N=2`, and `386.7%–389.8%` at `N=4`) while leaving the benchmark
   client process unpinned.
2. **Virtualization layer (`L1` vs. `L2` nested on Azure; `L0` vs. `L1` on Apple Silicon):**
   On both Linux KVM and MSHV testbeds (`Azure Standard_D8ds_v5`, `4` physical
   cores / `8` SMT threads), Native Linux PostgreSQL executes directly in the
   `L1` Azure guest whereas Hyperlight executes **nested at `L2`** (`enable_apicv=N`
   under nested hardware virtualization, where every virtual IPI and doorbells
   cross an `L2 -> L1` intercept). By contrast, on local `Apple M1 Max` (`10`
   physical cores), Native macOS runs on bare metal at `L0` and Hyperlight runs
   at `L1` via `Hypervisor.framework`.

| Component | Revision / Artifact |
|---|---|
| `devigned/hyperlight-unikraft` (`smp/review-v3`) | `df4029f7fc1a5b82e71cc50170c0f9ab00b51e48` |
| `devigned/hyperlight` (`smp/review-v3`) | `b278174ddeb97ea83becc3b7becf66a56c80e153` |
| `devigned/app-elfloader` (`smp/review-v3`) | `9aa48144ef31366d1b87a0b5c29acc6404466dc0` |
| `devigned/unikraft` (`smp/review-v3`) | `7037d6200ce44635edc9ff0ecd72dde2c418881b` |
| `elfloader_hyperlight-x86_64` (`APT_SNAPSHOT=20261209T000000Z`) | `76e041cbc03e133ef041182e4d1c57036bb976d737b1025b2395c60a4a873ddf` (`1,126,360` B) |
| `postgres17-x86_64.cpio` | `b18b6c8945143f0d7014e37f231762ab1767629502f6117d2dcf7750c280e21a` (`40,907,776` B) |

Sections 2 and 3 report default `smp/review-v3` (`LD_PRELOAD=/usr/local/lib/libfastmem.so`
active automatically when present in `postgres17-x86_64.cpio`). Section 4
reports `1:1` `--no-fast-memcpy` runs on the **exact same `b18b6c89…` CPIO**
across both KVM and MSHV, alongside `smp/perf-v7 -> smp/review-v3` `SendIpi` and
`Signal MSIs` reductions.

---

## 2. Linux KVM Results (`Linux 7.0.0-1020-azure`)

### 2.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 111.96 | 116.76 | 147.48 | 125.40 | 9.7 | 392.99 | 285352 |
| 2 | 3 | 81.13 | 82.39 | 86.50 | 83.34 | 1.7 | 326.01 | 285352 |
| 4 | 3 | 87.15 | 87.79 | 97.00 | 90.65 | 1.7 | 385.47 | 285352 |
| 8 | 3 | 98.76 | 103.19 | 107.67 | 103.20 | 1.7 | 440.53 | 285352 |

### 2.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 354.79 | 356.72 | 358.56 | 1681390 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 396.10 | 396.62 | 397.19 | 1512648 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 176.38 | 177.41 | 178.15 | 3383406 | 2.01x | 199.4% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 198.63 | 199.17 | 199.62 | 3011402 | 1.99x | 199.5% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 93.50 | 93.61 | 109.56 | 6113158 | 3.81x | 393.5% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 103.80 | 105.93 | 109.53 | 5662743 | 3.74x | 393.9% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 88.90 | 89.62 | 91.87 | 6661216 | 3.98x | 762.2% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 99.15 | 99.48 | 109.83 | 5868775 | 3.99x | 755.0% | `0x84f6dce2a1f6dd6c` |

### 2.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 10.8 | 1.00x | 364.544 | 572.199 | 100.1% |
| `pgbench-tpcb` | 1 | 8 | 320 | 6923.8 | 1.00x | 7.504 | 17.009 | 103.1% |
| `pgbench-select` | 2 | 4 | 16 | 21.4 | 1.99x | 132.061 | 365.583 | 200.5% |
| `pgbench-tpcb` | 2 | 8 | 320 | 10658.0 | 1.54x | 1.792 | 13.098 | 288.4% |
| `pgbench-select` | 4 | 4 | 16 | 39.5 | 3.66x | 99.843 | 117.155 | 389.0% |
| `pgbench-tpcb` | 4 | 8 | 320 | 18425.2 | 2.66x | 1.652 | 6.538 | 495.7% |
| `pgbench-select` | 8 | 4 | 16 | 52.5 | 4.87x | 71.349 | 85.616 | 776.4% |
| `pgbench-tpcb` | 8 | 8 | 320 | 16848.3 | 2.43x | 1.747 | 7.370 | 634.8% |

### 2.4 Hyperlight KVM SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 297 | 5 | 136 | 8 | 89 | 61 | 0 | 89 | 0 | 0 |
| `cold-boot` | 4 | 363 | 6 | 135 | 9 | 116 | 94 | 0 | 150 | 0 | 0 |
| `cold-boot` | 8 | 439 | 5 | 136 | 8 | 140 | 134 | 0 | 168 | 0 | 9 |
| `parallel-agg` | 2 | 158 | 8 | 16 | 8 | 74 | 60 | 0 | 74 | 0 | 0 |
| `parallel-hash-join` | 2 | 156 | 8 | 17 | 8 | 73 | 58 | 0 | 73 | 0 | 0 |
| `parallel-agg` | 4 | 347 | 10 | 14 | 10 | 196 | 127 | 0 | 246 | 0 | 0 |
| `parallel-hash-join` | 4 | 351 | 10 | 14 | 10 | 194 | 133 | 0 | 257 | 0 | 0 |
| `parallel-agg` | 8 | 1332 | 6 | 18 | 6 | 699 | 609 | 0 | 1063 | 4 | 2 |
| `parallel-hash-join` | 8 | 1433 | 7 | 19 | 7 | 751 | 656 | 0 | 1213 | 1 | 6 |
| `pgbench-select` | 2 | 130 | 1 | 36 | 1 | 77 | 16 | 0 | 77 | 0 | 0 |
| `pgbench-tpcb` | 2 | 357 | 1 | 342 | 1 | 9 | 5 | 0 | 9 | 0 | 0 |
| `pgbench-select` | 4 | 196 | 1 | 34 | 1 | 132 | 29 | 0 | 313 | 0 | 0 |
| `pgbench-tpcb` | 4 | 355 | 1 | 326 | 1 | 20 | 8 | 0 | 29 | 0 | 0 |
| `pgbench-select` | 8 | 484 | 1 | 32 | 1 | 322 | 129 | 0 | 1295 | 0 | 0 |
| `pgbench-tpcb` | 8 | 429 | 1 | 169 | 1 | 119 | 140 | 0 | 152 | 0 | 0 |

### 2.5 KVM Side-by-Side vs. Matched-`N`-CPU Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 116.76 | 20.12 | +96.63 | 5.80x |
| 2 | 82.39 | 18.07 | +64.32 | 4.56x |
| 4 | 87.79 | 18.13 | +69.66 | 4.84x |
| 8 | 103.19 | 16.85 | +86.34 | 6.12x |

#### Parallel Analytical SQL: KVM vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 356.72 | 350.07 | 1.02x | 1681390 | 1711742 | 98.2% | `exact` |
| `parallel-hash-join` | 1 | 0 | 396.62 | 382.99 | 1.04x | 1512648 | 1566574 | 96.6% | `exact` |
| `parallel-agg` | 2 | 1 | 177.41 | 184.24 | 0.96x | 3383406 | 3251994 | 104.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 199.17 | 203.49 | 0.98x | 3011402 | 2949606 | 102.1% | `exact` |
| `parallel-agg` | 4 | 3 | 93.61 | 96.02 | 0.97x | 6113158 | 6253493 | 97.8% | `exact` |
| `parallel-hash-join` | 4 | 3 | 105.93 | 105.24 | 1.01x | 5662743 | 5705971 | 99.2% | `exact` |
| `parallel-agg` | 8 | 7 | 89.62 | 77.97 | 1.15x | 6661216 | 7632802 | 87.3% | `exact` |
| `parallel-hash-join` | 8 | 7 | 99.48 | 86.43 | 1.15x | 5868775 | 6927045 | 84.7% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 357.70 | 349.75 | 1.02x | 1676504 | 1715727 | 97.7% | `exact` |
| `parallel-hash-join` | 1 | 0 | 387.01 | 382.06 | 1.01x | 1546654 | 1570513 | 98.5% | `exact` |
| `parallel-agg` | 2 | 1 | 182.99 | 182.59 | 1.00x | 3284488 | 3287181 | 99.9% | `exact` |
| `parallel-hash-join` | 2 | 1 | 200.58 | 202.39 | 0.99x | 2994114 | 2966199 | 100.9% | `exact` |
| `parallel-agg` | 4 | 3 | 95.79 | 96.74 | 0.99x | 6261898 | 5546144 | 112.9% | `exact` |
| `parallel-hash-join` | 4 | 3 | 106.59 | 106.16 | 1.00x | 5475525 | 5064939 | 108.1% | `exact` |
| `parallel-agg` | 6 | 5 | 92.81 | 86.99 | 1.07x | 6451537 | 6799746 | 94.9% | `exact` |
| `parallel-hash-join` | 6 | 5 | 102.28 | 94.47 | 1.08x | 5798464 | 6321702 | 91.7% | `exact` |
| `parallel-agg` | 7 | 6 | 90.61 | 83.15 | 1.09x | 6573663 | 7175604 | 91.6% | `exact` |
| `parallel-hash-join` | 7 | 6 | 102.14 | 91.96 | 1.11x | 5912401 | 6389051 | 92.5% | `exact` |
| `parallel-agg` | 8 | 7 | 89.98 | 81.13 | 1.11x | 6588634 | 7438086 | 88.6% | `exact` |
| `parallel-hash-join` | 8 | 7 | 101.75 | 87.35 | 1.16x | 5892588 | 6859430 | 85.9% | `exact` |

#### Concurrent Multi-Client TCP: KVM vs. Matched-`N`-CPU Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native | Native CPU % |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 10.8 | 11.0 | 97.9% | 364.544 | 362.565 | 1.01x | 100.6% |
| `pgbench-tpcb` | 1 | 8 | 6923.8 | 12209.5 | 56.7% | 7.504 | 4.261 | 1.76x | 22.5% |
| `pgbench-select` | 2 | 4 | 21.4 | 20.9 | 102.4% | 132.061 | 148.036 | 0.89x | 197.5% |
| `pgbench-tpcb` | 2 | 8 | 10658.0 | 21536.8 | 49.5% | 1.792 | 1.621 | 1.11x | 43.5% |
| `pgbench-select` | 4 | 4 | 39.5 | 41.2 | 95.8% | 99.843 | 92.576 | 1.08x | 392.3% |
| `pgbench-tpcb` | 4 | 8 | 18425.2 | 33302.3 | 55.3% | 1.652 | 0.654 | 2.52x | 76.5% |
| `pgbench-select` | 8 | 4 | 52.5 | 56.8 | 92.4% | 71.349 | 68.228 | 1.05x | 757.0% |
| `pgbench-tpcb` | 8 | 8 | 16848.3 | 35019.5 | 48.1% | 1.747 | 0.811 | 2.15x | 74.0% |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | HL Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 7097.2 | 14485.2 | 49.0% | 8.838 | 22.259 | 85.2% | 3.5% |
| 2 | 10 | 500 | 11176.4 | 22876.8 | 48.9% | 1.615 | 17.784 | 268.2% | 14.9% |
| 4 | 10 | 500 | 17150.8 | 25064.9 | 68.4% | 1.887 | 8.532 | 480.2% | 30.7% |
| 6 | 10 | 500 | 19174.1 | 41026.7 | 46.7% | 1.912 | 7.442 | 575.2% | 35.6% |
| 7 | 10 | 500 | 22254.0 | 41241.7 | 54.0% | 1.706 | 7.898 | 667.6% | 37.9% |
| 8 | 10 | 500 | 21844.0 | 47786.9 | 45.7% | 1.665 | 8.640 | 655.3% | 35.3% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU & Matched `N`-CPU Native Pinning)

| vCPUs / `N` | HL Txns (`3.0 s`) | Default TPS | `--no-fast-memcpy` TPS | Native TPS (`N` CPUs) | % of Native | HL p50 (ms) | HL p95 (ms) | HL Server CPU % | Nat Server CPU % | Client CPU % | `Signal MSIs` (`v7 -> rev-v3`) | `v7` TPS | `v7 -> rev-v3` | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 36560 | 12166.8 | 11641.3 | 12962.9 | 93.9% | 5.031 | 8.236 | 99.8% | 97.9% | 4.2% | `0 -> 0` | 13240.2 | **0.92x** | 4423.6 |
| 2 | 38576 | 12848.2 | 12562.1 | 38963.5 | 33.0% | 2.329 | 7.087 | 282.1% | 197.5% | 16.7% | `159 -> 125` | 13958.1 | **0.92x** | 4544.1 |
| 4 | 72352 | 24103.2 | 23853.1 | 89656.3 | 26.9% | 1.497 | 2.888 | 479.4% | 389.8% | 40.3% | `710 -> 453` | 25885.0 | **0.93x** | 4476.4 |
| 6 | 96744 | 32228.1 | 34095.8 | 103514.4 | 31.1% | 1.282 | 2.306 | 668.6% | 492.6% | 40.7% | `10765 -> 3219` | 42763.4 | **0.75x** | 3188.6 |
| 7 | 102608 | 34181.4 | 33738.0 | 105646.9 | 32.4% | 1.299 | 2.305 | 650.9% | 514.1% | 45.2% | `21061 -> 13121` | 40041.1 | **0.85x** | 2618.6 |
| 8 | 99152 | 33041.5 | 30783.0 | 104618.4 | 31.6% | 1.600 | 2.791 | 581.5% | 523.8% | 38.2% | `30299 -> 16149` | 30733.0 | **1.08x** | 2298.4 |

#### `5/5` Consecutive Dedicated KVM `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 102688 | 34096.6 | 1.484 | 2.653 | 573.8% | 37.7% |
| Gate `#2` | 102256 | 34068.7 | 1.505 | 2.649 | 570.7% | 38.3% |
| Gate `#3` | 104536 | 34821.9 | 1.472 | 2.654 | 571.9% | 39.6% |
| Gate `#4` | 97424 | 32453.2 | 1.617 | 2.811 | 580.3% | 37.8% |
| Gate `#5` | 101984 | 33980.1 | 1.534 | 2.731 | 572.1% | 39.3% |
| Suite (`#6`, full `1..=8`v run) | 99152 | 33041.5 | 1.600 | 2.791 | 581.5% | 38.2% |

---

## 3. Linux MSHV Results (`Linux 6.18.58.mshv2-3.azl3`)

### 3.1 Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)

| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 92.11 | 92.79 | 116.35 | 100.42 | 9.3 | 318.64 | 285572 |
| 2 | 3 | 67.41 | 68.19 | 69.56 | 68.39 | 1.3 | 286.93 | 285572 |
| 4 | 3 | 69.24 | 71.23 | 74.01 | 71.50 | 1.3 | 332.20 | 285572 |
| 8 | 3 | 72.41 | 73.72 | 74.78 | 73.63 | 1.7 | 352.38 | 285572 |

### 3.2 Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`, `600,000` Rows)

| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0/0 | 338.82 | 339.38 | 340.95 | 1766911 | 1.00x | 100.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 1 | 0/0 | 377.30 | 377.57 | 378.36 | 1588329 | 1.00x | 100.0% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 2 | 1/1 | 172.86 | 173.31 | 173.57 | 3462075 | 1.96x | 199.4% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 2 | 1/1 | 194.08 | 194.79 | 195.11 | 3081297 | 1.94x | 199.5% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 4 | 3/3 | 92.75 | 93.21 | 93.95 | 6431024 | 3.64x | 392.6% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 4 | 3/3 | 103.26 | 104.06 | 110.88 | 5638587 | 3.63x | 392.1% | `0x84f6dce2a1f6dd6c` |
| `parallel-agg` | 8 | 7/7 | 88.93 | 90.97 | 94.68 | 6546640 | 3.73x | 751.0% | `0x8b52ed594e44de67` |
| `parallel-hash-join` | 8 | 7/7 | 98.28 | 100.86 | 109.19 | 5903801 | 3.74x | 751.9% | `0x84f6dce2a1f6dd6c` |

### 3.3 Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)

| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 16 | 11.3 | 1.00x | 352.469 | 617.200 | 100.0% |
| `pgbench-tpcb` | 1 | 8 | 320 | 7045.9 | 1.00x | 7.018 | 17.498 | 100.3% |
| `pgbench-select` | 2 | 4 | 16 | 21.4 | 1.89x | 127.512 | 370.770 | 196.8% |
| `pgbench-tpcb` | 2 | 8 | 320 | 9924.8 | 1.41x | 2.118 | 13.473 | 281.3% |
| `pgbench-select` | 4 | 4 | 16 | 41.6 | 3.67x | 89.787 | 115.000 | 395.9% |
| `pgbench-tpcb` | 4 | 8 | 320 | 15456.6 | 2.19x | 2.148 | 7.203 | 483.4% |
| `pgbench-select` | 8 | 4 | 16 | 52.5 | 4.63x | 70.738 | 86.688 | 767.7% |
| `pgbench-tpcb` | 8 | 8 | 320 | 16909.3 | 2.40x | 1.926 | 7.485 | 587.5% |

### 3.4 Hyperlight MSHV SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal MSIs | Coalesced IPIs | Dormant AP Epochs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 301 | 4 | 142 | 7 | 88 | 61 | 0 | 88 | 0 | 0 |
| `cold-boot` | 4 | 355 | 4 | 135 | 7 | 112 | 92 | 0 | 149 | 0 | 0 |
| `cold-boot` | 8 | 395 | 5 | 130 | 8 | 123 | 113 | 0 | 160 | 0 | 9 |
| `parallel-agg` | 2 | 156 | 6 | 20 | 6 | 74 | 56 | 1 | 74 | 0 | 0 |
| `parallel-hash-join` | 2 | 151 | 5 | 21 | 5 | 69 | 56 | 1 | 68 | 1 | 0 |
| `parallel-agg` | 4 | 363 | 7 | 19 | 7 | 214 | 123 | 0 | 284 | 0 | 1 |
| `parallel-hash-join` | 4 | 340 | 7 | 19 | 7 | 194 | 120 | 0 | 261 | 0 | 0 |
| `parallel-agg` | 8 | 1123 | 4 | 21 | 4 | 617 | 481 | 0 | 979 | 5 | 0 |
| `parallel-hash-join` | 8 | 1176 | 4 | 20 | 4 | 643 | 509 | 0 | 1012 | 1 | 0 |
| `pgbench-select` | 2 | 129 | 2 | 33 | 2 | 78 | 16 | 0 | 78 | 0 | 0 |
| `pgbench-tpcb` | 2 | 353 | 1 | 348 | 1 | 2 | 2 | 0 | 2 | 0 | 0 |
| `pgbench-select` | 4 | 183 | 1 | 35 | 1 | 118 | 29 | 0 | 270 | 0 | 0 |
| `pgbench-tpcb` | 4 | 353 | 1 | 321 | 1 | 19 | 12 | 0 | 27 | 0 | 0 |
| `pgbench-select` | 8 | 401 | 1 | 30 | 1 | 268 | 102 | 0 | 1194 | 0 | 0 |
| `pgbench-tpcb` | 8 | 340 | 2 | 128 | 2 | 102 | 108 | 0 | 119 | 3 | 0 |

### 3.5 MSHV Side-by-Side vs. Matched-`N`-CPU Native & Extended `1, 2, 4, 6, 7, 8`-vCPU Matrix (`--isolate-server`)

#### Cold-Boot-to-SQL-Ready: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |
|---:|---:|---:|---:|---:|
| 1 | 92.79 | 22.43 | +70.36 | 4.14x |
| 2 | 68.19 | 22.42 | +45.77 | 3.04x |
| 4 | 71.23 | 22.16 | +49.07 | 3.21x |
| 8 | 73.72 | 16.61 | +57.10 | 4.44x |

#### Parallel Analytical SQL: MSHV vs. Native (`1, 2, 4, 8` vCPUs)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 339.38 | 333.83 | 1.02x | 1766911 | 1796516 | 98.4% | `exact` |
| `parallel-hash-join` | 1 | 0 | 377.57 | 379.37 | 1.00x | 1588329 | 1580398 | 100.5% | `exact` |
| `parallel-agg` | 2 | 1 | 173.31 | 173.16 | 1.00x | 3462075 | 3463705 | 100.0% | `exact` |
| `parallel-hash-join` | 2 | 1 | 194.79 | 198.76 | 0.98x | 3081297 | 3016676 | 102.1% | `exact` |
| `parallel-agg` | 4 | 3 | 93.21 | 90.19 | 1.03x | 6431024 | 6643566 | 96.8% | `exact` |
| `parallel-hash-join` | 4 | 3 | 104.06 | 103.32 | 1.01x | 5638587 | 5791618 | 97.4% | `exact` |
| `parallel-agg` | 8 | 7 | 90.97 | 75.13 | 1.21x | 6546640 | 7933387 | 82.5% | `exact` |
| `parallel-hash-join` | 8 | 7 | 100.86 | 86.05 | 1.17x | 5903801 | 6970276 | 84.7% | `exact` |

#### Parallel Analytical SQL (`1, 2, 4, 6, 7, 8` vCPUs, `--isolate-server` vs. Native)

| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 338.24 | 334.58 | 1.01x | 1773458 | 1789877 | 99.1% | `exact` |
| `parallel-hash-join` | 1 | 0 | 378.33 | 378.90 | 1.00x | 1586735 | 1580446 | 100.4% | `exact` |
| `parallel-agg` | 2 | 1 | 181.35 | 173.86 | 1.04x | 3322680 | 3449205 | 96.3% | `exact` |
| `parallel-hash-join` | 2 | 1 | 194.68 | 199.65 | 0.98x | 3079641 | 3006639 | 102.4% | `exact` |
| `parallel-agg` | 4 | 3 | 93.33 | 91.32 | 1.02x | 6344644 | 6583724 | 96.4% | `exact` |
| `parallel-hash-join` | 4 | 3 | 102.55 | 106.22 | 0.97x | 5827288 | 5632666 | 103.5% | `exact` |
| `parallel-agg` | 6 | 5 | 90.71 | 87.67 | 1.03x | 6582940 | 6806686 | 96.7% | `exact` |
| `parallel-hash-join` | 6 | 5 | 100.21 | 92.33 | 1.09x | 5986755 | 6418638 | 93.3% | `exact` |
| `parallel-agg` | 7 | 6 | 89.72 | 78.00 | 1.15x | 6679062 | 7505292 | 89.0% | `exact` |
| `parallel-hash-join` | 7 | 6 | 99.03 | 89.89 | 1.10x | 6055413 | 6697011 | 90.4% | `exact` |
| `parallel-agg` | 8 | 7 | 90.33 | 78.46 | 1.15x | 6126417 | 7657740 | 80.0% | `exact` |
| `parallel-hash-join` | 8 | 7 | 98.78 | 84.37 | 1.17x | 5808166 | 7117030 | 81.6% | `exact` |

#### Concurrent Multi-Client TCP: MSHV vs. Matched-`N`-CPU Native (`1, 2, 4, 8` vCPUs)

| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native | Native CPU % |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `pgbench-select` | 1 | 4 | 11.3 | 11.3 | 100.1% | 352.469 | 353.225 | 1.00x | 99.8% |
| `pgbench-tpcb` | 1 | 8 | 7045.9 | 13171.1 | 53.5% | 7.018 | 3.556 | 1.97x | 16.2% |
| `pgbench-select` | 2 | 4 | 21.4 | 21.8 | 98.1% | 127.512 | 151.890 | 0.84x | 200.3% |
| `pgbench-tpcb` | 2 | 8 | 9924.8 | 17882.1 | 55.5% | 2.118 | 2.050 | 1.03x | 29.3% |
| `pgbench-select` | 4 | 4 | 41.6 | 41.9 | 99.3% | 89.787 | 88.615 | 1.01x | 393.3% |
| `pgbench-tpcb` | 4 | 8 | 15456.6 | 30508.2 | 50.7% | 2.148 | 0.920 | 2.33x | 69.9% |
| `pgbench-select` | 8 | 4 | 52.5 | 56.9 | 92.2% | 70.738 | 66.511 | 1.06x | 729.6% |
| `pgbench-tpcb` | 8 | 8 | 16909.3 | 40583.6 | 41.7% | 1.926 | 0.683 | 2.82x | 78.5% |

#### `500`-Transaction `pgbench-tpcb` (`10` TCP Clients x `50` Txns, Isolated Server/Client CPU)

| vCPUs / `N` | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | HL p95 (ms) | HL Server CPU % | Client CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 500 | 6942.1 | 13027.1 | 53.3% | 9.175 | 20.824 | 97.2% | 6.7% |
| 2 | 10 | 500 | 9127.5 | 22782.6 | 40.1% | 4.527 | 12.510 | 273.8% | 14.3% |
| 4 | 10 | 500 | 14283.9 | 37460.9 | 38.1% | 2.606 | 8.814 | 428.5% | 20.5% |
| 6 | 10 | 500 | 21358.9 | 44990.5 | 47.5% | 1.771 | 7.374 | 598.0% | 34.9% |
| 7 | 10 | 500 | 21040.0 | 36822.3 | 57.1% | 1.842 | 7.027 | 631.2% | 36.8% |
| 8 | 10 | 500 | 17896.7 | 39410.1 | 45.4% | 2.248 | 7.989 | 572.7% | 24.9% |

#### Sustained `3.0 s` `pgbench-tpcb-steady` (`8` TCP Clients, Isolated Server/Client CPU & Matched `N`-CPU Native Pinning)

| vCPUs / `N` | HL Txns (`3.0 s`) | Default TPS | `--no-fast-memcpy` TPS | Native TPS (`N` CPUs) | % of Native | HL p50 (ms) | HL p95 (ms) | HL Server CPU % | Nat Server CPU % | Client CPU % | `Signal MSIs` (`v7 -> rev-v3`) | `v7` TPS | `v7 -> rev-v3` | `v4` Isolated TPS |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| 1 | 36736 | 12224.8 | 11650.3 | 19072.2 | 64.1% | 5.043 | 7.905 | 99.8% | 98.2% | 3.9% | `0 -> 0` | 12405.7 | **0.99x** | 4381.8 |
| 2 | 33384 | 11113.4 | 10485.3 | 33198.2 | 33.5% | 2.880 | 7.718 | 281.3% | 197.5% | 16.9% | `96 -> 51` | 11624.6 | **0.96x** | 3654.8 |
| 4 | 64232 | 21395.4 | 20583.8 | 89692.2 | 23.9% | 1.697 | 3.181 | 473.7% | 386.7% | 39.0% | `710 -> 288` | 21916.7 | **0.98x** | 4126.7 |
| 6 | 97760 | 32563.2 | 32417.3 | 101487.2 | 32.1% | 1.295 | 2.412 | 648.9% | 468.8% | 44.0% | `7504 -> 4305` | 33281.7 | **0.98x** | 3627.0 |
| 7 | 100880 | 33607.7 | 30221.6 | 101527.6 | 33.1% | 1.382 | 2.530 | 610.7% | 484.4% | 45.7% | `17113 -> 12681` | 31965.5 | **1.05x** | 3511.8 |
| 8 | 92440 | 30795.8 | 33586.1 | 102798.5 | 30.0% | 1.571 | 2.921 | 556.0% | 493.2% | 39.2% | `32763 -> 12898` | 26918.4 | **1.14x** | `TIMEOUT (>180s)` |

#### `5/5` Consecutive Dedicated MSHV `8`-vCPU `3.0 s` Steady-State Gate Runs (+ `#6` Full-Suite Run)

| Gate Run (`8` vCPUs, `8` Clients, `3.0 s`) | Txns | TPS | p50 (ms) | p95 (ms) | Server CPU % | Client CPU % |
|---|---:|---:|---:|---:|---:|---:|
| Gate `#1` | 87512 | 29141.9 | 1.682 | 3.098 | 564.1% | 39.2% |
| Gate `#2` | 86320 | 28756.4 | 1.717 | 3.091 | 560.7% | 38.4% |
| Gate `#3` | 92952 | 30959.2 | 1.564 | 2.909 | 557.6% | 39.8% |
| Gate `#4` | 86384 | 28770.0 | 1.712 | 3.097 | 558.2% | 37.4% |
| Gate `#5` | 83960 | 27969.7 | 1.740 | 3.249 | 556.3% | 35.7% |
| Suite (`#6`, full `1..=8`v run) | 92440 | 30795.8 | 1.571 | 2.921 | 556.0% | 39.2% |

---

## 4. `SendIpi` / `Signal MSIs` Collapse & `1:1` `--no-fast-memcpy` vs. Default `libfastmem.so`

In `smp/perf-v7`, broadcasting every shared-page-table `munmap` and worker-exit
TLB invalidation across all online CPUs (`~0ULL`) generated `1,926–5,171`
`SendIpi` exits (`5,039–24,040` `Signal MSIs`) per analytical cell and
`1,349–2,924` `SendIpi` exits (`3,953–18,738` `Signal MSIs`) per `pgbench-select`
cell. In `smp/perf-v8` / `smp/review-v3` (`unikraft` `7037d620`), `x86_64`
shared-`CR3` lazy TLB unmap quarantine (`UK_VMA_FLAG_QUARANTINE`, `<= 64`
VMAs / `32 MiB`, retaining emptied user L0/L1/L2 page tables on `pg_active_pt`
so `2 MiB` THP quarantine unmaps never leave stale remote paging-structure
caches, with local `invlpg`/`ukplat_smp_flush_local()` on sole-owner
`mprotect` and piggyback drain on `pt->sync.full_flush_seq`) eliminates those
broadcasts. Table 4 compares `smp/perf-v7` default against `smp/review-v3`
`--no-fast-memcpy` and `smp/review-v3` default (`b18b6c89…` CPIO,
`--isolate-server`) alongside matched-`N`-CPU Native `glibc`:

| Host | Workload | vCPUs / `N` | `v7` Default | `rev-v3` `--no-fast-memcpy` | `rev-v3` Default `libfastmem.so` | Native `glibc` (`N` CPUs) | `SendIpi` (`v7 -> rev-v3`) | `Signal MSIs` (`v7 -> rev-v3`) | `% of Native` | Digest Parity |
|---|---|---:|---:|---:|---:|---:|---|---|---:|---|
| KVM | `parallel-agg` (p50) | 1 | 329.21 ms | 499.88 ms | **357.70 ms** | 349.75 ms | `0 -> 0` | `0 -> 0` | **97.7%** | `exact` |
| KVM | `parallel-agg` (p50) | 2 | 172.16 ms | 246.86 ms | **182.99 ms** | 182.59 ms | `670 -> 81` (`-87.9%`) | `670 -> 81` (`-87.9%`) | **99.9%** | `exact` |
| KVM | `parallel-agg` (p50) | 4 | 98.52 ms | 131.89 ms | **95.79 ms** | 96.74 ms | `1926 -> 199` (`-89.7%`) | `5039 -> 258` (`-94.9%`) | **112.9%** | `exact` |
| KVM | `parallel-agg` (p50) | 6 | 103.74 ms | 116.59 ms | **92.81 ms** | 86.99 ms | `3341 -> 409` (`-87.8%`) | `12559 -> 605` (`-95.2%`) | **94.9%** | `exact` |
| KVM | `parallel-agg` (p50) | 7 | 108.98 ms | 114.88 ms | **90.61 ms** | 83.15 ms | `4254 -> 527` (`-87.6%`) | `17552 -> 843` (`-95.2%`) | **91.6%** | `exact` |
| KVM | `parallel-agg` (p50) | 8 | 114.96 ms | 107.67 ms | **89.98 ms** | 81.13 ms | `4978 -> 710` (`-85.7%`) | `22903 -> 1086` (`-95.3%`) | **88.6%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 1 | 367.78 ms | 599.51 ms | **387.01 ms** | 382.06 ms | `0 -> 0` | `0 -> 0` | **98.5%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 2 | 190.49 ms | 306.50 ms | **200.58 ms** | 202.39 ms | `697 -> 74` (`-89.4%`) | `697 -> 74` (`-89.4%`) | **100.9%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 4 | 109.40 ms | 161.75 ms | **106.59 ms** | 106.16 ms | `1997 -> 186` (`-90.7%`) | `5156 -> 248` (`-95.2%`) | **108.1%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 6 | 113.40 ms | 140.55 ms | **102.28 ms** | 94.47 ms | `3521 -> 416` (`-88.2%`) | `13318 -> 646` (`-95.1%`) | **91.7%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 7 | 120.34 ms | 131.76 ms | **102.14 ms** | 91.96 ms | `4331 -> 550` (`-87.3%`) | `18168 -> 866` (`-95.2%`) | **92.5%** | `exact` |
| KVM | `parallel-hash-join` (p50) | 8 | 125.68 ms | 127.19 ms | **101.75 ms** | 87.35 ms | `5171 -> 715` (`-86.2%`) | `23038 -> 1128` (`-95.1%`) | **85.9%** | `exact` |
| KVM | `pgbench-select` (TPS) | 1 | 11.7 | 6.7 | **11.1** | 11.0 | `0 -> 0` | `0 -> 0` | **100.5%** | `exact` |
| KVM | `pgbench-select` (TPS) | 2 | 21.8 | 12.8 | **21.3** | 21.3 | `939 -> 97` (`-89.7%`) | `938 -> 97` (`-89.7%`) | **99.6%** | `exact` |
| KVM | `pgbench-select` (TPS) | 4 | 39.9 | 24.6 | **40.8** | 41.0 | `1437 -> 119` (`-91.7%`) | `4189 -> 291` (`-93.1%`) | **99.5%** | `exact` |
| KVM | `pgbench-select` (TPS) | 6 | 46.0 | 30.5 | **48.1** | 46.4 | `1440 -> 152` (`-89.4%`) | `6713 -> 469` (`-93.0%`) | **103.5%** | `exact` |
| KVM | `pgbench-select` (TPS) | 7 | 48.2 | 32.6 | **49.9** | 53.5 | `1470 -> 213` (`-85.5%`) | `7827 -> 611` (`-92.2%`) | **93.3%** | `exact` |
| KVM | `pgbench-select` (TPS) | 8 | 43.5 | 34.3 | **51.1** | 58.1 | `2924 -> 327` (`-88.8%`) | `18738 -> 1308` (`-93.0%`) | **88.0%** | `exact` |
| MSHV | `parallel-agg` (p50) | 1 | 334.07 ms | 480.12 ms | **338.24 ms** | 334.58 ms | `0 -> 0` | `0 -> 0` | **99.1%** | `exact` |
| MSHV | `parallel-agg` (p50) | 2 | 176.86 ms | 244.16 ms | **181.35 ms** | 173.86 ms | `663 -> 72` (`-89.1%`) | `663 -> 72` (`-89.1%`) | **96.3%** | `exact` |
| MSHV | `parallel-agg` (p50) | 4 | 109.48 ms | 128.20 ms | **93.33 ms** | 91.32 ms | `1960 -> 206` (`-89.5%`) | `5110 -> 263` (`-94.9%`) | **96.4%** | `exact` |
| MSHV | `parallel-agg` (p50) | 6 | 123.79 ms | 115.16 ms | **90.71 ms** | 87.67 ms | `3385 -> 392` (`-88.4%`) | `12828 -> 587` (`-95.4%`) | **96.7%** | `exact` |
| MSHV | `parallel-agg` (p50) | 7 | 131.39 ms | 111.50 ms | **89.72 ms** | 78.00 ms | `4142 -> 504` (`-87.8%`) | `17594 -> 836` (`-95.2%`) | **89.0%** | `exact` |
| MSHV | `parallel-agg` (p50) | 8 | 146.41 ms | 106.86 ms | **90.33 ms** | 78.46 ms | `4972 -> 643` (`-87.1%`) | `23265 -> 1015` (`-95.6%`) | **80.0%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 1 | 376.47 ms | 604.68 ms | **378.33 ms** | 378.90 ms | `0 -> 0` | `0 -> 0` | **100.4%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 2 | 197.18 ms | 302.69 ms | **194.68 ms** | 199.65 ms | `662 -> 70` (`-89.4%`) | `662 -> 70` (`-89.4%`) | **102.4%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 4 | 120.14 ms | 157.16 ms | **102.55 ms** | 106.22 ms | `1996 -> 196` (`-90.2%`) | `5255 -> 266` (`-94.9%`) | **103.5%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 6 | 133.67 ms | 138.33 ms | **100.21 ms** | 92.33 ms | `3487 -> 410` (`-88.2%`) | `13242 -> 626` (`-95.3%`) | **93.3%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 7 | 146.45 ms | 132.08 ms | **99.03 ms** | 89.89 ms | `4281 -> 506` (`-88.2%`) | `18135 -> 854` (`-95.3%`) | **90.4%** | `exact` |
| MSHV | `parallel-hash-join` (p50) | 8 | 159.27 ms | 125.97 ms | **98.78 ms** | 84.37 ms | `5133 -> 636` (`-87.6%`) | `24040 -> 1063` (`-95.6%`) | **81.6%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 1 | 11.4 | 6.6 | **11.3** | 11.3 | `0 -> 0` | `0 -> 0` | **100.4%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 2 | 21.3 | 12.8 | **21.7** | 21.9 | `876 -> 81` (`-90.8%`) | `876 -> 81` (`-90.8%`) | **99.1%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 4 | 39.1 | 25.4 | **41.7** | 42.4 | `1349 -> 149` (`-89.0%`) | `3953 -> 310` (`-92.2%`) | **98.4%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 6 | 42.9 | 30.8 | **48.5** | 47.8 | `1514 -> 168` (`-88.9%`) | `7017 -> 497` (`-92.9%`) | **101.5%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 7 | 45.3 | 33.8 | **49.8** | 53.8 | `1457 -> 218` (`-85.0%`) | `7682 -> 608` (`-92.1%`) | **92.5%** | `exact` |
| MSHV | `pgbench-select` (TPS) | 8 | 39.1 | 35.4 | **51.6** | 58.4 | `2744 -> 287` (`-89.5%`) | `17346 -> 1277` (`-92.6%`) | **88.4%** | `exact` |

---

## 5. `smp/perf-v4 -> smp/perf-v6 -> smp/perf-v7 -> smp/review-v3` Linux Progression & Architectural Findings

### 5.1 Measured `smp/perf-v4 -> smp/perf-v6 -> smp/perf-v7 -> smp/review-v3` Progression

| Metric | KVM `v4 -> v6 -> v7` | **KVM `rev-v3`** (`v7 -> rev-v3` / `% Nat`) | MSHV `v4 -> v6 -> v7` | **MSHV `rev-v3`** (`v7 -> rev-v3` / `% Nat`) |
|---|---|---|---|---|
| `2`-vCPU Cold Boot p50 | `126.40 -> 79.66 -> 81.39 ms` | **`82.39 ms`** (**`1.53x`** vs `v4`) | `124.24 -> 72.98 -> 75.34 ms` | **`68.19 ms`** (**`1.10x`** / **`1.82x`**) |
| `4`-vCPU Cold Boot p50 | `134.61 -> 85.85 -> 83.36 ms` | **`87.79 ms`** (**`1.53x`** vs `v4`) | `148.29 -> 73.89 -> 78.62 ms` | **`71.23 ms`** (**`1.10x`** / **`2.08x`**) |
| `1`-vCPU `parallel-agg` p50 | `474.54 -> 474.43 -> 327.50 ms` | **`356.72 ms`** (`98.2%` Nat) | `467.82 -> 463.94 -> 335.81 ms` | **`339.38 ms`** (`98.4%` Nat) |
| `2`-vCPU `parallel-agg` p50 | `247.90 -> 242.91 -> 171.35 ms` | **`177.41 ms`** (**`104.0%` Nat**) | `246.73 -> 236.36 -> 175.89 ms` | **`173.31 ms`** (**`100.0%` Nat**) |
| `4`-vCPU `parallel-agg` p50 | `155.49 -> 126.77 -> 98.21 ms` | **`93.61 ms`** (**`1.05x`**, `97.8%` Nat) | `159.69 -> 127.83 -> 109.67 ms` | **`93.21 ms`** (**`1.18x`**, `96.8%` Nat) |
| `4`-vCPU `parallel-hash-join` p50 | `188.43 -> 155.81 -> 108.82 ms` | **`105.93 ms`** (**`1.03x`**, `99.2%` Nat) | `191.27 -> 159.50 -> 122.24 ms` | **`104.06 ms`** (**`1.17x`**, `97.4%` Nat) |
| `8`-vCPU `parallel-agg` p50 | `257.70 -> 108.47 -> 118.97 ms` | **`89.62 ms`** (**`1.33x`** / **`2.88x`**, `87.3%` Nat) | `266.21 -> 165.18 -> 143.28 ms` | **`90.97 ms`** (**`1.58x`** / **`2.93x`**, `82.5%` Nat) |
| `8`-vCPU `parallel-hash-join` p50 | `290.16 -> 127.68 -> 126.23 ms` | **`99.48 ms`** (**`1.27x`** / **`2.92x`**, `84.7%` Nat) | `290.10 -> 182.16 -> 158.37 ms` | **`100.86 ms`** (**`1.57x`** / **`2.88x`**, `84.7%` Nat) |
| `2`-vCPU `pgbench-select` TPS | `12.8 -> 13.0 -> 21.7` | **`21.4 TPS`** (**`102.4%` Nat**) | `12.9 -> 13.3 -> 21.2` | **`21.4 TPS`** (**`98.1%` Nat**) |
| `8`-vCPU `pgbench-select` TPS | `22.1 -> 36.2 -> 43.9` | **`52.5 TPS`** (**`1.20x`** / **`2.38x`**, **`92.4%` Nat**) | `19.4 -> 34.6 -> 37.0` | **`52.5 TPS`** (**`1.42x`** / **`2.71x`**, **`92.2%` Nat**) |
| `8`-vCPU `500`-txn `pgbench-tpcb` | `— -> — -> 14,321.3` | **`21,844.0 TPS`** (**`1.53x`**, `45.7%` Nat) | `— -> 6,355.2 -> 9,322.0` | **`17,896.7 TPS`** (**`1.92x`**, `45.4%` Nat) |
| `1`-vCPU `pgbench-tpcb-steady` (`3s`) | `4,423.6 -> 12,317.6 -> 13,240.2` | **`12,166.8 TPS`** (**`93.9%` Nat**) | `4,381.8 -> 11,866.2 -> 12,405.7` | **`12,224.8 TPS`** (**`64.1%` Nat**) |
| `8`-vCPU `pgbench-tpcb-steady` (`3s`) | `2,298.4 -> 31,032.3 -> 30,733.0` | **`33,041.5 TPS`** (**`1.08x`** / **`14.38x`**, `34,821.9` Gate `#3`) | `TIMEOUT -> 25,767.4 -> 26,918.4` | **`30,795.8 TPS`** (**`1.14x`**, `30,959.2` Gate `#3`) |

### 5.2 Mechanism-Level Attribution & Matched-`N`-CPU Findings Across KVM & MSHV

1. **Matched-`N`-CPU `sched_setaffinity` Parity (`92.2%–102.4%` of Native `pgbench-select`; `93.9%` KVM / `64.1%` MSHV `1`-Core Steady OLTP; `45.7%–68.4%` KVM `500`-Txn OLTP):**
   Pinning Native `postmaster` and its forked backends physical-core-first to `N`
   logical CPUs bounds Native `server_cpu` to `97.9%–98.2%` (`1`v), `197.5%`
   (`2`v), and `386.7%–389.8%` (`4`v), replacing the prior `8`-core unpinned
   comparison:
   - Across `4`-client concurrent `pgbench-select` (`1, 2, 4, 8` vCPUs), nested
     `L2` Hyperlight delivers **`92.4%–102.4%` of `L1` Native on KVM**
     (`97.9%` at `1`v, **`102.4%`** at `2`v, `95.8%` at `4`v, `92.4%` at `8`v)
     and **`92.2%–100.1%` of `L1` Native on MSHV** (**`100.1%`** at `1`v,
     `98.1%` at `2`v, `99.3%` at `4`v, `92.2%` at `8`v).
   - At `1` vCPU vs. `1` physical host core (`N = 1`), sustained `3.0 s`
     `pgbench-tpcb-steady` (`8` pipelined TCP clients) reaches **`12,166.8 TPS`
     vs. `12,962.9 TPS` Native (`93.9%` of Native)** on KVM and **`12,224.8 TPS`
     vs. `19,072.2 TPS` Native (`64.1%` of Native)** on MSHV.
   - On `320`-transaction and `500`-transaction multi-client `pgbench-tpcb`,
     nested `L2` Hyperlight reaches **`48.1%–56.7%`** (`320`-txn) and
     **`45.7%–68.4%`** (`500`-txn, peaking at **`68.4%` of Native** at `4`v and
     **`54.0%`** at `7`v) on KVM, and **`41.7%–55.5%`** (`320`-txn) and
     **`38.1%–57.1%`** (`500`-txn, peaking at **`57.1%` of Native** at `7`v) on
     MSHV.
2. **`x86_64` Shared-`CR3` Lazy TLB Quarantine + Retained L0/L1/L2 THP Page Tables (`-85.0%` to `-91.7%` Fewer `SendIpi` & `-87.9%` to `-95.6%` Fewer `Signal MSIs`):**
   Quarantining sole-owner and exiting worker VMAs until a piggyback global
   flush or `32 MiB` watermark (`lib/ukvmem/vmem.c`, `lib/ukpaging/paging.c`,
   `lib/posix-process/memory.c`) eliminates **`-85.0%` to `-91.7%` of `SendIpi`
   exits** and **`-87.9%` to `-95.6%` of `Signal MSIs`** (`-92.1%` to `-95.6%`
   across `4..=8` vCPUs) across all `2..=8`-vCPU analytical and `pgbench-select`
   cells:
   - Across `1..=4` physical cores, Hyperlight analytical SQL (`parallel-agg` and
     `parallel-hash-join`) achieves **`96.6%–104.0%` of `L1` Native `glibc` on
     KVM** (`104.0%` and `102.1%` at `2`v; `112.9%` and `108.1%` isolated at `4`v)
     and **`96.8%–102.1%` of `L1` Native `glibc` on MSHV** (`100.0%` and `102.1%`
     at `2`v; `96.4%` and `103.5%` isolated at `4`v).
   - At `8` vCPUs (`4` physical cores / `8` SMT siblings), `parallel-agg` and
     `parallel-hash-join` accelerate **`1.27x–1.33x`** over `smp/perf-v7` on KVM
     (`89.62` / `99.48 ms`, `87.3%` / `84.7%` Native) and **`1.57x–1.58x`** on MSHV
     (`90.97` / `100.86 ms`, `82.5%` / `84.7%` Native), with isolated `8`v MSHV
     `ParkVcpu` exits dropping **`-55.3%` to `-57.1%`** (`1,117 -> 499` and
     `1,140 -> 489`).
3. **Direct Idle-CPU Wake Placement (`schedcoop_wake_place`) + `8 µs` Pre-Park Poll (`12/12` `8`v Steady Gates Pass; `-46.7%` to `-60.6%` `Signal MSIs`):**
   - `500`-transaction `pgbench-tpcb` (`10` clients x `50` txns) rises
     **`1.15x–1.53x`** across `4..=8`v on KVM (peaking at **`22,254.0 TPS` /
     `54.0%` Native** at `7`v and **`21,844.0 TPS` / `1.53x`** at `8`v) and
     **`1.39x–1.98x`** across `4..=8`v on MSHV (reaching **`21,358.9 TPS` /
     `1.70x`** at `6`v and **`21,040.0 TPS` / `1.98x` / `57.1%` Native** at `7`v).
   - Across all `12/12` `8`-vCPU `3.0 s` `pgbench-tpcb-steady` runs (`5/5`
     dedicated gates + `#6` full suite on each host), KVM delivers
     **`32,453.2–34,821.9 TPS`** (`33,041.5 TPS` in `#6`, **`1.08x`** over `v7`,
     **`-46.7%` `Signal MSIs`** `30,299 -> 16,149`, peaking at **`34,181.4 TPS`**
     at `7`v) and MSHV delivers **`27,969.7–30,959.2 TPS`** (`30,795.8 TPS` in
     `#6`, **`1.14x`** over `v7`, **`-60.6%` `Signal MSIs`** `32,763 -> 12,898`,
     peaking at **`33,607.7 TPS`** at `7`v).
4. **`O(1)` `ramfs` Dentry Hash + Single-Walk `ukcpio` (`66.9–73.7 ms` MSHV & `82.4–103.2 ms` KVM SMP Cold Boot):**
   Unpacking the `39.0 MiB` (`40,907,776` B) `postgres17-x86_64.cpio` with
   single-walk descriptor `fchmod`/`utimensat` and `O(1)` FNV-1a directory
   lookups cuts boot `SendIpi` exits by **`-58.5%` to `-65.6%`** across `2..=8`
   vCPUs (`250 -> 89` and `256 -> 88` at `2`v), reaching **`68.19–73.72 ms`** on
   MSHV (`66.89–72.28 ms` isolated, **`1.10x`** faster than `v7` and
   **`1.82x–2.08x`** faster than `v4`) and **`82.39–103.19 ms`** on KVM
   (`83.57–100.66 ms` isolated, **`1.50x–1.53x`** faster than `v4`).

---

## 6. Reproducing

```sh
# Auto-selects podman when installed (falls back to docker); builds 0BSD libfastmem.so on x86_64
./scripts/build-postgres-initrd.sh
./scripts/build-native-postgres.sh

# Linux KVM (--features kvm-smp; substitute --features mshv-smp on /dev/mshv)
# Native Linux PostgreSQL is automatically pinned physical-core-first to N logical CPUs via sched_setaffinity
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
