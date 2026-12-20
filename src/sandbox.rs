// SPDX-License-Identifier: Apache-2.0

//! Hyperlight + Unikraft SMP PostgreSQL 17 sandbox lifecycle, TCP listener
//! redirection, guest log capture, and cancellation-safe driving loop.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use hyperlight_unikraft::{AppSandbox, ListenPorts, Mount, NetworkPolicy, SandboxBuilder, Yield};
use tokio_postgres::NoTls;

use crate::telemetry::SmpExitTelemetry;

/// Default guest memory size (MiB) for PostgreSQL 17 (`shared_buffers` + DSM arena
/// + unpacked rootfs + concurrent worker processes).
pub const DEFAULT_POSTGRES_MEMORY_MB: usize = 768;

/// Default host TCP port for `serve`.
pub const DEFAULT_HOST_PORT: u16 = 15432;

/// Guest path of the clean-room `0BSD` `x86_64` SSE2+ERMS `memcpy`/`memmove`
/// interposer inside `postgres17-x86_64.cpio`.
pub const GUEST_FASTMEM_SO: &str = "/usr/local/lib/libfastmem.so";

/// Internal guest port when host port redirection is active.
const GUEST_INTERNAL_PORT: u16 = 5432;

#[cfg(all(
    feature = "smp",
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )
))]
pub type PresealedInitrd = hyperlight_unikraft::SealedSmpInitrd;

#[cfg(not(all(
    feature = "smp",
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )
)))]
#[derive(Clone, Debug)]
pub struct PresealedInitrd;

/// Pre-seal an SMP initrd once on the host so repeated multi-vCPU boots map it
/// without re-reading or re-hashing the CPIO archive.
pub fn preseal_initrd(path: &Path) -> Result<PresealedInitrd> {
    #[cfg(all(
        feature = "smp",
        any(
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        )
    ))]
    {
        hyperlight_unikraft::SealedSmpInitrd::from_file(path)
            .with_context(|| format!("seal SMP initrd {}", path.display()))
    }
    #[cfg(not(all(
        feature = "smp",
        any(
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        )
    )))]
    {
        let _ = path;
        Ok(PresealedInitrd)
    }
}

/// Locate the default PostgreSQL 17 CPIO initrd from `HLPG_INITRD`, `.build/`,
/// the current working directory, or alongside the running executable.
pub fn default_initrd_path() -> PathBuf {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    };
    let env_override = std::env::var_os("HLPG_INITRD")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_default_initrd_path(arch, env_override, Path::new("."), exe_dir.as_deref())
}

fn resolve_default_initrd_path(
    arch: &str,
    env_override: Option<PathBuf>,
    cwd: &Path,
    exe_dir: Option<&Path>,
) -> PathBuf {
    if let Some(p) = env_override {
        return p;
    }

    let arch_name = format!("postgres17-{arch}.cpio");
    let generic_name = "postgres17.cpio";
    let join_cwd = |rel: &str| -> PathBuf {
        if cwd == Path::new(".") {
            PathBuf::from(rel)
        } else {
            cwd.join(rel)
        }
    };

    // 1. Source checkout / bootstrap script layout (`.build/`).
    // 2. Current working directory (`./`).
    for cand in [
        join_cwd(&format!(".build/{arch_name}")),
        join_cwd(&format!(".build/{generic_name}")),
        join_cwd(&arch_name),
        join_cwd(generic_name),
    ] {
        if cand.is_file() {
            return cand;
        }
    }

    // 3. Executable directory and its parent (`<exe_dir>/` and `<exe_dir>/../`).
    if let Some(exe) = exe_dir {
        let parent_arch = exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.join(&arch_name))
            .unwrap_or_else(|| exe.join("..").join(&arch_name));
        let parent_generic = exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.join(generic_name))
            .unwrap_or_else(|| exe.join("..").join(generic_name));
        for cand in [
            exe.join(&arch_name),
            exe.join(generic_name),
            parent_arch,
            parent_generic,
        ] {
            if cand.is_file() {
                return cand;
            }
        }
    }

    join_cwd(&format!(".build/{arch_name}"))
}

/// Format the actionable error message shown when an initrd archive is missing.
pub fn missing_initrd_message(path: &Path) -> String {
    format!(
        "PostgreSQL initrd not found at {}; download prebuilt artifacts with \
         `./scripts/download-artifacts.sh` (PowerShell: `.\\scripts\\download-artifacts.ps1`) \
         or build from source with `./scripts/build-postgres-initrd.sh`",
        path.display()
    )
}

/// Configuration for booting a PostgreSQL 17 Hyperlight sandbox.
#[derive(Clone, Debug)]
pub struct PostgresSandboxConfig {
    pub initrd_path: PathBuf,
    pub sealed_initrd: Option<PresealedInitrd>,
    pub vcpus: u32,
    pub memory_mb: usize,
    /// `0` selects an ephemeral host loopback port via `redirect_listeners`.
    /// Non-zero binds `127.0.0.1:<host_port>` directly.
    pub host_port: u16,
    /// Optional host directory mounted RW at `/mnt/pgdata` via `hostfs`.
    pub host_pgdata: Option<PathBuf>,
    /// Enable `fsync` + `synchronous_commit` (defaults to `false` for `ramfs`,
    /// configurable for `hostfs`).
    pub durable_sync: bool,
    /// Echo guest PostgreSQL stderr/stdout lines to host stderr as they arrive.
    pub stream_logs: bool,
    /// Override `max_parallel_workers_per_gather` (`None` => `vcpus.saturating_sub(1)`).
    pub parallel_workers_per_gather: Option<u32>,
    /// Disable `LD_PRELOAD=/usr/local/lib/libfastmem.so` on `x86_64` guests so
    /// PostgreSQL falls back to stock `musl` `memcpy`/`memmove`.
    pub no_fast_memcpy: bool,
    /// Optional external SMP kernel ELF override.
    pub smp_kernel: Option<PathBuf>,
    /// Optional external 1-vCPU kernel ELF override.
    pub up_kernel: Option<PathBuf>,
}

