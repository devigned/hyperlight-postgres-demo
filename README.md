# hyperlight-postgres-demo

Run upstream PostgreSQL 17.4 inside a Hyperlight + Unikraft multi-vCPU micro-VM
(`1..=8` vCPUs), speaking the standard PostgreSQL v3 TCP wire protocol (`psql`,
`tokio-postgres`) with parallel query execution (`Gather`, `Parallel Seq Scan`,
`Parallel Aggregate`, `Parallel Hash Join`) and optional `hostfs`-backed
`PGDATA` persistence.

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

## Build the PostgreSQL 17 Initrd

```sh
./scripts/build-postgres-initrd.sh
```

Produces `.build/postgres17-<arch>.cpio` (`~40.7 MiB`, symlinked at
`.build/postgres17.cpio`) and `.build/pgdata-template/` (used to initialize
empty `--pgdata` host directories).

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

Mount a persistent host directory via `hostfs` with `--pgdata ./my-pgdata --durable-sync`.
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

### 3. Multi-vCPU Benchmark Suite (`bench`)

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo run --release --features hvf-smp -- bench \
  --cpus 1,2,4,8 \
  --output-json .build/macos-hvf-postgres-smp.json \
  --output-md .build/macos-hvf-postgres-smp-report.md
```

## Summary of Apple Silicon HVF Results (`Apple M1 Max`)

Full tables and VM-exit analysis are in
[`benchmarks/macos-hvf-postgres-smp-report.md`](benchmarks/macos-hvf-postgres-smp-report.md).

| Metric | 1 vCPU | 2 vCPUs | 4 vCPUs | 8 vCPUs |
|---|---:|---:|---:|---:|
| Cold-boot to `SELECT 1` p50 | `71.67 ms` | `106.08 ms` | `114.61 ms` | `115.20 ms` |
| `parallel-agg` (`600k` rows) p50 | `313.85 ms` (`1.00x`) | `169.73 ms` (`1.85x`) | `120.82 ms` (`2.60x`) | `168.11 ms` (`1.87x`) |
| `parallel-hash-join` (`600k` rows) p50 | `365.29 ms` (`1.00x`) | `187.78 ms` (`1.95x`) | `134.86 ms` (`2.71x`) | `183.63 ms` (`1.99x`) |
| `pgbench-select` (`4` TCP clients) TPS | `11.4` (`1.00x`) | `17.5` (`1.53x`) | `27.0` (`2.37x`) | `21.5` (`1.88x`) |
| `pgbench-tpcb` (`8` TCP clients, RW) TPS | `3,845.4` | `2,615.0` | `3,175.3` | `2,803.9` |

## Testing and Linting

```sh
HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo clippy --all-targets --features hvf-smp -- -D warnings

HLUK_SMP_ARM64_ELF=/path/to/elfloader_hyperlight-arm64 \
  cargo test --release --features hvf-smp
```

## License

Apache-2.0. See [`LICENSE`](LICENSE).
