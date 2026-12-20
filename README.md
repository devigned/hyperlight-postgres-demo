# hyperlight-postgres-demo

Run unmodified PostgreSQL 17.4 SQL workloads inside a hardware-isolated
Hyperlight + Unikraft micro-VM (`1..=8` vCPUs) across Linux (`KVM` and `MSHV`),
macOS Apple Silicon (`Hypervisor.framework`), and Windows (`WHP`).

Why run PostgreSQL inside a Hyperlight micro-VM:

- **Hardware VM isolation per database or tenant:** Each PostgreSQL cluster runs
  inside its own hardware-virtualized guest address space with no guest Linux
  kernel, container runtime, or shared host kernel attack surface.
- **Scale-to-zero startup (`42.9–111.6 ms`):** Cold-boot a fresh `1..=8`-vCPU
  PostgreSQL 17.4 instance to `SELECT 1;` in `42.87–70.48 ms` on Apple Silicon
  and `66.89–111.56 ms` under nested cloud Linux virtualization.
- **Demand-paged memory density (`170.4–279.2 MiB` cold VM RSS):** Out of a
  `768 MiB` guest RAM ceiling (`256 MiB` `shared_buffers`), freshly booted
  sandboxes fault **`170.4 MiB`** on Apple Silicon and **`278.8–279.2 MiB`** on
  Linux (`318.5–372.8 MiB` under sustained `2..=8`-vCPU OLTP load).
- **Standard PostgreSQL v3 TCP wire protocol:** Connect with unmodified `psql`,
  `tokio-postgres`, JDBC, `pgx`, or ORMs, with multi-worker parallel queries
  (`Gather`, `Parallel Seq Scan`, `Parallel Aggregate`, `Parallel Hash Join`)
  and optional `hostfs`-backed `PGDATA` persistence.

## Quickstart (Prebuilt Artifacts)

Run PostgreSQL 17.4 inside Hyperlight SMP without installing Rust, Podman, or
Docker. The bootstrap scripts detect your OS, architecture, and hypervisor
(`hvf` on Apple Silicon macOS, `kvm` or `mshv` on x86-64 Linux, `whp` on x86-64
Windows), verify every archive against `SHA256SUMS`, sign the binary on macOS,
and unpack into `.build/`.

### macOS (`aarch64` HVF) & Linux (`x86_64` KVM / MSHV)

From a checkout of this repository:

```sh
./scripts/download-artifacts.sh
./.build/hyperlight-postgres-demo serve --cpus 4 --port 15432
```

Or on any machine without cloning the repository (for example macOS Apple
Silicon; substitute `linux-x86_64-kvm` or `linux-x86_64-mshv` and
`postgres17-x86_64.cpio.tar.gz` on Linux):

```sh
(
  set -euo pipefail
  BASE="https://github.com/devigned/hyperlight-postgres-demo/releases/latest/download"
  curl -fsSLO "${BASE}/SHA256SUMS"
  curl -fsSLO "${BASE}/hyperlight-postgres-demo-macos-aarch64-hvf.tar.gz"
  curl -fsSLO "${BASE}/postgres17-aarch64.cpio.tar.gz"
  grep -E ' (hyperlight-postgres-demo-macos-aarch64-hvf|postgres17-aarch64\.cpio)\.tar\.gz$' SHA256SUMS > SHA256SUMS.sub
  test "$(wc -l < SHA256SUMS.sub | tr -d ' ')" = "2"
  shasum -a 256 -c SHA256SUMS.sub
  tar -xzf hyperlight-postgres-demo-macos-aarch64-hvf.tar.gz
  tar -xzf postgres17-aarch64.cpio.tar.gz
  xattr -dr com.apple.quarantine ./hyperlight-postgres-demo 2>/dev/null || true
  codesign -f -s - --entitlements ./macos-entitlements.plist ./hyperlight-postgres-demo
  ./hyperlight-postgres-demo sql --cpus 4 -q "SELECT version(), current_setting('max_parallel_workers_per_gather');"
)
```