impl Default for PostgresSandboxConfig {
    fn default() -> Self {
        Self {
            initrd_path: default_initrd_path(),
            sealed_initrd: None,
            vcpus: 4,
            memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
            host_port: 0,
            host_pgdata: None,
            durable_sync: false,
            stream_logs: false,
            parallel_workers_per_gather: None,
            no_fast_memcpy: false,
            smp_kernel: std::env::var_os("HLUK_SMP_SYSCALL_KERNEL").map(PathBuf::from),
            up_kernel: None,
        }
    }
}

/// Live telemetry snapshot shared between the sandbox driver thread and callers.
#[derive(Default)]
struct SharedTelemetry {
    step_turns: AtomicU64,
    telemetry_seq: AtomicU64,
    telemetry_notify: tokio::sync::Notify,
    latest_smp: Mutex<Option<SmpExitTelemetry>>,
    logs: Mutex<String>,
    last_error: Mutex<Option<String>>,
}

/// Final summary returned when a [`PostgresServer`] shuts down and drops its VM.
#[derive(Debug, Clone)]
pub struct ShutdownReport {
    pub cold_boot_to_ready_ms: f64,
    pub step_turns: u64,
    pub smp_exits: Option<SmpExitTelemetry>,
    pub exit_status: Option<i32>,
    pub guest_logs: String,
}

/// Handle to a live PostgreSQL 17 instance running inside a Hyperlight micro-VM.
pub struct PostgresServer {
    listen_addr: SocketAddr,
    cold_boot_to_ready_ms: f64,
    vcpus: u32,
    stop_flag: Arc<AtomicBool>,
    stepping_flag: Arc<AtomicBool>,
    telemetry: Arc<SharedTelemetry>,
    interrupt_handle: Arc<
        Mutex<Option<Arc<dyn hyperlight_unikraft::hyperlight_host::hypervisor::InterruptHandle>>>,
    >,
    driver_thread: Option<std::thread::JoinHandle<Option<i32>>>,
    _pgdata_lock: Option<std::fs::File>,
}

impl PostgresServer {
    /// Boot PostgreSQL 17 inside Hyperlight, wait until TCP `SELECT 1` succeeds,
    /// and return a live handle ready for `psql` or `tokio-postgres` connections.
    pub async fn start(cfg: PostgresSandboxConfig) -> Result<Self> {
        if cfg.vcpus == 0 || cfg.vcpus > 8 {
            bail!("--cpus must be in 1..=8 (got {})", cfg.vcpus);
        }
        if !cfg.initrd_path.is_file() {
            bail!("{}", missing_initrd_message(&cfg.initrd_path));
        }

        let pgdata_lock = match cfg.host_pgdata {
            Some(ref host_dir) => Some(prepare_host_pgdata_dir(host_dir, &cfg.initrd_path)?),
            None => None,
        };

        let boot_t0 = Instant::now();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stepping_flag = Arc::new(AtomicBool::new(false));
        let telemetry = Arc::new(SharedTelemetry::default());
        let interrupt_slot: Arc<
            Mutex<
                Option<Arc<dyn hyperlight_unikraft::hyperlight_host::hypervisor::InterruptHandle>>,
            >,
        > = Arc::new(Mutex::new(None));

        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel::<Result<SocketAddr>>();

        let thread_stop = Arc::clone(&stop_flag);
        let thread_stepping = Arc::clone(&stepping_flag);
        let thread_telem = Arc::clone(&telemetry);
        let thread_intr = Arc::clone(&interrupt_slot);
        let vcpus = cfg.vcpus;

        let driver_thread = std::thread::Builder::new()
            .name(format!("hl-pg-vcpu-{vcpus}"))
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = addr_tx.send(Err(anyhow::anyhow!("build driver runtime: {e}")));
                        return None;
                    }
                };
                rt.block_on(drive_postgres_vm(
                    cfg,
                    addr_tx,
                    thread_stop,
                    thread_stepping,
                    thread_telem,
                    thread_intr,
                ))
            })
            .context("spawn Hyperlight PostgreSQL driver thread")?;

        // Own driver_thread and pgdata_lock immediately so Drop joins the VM
        // thread and releases hv_vm if addr_rx or wait_until_sql_ready fails.
        let mut server = Self {
            listen_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            cold_boot_to_ready_ms: 0.0,
            vcpus,
            stop_flag: Arc::clone(&stop_flag),
            stepping_flag,
            telemetry: Arc::clone(&telemetry),
            interrupt_handle: interrupt_slot,
            driver_thread: Some(driver_thread),
            _pgdata_lock: pgdata_lock,
        };

        let listen_addr = addr_rx
            .await
            .context("PostgreSQL VM driver thread exited before binding TCP port")??;
        server.listen_addr = listen_addr;

        wait_until_sql_ready(listen_addr, &stop_flag, &telemetry).await?;
        server.cold_boot_to_ready_ms = boot_t0.elapsed().as_secs_f64() * 1_000.0;

        Ok(server)
    }

    /// Host `127.0.0.1:<port>` address serving the PostgreSQL v3 wire protocol.
    pub const fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    /// Cold-boot-to-SQL-ready (`SELECT 1`) wall-clock latency in milliseconds.
    pub const fn cold_boot_to_ready_ms(&self) -> f64 {
        self.cold_boot_to_ready_ms
    }

    /// Configured vCPU count (`1..=8`).
    pub const fn vcpus(&self) -> u32 {
        self.vcpus
    }

    /// Open a new `tokio_postgres::Client` connected to this sandbox's `postgres` database.
    pub async fn connect(&self) -> Result<tokio_postgres::Client> {
        let conn_str = format!(
            "host={} port={} user=postgres dbname=postgres connect_timeout=10",
            self.listen_addr.ip(),
            self.listen_addr.port()
        );
        let (client, connection) = tokio_postgres::connect(&conn_str, NoTls)
            .await
            .with_context(|| format!("connect to PostgreSQL at {}", self.listen_addr))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    }

    /// Snapshot current driving step count and Hyperlight SMP VM-exit counters.
    pub fn snapshot_telemetry(&self) -> (u64, Option<SmpExitTelemetry>) {
        let steps = self.telemetry.step_turns.load(Ordering::Acquire);
        let smp = *self
            .telemetry
            .latest_smp
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (steps, smp)
    }

    /// Wait (outside timed benchmark windows) for any active guest `step()` turn
    /// to reach its `Yield` boundary and publish SMP exit counters, then snapshot.
    pub async fn sync_telemetry(&self) -> (u64, Option<SmpExitTelemetry>) {
        if self.vcpus >= 2 && !self.stop_flag.load(Ordering::Acquire) {
            let seq = self.telemetry.telemetry_seq.load(Ordering::Acquire);
            let notified = self.telemetry.telemetry_notify.notified();
            if self.telemetry.telemetry_seq.load(Ordering::Acquire) == seq {
                let _ = tokio::time::timeout(Duration::from_millis(25), notified).await;
            }
        }
        self.snapshot_telemetry()
    }

    /// Flush shared buffers via `CHECKPOINT` (best-effort), wake the VM driver
    /// loop cleanly without poisoning `AppSandbox`, join the VM thread so the
    /// hypervisor VM is destroyed before returning, and collect final telemetry.
    pub async fn shutdown(mut self) -> Result<ShutdownReport> {
        if let Ok(client) = self.connect().await {
            let _ = client.batch_execute("CHECKPOINT;").await;
            drop(client);
        }
        // Give postmaster a brief slice to reap the checkpoint backend cleanly.
        tokio::time::sleep(Duration::from_millis(15)).await;

        self.signal_and_join_driver().await
    }

    async fn signal_and_join_driver(&mut self) -> Result<ShutdownReport> {
        self.stop_flag.store(true, Ordering::SeqCst);
        if self.stepping_flag.load(Ordering::SeqCst) {
            let _ = TcpStream::connect_timeout(&self.listen_addr, Duration::from_millis(100));
        }

        if let Some(handle) = self.driver_thread.take() {
            let intr = self.interrupt_handle.clone();
            let stepping = self.stepping_flag.clone();
            let addr = self.listen_addr;
            let exit_status = tokio::task::spawn_blocking(move || {
                let deadline = Instant::now() + Duration::from_millis(600);
                while !handle.is_finished() && Instant::now() < deadline {
                    if stepping.load(Ordering::SeqCst) {
                        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(50));
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                if !handle.is_finished()
                    && let Some(ref h) = *intr.lock().unwrap_or_else(|e| e.into_inner())
                {
                    h.kill();
                }
                handle.join().ok().flatten()
            })
            .await
            .context("join Hyperlight PostgreSQL driver thread")?;

            let step_turns = self.telemetry.step_turns.load(Ordering::Acquire);
            let smp_exits = *self
                .telemetry
                .latest_smp
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let guest_logs = self
                .telemetry
                .logs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            return Ok(ShutdownReport {
                cold_boot_to_ready_ms: self.cold_boot_to_ready_ms,
                step_turns,
                smp_exits,
                exit_status,
                guest_logs,
            });
        }

        Ok(ShutdownReport {
            cold_boot_to_ready_ms: self.cold_boot_to_ready_ms,
            step_turns: self.telemetry.step_turns.load(Ordering::Acquire),
            smp_exits: *self
                .telemetry
                .latest_smp
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            exit_status: None,
            guest_logs: String::new(),
        })
    }
}

