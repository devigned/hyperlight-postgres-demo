# Linux x86-64 KVM & MSHV vs. Native — PostgreSQL 17.4 Benchmark Report

Side-by-side startup latency, per-instance sandbox RSS, parallel analytical SQL
scaling (`600,000` rows), and sustained multi-client TCP throughput for
PostgreSQL 17.4 running inside a Hyperlight micro-VM (`1..=8` vCPUs) vs. native
Linux PostgreSQL 17.4 pinned to the same `N`-CPU budget across both Linux
`/dev/kvm` and Microsoft Hypervisor (`/dev/mshv`).

Raw JSON measurements backing every table in this report live in
[`benchmarks/results/linux-kvm.json`](results/linux-kvm.json) and
[`benchmarks/results/linux-mshv.json`](results/linux-mshv.json).

## 1. Testbed & Methodology

- **Processor (Both Hosts):** `INTEL(R) XEON(R) PLATINUM 8573C` (`Azure Standard_D8ds_v5`: `4` physical cores / `8` SMT hardware threads)
- **Linux KVM Host:** `linux` / `x86_64` (`Linux 7.0.0-1020-azure`, `/dev/kvm`, `--features kvm-smp`)
- **Linux MSHV Host:** `linux` / `x86_64` (`Linux 6.18.58.mshv2-3.azl3`, `/dev/mshv`, `--features mshv-smp`)
- **Virtualization Layer:** Cloud `L1` guest for Native PostgreSQL vs. **nested `L2` micro-VM** (`enable_apicv=N`) for Hyperlight
- **Hyperlight Guest Database:** `PostgreSQL 17.4 on x86_64-pc-linux-musl` (`ET_DYN` PIE, `-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`, Alpine `gcc 14.2.0 -O2`, initrd `40907776` B / SHA-256 `b18b6c8945143f0d…`)
- **Native Baseline Database:** `PostgreSQL 17.4 on x86_64-pc-linux-gnu` (unmodified upstream `17.4` source, `gcc -O2`, identical `--without-*` build flags)
- **Memory & Engine Settings:** `768 MiB` Hyperlight guest RAM ceiling (`--memory-mb 768`; Native process memory uncapped by OS), with identical PostgreSQL GUCs on both (`shared_buffers = 256MB`, `work_mem = 8MB`, `maintenance_work_mem = 16MB`, `fsync = off`, `synchronous_commit = off`, `full_page_writes = off`, `autovacuum = off`, `unix_socket_directories = ''`, `-h 127.0.0.1`, `max_parallel_workers = max(N, 2)`, `max_parallel_workers_per_gather = N - 1`)

### Same-Hardware, Matched-`N`-CPU Pinning & Nested Virtualization

1. **Physical-core-first `sched_setaffinity(2)` parity (`src/native.rs`):**
   Both suites run sequentially in the same `bench` invocation on the exact same
   idle host (`Hyperlight` across `N = 1, 2, 4, 6, 7, 8`, followed immediately
   by `Native` across `N = 1, 2, 4, 6, 7, 8`) with `--isolate-server` separating
   database server CPU from benchmark client CPU. Before `exec`ing `postgres`,
   `NativePostgresServer` inspects `/sys/devices/system/cpu/cpu<id>/topology`
   and pins `postmaster` and all forked `BackendMain`, `ParallelWorkerMain`,
   `walwriter`, and `checkpointer` processes physical-core-first to `N` logical
   CPUs (`N=1 -> [0]`, `N=2 -> [0,2]`, `N=4 -> [0,2,4,6]`,
   `N=6 -> [0,1,2,3,4,6]`, `N=7 -> [0..=6]`, `N=8 -> [0..=7]`), matching
   Hyperlight's `N`-vCPU compute budget while leaving the benchmark client
   unpinned.
