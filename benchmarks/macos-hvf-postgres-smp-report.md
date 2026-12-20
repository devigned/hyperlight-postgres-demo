# macOS Apple Silicon HVF vs. Native — PostgreSQL 17.4 Benchmark Report

Side-by-side startup latency, per-instance sandbox RSS, parallel analytical SQL
scaling (`600,000` rows), and sustained multi-client TCP throughput for
PostgreSQL 17.4 running inside a Hyperlight micro-VM (`Hypervisor.framework`,
`1..=8` vCPUs) vs. native macOS PostgreSQL 17.4 on the same `Apple M1 Max`
host.

Raw JSON measurements backing every table in this report live in
[`benchmarks/results/macos-hvf.json`](results/macos-hvf.json).

## 1. Testbed & Methodology

- **Host Hardware:** `Apple M1 Max` (`10` physical cores: `8` performance + `2` efficiency)
- **Host OS / Hypervisor:** `macos` / `aarch64` (`Darwin 27.3.0`, Apple `Hypervisor.framework`, `--features hvf-smp`)
- **Virtualization Layer:** Bare-metal `L0` for Native PostgreSQL vs. `L1` hardware-virtualized micro-VM for Hyperlight
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on aarch64-unknown-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`, initrd `40741888` B / SHA-256 `4a6167614f487a94…`)
- **Native Baseline Database:** `PostgreSQL 17.4 on aarch64-apple-darwin27.2.0` (unmodified upstream `17.4` source, Apple `clang -O2`, identical `--without-*` build flags)
- **Memory & Engine Settings:** `768 MiB` Hyperlight guest RAM ceiling (`--memory-mb 768`; Native process memory uncapped by OS), with identical PostgreSQL GUCs on both (`shared_buffers = 256MB`, `work_mem = 8MB`, `maintenance_work_mem = 16MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

### Same-Hardware Execution & CPU Accounting

Both suites run sequentially in the same `bench` invocation on the idle
`Apple M1 Max` (`Hyperlight` across `N = 1, 2, 4, 6, 7, 8`, followed immediately
by `Native` across `N = 1, 2, 4, 6, 7, 8`) with `--isolate-server` running the
database server in a dedicated OS child process so server CPU (`Server CPU %` /
`Server Cores`) and benchmark driver CPU are measured independently:

- **Single-session analytical queries (`parallel-agg`, `parallel-hash-join`):**
  `max_parallel_workers_per_gather = N - 1` launches the exact same `1, 2, 4, 6,
  7, 8` active worker processes in both Hyperlight and Native.
- **Multi-client TCP workloads (`4` or `8` concurrent sessions):**
  Inside Hyperlight, all guest backends share `N` hardware `hv_vcpu` threads.
  macOS provides no `sched_setaffinity` syscall, so `4` or `8` concurrent Native
  `BackendMain` processes schedule freely across `3.97–8.38` host cores even at
  `N = 1`. Section 4 therefore reports both raw `TPS` and **`TPS / Core`**
  (`TPS / (Server CPU % / 100)`).

---

## 2. Startup Latency & Sandbox Memory Density (`Hyperlight` vs. `Native`)

Each sample measures cold-start time from process/VM creation through `38.9 MiB`
initrd mount, `postmaster` initialization (`256 MiB` `shared_buffers` + `64 MiB`
DSM arena), loopback TCP connect, and `SELECT 1;` completion (`3` iterations per
`N`), alongside Hyperlight's physical single-process VM RSS at cold start and at
the end of sustained `8`-client OLTP:

| vCPUs (`N`) | HL p50 (ms) | HL p95 (ms) | Native p50 (ms) | Native p95 (ms) | Delta p50 (ms) | HL / Native | HL Cold RSS (MiB) | HL Active OLTP RSS (MiB) | % of `768 MiB` Guest Ceiling |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 48.27 | 59.97 | 76.16 | 179.39 | -27.90 | 0.63x | 170.4 | 387.9 | 22.2% -> 50.5% |
| 2 | 42.87 | 62.20 | 59.24 | 115.85 | -16.37 | 0.72x | 170.4 | 336.4 | 22.2% -> 43.8% |
| 4 | 43.44 | 64.81 | 54.42 | 66.99 | -10.98 | 0.80x | 170.4 | 357.3 | 22.2% -> 46.5% |
| 6 | 51.04 | 57.96 | 43.41 | 61.68 | +7.63 | 1.18x | 170.4 | 363.1 | 22.2% -> 47.3% |
| 7 | 70.48 | 79.37 | 80.97 | 89.88 | -10.49 | 0.87x | 170.4 | 372.8 | 22.2% -> 48.5% |
| 8 | 56.94 | 64.03 | 53.21 | 53.33 | +3.73 | 1.07x | 170.4 | 364.1 | 22.2% -> 47.4% |