impl Drop for PostgresServer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.driver_thread.take() {
            if self.stepping_flag.load(Ordering::SeqCst) && self.listen_addr.port() != 0 {
                let _ = TcpStream::connect_timeout(&self.listen_addr, Duration::from_millis(50));
            }
            let deadline = Instant::now() + Duration::from_millis(250);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !handle.is_finished()
                && let Some(ref h) = *self
                    .interrupt_handle
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
            {
                h.kill();
            }
            let _ = handle.join();
        }
    }
}

async fn drive_postgres_vm(
    cfg: PostgresSandboxConfig,
    addr_tx: tokio::sync::oneshot::Sender<Result<SocketAddr>>,
    stop_flag: Arc<AtomicBool>,
    stepping_flag: Arc<AtomicBool>,
    telemetry: Arc<SharedTelemetry>,
    interrupt_slot: Arc<
        Mutex<Option<Arc<dyn hyperlight_unikraft::hyperlight_host::hypervisor::InterruptHandle>>>,
    >,
) -> Option<i32> {
    let guest_port = if cfg.host_port == 0 {
        GUEST_INTERNAL_PORT
    } else {
        cfg.host_port
    };

    let builder = match build_postgres_sandbox(&cfg, guest_port, Arc::clone(&interrupt_slot)) {
        Ok(b) => b,
        Err(e) => {
            let _ = addr_tx.send(Err(e));
            return None;
        }
    };

    let mut sb = match builder.boot() {
        Ok(sb) => sb,
        Err(e) => {
            let _ = addr_tx.send(Err(anyhow::anyhow!("boot PostgreSQL sandbox: {e}")));
            return None;
        }
    };

    drain_logs(&sb, &telemetry, cfg.stream_logs);
    update_smp_stats(&sb, &telemetry);

    let mut addr_tx = Some(addr_tx);
    let mut exit_status = None;

    // Check if postmaster already bound its listening socket during boot().
    if let Some(addr) = sb.listen_addr(guest_port)
        && let Some(tx) = addr_tx.take()
    {
        let _ = tx.send(validate_loopback_listener(addr));
    }

    loop {
        stepping_flag.store(true, Ordering::SeqCst);
        if stop_flag.load(Ordering::SeqCst) {
            stepping_flag.store(false, Ordering::SeqCst);
            break;
        }

        let step_res = sb.step().await;
        stepping_flag.store(false, Ordering::SeqCst);

        drain_logs(&sb, &telemetry, cfg.stream_logs);
        update_smp_stats(&sb, &telemetry);

        match step_res {
            Ok(Yield::Blocked { .. }) => {
                telemetry.step_turns.fetch_add(1, Ordering::AcqRel);
                if addr_tx.is_some()
                    && let Some(addr) = sb.listen_addr(guest_port)
                    && let Some(tx) = addr_tx.take()
                {
                    let valid = validate_loopback_listener(addr);
                    let is_err = valid.is_err();
                    let _ = tx.send(valid);
                    if is_err {
                        break;
                    }
                }
            }
            Ok(Yield::Exited { status }) => {
                telemetry.step_turns.fetch_add(1, Ordering::AcqRel);
                exit_status = Some(status);
                if let Some(tx) = addr_tx.take() {
                    let logs = telemetry
                        .logs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let _ = tx.send(Err(anyhow::anyhow!(
                        "PostgreSQL guest exited early with status {status}; guest output:\n{logs}"
                    )));
                }
                break;
            }
            Ok(other) => {
                telemetry.step_turns.fetch_add(1, Ordering::AcqRel);
                if let Some(tx) = addr_tx.take() {
                    let _ = tx.send(Err(anyhow::anyhow!("unexpected guest yield: {other:?}")));
                    break;
                }
            }
            Err(err) => {
                if !stop_flag.load(Ordering::Acquire) {
                    let msg = format!("{err}");
                    if let Some(tx) = addr_tx.take() {
                        let logs = telemetry
                            .logs
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        let _ = tx.send(Err(anyhow::anyhow!(
                            "PostgreSQL VM step failed: {msg}; guest output:\n{logs}"
                        )));
                    } else {
                        *telemetry
                            .last_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(msg);
                    }
                }
                break;
            }
        }
    }

    drain_logs(&sb, &telemetry, cfg.stream_logs);
    update_smp_stats(&sb, &telemetry);
    exit_status
}