2. **Nested cloud virtualization (`L2` vs. `L1`):**
   Because these measurements run inside standard cloud VMs (`Azure
   Standard_D8ds_v5`), Native PostgreSQL executes at `L1` whereas Hyperlight
   executes nested at `L2` without hardware APIC virtualization
   (`enable_apicv=N`). Every VM exit, virtual IPI, and socket doorbell therefore
   crosses an `L2 -> L1` nested hypervisor intercept; bare-metal `L0 -> L1`
   deployments avoid that nested exit tax (compare with
   [`benchmarks/macos-hvf-postgres-smp-report.md`](macos-hvf-postgres-smp-report.md)).

---

## 2. Startup Latency & Sandbox Memory Density (`Hyperlight` vs. `Native`)

Cold-start latency from VM/process creation through `39.0 MiB` initrd mount,
`postmaster` startup (`256 MiB` `shared_buffers` + `64 MiB` DSM arena), TCP
connect, and `SELECT 1;` completion (`3` iterations per `N`), alongside
Hyperlight's single-process physical VM RSS at cold start and at the end of
sustained `8`-client OLTP:

### 2.1 Linux KVM (`/dev/kvm`)

| vCPUs (`N`) | HL p50 (ms) | HL p95 (ms) | Native p50 (ms) | Native p95 (ms) | Delta p50 (ms) | HL / Native | HL Cold RSS (MiB) | HL Active OLTP RSS (MiB) | % of `768 MiB` Guest Ceiling |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 111.56 | 137.44 | 18.17 | 18.67 | +93.39 | 6.14x | 278.8 | 407.7 | 36.3% -> 53.1% |
| 2 | 83.57 | 84.71 | 18.31 | 19.74 | +65.26 | 4.56x | 278.8 | 318.5 | 36.3% -> 41.5% |
| 4 | 88.47 | 89.76 | 18.52 | 19.46 | +69.95 | 4.78x | 278.8 | 318.8 | 36.3% -> 41.5% |
| 6 | 93.76 | 98.10 | 17.96 | 18.17 | +75.80 | 5.22x | 278.8 | 319.3 | 36.3% -> 41.6% |
| 7 | 97.09 | 98.87 | 18.02 | 18.33 | +79.06 | 5.39x | 278.8 | 323.4 | 36.3% -> 42.1% |
| 8 | 100.66 | 105.98 | 17.13 | 17.54 | +83.53 | 5.88x | 278.8 | 323.8 | 36.3% -> 42.2% |

### 2.2 Linux MSHV (`/dev/mshv`)

| vCPUs (`N`) | HL p50 (ms) | HL p95 (ms) | Native p50 (ms) | Native p95 (ms) | Delta p50 (ms) | HL / Native | HL Cold RSS (MiB) | HL Active OLTP RSS (MiB) | % of `768 MiB` Guest Ceiling |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 94.48 | 112.45 | 21.58 | 22.01 | +72.89 | 4.38x | 279.2 | 408.0 | 36.4% -> 53.1% |
| 2 | 66.89 | 67.14 | 21.15 | 21.23 | +45.74 | 3.16x | 279.2 | 319.8 | 36.4% -> 41.6% |
| 4 | 69.36 | 70.74 | 20.77 | 21.04 | +48.59 | 3.34x | 279.2 | 320.1 | 36.4% -> 41.7% |
| 6 | 71.13 | 71.30 | 21.58 | 21.78 | +49.55 | 3.30x | 279.2 | 319.9 | 36.4% -> 41.7% |
| 7 | 71.12 | 72.23 | 21.11 | 21.73 | +50.02 | 3.37x | 279.2 | 324.0 | 36.4% -> 42.2% |
| 8 | 72.28 | 72.62 | 16.73 | 16.74 | +55.55 | 4.32x | 279.2 | 322.2 | 36.4% -> 41.9% |

- **`66.9–100.7 ms` multi-vCPU cold start (`94.5–111.6 ms` at `1`v):** Even under
  nested `L2` virtualization, a `2..=8`-vCPU PostgreSQL 17.4 micro-VM boots to
  `SELECT 1;` in **`66.89–72.28 ms` on MSHV** and **`83.57–100.66 ms` on KVM**
  (`+45.74` to `+83.53 ms` over a local Linux `postmaster` fork).