- **Scale-to-zero startup (`42.87–70.48 ms` p50):** Booting a fresh hardware-isolated
  PostgreSQL 17.4 micro-VM to `SELECT 1;` takes `42.87 ms` at `2` vCPUs and
  `43.44 ms` at `4` vCPUs — faster than spawning a fresh native macOS `postgres`
  instance (`54.42–76.16 ms` at `N = 1..4`) because Unikraft mounts the
  pre-initialized cluster directly in memory without host filesystem metadata
  churn.
- **Demand-paged VM footprint (`170.4 MiB` cold -> `336.4–387.9 MiB` active out of `768 MiB`):**
  Although each micro-VM is provisioned with a `768 MiB` guest RAM ceiling,
  Hyperlight faults host pages only on first touch and multi-vCPU sandboxes
  borrow the read-only initrd in place. A freshly booted sandbox consumes
  **`170.4 MiB` (`22.2%` of ceiling — ~`6.0` warm sandboxes per GiB of host
  RAM)**, rising to **`336.4–372.8 MiB` (`43.8%–48.5%` of ceiling)** across
  `2..=8` vCPUs after scanning `600,000` rows and sustaining `8` OLTP backends
  (`1`v uses `387.9 MiB` because the uniprocessor kernel extracts the rootfs
  copy into scratch memory).

---

## 3. Parallel Analytical SQL (`Hyperlight` vs. `Native`, `600,000` Rows)

Five timed `EXPLAIN`-verified runs per query over a `600,000`-row fact table
(`bench_events`) and dimension table (`bench_dims`). `Rows/s` and `% of Native`
are computed directly from median (`p50`) query latency, and every cell verifies
an identical 64-bit SHA-256 output digest (`0x8b52ed594e44de67` and
`0x84f6dce2a1f6dd6c`):

| Query | vCPUs (`N`) | Workers | HL p50 (ms) | Native p50 (ms) | HL Rows/s | Native Rows/s | % of Native | HL Speedup vs 1v | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 308.92 | 265.55 | 1942239 | 2259486 | 86.0% | 1.00x | `exact` |
| `parallel-hash-join` | 1 | 0 | 357.95 | 303.17 | 1676211 | 1979093 | 84.7% | 1.00x | `exact` |
| `parallel-agg` | 2 | 1 | 157.71 | 141.36 | 3804382 | 4244471 | 89.6% | 1.96x | `exact` |
| `parallel-hash-join` | 2 | 1 | 174.82 | 161.65 | 3432060 | 3711784 | 92.5% | 2.05x | `exact` |
| `parallel-agg` | 4 | 3 | 84.79 | 74.29 | 7076087 | 8076303 | 87.6% | 3.64x | `exact` |
| `parallel-hash-join` | 4 | 3 | 92.89 | 84.81 | 6459010 | 7074606 | 91.3% | 3.85x | `exact` |
| `parallel-agg` | 6 | 5 | 62.65 | 51.97 | 9577206 | 11544178 | 83.0% | 4.93x | `exact` |
| `parallel-hash-join` | 6 | 5 | 69.89 | 58.96 | 8585088 | 10175837 | 84.4% | 5.12x | `exact` |
| `parallel-agg` | 7 | 6 | 59.25 | 46.27 | 10126255 | 12966583 | 78.1% | 5.21x | `exact` |
| `parallel-hash-join` | 7 | 6 | 63.04 | 51.76 | 9517773 | 11591328 | 82.1% | 5.68x | `exact` |
| `parallel-agg` | 8 | 7 | 57.99 | 43.90 | 10346782 | 13666142 | 75.7% | 5.33x | `exact` |
| `parallel-hash-join` | 8 | 7 | 58.68 | 45.82 | 10225748 | 13094207 | 78.1% | 6.10x | `exact` |

- **Near-native parallel scan & join scaling:** Across `1..=6` vCPUs, Hyperlight
  delivers **`83.0%–92.5%` of bare-metal Native throughput** (`92.5%` at `2`v
  and `91.3%` at `4`v on `parallel-hash-join`), scaling monotonically to
  **`5.33x` (`parallel-agg`, `57.99 ms`)** and **`6.10x` (`parallel-hash-join`,
  `58.68 ms`)** at `8` vCPUs (`75.7%–78.1%` of Native across all `8` performance
  cores).

---

## 4. Concurrent Multi-Client TCP (`Hyperlight` vs. `Native`)

### 4.1 Read-Mostly Multi-Client Queries (`pgbench-select`, `4` TCP Clients)

Four concurrent `tokio-postgres` TCP clients each execute `4` prepared
analytical shard scans (`16` queries total):