### Windows (`x86_64` WHP, PowerShell)

```powershell
.\scripts\download-artifacts.ps1
.\.build\hyperlight-postgres-demo.exe serve --cpus 4 --port 15432
```

---

## Architecture

Unikraft runs all guest processes inside a single virtual address space without
a traditional `fork()` syscall. Upstream PostgreSQL 17.4 (`guest-postgres/`,
compiled as a position-independent `musl` executable with `-DEXEC_BACKEND`) maps
directly onto this model across `1..=8` vCPUs:

```mermaid
flowchart LR
    Client["psql / App Driver\n127.0.0.1:15432"] <-->|"PostgreSQL v3 TCP"| Host["Hyperlight Host\n68 KiB Shared Stream Rings + hostfs"]
    subgraph VM["Hyperlight Micro-VM (1..8 vCPUs, Single Address Space)"]
        PM["postmaster\nEXEC_BACKEND (vfork + execv)"]
        BE["Client Backends\nvCPUs 0..7"]
        PW["Parallel Query Workers\nvCPUs 0..7"]
        SHM["256 MiB shared_buffers\n+ 64 MiB DSM Arena"]
    end
    Host <--> BE
    PM --> BE
    PM --> PW
    BE <--> SHM
    PW <--> SHM
```

1. **Process launch (`vfork + execv`):** `postmaster` serializes backend startup
   parameters and launches client backends and parallel query workers via
   `vfork() + execv()`, sharing read-only `/bin/postgres` code pages across all
   processes.
2. **In-place shared memory & DSM:** `postmaster` allocates `shared_buffers` and
   a `64 MiB` dynamic shared memory (DSM) arena in anonymous memory; spawned
   backends and parallel workers attach to those regions directly in place.
3. **Cross-vCPU synchronization:** Unnamed POSIX semaphores
   (`sem_init(pshared=1)`) resolve to shared-address `futex` wakes, while
   periodic cooperative yields distribute active backends and parallel workers
   across vCPUs.
4. **Host networking & storage:** Loopback TCP sockets stream PostgreSQL v3
   frames through `68 KiB` shared-memory rings between the host I/O worker and
   guest backends; `--pgdata` mounts a persistent host directory via `hostfs`
   under an exclusive `.hlpg.lock`.

---

## Benchmark Summary (Hyperlight Micro-VM vs. Native PostgreSQL 17.4)

Every benchmark compares Hyperlight (`768 MiB` guest RAM ceiling) against
unmodified Native PostgreSQL 17.4 on the **exact same hardware** with identical
PostgreSQL GUCs (`shared_buffers = 256MB`, `work_mem = 8MB`, `fsync = off`,
`synchronous_commit = off`, `--isolate-server` separating server CPU from client
CPU):

- **macOS Apple Silicon (`Apple M1 Max`, `10` physical cores):** Hyperlight runs
  at `L1` (`Hypervisor.framework`) vs. bare-metal `L0` Native. (macOS has no
  `sched_setaffinity`, so multi-client Native sessions use `3.97–8.38` cores
  even at `N = 1`; compare `TPS/core` at `1`v.)
- **Linux KVM & MSHV (`Azure Standard_D8ds_v5`, `4` physical cores / `8` SMT threads):**
  Native runs in `L1` pinned physical-core-first to `N` logical CPUs via
  `sched_setaffinity(2)`, while Hyperlight runs **nested at `L2`**
  (`enable_apicv=N`).

Full methodology, `1, 2, 4, 6, 7, 8`-vCPU tables, host-core density guidance,
and VM-exit counters are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md),
[`benchmarks/linux-kvm-mshv-postgres-smp-report.md`](benchmarks/linux-kvm-mshv-postgres-smp-report.md),
and [`benchmarks/results/`](benchmarks/results/).

### 1. Startup Latency & Sandbox Memory Footprint