- **Demand-paged VM footprint (`278.8–279.2 MiB` cold -> `318.5–324.0 MiB` active across `2..=8`v):**
  Out of the `768 MiB` guest RAM ceiling, a freshly booted micro-VM faults
  **`278.8–279.2 MiB` (`36.3%–36.4%` — ~`3.7` warm sandboxes per GiB of host
  RAM)**, growing by only `~40–45 MiB` to **`318.5–324.0 MiB` (`41.5%–42.2%` of
  ceiling)** across `2..=8` vCPUs after scanning `600,000` rows and sustaining
  `8` OLTP backends (`1`v uses `407.7–408.0 MiB` because the uniprocessor kernel
  extracts the rootfs into scratch memory rather than borrowing the pre-sealed
  SMP initrd in place).

---

## 3. Parallel Analytical SQL (`Hyperlight` vs. `Native`, `600,000` Rows)

Five timed `EXPLAIN`-verified runs per query over `600,000` rows. `Rows/s` and
`% of Native` are computed directly from median (`p50`) query latency, with
exact 64-bit output digest parity (`0x8b52ed594e44de67` and
`0x84f6dce2a1f6dd6c`) across every vCPU count:

### 3.1 Linux KVM (`/dev/kvm`)

| Query | vCPUs (`N`) | Workers | HL p50 (ms) | Native p50 (ms) | HL Rows/s | Native Rows/s | % of Native | HL Speedup vs 1v | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 357.70 | 349.75 | 1677366 | 1715492 | 97.8% | 1.00x | `exact` |
| `parallel-hash-join` | 1 | 0 | 387.01 | 382.06 | 1550348 | 1570453 | 98.7% | 1.00x | `exact` |
| `parallel-agg` | 2 | 1 | 182.99 | 182.59 | 3278898 | 3286137 | 99.8% | 1.95x | `exact` |
| `parallel-hash-join` | 2 | 1 | 200.58 | 202.39 | 2991391 | 2964537 | 100.9% | 1.93x | `exact` |
| `parallel-agg` | 4 | 3 | 95.79 | 96.74 | 6263705 | 6202229 | 101.0% | 3.73x | `exact` |
| `parallel-hash-join` | 4 | 3 | 106.59 | 106.16 | 5629269 | 5651656 | 99.6% | 3.63x | `exact` |
| `parallel-agg` | 6 | 5 | 92.81 | 86.99 | 6464686 | 6897026 | 93.7% | 3.85x | `exact` |
| `parallel-hash-join` | 6 | 5 | 102.28 | 94.47 | 5866238 | 6351085 | 92.4% | 3.78x | `exact` |
| `parallel-agg` | 7 | 6 | 90.61 | 83.15 | 6622145 | 7215668 | 91.8% | 3.95x | `exact` |
| `parallel-hash-join` | 7 | 6 | 102.14 | 91.96 | 5874251 | 6524614 | 90.0% | 3.79x | `exact` |
| `parallel-agg` | 8 | 7 | 89.98 | 81.13 | 6668146 | 7395600 | 90.2% | 3.98x | `exact` |
| `parallel-hash-join` | 8 | 7 | 101.75 | 87.35 | 5896591 | 6868890 | 85.8% | 3.80x | `exact` |

### 3.2 Linux MSHV (`/dev/mshv`)