fn drain_logs(sb: &AppSandbox, telemetry: &SharedTelemetry, stream_logs: bool) {
    let chunk = sb.drain_output();
    if chunk.is_empty() {
        return;
    }
    if stream_logs {
        let mut stderr = std::io::stderr().lock();
        for line in chunk.lines() {
            let _ = writeln!(stderr, "[pg-guest] {line}");
        }
    }
    let mut logs = telemetry.logs.lock().unwrap_or_else(|e| e.into_inner());
    if logs.len() < 256 * 1024 {
        logs.push_str(&chunk);
    }
}

fn update_smp_stats(sb: &AppSandbox, telemetry: &SharedTelemetry) {
    #[cfg(all(
        feature = "smp",
        any(
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        )
    ))]
    if let Ok(st) = sb.smp_exit_stats() {
        *telemetry
            .latest_smp
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(SmpExitTelemetry::from(st));
        telemetry.telemetry_seq.fetch_add(1, Ordering::Release);
        telemetry.telemetry_notify.notify_waiters();
    }
    #[cfg(not(all(
        feature = "smp",
        any(
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        )
    )))]
    {
        let _ = sb;
        telemetry.telemetry_seq.fetch_add(1, Ordering::Release);
        telemetry.telemetry_notify.notify_waiters();
    }
}