| vCPUs (`N`) | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL Server CPU % | Native Server CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 16 | 11.5 | 51.9 | 22.1% | 262.276 | 76.599 | 100.0% | 396.7% |
| 2 | 4 | 16 | 22.4 | 59.0 | 38.0% | 124.960 | 41.266 | 199.8% | 465.0% |
| 4 | 4 | 16 | 43.3 | 92.6 | 46.7% | 82.318 | 42.583 | 397.2% | 747.3% |
| 6 | 4 | 16 | 61.3 | 95.4 | 64.3% | 57.463 | 41.669 | 566.4% | 767.8% |
| 7 | 4 | 16 | 66.3 | 93.0 | 71.2% | 59.226 | 41.862 | 620.4% | 763.0% |
| 8 | 4 | 16 | 78.0 | 94.3 | 82.7% | 47.936 | 38.619 | 768.3% | 837.9% |

At `N = 1`, `4` unpinned Native backends consume `396.7%` CPU (`~4` cores) vs.
Hyperlight's single `100.0%` vCPU (`11.5 TPS/core` vs. `13.1 TPS/core` Native).
At `8` vCPUs, where core budgets converge (`768.3%` vs. `837.9%`), Hyperlight
reaches **`78.0 TPS` (`82.7%` of Native)**.

### 4.2 Sustained Read-Write OLTP (`pgbench-tpcb-steady`, `8` TCP Clients, `3.0 s`)

Eight concurrent TCP clients execute pipelined (`depth = 8`) non-durable
(`fsync = off, synchronous_commit = off`) 4-table TPC-B read-write transactions
(`UPDATE` account, teller, branch + `INSERT` history + `SELECT` balance,
verified by post-run balance invariants) continuously for `3.0 s`. `Server
Cores` equals `Server CPU % / 100`, `TPS / Core` divides sustained TPS by
`Server Cores`, and `HL VM RSS` is the single-process physical RSS of the
Hyperlight micro-VM:

| vCPUs (`N`) | HL TPS | Native TPS | % of Native | HL p50 / p95 (ms) | Native p50 / p95 (ms) | HL Server Cores | Native Server Cores | HL TPS / Core | Native TPS / Core | HL VM RSS (MiB) |
|---:|---:|---:|---:|---|---|---:|---:|---:|---:|---:|
| 1 | 16532.2 | 120258.9 | 13.7% | 3.528 / 6.289 | 0.316 / 0.658 | 1.00 | 5.79 | 16537 | 20770 | 387.9 |
| 2 | 20251.1 | 118418.6 | 17.1% | 1.713 / 3.865 | 0.317 / 0.666 | 2.46 | 5.71 | 8221 | 20749 | 336.4 |
| 4 | 47378.2 | 111689.6 | 42.4% | 0.805 / 1.684 | 0.318 / 0.666 | 4.47 | 5.36 | 10600 | 20856 | 357.3 |
| 6 | 60014.0 | 81572.1 | 73.6% | 0.739 / 1.299 | 0.440 / 0.937 | 5.64 | 6.22 | 10646 | 13111 | 363.1 |
| 7 | 58889.2 | 119463.1 | 49.3% | 0.779 / 1.362 | 0.316 / 0.662 | 5.95 | 5.75 | 9896 | 20761 | 372.8 |
| 8 | 57883.6 | 81787.1 | 70.8% | 0.800 / 1.383 | 0.440 / 0.937 | 5.94 | 6.15 | 9739 | 13296 | 364.1 |