| Query | vCPUs (`N`) | Workers | HL p50 (ms) | Native p50 (ms) | HL Rows/s | Native Rows/s | % of Native | HL Speedup vs 1v | Digest Parity |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `parallel-agg` | 1 | 0 | 338.24 | 334.58 | 1773900 | 1793289 | 98.9% | 1.00x | `exact` |
| `parallel-hash-join` | 1 | 0 | 378.33 | 378.90 | 1585899 | 1583543 | 100.1% | 1.00x | `exact` |
| `parallel-agg` | 2 | 1 | 181.35 | 173.86 | 3308554 | 3451135 | 95.9% | 1.87x | `exact` |
| `parallel-hash-join` | 2 | 1 | 194.68 | 199.65 | 3081983 | 3005243 | 102.6% | 1.94x | `exact` |
| `parallel-agg` | 4 | 3 | 93.33 | 91.32 | 6428688 | 6570396 | 97.8% | 3.62x | `exact` |
| `parallel-hash-join` | 4 | 3 | 102.55 | 106.22 | 5850630 | 5648797 | 103.6% | 3.69x | `exact` |
| `parallel-agg` | 6 | 5 | 90.71 | 87.67 | 6614252 | 6843530 | 96.6% | 3.73x | `exact` |
| `parallel-hash-join` | 6 | 5 | 100.21 | 92.33 | 5987593 | 6498329 | 92.1% | 3.78x | `exact` |
| `parallel-agg` | 7 | 6 | 89.72 | 78.00 | 6687497 | 7692180 | 86.9% | 3.77x | `exact` |
| `parallel-hash-join` | 7 | 6 | 99.03 | 89.89 | 6058800 | 6674615 | 90.8% | 3.82x | `exact` |
| `parallel-agg` | 8 | 7 | 90.33 | 78.46 | 6642478 | 7647099 | 86.9% | 3.74x | `exact` |
| `parallel-hash-join` | 8 | 7 | 98.78 | 84.37 | 6074142 | 7111476 | 85.4% | 3.83x | `exact` |

- **Native-class analytical SQL across `1..=4` physical cores (`95.9%–103.6%` of Native):**
  When each vCPU maps to a distinct physical core (`N = 1, 2, 4`), Hyperlight
  runs at **`97.8%–101.0%` of `L1` Native on KVM** and **`95.9%–103.6%` of `L1`
  Native on MSHV** (`3.62x–3.73x` parallel speedup at `4` vCPUs).
- **Full `8`-thread SMT scaling (`85.4%–90.2%` of Native):** Across all `8` SMT
  siblings (`4` physical cores), Hyperlight reaches `89.98–101.75 ms` on KVM
  (`85.8%–90.2%` of Native) and `90.33–98.78 ms` on MSHV (`85.4%–86.9%` of
  Native).

---

## 4. Concurrent Multi-Client TCP (`Hyperlight` vs. `Native`)

### 4.1 Read-Mostly Multi-Client Queries (`pgbench-select`, `4` TCP Clients)

Four concurrent `tokio-postgres` TCP clients each execute `4` prepared
analytical shard scans (`16` queries total) against `N`-CPU-pinned Native
PostgreSQL:

#### Linux KVM (`/dev/kvm`)

| vCPUs (`N`) | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL Server CPU % | Native Server CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 16 | 11.1 | 11.0 | 100.5% | 361.302 | 362.272 | 99.6% | 99.8% |
| 2 | 4 | 16 | 21.3 | 21.3 | 99.6% | 124.788 | 141.073 | 199.4% | 201.4% |
| 4 | 4 | 16 | 40.8 | 41.0 | 99.5% | 93.035 | 95.676 | 397.6% | 391.8% |
| 6 | 4 | 16 | 48.1 | 46.4 | 103.5% | 77.739 | 74.656 | 580.1% | 519.6% |
| 7 | 4 | 16 | 49.9 | 53.5 | 93.3% | 74.675 | 66.826 | 642.7% | 655.5% |
| 8 | 4 | 16 | 51.1 | 58.1 | 88.0% | 76.001 | 65.147 | 763.5% | 769.5% |

#### Linux MSHV (`/dev/mshv`)