async fn wait_until_sql_ready(
    listen_addr: SocketAddr,
    stop_flag: &AtomicBool,
    telemetry: &SharedTelemetry,
) -> Result<()> {
    let conn_str = format!(
        "host={} port={} user=postgres dbname=postgres connect_timeout=2",
        listen_addr.ip(),
        listen_addr.port()
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last_err = String::new();

    while Instant::now() < deadline {
        if stop_flag.load(Ordering::Acquire) {
            bail!("PostgreSQL sandbox stopped while waiting for SQL readiness");
        }
        if let Some(ref driver_err) = *telemetry
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
        {
            let logs = telemetry
                .logs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            bail!("PostgreSQL VM failed before readiness: {driver_err}\n{logs}");
        }

        match tokio_postgres::connect(&conn_str, NoTls).await {
            Ok((client, connection)) => {
                tokio::spawn(async move {
                    let _ = connection.await;
                });
                match client.simple_query("SELECT 1;").await {
                    Ok(_) => return Ok(()),
                    Err(e) => last_err = e.to_string(),
                }
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let logs = telemetry
        .logs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    bail!(
        "timed out waiting for PostgreSQL at {listen_addr} (last error: {last_err}); guest logs:\n{logs}"
    )
}

const HOST_PGDATA_LOCK_FILE: &str = ".hlpg.lock";

fn validate_loopback_listener(addr: SocketAddr) -> Result<SocketAddr> {
    if !addr.ip().is_loopback() {
        bail!("refusing non-loopback PostgreSQL listener bind {addr}; expected 127.0.0.1 or ::1");
    }
    Ok(addr)
}

fn prepare_host_pgdata_dir(host_dir: &Path, initrd_path: &Path) -> Result<std::fs::File> {
    if let Ok(meta) = std::fs::symlink_metadata(host_dir) {
        if meta.file_type().is_symlink() {
            bail!("refusing symlinked host PGDATA path {}", host_dir.display());
        }
        if !meta.file_type().is_dir() {
            bail!(
                "host PGDATA path {} exists and is not a directory",
                host_dir.display()
            );
        }
    } else {
        std::fs::create_dir_all(host_dir)
            .with_context(|| format!("create host PGDATA directory {}", host_dir.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(host_dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", host_dir.display()))?;
    }

    let lock_path = host_dir.join(HOST_PGDATA_LOCK_FILE);
    if let Ok(meta) = std::fs::symlink_metadata(&lock_path)
        && meta.file_type().is_symlink()
    {
        bail!("refusing symlinked lock file {}", lock_path.display());
    }
    let lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open host PGDATA lock file {}", lock_path.display()))?;
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!(
                "host PGDATA directory {} is already locked by another running instance ({})",
                host_dir.display(),
                lock_path.display()
            );
        }
        Err(std::fs::TryLockError::Error(e)) => {
            return Err(e)
                .with_context(|| format!("acquire exclusive lock on {}", lock_path.display()));
        }
    }

    let pg_version = host_dir.join("PG_VERSION");
    if !pg_version.exists() {
        seed_host_pgdata_transactionally(host_dir, initrd_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(host_dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("chmod 0700 {}", host_dir.display()))?;
        }
    }
    // Remove stale postmaster.pid only after acquiring the exclusive .hlpg.lock.
    let stale_pid = host_dir.join("postmaster.pid");
    if stale_pid.exists() {
        let _ = std::fs::remove_file(&stale_pid);
    }
    Ok(lock_file)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &dest_path)?;
        }
    }
    Ok(())
}

fn build_postgres_sandbox(
    cfg: &PostgresSandboxConfig,
    guest_port: u16,
    interrupt_slot: Arc<
        Mutex<Option<Arc<dyn hyperlight_unikraft::hyperlight_host::hypervisor::InterruptHandle>>>,
    >,
) -> Result<SandboxBuilder> {
    #[cfg(target_os = "linux")]
    if !cfg!(feature = "mshv") && Path::new("/dev/mshv").exists() && !Path::new("/dev/kvm").exists()
    {
        bail!("detected `/dev/mshv` without `/dev/kvm`; rebuild with `--features mshv-smp`");
    }

    let mut builder = if cfg.vcpus == 1 {
        match &cfg.up_kernel {
            Some(k) => SandboxBuilder::from_kernel(k).initrd(&cfg.initrd_path),
            None => SandboxBuilder::from_initrd(&cfg.initrd_path),
        }
    } else {
        build_smp_sandbox(cfg)?
    };

    let pgdata_guest = if cfg.host_pgdata.is_some() {
        "/mnt/pgdata"
    } else {
        "/pgdata"
    };
    let workers_per_gather = cfg
        .parallel_workers_per_gather
        .unwrap_or_else(|| cfg.vcpus.saturating_sub(1));
    let max_parallel = cfg.vcpus.max(2);
    let shared_buffers_mb = (cfg.memory_mb / 3).clamp(32, 512);
    let sync_val = if cfg.durable_sync { "on" } else { "off" };

    let entry_cmd = format!(
        "/usr/local/pgsql/bin/postgres -D {pgdata_guest} -h 127.0.0.1 -p {guest_port} \
         -c shared_buffers={shared_buffers_mb}MB \
         -c max_parallel_workers={max_parallel} \
         -c max_parallel_workers_per_gather={workers_per_gather} \
         -c fsync={sync_val} \
         -c synchronous_commit={sync_val} \
         -c full_page_writes={sync_val}"
    );

    builder = builder
        .scratch_mb(cfg.memory_mb)
        .echo_output(false)
        .entry(entry_cmd)
        .env("PG_UNIKRAFT_GUEST", "1")
        .env("PATH", "/usr/local/pgsql/bin:/bin")
        .env("PGDATA", pgdata_guest)
        .network(NetworkPolicy::AllowAll)
        .listen_ports(ListenPorts::from_ports([guest_port]))
        .smp_timeout(Duration::from_secs(300))
        .on_interrupt_handle(move |h| {
            *interrupt_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
        });

    if cfg!(target_arch = "x86_64")
        && !cfg.no_fast_memcpy
        && initrd_contains_entry(&cfg.initrd_path, GUEST_FASTMEM_SO)?
    {
        builder = builder.env("LD_PRELOAD", GUEST_FASTMEM_SO);
    }

    if cfg.host_port == 0 {
        builder = builder.redirect_listeners(Ipv4Addr::LOCALHOST);
    }
    if let Some(ref host_dir) = cfg.host_pgdata {
        builder = builder.mount(Mount::rw(host_dir, "/mnt/pgdata"));
    }

    Ok(builder)
}

#[derive(Hash, PartialEq, Eq)]
struct InitrdProbeKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    entry: String,
}

/// Check whether an uncompressed `newc` (`070701`/`070702`) CPIO initrd contains
/// `entry_path` (cached by `(path, size, mtime)` across repeated cold-boot runs).
pub fn initrd_contains_entry(initrd_path: &Path, entry_path: &str) -> Result<bool> {
    static CACHE: OnceLock<Mutex<HashMap<InitrdProbeKey, bool>>> = OnceLock::new();

    let want = entry_path.trim_start_matches("./").trim_start_matches('/');
    let meta = std::fs::metadata(initrd_path)
        .with_context(|| format!("stat initrd {}", initrd_path.display()))?;
    let key = InitrdProbeKey {
        path: initrd_path.to_path_buf(),
        len: meta.len(),
        modified: meta.modified().ok(),
        entry: want.to_owned(),
    };

    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(found);
    }

    let mut file = std::fs::File::open(initrd_path)
        .with_context(|| format!("open initrd {}", initrd_path.display()))?;
    let found = scan_newc_cpio_for_entry(&mut file, want)
        .with_context(|| format!("scan CPIO headers in {}", initrd_path.display()))?;
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, found);
    Ok(found)
}

fn scan_newc_cpio_for_entry<R: Read + Seek>(reader: &mut R, want: &str) -> Result<bool> {
    let mut hdr = [0u8; 110];
    loop {
        match reader.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e.into()),
        }
        if &hdr[0..6] != b"070701" && &hdr[0..6] != b"070702" {
            bail!("unsupported CPIO header magic {:?}", &hdr[0..6]);
        }
        let filesize = u64::from_str_radix(
            std::str::from_utf8(&hdr[54..62]).context("invalid CPIO c_filesize UTF-8")?,
            16,
        )
        .context("invalid CPIO c_filesize hex")?;
        let namesize = usize::from_str_radix(
            std::str::from_utf8(&hdr[94..102]).context("invalid CPIO c_namesize UTF-8")?,
            16,
        )
        .context("invalid CPIO c_namesize hex")?;
        if namesize == 0 || namesize > 4096 {
            bail!("invalid CPIO c_namesize {namesize}");
        }

        let mut name_buf = vec![0u8; namesize];
        reader.read_exact(&mut name_buf)?;
        let raw_name = name_buf
            .iter()
            .position(|&b| b == 0)
            .map_or(&name_buf[..], |nul| &name_buf[..nul]);
        let name = std::str::from_utf8(raw_name).context("invalid CPIO entry name UTF-8")?;
        if name == "TRAILER!!!" {
            return Ok(false);
        }
        let norm = name.trim_start_matches("./").trim_start_matches('/');
        if norm == want {
            return Ok(true);
        }

        let hdr_plus_name = 110usize + namesize;
        let name_pad = (4 - (hdr_plus_name % 4)) % 4;
        let data_padded = (filesize + 3) & !3;
        let skip = i64::try_from((name_pad as u64).saturating_add(data_padded))
            .context("CPIO entry size overflow")?;
        reader.seek(SeekFrom::Current(skip))?;
    }
}

