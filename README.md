# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`), optional `hostfs`-backed `PGDATA`
persistence, and head-to-head native host benchmarking.

## Architecture

Unikraft on `plat/hyperlight` is a single-address-space (`kernel_vas`)
unikernel: `fork()` without `CLONE_VM` returns `-ENOTSUP`, while
`vfork() + execve()` of `ET_DYN` PIE binaries, shared-address `SYS_futex`
(`sem_init(pshared=1)`), `epoll` + `signalfd`, `ramfs`/`hostfs`, and `hostsock`
TCP work across `1..=8` vCPUs.

```mermaid
flowchart LR
    Client["psql / tokio-postgres\n127.0.0.1:15432"] <-->|"TCP v3 wire"| HostNet["Hyperlight Host\nhostnet + hostfs"]
    subgraph VM["Hyperlight SMP Micro-VM (1..8 vCPUs, kernel_vas)"]
        PM["postmaster\nvfork + execve"]
        BE["BackendMain\nvCPU 0 (TCP)"]
        PW["ParallelWorkerMain\nAPs 1..7"]
        SHM["Anonymous mmap Shmem\n+ 64 MiB DSM Arena"]
    end
    HostNet <--> BE
    PM --> BE
    PM --> PW
    BE <--> SHM
    PW <--> SHM
```

The minimal guest patch (`guest-postgres/patches/0001-unikraft-single-vas-exec-backend.patch`)
adapts PostgreSQL 17.4 (`-DEXEC_BACKEND -DPG_UNIKRAFT_SINGLE_VAS`) to single-VAS
SMP without kernel changes:

- **`vfork() + execv()` child launch (`launch_backend.c`):** `postmaster`
  serializes `BackendParameters` before `vfork()` and invokes `execv()` without
  mutating parent state.
- **Zero-syscall `PGSharedMemoryReAttach` (`sysv_shmem.c`):** `postmaster`
  maps main shared memory with `mmap(MAP_SHARED | MAP_ANONYMOUS)`; child
  processes access `UsedShmemSegAddr` directly in `kernel_vas` and never
  `munmap` parent mappings on exit.
- **Pre-mapped DSM arena (`dsm_impl.c`):** `postmaster` reserves a `64 MiB`
  anonymous `mmap` arena managed by a spinlock-guarded `16 KiB` page bitmap,
  avoiding file-backed `mmap` (`-ENODEV` under SMP) and per-child `mmap_owner`
  VMA teardown when parallel workers exit.
- **Cooperative SMP scheduling (`miscadmin.h`, `latch.c`, `execParallel.c`, `parallel.c`):**
  periodic `sched_yield()` in `CHECK_FOR_INTERRUPTS()`, `sigpending()` signal
  flushing with `10 ms` bounded `epoll_wait()` slices, and worker-attach
  synchronization let Unikraft's cooperative scheduler (`ukschedcoop`) wake and
  steal parallel workers across APs `1..7`.

## Prerequisites

- Docker (`linux/arm64` on Apple Silicon; `linux/amd64` on x86-64) to build the
  reproducible `alpine:3.21` `musl` PIE rootfs CPIO.
- Rust `1.100.1` (selected automatically via `rust-toolchain.toml`).
- Platform hypervisor:
  - **macOS (`aarch64`):** `Hypervisor.framework` (`--features hvf-smp`; `.cargo/config.toml` signs binaries with `com.apple.security.hypervisor` automatically).
  - **Linux (`x86_64`):** `/dev/kvm` (`--features kvm-smp`) or `/dev/mshv` (`--features mshv-smp`).
  - **Windows (`x86_64`):** Windows Hypervisor Platform (`--features whp-smp`).
- Pinned SMP `elfloader` kernel ELF (`HLUK_SMP_ARM64_ELF` on macOS Apple Silicon;
  `HLUK_SMP_CPL0_ELF` on Linux/Windows x86-64) when building `*-smp` features.

## Build Guest Initrd and Native Baseline

```sh
# 1. Build patched PostgreSQL 17.4 musl PIE + CPIO initrd (.build/postgres17.cpio)
./scripts/build-postgres-initrd.sh

# 2. Optional: build unmodified native PostgreSQL 17.4 (.build/native-pg17) for --compare-native
#    (or install `postgresql@17` via Homebrew / system packages)
./scripts/build-native-postgres.sh
```

## Usage

### 1. Live TCP Server (`serve`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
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
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- sql \
  --cpus 4 \
  --query "SELECT version(), current_setting('max_parallel_workers_per_gather');"
```

Omit `--query` for an interactive `hlpg>` prompt.

### 3. Multi-vCPU & Side-by-Side Native Benchmark Suite (`bench`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --compare-native \
  --cpus 1,2,4,8 \
  --output-json .build/macos-hvf-postgres-smp.json \
  --output-md .build/macos-hvf-postgres-smp-raw.md
```

Pass `--backend hyperlight` (default), `--backend native`, or `--compare-native`
(`--backend both`).

## Summary of Apple Silicon HVF vs. Native Results (`Apple M1 Max`)

Full tables, VM-exit counters, and optimization analysis are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md).

| Workload | `N = 1` (HL / Native) | `N = 2` (HL / Native) | `N = 4` (HL / Native) | `N = 8` (HL / Native) |
|---|---|---|---|---|
| Cold-boot to `SELECT 1` p50 | `68.99 ms` / `40.70 ms` (`1.70x`) | `104.76 ms` / `41.17 ms` (`2.54x`) | `101.36 ms` / `41.37 ms` (`2.45x`) | `105.99 ms` / `40.90 ms` (`2.59x`) |
| `parallel-agg` (`600k` rows) p50 | `309.55 ms` / `267.91 ms` (`86.4%`) | `168.71 ms` / `140.90 ms` (`83.3%`) | `119.42 ms` / `74.45 ms` (`62.4%`) | `170.63 ms` / `41.67 ms` (`24.7%`) |
| `parallel-hash-join` (`600k` rows) p50 | `358.04 ms` / `305.78 ms` (`85.6%`) | `186.45 ms` / `164.35 ms` (`88.1%`) | `129.40 ms` / `84.89 ms` (`65.9%`) | `176.40 ms` / `48.30 ms` (`27.2%`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.6` / `52.3` | `15.9` / `59.0` | `25.3` / `94.1` | `22.2` / `96.8` |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `4,180.4` / `36,976.1` | `2,991.4` / `35,063.8` | `2,913.2` / `35,479.8` | `2,679.2` / `32,694.2` |

### Key Takeaways from the Native Comparison

- **Compute & shared-memory parity (`83–88%` of native at `1–2` vCPUs):** With
  zero `VirtqNotify` exits during analytical scans, HVF Stage-2 paging and
  single-VAS `shared_buffers`/DSM add only `12–17%` overhead over native macOS.
- **Worker-spawn bottleneck (`~15–18 ms`/worker):** Unlike native CoW `fork()`,
  `EXEC_BACKEND` copies the `postgres` PIE per parallel worker via
  `do_mmap_private_copy()`. Sharing read-only ELF text pages in `kernel_vas` or
  pooling background workers is the single largest lever for `8`-vCPU analytical
  queries.
- **Socket-pinning bottleneck on short OLTP (`pgbench-tpcb`):** `net_send_async`
  pins TCP-writing `BackendMain` sessions to vCPU 0 (`UK_THREADF_PINNED`).
  Unpinning async socket waiters in `libhostsock` lets multi-client OLTP scale
  across APs `1..7`.

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