| Platform | `2`-vCPU Cold Boot (`HL` / `Native` p50) | `8`-vCPU Cold Boot (`HL` / `Native` p50) | Hyperlight VM `RSS` (`768 MiB` Guest Ceiling) |
|---|---|---|---|
| macOS HVF (`Apple M1 Max`, `L1` vs. `L0`) | `42.87 ms` / `59.24 ms` | `56.94 ms` / `53.21 ms` | `170.4 MiB` cold -> `336.4–364.1 MiB` (`2`v/`8`v OLTP) |
| Linux KVM (`Xeon 8573C`, Nested `L2` vs. `L1`) | `83.57 ms` / `18.31 ms` | `100.66 ms` / `17.13 ms` | `278.8 MiB` cold -> `318.5–323.8 MiB` (`2`v/`8`v OLTP) |
| Linux MSHV (`Xeon 8573C`, Nested `L2` vs. `L1`) | `66.89 ms` / `21.15 ms` | `72.28 ms` / `16.73 ms` | `279.2 MiB` cold -> `319.8–322.2 MiB` (`2`v/`8`v OLTP) |

### 2. Parallel Analytical SQL (`600,000` Rows, `p50` Latency & `% of Native`)

| Platform | Query (`600k` Rows) | `N = 1` (`HL` / `Native`) | `N = 2` (`HL` / `Native`) | `N = 4` (`HL` / `Native`) | `N = 8` (`HL` / `Native`) |
|---|---|---|---|---|---|
| macOS HVF (`L1` vs. `L0`) | `parallel-agg` | `308.92` / `265.55 ms` (**86.0%**) | `157.71` / `141.36 ms` (**89.6%**) | `84.79` / `74.29 ms` (**87.6%**) | `57.99` / `43.90 ms` (**75.7%**) |
| macOS HVF (`L1` vs. `L0`) | `parallel-hash-join` | `357.95` / `303.17 ms` (**84.7%**) | `174.82` / `161.65 ms` (**92.5%**) | `92.89` / `84.81 ms` (**91.3%**) | `58.68` / `45.82 ms` (**78.1%**) |
| Linux KVM (`L2` vs. `L1`) | `parallel-agg` | `357.70` / `349.75 ms` (**97.8%**) | `182.99` / `182.59 ms` (**99.8%**) | `95.79` / `96.74 ms` (**101.0%**) | `89.98` / `81.13 ms` (**90.2%**) |
| Linux KVM (`L2` vs. `L1`) | `parallel-hash-join` | `387.01` / `382.06 ms` (**98.7%**) | `200.58` / `202.39 ms` (**100.9%**) | `106.59` / `106.16 ms` (**99.6%**) | `101.75` / `87.35 ms` (**85.8%**) |
| Linux MSHV (`L2` vs. `L1`) | `parallel-agg` | `338.24` / `334.58 ms` (**98.9%**) | `181.35` / `173.86 ms` (**95.9%**) | `93.33` / `91.32 ms` (**97.8%**) | `90.33` / `78.46 ms` (**86.9%**) |
| Linux MSHV (`L2` vs. `L1`) | `parallel-hash-join` | `378.33` / `378.90 ms` (**100.1%**) | `194.68` / `199.65 ms` (**102.6%**) | `102.55` / `106.22 ms` (**103.6%**) | `98.78` / `84.37 ms` (**85.4%**) |

### 3. Multi-Client TCP Throughput & Host-Core Density