/// Seed an uninitialized `host_dir` inside a fresh staging subdirectory under the
/// caller's exclusive `.hlpg.lock`, installing `PG_VERSION` last (with a
/// `.hlpg-seeding` recovery marker during entry promotion) so neither symlink
/// traversal, an interrupted run, nor a truncated archive can leave an
/// unrecoverable or half-seeded cluster.
fn seed_host_pgdata_transactionally(host_dir: &Path, initrd_path: &Path) -> Result<()> {
    const SEEDING_MARKER: &str = ".hlpg-seeding";
    let interrupted_seed = host_dir.join(SEEDING_MARKER).exists();

    for entry in std::fs::read_dir(host_dir)
        .with_context(|| format!("scan host PGDATA directory {}", host_dir.display()))?
    {
        let entry = entry?;
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if fname_str == HOST_PGDATA_LOCK_FILE {
            continue;
        }
        if fname_str.starts_with(".hlpg-stage-") || interrupted_seed {
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing symlinked staging entry {}",
                    entry.path().display()
                );
            }
            if meta.file_type().is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            } else {
                std::fs::remove_file(entry.path())?;
            }
            continue;
        }
        bail!(
            "host PGDATA directory {} is non-empty ({}) without PG_VERSION; \
             pass an empty or initialized PGDATA directory",
            host_dir.display(),
            fname_str
        );
    }

    let stage_dir = host_dir.join(format!(".hlpg-stage-{}", std::process::id()));
    std::fs::create_dir(&stage_dir)
        .with_context(|| format!("create PGDATA staging directory {}", stage_dir.display()))?;

    let seed_res = (|| -> Result<()> {
        let template_dir = initrd_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".build"))
            .join("pgdata-template");
        if template_dir.is_dir() {
            copy_dir_recursive(&template_dir, &stage_dir)?;
        } else {
            extract_pgdata_from_initrd(initrd_path, &stage_dir)?;
        }
        if !stage_dir.join("PG_VERSION").is_file() {
            bail!("seeded PGDATA staging tree is missing PG_VERSION");
        }
        let marker_path = host_dir.join(SEEDING_MARKER);
        std::fs::write(&marker_path, b"seeding\n")?;
        for entry in std::fs::read_dir(&stage_dir)? {
            let entry = entry?;
            if entry.file_name() == "PG_VERSION" {
                continue;
            }
            std::fs::rename(entry.path(), host_dir.join(entry.file_name()))?;
        }
        std::fs::rename(stage_dir.join("PG_VERSION"), host_dir.join("PG_VERSION"))?;
        let _ = std::fs::remove_file(&marker_path);
        Ok(())
    })();

    let _ = std::fs::remove_dir_all(&stage_dir);
    seed_res
}

/// Extract `pgdata/*` directly from an uncompressed `newc` CPIO initrd into
/// `host_dir` so `--pgdata` works with prebuilt CPIO archives without needing
/// a separate `pgdata-template/` directory on disk.
fn extract_pgdata_from_initrd(initrd_path: &Path, host_dir: &Path) -> Result<()> {
    let mut file = std::fs::File::open(initrd_path)
        .with_context(|| format!("open initrd {}", initrd_path.display()))?;
    extract_pgdata_from_newc_cpio(&mut file, host_dir)
        .with_context(|| format!("extract /pgdata template from {}", initrd_path.display()))?;
    if !host_dir.join("PG_VERSION").is_file() {
        bail!(
            "initrd {} did not contain an initialized pgdata/PG_VERSION",
            initrd_path.display()
        );
    }
    Ok(())
}

fn validate_safe_cpio_subpath(rel_str: &str, full_entry_name: &str) -> Result<PathBuf> {
    if rel_str.is_empty() || rel_str.contains('\\') || rel_str.contains('\0') {
        bail!("unsafe relative path {rel_str:?} in CPIO entry {full_entry_name:?}");
    }
    let mut clean = PathBuf::new();
    for seg in rel_str.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            bail!("unsafe path component {seg:?} in CPIO entry {full_entry_name:?}");
        }
        if seg.chars().any(|c| c.is_control()) {
            bail!("control character in path component {seg:?} in CPIO entry {full_entry_name:?}");
        }
        let stem = seg
            .split('.')
            .next()
            .unwrap_or(seg)
            .trim_end_matches([' ', '.']);
        let upper = stem.to_ascii_uppercase();
        let is_win_device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (upper.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && upper.as_bytes()[3].is_ascii_digit()
                && upper.as_bytes()[3] != b'0');
        if is_win_device {
            bail!("reserved device name {seg:?} in CPIO entry {full_entry_name:?}");
        }
        clean.push(seg);
    }
    Ok(clean)
}