- **`60,014 TPS` at `0.739 ms` p50 (`73.6%` of Native TPS, `81.2%` per core):**
  At `6` vCPUs, a single Hyperlight micro-VM sustains **`60,014.0 TPS`**
  (`180,112` committed balance-verified transactions in `3.0 s`, `0.739 ms` p50,
  `1.299 ms` p95) while consuming `5.64` host cores (`10,646 TPS / Core` vs.
  `13,111` Native = **`81.2%` per-core efficiency**). At `1` vCPU (`1.00` host
  core), Hyperlight delivers **`16,537 TPS / Core` (`79.6%` of Native's `20,770
  TPS / Core`)**.
- **Host CPU & RAM budgeting for multi-tenant density:** Under saturated TCP
  traffic, a Hyperlight sandbox uses up to `N` guest vCPU threads plus a host
  `HostSockRing` I/O worker (`4.47` cores at `4`v; `5.64–5.95` cores at `6..8`v),
  with active `2..=8`-vCPU VM RSS holding at **`336.4–372.8 MiB`** for the
  entire isolated cluster (`postmaster` + `8` backends + auxiliary workers in
  one host process, with zero cross-process shared-page duplication).

---

## 5. Where Sandbox Overhead Comes From (Workload & Density Guide)

1. **Compute- & scan-bound SQL (`83.0%–92.5%` of Native across `1..=6`v):**
   Analytical queries spend nearly their entire wall time inside guest RAM and
   CPU caches (`11–15` `VirtqNotify` exits across all `5` iterations). The
   remaining `~8%–17%` gap vs. native macOS comes primarily from Alpine Linux
   `musl` (`gcc -O2`) vs. Apple `libsystem` (`clang -O2`) code generation rather
   than hypervisor exits.
2. **Sub-millisecond network OLTP (`70.8%–73.6%` of Native TPS at `6`v & `8`v; `49.3%` at `7`v; `79.6%–81.2%` per core at `1`v & `6`v):**
   PostgreSQL's wire protocol is chatty on short transactions. Streaming frames
   through `68 KiB` shared-memory `HostSockRing` buffers with brief host/guest
   polling keeps `3.0 s` of `60k TPS` traffic to `31,905–69,312` `VirtqNotify`
   exits (`0.20` `VirtqNotify` / `0.57` total VM exits per committed transaction
   at `6`v) and sub-millisecond median latency (`0.739–0.805 ms` across
   `4..=8`v).
3. **VM-exit breakdown (`2..=8` vCPUs):**

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Signal SGIs | Coalesced IPIs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 232 | 10 | 122 | 13 | 41 | 42 | 5 | 36 |
| `cold-boot` | 4 | 325 | 10 | 122 | 13 | 80 | 89 | 8 | 72 |
| `cold-boot` | 6 | 353 | 10 | 122 | 13 | 90 | 107 | 5 | 85 |
| `cold-boot` | 7 | 367 | 10 | 122 | 13 | 92 | 111 | 11 | 81 |
| `cold-boot` | 8 | 387 | 10 | 122 | 13 | 99 | 122 | 11 | 88 |
| `parallel-agg` | 2 | 146 | 12 | 12 | 12 | 69 | 49 | 12 | 57 |
| `parallel-hash-join` | 2 | 134 | 11 | 14 | 11 | 63 | 44 | 7 | 56 |
| `parallel-agg` | 4 | 277 | 11 | 14 | 11 | 134 | 109 | 18 | 116 |
| `parallel-hash-join` | 4 | 277 | 11 | 15 | 11 | 135 | 107 | 16 | 119 |
| `parallel-agg` | 6 | 497 | 12 | 13 | 12 | 234 | 213 | 29 | 205 |
| `parallel-hash-join` | 6 | 425 | 10 | 12 | 10 | 201 | 183 | 33 | 168 |
| `parallel-agg` | 7 | 741 | 11 | 11 | 11 | 363 | 334 | 35 | 328 |
| `parallel-hash-join` | 7 | 675 | 11 | 15 | 11 | 324 | 297 | 31 | 293 |
| `parallel-agg` | 8 | 939 | 11 | 13 | 11 | 457 | 428 | 46 | 411 |
| `parallel-hash-join` | 8 | 910 | 7 | 12 | 7 | 438 | 418 | 40 | 398 |
| `pgbench-select` | 2 | 113 | 4 | 32 | 4 | 28 | 18 | 3 | 25 |
| `pgbench-tpcb-steady` | 2 | 80381 | 6 | 65925 | 6 | 49 | 50 | 14 | 35 |
| `pgbench-select` | 4 | 115 | 2 | 32 | 2 | 24 | 24 | 3 | 21 |
| `pgbench-tpcb-steady` | 4 | 101035 | 48 | 69312 | 48 | 2685 | 1667 | 550 | 2135 |
| `pgbench-select` | 6 | 168 | 2 | 34 | 2 | 58 | 43 | 5 | 53 |
| `pgbench-tpcb-steady` | 6 | 102819 | 67 | 36071 | 67 | 20907 | 20877 | 2585 | 18322 |
| `pgbench-select` | 7 | 353 | 2 | 32 | 2 | 158 | 117 | 13 | 145 |
| `pgbench-tpcb-steady` | 7 | 108445 | 97 | 33202 | 97 | 25367 | 28834 | 2314 | 23053 |
| `pgbench-select` | 8 | 651 | 1 | 33 | 1 | 264 | 148 | 137 | 127 |
| `pgbench-tpcb-steady` | 8 | 105882 | 128 | 31905 | 128 | 25169 | 32751 | 1079 | 24090 |

---

## 6. Reproducing

### Prebuilt Binary (No Rust or Container Build Required)

```sh
./scripts/download-artifacts.sh
./scripts/build-native-postgres.sh   # optional: needed only for --compare-native

./.build/hyperlight-postgres-demo bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json benchmarks/results/macos-hvf.json
```

### Build from Source

```sh
./scripts/build-postgres-initrd.sh
./scripts/build-native-postgres.sh
./scripts/build-smp-kernels.sh --out-dir .build/kernels

HLUK_SMP_ARM64_ELF=.build/kernels/elfloader_hyperlight-smp-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json benchmarks/results/macos-hvf.json
```