| vCPUs (`N`) | Clients | Txns | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL Server CPU % | Native Server CPU % |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 16 | 11.3 | 11.3 | 100.4% | 351.577 | 353.282 | 99.9% | 98.9% |
| 2 | 4 | 16 | 21.7 | 21.9 | 99.1% | 130.579 | 142.625 | 199.2% | 199.7% |
| 4 | 4 | 16 | 41.7 | 42.4 | 98.4% | 96.407 | 95.005 | 396.1% | 394.6% |
| 6 | 4 | 16 | 48.5 | 47.8 | 101.5% | 74.273 | 73.246 | 579.2% | 534.6% |
| 7 | 4 | 16 | 49.8 | 53.8 | 92.5% | 74.919 | 65.730 | 637.8% | 632.1% |
| 8 | 4 | 16 | 51.6 | 58.4 | 88.4% | 68.999 | 67.159 | 760.6% | 754.9% |

With matched `N`-CPU pinning (`Native Server CPU %` bounded to `98.9%–99.8%` at
`1`v, `199.7%–201.4%` at `2`v, and `391.8%–394.6%` at `4`v), Hyperlight matches
**`99.5%–103.5%` of Native across `1..=6` vCPUs on KVM** (`88.0%` at `8`v) and
**`98.4%–101.5%` across `1..=6` vCPUs on MSHV** (`88.4%` at `8`v).

### 4.2 Sustained Read-Write OLTP (`pgbench-tpcb-steady`, `8` TCP Clients, `3.0 s`)

Eight concurrent TCP clients execute pipelined (`depth = 8`) non-durable
(`fsync = off, synchronous_commit = off`) 4-table TPC-B read-write transactions
(verified by post-run balance invariants) continuously for `3.0 s`. On this
`4`-physical-core / `8`-SMT-thread host, `Logical CPUs` (`Server CPU % / 100`)
and `TPS / Core` measure **logical-CPU (SMT hardware-thread) equivalents**
(`1.00 = 100%` of one Linux logical CPU), and `HL VM RSS` is the single-process
physical RSS of the Hyperlight micro-VM:

#### Linux KVM (`/dev/kvm`)

| vCPUs (`N`) | HL TPS | Native TPS | % of Native | HL p50 / p95 (ms) | Native p50 / p95 (ms) | HL Logical CPUs | Native Logical CPUs | HL TPS / Core | Native TPS / Core | HL VM RSS (MiB) |
|---:|---:|---:|---:|---|---|---:|---:|---:|---:|---:|
| 1 | 12166.8 | 12962.9 | 93.9% | 5.031 / 8.236 | 4.286 / 9.758 | 1.00 | 0.98 | 12187 | 13246 | 407.7 |
| 2 | 12848.2 | 38963.5 | 33.0% | 2.329 / 7.087 | 1.349 / 2.639 | 2.82 | 1.98 | 4554 | 19725 | 318.5 |
| 4 | 24103.2 | 89656.3 | 26.9% | 1.497 / 2.888 | 0.494 / 0.993 | 4.79 | 3.90 | 5028 | 23001 | 318.8 |
| 6 | 32228.1 | 103514.4 | 31.1% | 1.282 / 2.306 | 0.399 / 0.910 | 6.69 | 4.93 | 4820 | 21014 | 319.3 |
| 7 | 34181.4 | 105646.9 | 32.4% | 1.299 / 2.305 | 0.398 / 0.851 | 6.51 | 5.14 | 5251 | 20549 | 323.4 |
| 8 | 33041.5 | 104618.4 | 31.6% | 1.600 / 2.791 | 0.417 / 0.824 | 5.82 | 5.24 | 5682 | 19972 | 323.8 |

#### Linux MSHV (`/dev/mshv`)