fn create_pgdata_dirs_restricted(base_dir: &Path, rel_dir: &Path) -> Result<()> {
    let mut cur = base_dir.to_path_buf();
    for seg in rel_dir.components() {
        cur.push(seg);
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                bail!("refusing symlinked PGDATA directory {}", cur.display());
            }
            if !meta.file_type().is_dir() {
                bail!(
                    "expected directory at {}, found non-directory",
                    cur.display()
                );
            }
        } else {
            std::fs::create_dir(&cur)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn open_pgdata_file_restricted(dst: &Path) -> Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(dst)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn extract_pgdata_from_newc_cpio<R: Read + Seek>(reader: &mut R, host_dir: &Path) -> Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(host_dir) {
        if meta.file_type().is_symlink() {
            bail!("refusing symlinked destination {}", host_dir.display());
        }
    } else {
        std::fs::create_dir_all(host_dir)?;
    }

    let mut hdr = [0u8; 110];
    loop {
        reader
            .read_exact(&mut hdr)
            .context("truncated newc CPIO archive: unexpected EOF before TRAILER!!!")?;
        if &hdr[0..6] != b"070701" && &hdr[0..6] != b"070702" {
            bail!("unsupported CPIO header magic {:?}", &hdr[0..6]);
        }
        let mode = u32::from_str_radix(
            std::str::from_utf8(&hdr[14..22]).context("invalid CPIO c_mode UTF-8")?,
            16,
        )
        .context("invalid CPIO c_mode hex")?;
        let nlink = u32::from_str_radix(
            std::str::from_utf8(&hdr[38..46]).context("invalid CPIO c_nlink UTF-8")?,
            16,
        )
        .context("invalid CPIO c_nlink hex")?;
        let filesize = u64::from_str_radix(
            std::str::from_utf8(&hdr[54..62]).context("invalid CPIO c_filesize UTF-8")?,
            16,
        )
        .context("invalid CPIO c_filesize hex")?;
        let namesize = usize::from_str_radix(
            std::str::from_utf8(&hdr[94..102]).context("invalid CPIO c_namesize UTF-8")?,
            16,
        )
        .context("invalid CPIO c_namesize hex")?;
        if namesize == 0 || namesize > 4096 {
            bail!("invalid CPIO c_namesize {namesize}");
        }

        let mut name_buf = vec![0u8; namesize];
        reader
            .read_exact(&mut name_buf)
            .context("truncated CPIO entry name")?;
        let raw_name = name_buf
            .iter()
            .position(|&b| b == 0)
            .map_or(&name_buf[..], |nul| &name_buf[..nul]);
        let name = std::str::from_utf8(raw_name).context("invalid CPIO entry name UTF-8")?;
        if name == "TRAILER!!!" {
            return Ok(());
        }

        let hdr_plus_name = 110usize + namesize;
        let name_pad = (4 - (hdr_plus_name % 4)) % 4;
        if name_pad > 0 {
            reader.seek(SeekFrom::Current(name_pad as i64))?;
        }

        let norm = name.trim_start_matches("./").trim_start_matches('/');
        let data_pad = ((4 - (filesize % 4)) % 4) as i64;

        if let Some(rel_str) = norm.strip_prefix("pgdata/")
            && !rel_str.is_empty()
        {
            let clean_rel = validate_safe_cpio_subpath(rel_str, name)?;
            let dst = host_dir.join(&clean_rel);
            match mode & 0o170000 {
                0o040000 => {
                    create_pgdata_dirs_restricted(host_dir, &clean_rel)?;
                    if filesize > 0 {
                        reader.seek(SeekFrom::Current(
                            i64::try_from(filesize).context("CPIO filesize overflow")?,
                        ))?;
                    }
                }
                0o100000 => {
                    if nlink > 1 && filesize == 0 {
                        bail!(
                            "unsupported deferred hardlink CPIO entry {name:?} (c_nlink={nlink})"
                        );
                    }
                    if let Some(parent_rel) = clean_rel.parent()
                        && !parent_rel.as_os_str().is_empty()
                    {
                        create_pgdata_dirs_restricted(host_dir, parent_rel)?;
                    }
                    if let Ok(meta) = std::fs::symlink_metadata(&dst)
                        && meta.file_type().is_symlink()
                    {
                        bail!("refusing to overwrite symlink {}", dst.display());
                    }
                    let mut out = open_pgdata_file_restricted(&dst)?;
                    let copied = std::io::copy(&mut reader.take(filesize), &mut out)?;
                    if copied != filesize {
                        bail!("truncated CPIO payload for {name}");
                    }
                }
                other => {
                    bail!("unsupported CPIO mode {other:#o} inside pgdata entry {name:?}");
                }
            }
            if data_pad > 0 {
                reader.seek(SeekFrom::Current(data_pad))?;
            }
        } else {
            let skip = i64::try_from(filesize)
                .context("CPIO filesize overflow")?
                .checked_add(data_pad)
                .context("CPIO skip overflow")?;
            if skip > 0 {
                reader.seek(SeekFrom::Current(skip))?;
            }
        }
    }
}

#[cfg(all(
    feature = "smp",
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )
))]
fn build_smp_sandbox(cfg: &PostgresSandboxConfig) -> Result<SandboxBuilder> {
    let sealed = match &cfg.sealed_initrd {
        Some(s) => s.clone(),
        None => preseal_initrd(&cfg.initrd_path)?,
    };
    if let Some(ref k) = cfg.smp_kernel {
        Ok(SandboxBuilder::from_kernel(k)
            .smp_cpl0_syscalls(true)
            .sealed_smp_initrd(sealed)
            .vcpus(cfg.vcpus))
    } else {
        build_embedded_smp_sandbox(sealed, cfg.vcpus)
    }
}

#[cfg(not(all(
    feature = "smp",
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )
)))]
fn build_smp_sandbox(cfg: &PostgresSandboxConfig) -> Result<SandboxBuilder> {
    bail!(
        "{}-vCPU SMP execution requires `--features hvf-smp` (macOS Apple Silicon), \
         `--features kvm-smp` (Linux KVM), `--features mshv-smp` (Linux MSHV), \
         or `--features whp-smp` (Windows WHP)",
        cfg.vcpus
    )
}

#[cfg(all(
    any(
        feature = "kvm-smp",
        feature = "mshv-smp",
        feature = "hvf-smp",
        feature = "whp-smp"
    ),
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )
))]
fn build_embedded_smp_sandbox(sealed: PresealedInitrd, vcpus: u32) -> Result<SandboxBuilder> {
    Ok(SandboxBuilder::from_embedded_smp_elf()
        .sealed_smp_initrd(sealed)
        .vcpus(vcpus))
}