| Platform | `pgbench-select` (`4`v / `8`v `% Nat`) | `1`-vCPU Sustained OLTP (`TPS/core`) | Peak Sustained OLTP (`8` Clients, `3.0 s`) | Host Footprint at Peak TPS |
|---|---|---|---|---|
| macOS HVF (`L1` vs. `L0`) | `43.3` (`46.7%`) / `78.0 TPS` (`82.7%`) | `16532.2 TPS` (`16537` vs. `20770 TPS/core`) | **`60014.0 TPS`** @ `6`v (`73.6%` Nat, `0.739 ms` p50) | `5.64 cores` / `363.1 MiB` |
| Linux KVM (`L2` vs. `L1`) | `40.8` (`99.5%`) / `51.1 TPS` (`88.0%`) | `12166.8 TPS` (`12187` vs. `13246 TPS/core`) | **`34181.4 TPS`** @ `7`v (`32.4%` Nat, `1.299 ms` p50) | `6.51 logical CPUs` / `323.4 MiB` |
| Linux MSHV (`L2` vs. `L1`) | `41.7` (`98.4%`) / `51.6 TPS` (`88.4%`) | `12224.8 TPS` (`12245` vs. `19417 TPS/core`) | **`33607.7 TPS`** @ `7`v (`33.1%` Nat, `1.382 ms` p50) | `6.11 logical CPUs` / `324.0 MiB` |

---

## Build from Source

### Prerequisites

- Podman (preferred, auto-selected by `scripts/build-postgres-initrd.sh`) or
  Docker (`linux/arm64` on Apple Silicon; `linux/amd64` on x86-64) to build the
  `alpine:3.21` `musl` PIE rootfs CPIO.
- Rust `1.100.1` (selected automatically via `rust-toolchain.toml`).
- Platform hypervisor:
  - **macOS (`aarch64`):** `Hypervisor.framework` (`--features hvf-smp`; `.cargo/config.toml` signs binaries with `com.apple.security.hypervisor` automatically).
  - **Linux (`x86_64`):** `/dev/kvm` (`--features kvm-smp`) or `/dev/mshv` (`--features mshv-smp`).
  - **Windows (`x86_64`):** Windows Hypervisor Platform (`--features whp-smp`).
- Unikraft SMP `elfloader` kernel ELF (`HLUK_SMP_ARM64_ELF` on macOS Apple
  Silicon; `HLUK_SMP_CPL0_ELF` on Linux/Windows x86-64) — download via
  `./scripts/download-artifacts.sh --with-kernel` or build reproducibly from
  source via `./scripts/build-smp-kernels.sh`.

### Build Guest Initrd and Native Baseline

```sh
# 1. Build PostgreSQL 17.4 musl PIE + CPIO initrd (.build/postgres17.cpio)
./scripts/build-postgres-initrd.sh

# 2. Optional: build unmodified native PostgreSQL 17.4 (.build/native-pg17) for --compare-native
./scripts/build-native-postgres.sh
```

## Usage

### 1. Live TCP Server (`serve`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-smp-arm64 \
  cargo run --release --features hvf-smp -- serve --cpus 4 --port 15432
```

Connect from another terminal with standard `psql`:

```sh
psql -h 127.0.0.1 -p 15432 -U postgres
```

Mount a persistent host directory via `hostfs` with `--pgdata ./my-pgdata --durable-sync`
(protected by an exclusive `.hlpg.lock` file lock and `full_page_writes = on`).
Press `Ctrl-C` to run `CHECKPOINT`, shut down the micro-VM, and print VM-exit
telemetry.

### 2. One-Shot or Interactive SQL (`sql`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-smp-arm64 \
  cargo run --release --features hvf-smp -- sql \
  --cpus 4 \
  --query "SELECT version(), current_setting('max_parallel_workers_per_gather');"
```

Omit `--query` for an interactive `hlpg>` prompt.

### 3. Multi-vCPU & Native Comparison Benchmark Suite (`bench`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-smp-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --compare-native \
  --isolate-server \
  --tpcb-steady-secs 3.0 \
  --cpus 1,2,4,6,7,8 \
  --output-json .build/macos-hvf.json \
  --output-md .build/macos-hvf.md
```

Pass `--backend hyperlight` (default), `--backend native`, or `--compare-native`
(`--backend both`). `--isolate-server` runs the Hyperlight VM in a dedicated
child process so server CPU (`Server CPU %`) and client driver CPU are accounted
independently; on Linux, `--compare-native` pins Native PostgreSQL
physical-core-first to `N` logical CPUs via `sched_setaffinity(2)`.

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-smp-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-smp-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