| vCPUs (`N`) | HL TPS | Native TPS | % of Native | HL p50 / p95 (ms) | Native p50 / p95 (ms) | HL Logical CPUs | Native Logical CPUs | HL TPS / Core | Native TPS / Core | HL VM RSS (MiB) |
|---:|---:|---:|---:|---|---|---:|---:|---:|---:|---:|
| 1 | 12224.8 | 19072.2 | 64.1% | 5.043 / 7.905 | 3.057 / 6.239 | 1.00 | 0.98 | 12245 | 19417 | 408.0 |
| 2 | 11113.4 | 33198.2 | 33.5% | 2.880 / 7.718 | 1.573 / 3.005 | 2.81 | 1.98 | 3951 | 16805 | 319.8 |
| 4 | 21395.4 | 89692.2 | 23.9% | 1.697 / 3.181 | 0.500 / 1.003 | 4.74 | 3.87 | 4517 | 23194 | 320.1 |
| 6 | 32563.2 | 101487.2 | 32.1% | 1.295 / 2.412 | 0.414 / 0.932 | 6.49 | 4.69 | 5018 | 21648 | 319.9 |
| 7 | 33607.7 | 101527.6 | 33.1% | 1.382 / 2.530 | 0.428 / 0.893 | 6.11 | 4.84 | 5504 | 20958 | 324.0 |
| 8 | 30795.8 | 102798.5 | 30.0% | 1.571 / 2.921 | 0.447 / 0.842 | 5.56 | 4.93 | 5539 | 20842 | 322.2 |

- **`93.9%` of Native at `1` Core (`12,167 TPS` KVM) & `30.8k–34.2k TPS` at `6–8` vCPUs:**
  For single-vCPU tenant sandboxes (`N = 1`), Hyperlight delivers **`12,166.8
  TPS` vs. `12,962.9 TPS` Native (`93.9%` TPS, `92.0%` per logical CPU)** on KVM
  and **`12,224.8 TPS` (`64.1%` TPS, `63.1%` per logical CPU)** on MSHV. Across
  `6..=8` vCPUs (`4` physical cores / `8` SMT threads), nested `L2` Hyperlight
  sustains **`32,228.1–34,181.4 TPS` (`1.282–1.600 ms` p50)** on KVM and
  **`30,795.8–33,607.7 TPS` (`1.295–1.571 ms` p50)** on MSHV.
- **Host CPU & memory density under sustained OLTP:**
  - **Logical-CPU budget (`N` vCPU threads + host I/O reactor):** At `N = 2, 4,
    6`, Hyperlight consumes `2.81–2.82`, `4.74–4.79`, and `6.49–6.69`
    logical-CPU equivalents because `N` guest vCPU threads run alongside the
    host `HostSockRing` tokio I/O worker (`<= 1` additional logical CPU under
    heavy TCP packet rates). Capacity planners should budget up to `~(N + 1)`
    host hardware threads for network-saturated OLTP sandboxes.
  - **Single-process physical VM RSS (`318.5–324.0 MiB` across `2..=8`v):**
    Multi-vCPU sandboxes borrow the pre-sealed initrd read-only in place and
    share `/bin/postgres` code pages across backends inside one micro-VM
    process, holding steady at **`318.5–324.0 MiB` physical RSS** (`41.5%–42.2%`
    of the `768 MiB` guest ceiling, with zero cross-process shared-page
    accounting ambiguity).

---

## 5. Where Sandbox Overhead Comes From (Workload & Density Guide)

1. **Analytical & read-mostly SQL (`95.9%–103.6%` of Native on `1–4` physical cores; `85.4%–90.2%` across `8` SMT threads):**
   Scan-, join-, and aggregation-heavy queries execute almost entirely inside
   guest memory (`13–22` `VirtqNotify` exits across `5` queries; `248–1,128`
   `Signal MSIs` across `4..=8`v via shared-`CR3` lazy TLB quarantine). Hardware
   VM isolation is effectively free for analytical and reporting workloads.