#[cfg(all(
    feature = "smp",
    not(any(
        feature = "kvm-smp",
        feature = "mshv-smp",
        feature = "hvf-smp",
        feature = "whp-smp"
    )),
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )
))]
fn build_embedded_smp_sandbox(_sealed: PresealedInitrd, vcpus: u32) -> Result<SandboxBuilder> {
    bail!(
        "{vcpus}-vCPU execution without `--smp-kernel <elf>` requires `--features hvf-smp`, \
         `kvm-smp`, `mshv-smp`, or `whp-smp`"
    )
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn loopback_listener_validator_rejects_wildcard_and_external_addresses() {
        let ok_v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 15432);
        let ok_v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 15432);
        assert_eq!(validate_loopback_listener(ok_v4).unwrap(), ok_v4);
        assert_eq!(validate_loopback_listener(ok_v6).unwrap(), ok_v6);

        for bad in [
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 15432),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 15432),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 15432),
        ] {
            assert!(validate_loopback_listener(bad).is_err(), "{bad} must fail");
        }
    }

    fn push_newc_entry(buf: &mut Vec<u8>, name: &str, data: &[u8]) {
        let namesize = name.len() + 1;
        let header = format!(
            "070701\
             00000001\
             000081ed\
             00000000\
             00000000\
             00000001\
             00000000\
             {:08x}\
             00000000\
             00000000\
             00000000\
             00000000\
             {:08x}\
             00000000",
            data.len(),
            namesize,
        );
        assert_eq!(header.len(), 110);
        buf.extend_from_slice(header.as_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
        buf.extend_from_slice(data);
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    }

    #[test]
    fn newc_cpio_scanner_detects_present_and_absent_entries() {
        let mut archive = Vec::new();
        push_newc_entry(&mut archive, "./etc/hosts", b"127.0.0.1 localhost\n");
        push_newc_entry(
            &mut archive,
            "usr/local/lib/libfastmem.so",
            b"\x7fELFfastmem",
        );
        push_newc_entry(&mut archive, "TRAILER!!!", b"");

        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), &archive).unwrap();

        assert!(initrd_contains_entry(tmp.path(), GUEST_FASTMEM_SO).unwrap());
        assert!(initrd_contains_entry(tmp.path(), "etc/hosts").unwrap());
        assert!(!initrd_contains_entry(tmp.path(), "/usr/local/lib/missing.so").unwrap());
    }

    #[test]
    fn default_initrd_path_resolution_order_is_exact() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("work");
        let exe_parent = root.path().join("bundle");
        let exe_dir = exe_parent.join("bin");
        std::fs::create_dir_all(cwd.join(".build")).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();

        // 0. Fallback when nothing exists yet -> `.build/postgres17-<arch>.cpio`.
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            cwd.join(".build/postgres17-x86_64.cpio")
        );

        // Seed lowest-to-highest precedence files and verify each tier wins in order.
        let exe_parent_generic = exe_parent.join("postgres17.cpio");
        std::fs::write(&exe_parent_generic, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            exe_parent_generic
        );

        let exe_parent_arch = exe_parent.join("postgres17-x86_64.cpio");
        std::fs::write(&exe_parent_arch, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            exe_parent_arch
        );

        let exe_generic = exe_dir.join("postgres17.cpio");
        std::fs::write(&exe_generic, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            exe_generic
        );

        let exe_arch = exe_dir.join("postgres17-x86_64.cpio");
        std::fs::write(&exe_arch, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            exe_arch
        );

        let cwd_generic = cwd.join("postgres17.cpio");
        std::fs::write(&cwd_generic, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            cwd_generic
        );

        let cwd_arch = cwd.join("postgres17-x86_64.cpio");
        std::fs::write(&cwd_arch, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            cwd_arch
        );

        let build_generic = cwd.join(".build/postgres17.cpio");
        std::fs::write(&build_generic, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            build_generic
        );

        let build_arch = cwd.join(".build/postgres17-x86_64.cpio");
        std::fs::write(&build_arch, b"cpio").unwrap();
        assert_eq!(
            resolve_default_initrd_path("x86_64", None, &cwd, Some(&exe_dir)),
            build_arch
        );

        // Explicit `HLPG_INITRD` always wins over every discovered file.
        let custom = root.path().join("custom.cpio");
        assert_eq!(
            resolve_default_initrd_path("x86_64", Some(custom.clone()), &cwd, Some(&exe_dir)),
            custom
        );
    }

    #[test]
    fn extracts_pgdata_template_directly_from_newc_cpio_and_rejects_traversal() {
        let mut archive = Vec::new();
        push_newc_entry(&mut archive, "pgdata/PG_VERSION", b"17\n");
        push_newc_entry(
            &mut archive,
            "./pgdata/base/1/1259",
            b"synthetic-heap-bytes",
        );
        push_newc_entry(&mut archive, "TRAILER!!!", b"");

        let cpio_file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(cpio_file.path(), &archive).unwrap();

        let dst = tempfile::tempdir().unwrap();
        extract_pgdata_from_initrd(cpio_file.path(), dst.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dst.path().join("PG_VERSION")).unwrap(),
            "17\n"
        );
        assert_eq!(
            std::fs::read(dst.path().join("base/1/1259")).unwrap(),
            b"synthetic-heap-bytes"
        );

        for bad_entry in [
            "pgdata/../escape",
            "pgdata/base/C:/escape",
            "pgdata/CON.txt",
            "pgdata/com1",
            "pgdata/sub\\escape",
        ] {
            let mut bad_archive = Vec::new();
            push_newc_entry(&mut bad_archive, bad_entry, b"nope");
            push_newc_entry(&mut bad_archive, "TRAILER!!!", b"");
            let mut cursor = std::io::Cursor::new(bad_archive);
            let bad_dst = tempfile::tempdir().unwrap();
            assert!(
                extract_pgdata_from_newc_cpio(&mut cursor, bad_dst.path()).is_err(),
                "{bad_entry} must be rejected"
            );
        }

        // Truncated archive missing TRAILER!!! must fail and transactional seeding
        // must not leave a partial PG_VERSION marker in host_dir.
        let mut truncated = Vec::new();
        push_newc_entry(&mut truncated, "pgdata/PG_VERSION", b"17\n");
        let trunc_cpio = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(trunc_cpio.path(), &truncated).unwrap();
        let tx_dst = tempfile::tempdir().unwrap();
        assert!(prepare_host_pgdata_dir(tx_dst.path(), trunc_cpio.path()).is_err());
        assert!(!tx_dst.path().join("PG_VERSION").exists());

        // Deferred multi-link regular file (c_nlink > 1 && filesize == 0) must be rejected.
        let mut hardlink_archive = Vec::new();
        let hl_name = "pgdata/global/pg_control";
        let hl_header = format!(
            "0707010000000200008180000000000000000000000002000000000000000000000000000000000000000000000000{:08x}00000000",
            hl_name.len() + 1
        );
        assert_eq!(hl_header.len(), 110);
        hardlink_archive.extend_from_slice(hl_header.as_bytes());
        hardlink_archive.extend_from_slice(hl_name.as_bytes());
        hardlink_archive.push(0);
        while !hardlink_archive.len().is_multiple_of(4) {
            hardlink_archive.push(0);
        }
        push_newc_entry(&mut hardlink_archive, "TRAILER!!!", b"");
        let mut hl_cursor = std::io::Cursor::new(hardlink_archive);
        let hl_dst = tempfile::tempdir().unwrap();
        assert!(extract_pgdata_from_newc_cpio(&mut hl_cursor, hl_dst.path()).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(dst.path().join("base/1"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(dst.path().join("base/1/1259"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }
    }
}