2. **High-frequency nested `L2` OLTP (`93.9%` KVM / `64.1%` MSHV at `1`v; `30.0%–33.1%` at `6–8`v):**
   At `30.8k–34.2k TPS` (`6..=8`v), `8` pipelined TCP clients drive
   `25,242–85,140` `VirtqNotify` doorbells, `2,781–16,341` `SendIpi` exits, and
   `2,031–17,344` `ParkVcpu` exits per `3.0 s` window. Because
   `Standard_D8ds_v5` runs Hyperlight at **`L2` nested virtualization**
   (`enable_apicv=N`) on `4` physical SMT cores, every virtual IPI and doorbell
   traps through `L1` (`1.282–1.600 ms` p50 vs. `0.398–0.447 ms` `L1` Native).
   On bare-metal `L1` hardware (see the Apple Silicon HVF report), the same `6`v
   and `8`v workloads reach `73.6%` and `70.8%` of Native (`60,014.0 TPS` at
   `0.739 ms` p50).
3. **VM-exit breakdown (`2..=8` vCPUs):**

### 5.1 Linux KVM SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Signal MSIs | Coalesced IPIs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 291 | 8 | 134 | 11 | 85 | 58 | 85 | 0 |
| `cold-boot` | 4 | 392 | 9 | 126 | 12 | 135 | 110 | 162 | 0 |
| `cold-boot` | 6 | 422 | 6 | 141 | 9 | 135 | 122 | 168 | 0 |
| `cold-boot` | 7 | 412 | 7 | 134 | 10 | 130 | 120 | 162 | 0 |
| `cold-boot` | 8 | 424 | 6 | 140 | 9 | 132 | 122 | 168 | 0 |
| `parallel-agg` | 2 | 172 | 11 | 15 | 11 | 81 | 65 | 81 | 0 |
| `parallel-hash-join` | 2 | 158 | 9 | 18 | 9 | 74 | 57 | 74 | 0 |
| `parallel-agg` | 4 | 359 | 10 | 14 | 10 | 199 | 136 | 258 | 0 |
| `parallel-hash-join` | 4 | 332 | 8 | 16 | 8 | 186 | 122 | 248 | 0 |
| `parallel-agg` | 6 | 736 | 7 | 18 | 7 | 409 | 302 | 605 | 0 |
| `parallel-hash-join` | 6 | 735 | 8 | 17 | 8 | 416 | 294 | 646 | 1 |
| `parallel-agg` | 7 | 984 | 9 | 18 | 9 | 527 | 430 | 843 | 0 |
| `parallel-hash-join` | 7 | 1015 | 9 | 17 | 9 | 550 | 439 | 866 | 5 |
| `parallel-agg` | 8 | 1312 | 8 | 13 | 8 | 710 | 581 | 1086 | 3 |
| `parallel-hash-join` | 8 | 1353 | 9 | 19 | 9 | 715 | 610 | 1128 | 5 |
| `pgbench-select` | 2 | 149 | 2 | 36 | 2 | 97 | 14 | 97 | 0 |
| `pgbench-tpcb-steady` | 2 | 42453 | 12 | 42260 | 12 | 125 | 56 | 125 | 0 |
| `pgbench-select` | 4 | 180 | 1 | 34 | 1 | 119 | 26 | 291 | 0 |
| `pgbench-tpcb-steady` | 4 | 77953 | 5 | 77491 | 5 | 299 | 158 | 453 | 1 |
| `pgbench-select` | 6 | 250 | 1 | 32 | 1 | 152 | 65 | 469 | 1 |
| `pgbench-tpcb-steady` | 6 | 89970 | 17 | 85140 | 17 | 2781 | 2031 | 3219 | 45 |
| `pgbench-select` | 7 | 388 | 1 | 33 | 1 | 213 | 141 | 611 | 0 |
| `pgbench-tpcb-steady` | 7 | 81818 | 41 | 55481 | 41 | 13191 | 13104 | 13121 | 619 |
| `pgbench-select` | 8 | 489 | 1 | 33 | 1 | 327 | 128 | 1308 | 7 |
| `pgbench-tpcb-steady` | 8 | 59358 | 431 | 25242 | 431 | 16341 | 17344 | 16149 | 756 |

### 5.2 Linux MSHV SMP VM-Exit Breakdown

| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Signal MSIs | Coalesced IPIs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `cold-boot` | 2 | 289 | 5 | 140 | 8 | 83 | 55 | 83 | 0 |
| `cold-boot` | 4 | 412 | 7 | 141 | 10 | 144 | 108 | 198 | 0 |
| `cold-boot` | 6 | 389 | 6 | 135 | 9 | 123 | 107 | 158 | 0 |
| `cold-boot` | 7 | 412 | 5 | 141 | 8 | 128 | 117 | 160 | 0 |
| `cold-boot` | 8 | 404 | 6 | 141 | 9 | 120 | 113 | 150 | 0 |
| `parallel-agg` | 2 | 147 | 6 | 19 | 6 | 72 | 50 | 72 | 0 |
| `parallel-hash-join` | 2 | 145 | 5 | 19 | 5 | 70 | 51 | 70 | 0 |
| `parallel-agg` | 4 | 373 | 10 | 16 | 10 | 206 | 141 | 263 | 0 |
| `parallel-hash-join` | 4 | 344 | 7 | 19 | 7 | 196 | 122 | 266 | 0 |
| `parallel-agg` | 6 | 699 | 7 | 19 | 7 | 392 | 281 | 587 | 3 |
| `parallel-hash-join` | 6 | 744 | 8 | 18 | 8 | 410 | 308 | 626 | 1 |
| `parallel-agg` | 7 | 908 | 6 | 18 | 6 | 504 | 380 | 836 | 3 |
| `parallel-hash-join` | 7 | 916 | 5 | 19 | 5 | 506 | 386 | 854 | 2 |
| `parallel-agg` | 8 | 1170 | 6 | 22 | 6 | 643 | 499 | 1015 | 9 |
| `parallel-hash-join` | 8 | 1151 | 5 | 21 | 5 | 636 | 489 | 1063 | 3 |
| `pgbench-select` | 2 | 135 | 2 | 34 | 2 | 81 | 18 | 81 | 0 |
| `pgbench-tpcb-steady` | 2 | 37196 | 1 | 37123 | 1 | 51 | 21 | 51 | 0 |
| `pgbench-select` | 4 | 240 | 1 | 33 | 1 | 149 | 57 | 310 | 0 |
| `pgbench-tpcb-steady` | 4 | 69856 | 5 | 69637 | 5 | 158 | 56 | 288 | 2 |
| `pgbench-select` | 6 | 278 | 1 | 35 | 1 | 168 | 74 | 497 | 1 |
| `pgbench-tpcb-steady` | 6 | 76200 | 26 | 68556 | 26 | 3949 | 3669 | 4305 | 61 |
| `pgbench-select` | 7 | 396 | 1 | 34 | 1 | 218 | 143 | 608 | 4 |
| `pgbench-tpcb-steady` | 7 | 72078 | 61 | 46287 | 61 | 12939 | 12791 | 12681 | 821 |
| `pgbench-select` | 8 | 422 | 1 | 31 | 1 | 287 | 103 | 1277 | 0 |
| `pgbench-tpcb-steady` | 8 | 58636 | 145 | 30727 | 145 | 13390 | 14374 | 12898 | 1009 |

---

## 6. Reproducing

### Prebuilt Binary (No Rust or Container Build Required)

```sh
./scripts/download-artifacts.sh      # auto-detects /dev/kvm or /dev/mshv
./scripts/build-native-postgres.sh   # optional: needed only for --compare-native

./.build/hyperlight-postgres-demo bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json benchmarks/results/linux-kvm.json
```

### Build from Source

```sh
./scripts/build-postgres-initrd.sh
./scripts/build-native-postgres.sh
./scripts/build-smp-kernels.sh --out-dir .build/kernels

# Substitute --features mshv-smp and linux-mshv.json on /dev/mshv hosts
HLUK_SMP_CPL0_ELF=.build/kernels/elfloader_hyperlight-smp-x86_64 \
  cargo run --release --features kvm-smp -- bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json benchmarks/results/linux-kvm.json
```
