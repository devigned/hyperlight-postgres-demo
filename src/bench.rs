// SPDX-License-Identifier: Apache-2.0

//! Automated multi-vCPU PostgreSQL 17 benchmark suite (`1, 2, 4, 8` vCPUs):
//! 1. Cold-boot-to-SQL-ready latency (`SELECT 1`),
//! 2. Parallel analytical SQL (`Parallel Seq Scan` + `Parallel Aggregate` & `Parallel Hash Join`),
//! 3. Concurrent multi-client `pgbench`-style TCP throughput (`pgbench-select` & `pgbench-tpcb`).

use std::io::{BufRead, BufReader, Write as _};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_postgres::NoTls;

use crate::native::{
    NativePostgresConfig, NativePostgresServer, discover_native_postgres,
    ensure_native_pgdata_template,
};
use crate::report::{
    ColdBootCell, ConcurrentTpsCell, NativeBenchReport, ParallelQueryCell, PostgresBenchReport,
    REPORT_SCHEMA_VERSION,
};
use crate::sandbox::{
    DEFAULT_POSTGRES_MEMORY_MB, PostgresSandboxConfig, PostgresServer, PresealedInitrd,
    default_initrd_path, missing_initrd_message, preseal_initrd,
};
use crate::telemetry::{
    LatencyStats, ProcessCpuMetrics, ProcessCpuSample, SmpExitTelemetry, detect_host_identity,
};

/// Which database execution backend(s) `bench` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchBackend {
    Hyperlight,
    Native,
    Both,
}

impl BenchBackend {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hyperlight" | "hl" => Ok(Self::Hyperlight),
            "native" | "host" => Ok(Self::Native),
            "both" | "compare" | "all" => Ok(Self::Both),
            other => bail!("unknown --backend {other:?}; expected hyperlight|native|both"),
        }
    }

    pub const fn includes_hyperlight(self) -> bool {
        matches!(self, Self::Hyperlight | Self::Both)
    }

    pub const fn includes_native(self) -> bool {
        matches!(self, Self::Native | Self::Both)
    }
}

/// Configuration for `hyperlight-postgres-demo bench`.
#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub backend: BenchBackend,
    pub initrd_path: PathBuf,
    pub cpus: Vec<u32>,
    pub memory_mb: usize,
    pub boot_iterations: usize,
    pub query_iterations: usize,
    pub analytical_rows: u64,
    pub concurrent_clients: usize,
    pub txns_per_client: usize,
    pub tpcb_steady_secs: f64,
    pub isolate_server: bool,
    pub no_fast_memcpy: bool,
    pub smp_kernel: Option<PathBuf>,
    pub up_kernel: Option<PathBuf>,
    pub native_postgres: Option<PathBuf>,
    pub native_pgdata_template: Option<PathBuf>,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            backend: BenchBackend::Hyperlight,
            initrd_path: default_initrd_path(),
            cpus: vec![1, 2, 4, 8],
            memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
            boot_iterations: 3,
            query_iterations: 5,
            analytical_rows: 600_000,
            concurrent_clients: 4,
            txns_per_client: 4,
            tpcb_steady_secs: 0.0,
            isolate_server: false,
            no_fast_memcpy: false,
            smp_kernel: std::env::var_os("HLUK_SMP_SYSCALL_KERNEL").map(PathBuf::from),
            up_kernel: None,
            native_postgres: std::env::var_os("HLPG_NATIVE_POSTGRES").map(PathBuf::from),
            native_pgdata_template: std::env::var_os("HLPG_NATIVE_PGDATA_TEMPLATE")
                .map(PathBuf::from),
        }
    }
}

/// Wire message printed by `serve-worker` once `PostgresServer` is SQL-ready.
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerReadyMsg {
    pub listen_addr: SocketAddr,
    pub cold_boot_to_ready_ms: f64,
    pub pid: u32,
}

/// Wire message printed by `serve-worker` on `SYNC` / `SHUTDOWN`.
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerTelemetryMsg {
    pub steps: u64,
    pub smp_exits: Option<SmpExitTelemetry>,
}

struct IsolatedHyperlightServer {
    listen_addr: SocketAddr,
    pid: u32,
    io: Mutex<Option<(ChildStdin, BufReader<ChildStdout>)>>,
    child: Option<Child>,
}

impl IsolatedHyperlightServer {
    fn spawn(cfg: &PostgresSandboxConfig) -> Result<Self> {
        let exe = std::env::current_exe().context("resolve current executable for serve-worker")?;
        let mut cmd = Command::new(exe);
        cmd.arg("serve-worker")
            .arg("--cpus")
            .arg(cfg.vcpus.to_string())
            .arg("--memory-mb")
            .arg(cfg.memory_mb.to_string())
            .arg("--initrd")
            .arg(&cfg.initrd_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(pw) = cfg.parallel_workers_per_gather {
            cmd.arg("--parallel-workers-per-gather").arg(pw.to_string());
        }
        if cfg.no_fast_memcpy {
            cmd.arg("--no-fast-memcpy");
        }
        if let Some(ref k) = cfg.smp_kernel {
            cmd.arg("--smp-kernel").arg(k);
        }

        let mut child = cmd.spawn().context("spawn isolated serve-worker process")?;
        let pid = child.id();
        let stdin = child.stdin.take().context("take serve-worker stdin")?;
        let stdout = child.stdout.take().context("take serve-worker stdout")?;
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .context("read serve-worker readiness banner")?;
        if n == 0 {
            let status = child.wait().ok();
            bail!("isolated serve-worker exited before readiness (status={status:?})");
        }
        let ready: WorkerReadyMsg =
            serde_json::from_str(line.trim()).context("parse serve-worker readiness JSON")?;
        Ok(Self {
            listen_addr: ready.listen_addr,
            pid,
            io: Mutex::new(Some((stdin, reader))),
            child: Some(child),
        })
    }

    async fn connect(&self) -> Result<tokio_postgres::Client> {
        let conn_str = format!(
            "host={} port={} user=postgres dbname=postgres connect_timeout=10",
            self.listen_addr.ip(),
            self.listen_addr.port()
        );
        let (client, connection) = tokio_postgres::connect(&conn_str, NoTls)
            .await
            .with_context(|| format!("connect to isolated PostgreSQL at {}", self.listen_addr))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    }

    fn request_cmd(&self, cmd_line: &str) -> Result<WorkerTelemetryMsg> {
        let mut guard = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let Some((stdin, reader)) = guard.as_mut() else {
            bail!("isolated serve-worker pipe already closed");
        };
        writeln!(stdin, "{cmd_line}")?;
        stdin.flush()?;
        let mut resp = String::new();
        let n = reader.read_line(&mut resp)?;
        if n == 0 {
            bail!("isolated serve-worker closed stdout unexpectedly on {cmd_line}");
        }
        serde_json::from_str(resp.trim()).context("parse serve-worker telemetry JSON")
    }

    fn sync_telemetry_blocking(&self) -> (u64, Option<SmpExitTelemetry>) {
        match self.request_cmd("SYNC") {
            Ok(msg) => (msg.steps, msg.smp_exits),
            Err(_) => (0, None),
        }
    }

    fn shutdown_blocking(&mut self) -> Result<()> {
        let _ = self.request_cmd("SHUTDOWN");
        *self.io.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(mut ch) = self.child.take() {
            let _ = ch.wait();
        }
        Ok(())
    }
}

impl Drop for IsolatedHyperlightServer {
    fn drop(&mut self) {
        *self.io.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(mut ch) = self.child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

/// Parse comma-separated `--cpus` list (`1,2,4,8`).
pub fn parse_cpu_list(raw: &str) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    for tok in raw.split(',') {
        let s = tok.trim();
        if s.is_empty() {
            continue;
        }
        let n: u32 = s
            .parse()
            .with_context(|| format!("invalid vCPU count {s:?}"))?;
        if !(1..=8).contains(&n) {
            bail!("vCPU count {n} is outside supported range 1..=8");
        }
        if !out.contains(&n) {
            out.push(n);
        }
    }
    if out.is_empty() {
        bail!("--cpus must specify at least one vCPU count");
    }
    Ok(out)
}

enum TargetServer {
    Hyperlight(PostgresServer),
    HyperlightIsolated(IsolatedHyperlightServer),
    Native(NativePostgresServer),
}

#[derive(Clone, Copy, Default)]
struct CpuSnapshot {
    combined: ProcessCpuSample,
    split: Option<(ProcessCpuSample, ProcessCpuSample)>,
}

impl CpuSnapshot {
    fn delta_since(
        self,
        earlier: Self,
        wall_ms: f64,
        vcpus: u32,
    ) -> (
        ProcessCpuMetrics,
        Option<ProcessCpuMetrics>,
        Option<ProcessCpuMetrics>,
    ) {
        let proc_m = self.combined.delta_since(earlier.combined, wall_ms, vcpus);
        if let (Some((srv_after, cli_after)), Some((srv_before, cli_before))) =
            (self.split, earlier.split)
        {
            (
                proc_m,
                Some(srv_after.delta_since(srv_before, wall_ms, vcpus)),
                Some(cli_after.delta_since(cli_before, wall_ms, vcpus)),
            )
        } else {
            (proc_m, None, None)
        }
    }
}

impl TargetServer {
    async fn connect(&self) -> Result<tokio_postgres::Client> {
        match self {
            Self::Hyperlight(s) => s.connect().await,
            Self::HyperlightIsolated(s) => s.connect().await,
            Self::Native(s) => s.connect().await,
        }
    }

    async fn sync_telemetry(&self) -> (u64, Option<SmpExitTelemetry>) {
        match self {
            Self::Hyperlight(s) => s.sync_telemetry().await,
            Self::HyperlightIsolated(s) => s.sync_telemetry_blocking(),
            Self::Native(_) => (0, None),
        }
    }

    fn capture_cpu(&self) -> CpuSnapshot {
        match self {
            Self::Hyperlight(_) => CpuSnapshot {
                combined: ProcessCpuSample::capture(),
                split: None,
            },
            Self::HyperlightIsolated(s) => {
                let srv = ProcessCpuSample::capture_pid_tree_only(s.pid);
                let cli = ProcessCpuSample::capture();
                CpuSnapshot {
                    combined: srv.combine(cli),
                    split: Some((srv, cli)),
                }
            }
            Self::Native(s) => {
                if let Some(pid) = s.postmaster_pid() {
                    let srv = ProcessCpuSample::capture_pid_tree_only(pid);
                    let cli = ProcessCpuSample::capture();
                    CpuSnapshot {
                        combined: srv.combine(cli),
                        split: Some((srv, cli)),
                    }
                } else {
                    CpuSnapshot {
                        combined: ProcessCpuSample::capture(),
                        split: None,
                    }
                }
            }
        }
    }

    async fn shutdown(self) -> Result<()> {
        match self {
            Self::Hyperlight(s) => {
                let _ = s.shutdown().await?;
                Ok(())
            }
            Self::HyperlightIsolated(mut s) => s.shutdown_blocking(),
            Self::Native(s) => s.shutdown().await,
        }
    }
}

/// Execute the full multi-vCPU PostgreSQL 17 benchmark suite.
pub async fn run_benchmark_suite(cfg: &BenchConfig) -> Result<PostgresBenchReport> {
    let mut pg_version = String::from("PostgreSQL 17");
    let mut initrd_bytes = 0u64;
    let mut initrd_sha256 = String::new();
    let mut cold_boot = Vec::new();
    let mut parallel_queries = Vec::new();
    let mut concurrent_tps = Vec::new();

    // Shared digest slots enforce exact 64-bit SQL output parity across all vCPU
    // counts AND between Hyperlight SMP and Native PostgreSQL when both run.
    let mut expected_agg_digest: Option<String> = None;
    let mut expected_join_digest: Option<String> = None;

    if cfg.backend.includes_hyperlight() {
        if !cfg.initrd_path.is_file() {
            bail!("{}", missing_initrd_message(&cfg.initrd_path));
        }
        let (bytes, sha) = hash_file(&cfg.initrd_path)?;
        initrd_bytes = bytes;
        initrd_sha256 = sha;
        let sealed = preseal_initrd(&cfg.initrd_path)?;

        if cfg.boot_iterations > 0 {
            for &vcpus in &cfg.cpus {
                let cell = bench_cold_boot(cfg, &sealed, vcpus, &mut pg_version).await?;
                cold_boot.push(cell);
            }
        }

        for &vcpus in &cfg.cpus {
            let sb_cfg = PostgresSandboxConfig {
                initrd_path: cfg.initrd_path.clone(),
                sealed_initrd: Some(sealed.clone()),
                vcpus,
                memory_mb: cfg.memory_mb,
                host_port: 0,
                host_pgdata: None,
                durable_sync: false,
                stream_logs: false,
                parallel_workers_per_gather: Some(vcpus.saturating_sub(1)),
                no_fast_memcpy: cfg.no_fast_memcpy,
                smp_kernel: cfg.smp_kernel.clone(),
                up_kernel: cfg.up_kernel.clone(),
            };
            let server = if cfg.isolate_server {
                TargetServer::HyperlightIsolated(
                    IsolatedHyperlightServer::spawn(&sb_cfg).with_context(|| {
                        format!("spawn isolated PostgreSQL sandbox at {vcpus} vCPU(s)")
                    })?,
                )
            } else {
                TargetServer::Hyperlight(
                    PostgresServer::start(sb_cfg)
                        .await
                        .with_context(|| format!("start PostgreSQL sandbox at {vcpus} vCPU(s)"))?,
                )
            };
            if cfg.boot_iterations == 0 && pg_version == "PostgreSQL 17" {
                let c = server.connect().await?;
                let ver: String = c.query_one("SELECT version();", &[]).await?.get(0);
                pg_version = ver
                    .split(',')
                    .next()
                    .unwrap_or(ver.as_str())
                    .trim()
                    .to_owned();
                drop(c);
            }
            run_workload_cells(
                server,
                vcpus,
                cfg,
                &mut expected_agg_digest,
                &mut expected_join_digest,
                &mut parallel_queries,
                &mut concurrent_tps,
            )
            .await?;
        }
    }

    let native_comparison = if cfg.backend.includes_native() {
        let nat =
            run_native_suite(cfg, &mut expected_agg_digest, &mut expected_join_digest).await?;
        if !cfg.backend.includes_hyperlight() {
            pg_version.clone_from(&nat.pg_version);
        }
        Some(nat)
    } else {
        None
    };

    let (host_os, kernel_release, cpu_model) = detect_host_identity();
    let generated_unix_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut report = PostgresBenchReport {
        schema_version: REPORT_SCHEMA_VERSION,
        generated_unix_s,
        host_os,
        host_arch: std::env::consts::ARCH.to_owned(),
        kernel_release,
        cpu_model,
        pg_version,
        initrd_bytes,
        initrd_sha256,
        memory_mb: cfg.memory_mb,
        vcpus_tested: cfg.cpus.clone(),
        cold_boot,
        parallel_queries,
        concurrent_tps,
        native_comparison,
    };
    report.compute_scaling();
    Ok(report)
}

async fn run_native_suite(
    cfg: &BenchConfig,
    expected_agg_digest: &mut Option<String>,
    expected_join_digest: &mut Option<String>,
) -> Result<NativeBenchReport> {
    let pg_bin = discover_native_postgres(cfg.native_postgres.as_deref())?;
    let template_dir =
        ensure_native_pgdata_template(&pg_bin, cfg.native_pgdata_template.as_deref())?;

    let display_bin = std::env::current_dir()
        .ok()
        .and_then(|cwd| pg_bin.strip_prefix(&cwd).ok().map(PathBuf::from))
        .unwrap_or_else(|| pg_bin.clone())
        .display()
        .to_string();

    let mut native_pg_version = String::from("PostgreSQL 17 (native)");
    let mut cold_boot = Vec::with_capacity(cfg.cpus.len());
    let mut parallel_queries = Vec::new();
    let mut concurrent_tps = Vec::new();

    if cfg.boot_iterations > 0 {
        for &vcpus in &cfg.cpus {
            let cell =
                bench_cold_boot_native(cfg, &pg_bin, &template_dir, vcpus, &mut native_pg_version)
                    .await?;
            cold_boot.push(cell);
        }
    }

    for &vcpus in &cfg.cpus {
        let nat_cfg = NativePostgresConfig {
            postgres_bin: Some(pg_bin.clone()),
            pgdata_template: Some(template_dir.clone()),
            vcpus,
            memory_mb: cfg.memory_mb,
            host_port: 0,
            parallel_workers_per_gather: Some(vcpus.saturating_sub(1)),
            pin_cpus: true,
        };
        let server = TargetServer::Native(
            NativePostgresServer::start(nat_cfg)
                .await
                .with_context(|| format!("start native PostgreSQL at degree N={vcpus}"))?,
        );
        if cfg.boot_iterations == 0 && native_pg_version == "PostgreSQL 17 (native)" {
            let c = server.connect().await?;
            let ver: String = c.query_one("SELECT version();", &[]).await?.get(0);
            native_pg_version = ver
                .split(',')
                .next()
                .unwrap_or(ver.as_str())
                .trim()
                .to_owned();
            drop(c);
        }
        run_workload_cells(
            server,
            vcpus,
            cfg,
            expected_agg_digest,
            expected_join_digest,
            &mut parallel_queries,
            &mut concurrent_tps,
        )
        .await?;
    }

    Ok(NativeBenchReport {
        pg_version: native_pg_version,
        postgres_binary: display_bin,
        cold_boot,
        parallel_queries,
        concurrent_tps,
    })
}

async fn run_workload_cells(
    server: TargetServer,
    vcpus: u32,
    cfg: &BenchConfig,
    expected_agg_digest: &mut Option<String>,
    expected_join_digest: &mut Option<String>,
    parallel_queries: &mut Vec<ParallelQueryCell>,
    concurrent_tps: &mut Vec<ConcurrentTpsCell>,
) -> Result<()> {
    let admin = server.connect().await?;
    seed_analytical_schema(&admin, cfg.analytical_rows).await?;

    let agg_cell = run_parallel_query_cell(
        &server,
        &admin,
        "parallel-agg",
        PARALLEL_AGG_SQL,
        vcpus,
        cfg.analytical_rows,
        cfg.query_iterations,
        expected_agg_digest,
    )
    .await?;
    parallel_queries.push(agg_cell);

    let join_cell = run_parallel_query_cell(
        &server,
        &admin,
        "parallel-hash-join",
        PARALLEL_JOIN_SQL,
        vcpus,
        cfg.analytical_rows,
        cfg.query_iterations,
        expected_join_digest,
    )
    .await?;
    parallel_queries.push(join_cell);

    seed_pgbench_schema(&admin).await?;

    let ro_cell =
        run_concurrent_select_cell(&server, vcpus, cfg.concurrent_clients, cfg.txns_per_client)
            .await?;
    concurrent_tps.push(ro_cell);

    let rw_cell = run_concurrent_tpcb_cell(
        &server,
        &admin,
        vcpus,
        cfg.concurrent_clients,
        cfg.txns_per_client,
    )
    .await?;
    concurrent_tps.push(rw_cell);

    if cfg.tpcb_steady_secs > 0.0 {
        let steady_cell = run_concurrent_tpcb_steady_cell(
            &server,
            &admin,
            vcpus,
            cfg.concurrent_clients,
            cfg.tpcb_steady_secs,
        )
        .await?;
        concurrent_tps.push(steady_cell);
    }

    drop(admin);
    server.shutdown().await?;
    Ok(())
}

const PARALLEL_AGG_SQL: &str = "\
SELECT bucket,
       COUNT(*)::bigint AS cnt,
       SUM(
           ((hashtextextended(payload, 17) & 65535)
          + (hashtextextended(payload, 31) & 65535)
          + (hashtextextended(payload, 47) & 65535)
          + (hashtextextended(md5(payload), 61) & 65535))
       )::bigint AS hsum
FROM bench_events
GROUP BY bucket
ORDER BY bucket";

const PARALLEL_JOIN_SQL: &str = "\
SELECT d.region,
       COUNT(*)::bigint AS cnt,
       SUM(
           ((hashtextextended(e.payload || d.label, 42) & 32767)
          + (hashtextextended(md5(e.payload || d.label), 73) & 32767)) * d.weight
       )::bigint AS weighted_sum
FROM bench_events e
JOIN bench_dims d ON e.dim_id = d.dim_id
GROUP BY d.region
ORDER BY d.region";

async fn bench_cold_boot(
    cfg: &BenchConfig,
    sealed: &PresealedInitrd,
    vcpus: u32,
    pg_version_out: &mut String,
) -> Result<ColdBootCell> {
    let iters = cfg.boot_iterations.max(1);
    let mut samples_ns = Vec::with_capacity(iters);
    let mut total_steps = 0u64;
    let mut smp_accum = SmpExitTelemetry::default();
    let mut has_smp = false;

    let cpu_before = ProcessCpuSample::capture();
    let wall_t0 = Instant::now();

    for i in 0..iters {
        let sb_cfg = PostgresSandboxConfig {
            initrd_path: cfg.initrd_path.clone(),
            sealed_initrd: Some(sealed.clone()),
            vcpus,
            memory_mb: cfg.memory_mb,
            host_port: 0,
            host_pgdata: None,
            durable_sync: false,
            stream_logs: false,
            parallel_workers_per_gather: Some(vcpus.saturating_sub(1)),
            no_fast_memcpy: cfg.no_fast_memcpy,
            smp_kernel: cfg.smp_kernel.clone(),
            up_kernel: cfg.up_kernel.clone(),
        };

        let server = PostgresServer::start(sb_cfg)
            .await
            .with_context(|| format!("cold-boot iteration {} at {vcpus} vCPU(s)", i + 1))?;
        let ready_ns = (server.cold_boot_to_ready_ms() * 1_000_000.0) as u64;
        samples_ns.push(ready_ns);

        if i == 0 {
            let client = server.connect().await?;
            let row = client.query_one("SELECT version();", &[]).await?;
            let ver: String = row.get(0);
            *pg_version_out = ver
                .split(',')
                .next()
                .unwrap_or(ver.as_str())
                .trim()
                .to_owned();
            drop(client);
        }

        let (steps, smp_opt) = server.sync_telemetry().await;
        total_steps += steps;
        if let Some(smp) = smp_opt {
            smp_accum.add_assign(smp);
            has_smp = true;
        }
        let _ = server.shutdown().await?;
    }

    let wall_ms = wall_t0.elapsed().as_secs_f64() * 1_000.0;
    let cpu_after = ProcessCpuSample::capture();

    Ok(ColdBootCell {
        vcpus,
        iterations: iters,
        latency: LatencyStats::from_nanos(&samples_ns),
        step_turns_mean: (total_steps as f64) / (iters as f64),
        process_cpu: cpu_after.delta_since(cpu_before, wall_ms, vcpus),
        smp_exits: has_smp.then_some(smp_accum),
    })
}

async fn bench_cold_boot_native(
    cfg: &BenchConfig,
    pg_bin: &std::path::Path,
    template_dir: &std::path::Path,
    vcpus: u32,
    pg_version_out: &mut String,
) -> Result<ColdBootCell> {
    let iters = cfg.boot_iterations.max(1);
    let mut samples_ns = Vec::with_capacity(iters);
    let mut total_srv = ProcessCpuSample::default();
    let wall_t0 = Instant::now();

    for i in 0..iters {
        let nat_cfg = NativePostgresConfig {
            postgres_bin: Some(pg_bin.to_path_buf()),
            pgdata_template: Some(template_dir.to_path_buf()),
            vcpus,
            memory_mb: cfg.memory_mb,
            host_port: 0,
            parallel_workers_per_gather: Some(vcpus.saturating_sub(1)),
            pin_cpus: true,
        };
        let server = NativePostgresServer::start(nat_cfg)
            .await
            .with_context(|| format!("native cold-boot iteration {} at N={vcpus}", i + 1))?;
        samples_ns.push((server.cold_boot_to_ready_ms() * 1_000_000.0) as u64);

        if i == 0 {
            let client = server.connect().await?;
            let row = client.query_one("SELECT version();", &[]).await?;
            let ver: String = row.get(0);
            *pg_version_out = ver
                .split(',')
                .next()
                .unwrap_or(ver.as_str())
                .trim()
                .to_owned();
            drop(client);
        }

        // Sample the live `postmaster` process tree before shutdown rather than
        // `getrusage(RUSAGE_CHILDREN)` so prior child processes in the same
        // benchmark invocation never contaminate Native cold-boot RSS.
        if let Some(pid) = server.postmaster_pid() {
            let live = ProcessCpuSample::capture_pid_tree_only(pid);
            total_srv.user_cpu_ms += live.user_cpu_ms;
            total_srv.sys_cpu_ms += live.sys_cpu_ms;
            total_srv.max_rss_kb = total_srv.max_rss_kb.max(live.max_rss_kb);
        }

        server.shutdown().await?;
    }

    let wall_ms = wall_t0.elapsed().as_secs_f64() * 1_000.0;

    Ok(ColdBootCell {
        vcpus,
        iterations: iters,
        latency: LatencyStats::from_nanos(&samples_ns),
        step_turns_mean: 0.0,
        process_cpu: total_srv.delta_since(ProcessCpuSample::default(), wall_ms, vcpus),
        smp_exits: None,
    })
}

async fn seed_analytical_schema(client: &tokio_postgres::Client, rows: u64) -> Result<()> {
    client
        .batch_execute(
            "SET synchronous_commit = off;
             DROP TABLE IF EXISTS bench_events;
             DROP TABLE IF EXISTS bench_dims;
             CREATE UNLOGGED TABLE bench_dims (
                 dim_id integer PRIMARY KEY,
                 region integer NOT NULL,
                 weight bigint NOT NULL,
                 label text NOT NULL
             );
             INSERT INTO bench_dims (dim_id, region, weight, label)
             SELECT g, (g % 8), ((g % 13) + 1)::bigint, 'acct-' || md5(g::text)
             FROM generate_series(1, 2048) AS g;

             CREATE UNLOGGED TABLE bench_events (
                 id bigint NOT NULL,
                 dim_id integer NOT NULL,
                 bucket integer NOT NULL,
                 payload text NOT NULL
             ) WITH (parallel_workers = 7);",
        )
        .await
        .context("create analytical tables")?;

    let insert_sql = format!(
        "INSERT INTO bench_events (id, dim_id, bucket, payload)
         SELECT g,
                ((g % 2048) + 1)::integer,
                (g % 16)::integer,
                md5(g::text) || md5((g * 31)::text)
         FROM generate_series(1, {rows}) AS g;"
    );
    client
        .batch_execute(&insert_sql)
        .await
        .context("populate bench_events")?;

    client
        .batch_execute("VACUUM ANALYZE bench_dims;")
        .await
        .context("vacuum bench_dims")?;
    client
        .batch_execute("VACUUM ANALYZE bench_events;")
        .await
        .context("vacuum bench_events")?;
    client
        .batch_execute(
            "SELECT COUNT(*) FROM bench_events;
             SELECT COUNT(*) FROM bench_dims;",
        )
        .await
        .context("prewarm analytical tables")?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_parallel_query_cell(
    server: &TargetServer,
    client: &tokio_postgres::Client,
    query_name: &str,
    sql: &str,
    vcpus: u32,
    rows_scanned: u64,
    iterations: usize,
    expected_digest: &mut Option<String>,
) -> Result<ParallelQueryCell> {
    let workers_target = vcpus.saturating_sub(1);
    let setup = format!(
        "SET max_parallel_workers = {};
         SET max_parallel_workers_per_gather = {};
         SET parallel_setup_cost = 0;
         SET parallel_tuple_cost = 0;
         SET min_parallel_table_scan_size = 0;
         SET enable_parallel_append = on;
         SET enable_parallel_hash = on;",
        vcpus.max(2),
        workers_target,
    );
    client.batch_execute(&setup).await?;

    // Verify EXPLAIN (ANALYZE, FORMAT JSON) parallel worker launch outside timed window.
    let explain_sql = format!("EXPLAIN (ANALYZE, FORMAT JSON) {sql}");
    let explain_row = client.query_one(&explain_sql, &[]).await?;
    let explain_json: serde_json::Value = {
        let raw: tokio_postgres::types::Json<serde_json::Value> = explain_row.get(0);
        raw.0
    };
    let (workers_planned, workers_launched) = extract_parallel_workers(&explain_json);
    if vcpus >= 2 && workers_launched == 0 {
        bail!(
            "{query_name} at {vcpus} vCPUs launched 0 parallel workers; plan:\n{}",
            serde_json::to_string_pretty(&explain_json).unwrap_or_default()
        );
    }

    let iters = iterations.max(1);
    let mut samples_ns = Vec::with_capacity(iters);
    let mut digest_hex = String::new();

    let (steps_before, smp_before) = server.sync_telemetry().await;
    let cpu_before = server.capture_cpu();
    let batch_t0 = Instant::now();

    for _ in 0..iters {
        let q_t0 = Instant::now();
        let rows = client.query(sql, &[]).await?;
        samples_ns.push(q_t0.elapsed().as_nanos() as u64);

        let mut hasher = Sha256::new();
        for row in &rows {
            let k: i32 = row.get(0);
            let cnt: i64 = row.get(1);
            let sum: i64 = row.get(2);
            hasher.update(k.to_le_bytes());
            hasher.update(cnt.to_le_bytes());
            hasher.update(sum.to_le_bytes());
        }
        let d: String = hasher
            .finalize()
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        if let Some(want) = expected_digest.as_deref() {
            if d != want {
                bail!(
                    "deterministic SQL result mismatch in {query_name} at {vcpus} vCPUs: got {d}, expected {want}"
                );
            }
        } else {
            *expected_digest = Some(d.clone());
        }
        digest_hex = format!("0x{d}");
    }

    let batch_wall_s = batch_t0.elapsed().as_secs_f64().max(1e-9);
    let batch_wall_ms = batch_wall_s * 1_000.0;
    let cpu_after = server.capture_cpu();
    let (steps_after, smp_after) = server.sync_telemetry().await;

    let latency = LatencyStats::from_nanos(&samples_ns);
    let rows_per_sec = crate::report::median_rows_per_sec(rows_scanned, latency.p50_ms);
    let (process_cpu, server_cpu, client_cpu) =
        cpu_after.delta_since(cpu_before, batch_wall_ms, vcpus);

    Ok(ParallelQueryCell {
        query_name: query_name.to_owned(),
        vcpus,
        workers_planned,
        workers_launched,
        rows_scanned,
        iterations: iters,
        latency,
        rows_per_sec,
        speedup_vs_1vcpu: 1.0,
        result_digest: digest_hex,
        step_turns: steps_after.saturating_sub(steps_before),
        process_cpu,
        server_cpu,
        client_cpu,
        smp_exits: smp_after.zip(smp_before).map(|(a, b)| a.delta_since(b)),
    })
}

/// Extract `(Workers Planned, Workers Launched)` recursively from PostgreSQL's
/// `EXPLAIN (ANALYZE, FORMAT JSON)` plan tree.
pub fn extract_parallel_workers(plan_json: &serde_json::Value) -> (u32, u32) {
    fn visit(node: &serde_json::Value, planned: &mut u32, launched: &mut u32) {
        if let Some(obj) = node.as_object() {
            if let Some(p) = obj.get("Workers Planned").and_then(|v| v.as_u64()) {
                *planned = (*planned).max(p as u32);
            }
            if let Some(l) = obj.get("Workers Launched").and_then(|v| v.as_u64()) {
                *launched = (*launched).max(l as u32);
            }
            for val in obj.values() {
                visit(val, planned, launched);
            }
        } else if let Some(arr) = node.as_array() {
            for item in arr {
                visit(item, planned, launched);
            }
        }
    }
    let mut planned = 0;
    let mut launched = 0;
    visit(plan_json, &mut planned, &mut launched);
    (planned, launched)
}

const PGBENCH_ACCOUNTS: i32 = 16_000;
const PGBENCH_BRANCHES: i32 = 64;
const PGBENCH_TELLERS: i32 = 128;

async fn seed_pgbench_schema(client: &tokio_postgres::Client) -> Result<()> {
    client
        .batch_execute(&format!(
            "SET synchronous_commit = off;
             DROP TABLE IF EXISTS bench_events;
             DROP TABLE IF EXISTS bench_dims;
             DROP TABLE IF EXISTS pgbench_history;
             DROP TABLE IF EXISTS pgbench_accounts;
             DROP TABLE IF EXISTS pgbench_tellers;
             DROP TABLE IF EXISTS pgbench_branches;

             CREATE TABLE pgbench_branches (
                 bid integer PRIMARY KEY,
                 bbalance bigint NOT NULL,
                 filler char(88) NOT NULL
             );
             CREATE TABLE pgbench_tellers (
                 tid integer PRIMARY KEY,
                 bid integer NOT NULL,
                 tbalance bigint NOT NULL,
                 filler char(84) NOT NULL
             );
             CREATE TABLE pgbench_accounts (
                 aid integer PRIMARY KEY,
                 bid integer NOT NULL,
                 abalance bigint NOT NULL,
                 filler char(84) NOT NULL
             );
             CREATE TABLE pgbench_history (
                 tid integer NOT NULL,
                 bid integer NOT NULL,
                 aid integer NOT NULL,
                 delta bigint NOT NULL,
                 mtime timestamptz NOT NULL DEFAULT now()
             );

             INSERT INTO pgbench_branches (bid, bbalance, filler)
             SELECT g, 0, rpad('branch-' || g::text, 88, 'x')
             FROM generate_series(1, {PGBENCH_BRANCHES}) AS g;

             INSERT INTO pgbench_tellers (tid, bid, tbalance, filler)
             SELECT g, ((g - 1) % {PGBENCH_BRANCHES}) + 1, 0, rpad('teller-' || g::text, 84, 'x')
             FROM generate_series(1, {PGBENCH_TELLERS}) AS g;

             INSERT INTO pgbench_accounts (aid, bid, abalance, filler)
             SELECT g, ((g - 1) % {PGBENCH_BRANCHES}) + 1, 1000, rpad('acct-' || g::text, 84, 'x')
             FROM generate_series(1, {PGBENCH_ACCOUNTS}) AS g;"
        ))
        .await
        .context("seed pgbench tables")?;
    for tbl in ["pgbench_branches", "pgbench_tellers", "pgbench_accounts"] {
        client
            .batch_execute(&format!("VACUUM ANALYZE {tbl};"))
            .await
            .with_context(|| format!("vacuum {tbl}"))?;
    }
    Ok(())
}

async fn run_concurrent_select_cell(
    server: &TargetServer,
    vcpus: u32,
    clients: usize,
    txns_per_client: usize,
) -> Result<ConcurrentTpsCell> {
    let n_clients = clients.max(1);
    let txns = txns_per_client.max(1);

    let mut conns = Vec::with_capacity(n_clients);
    let workers_per_client = if vcpus <= 1 {
        0
    } else {
        (vcpus / (n_clients as u32).max(1)).max(1)
    };
    for cid in 0..n_clients {
        let c = server.connect().await?;
        // Each TCP client backend dispatches parallel scan workers onto unpinned APs
        // from the shared `max_parallel_workers = vcpus` pool.
        c.batch_execute(&format!(
            "SET synchronous_commit = off;
             SET max_parallel_workers = {};
             SET max_parallel_workers_per_gather = {workers_per_client};
             SET parallel_setup_cost = 0;
             SET parallel_tuple_cost = 0;
             SET min_parallel_table_scan_size = 0;
             DROP TABLE IF EXISTS pgbench_shard_{cid};
             CREATE UNLOGGED TABLE pgbench_shard_{cid} (
                 id integer NOT NULL,
                 payload text NOT NULL
             ) WITH (parallel_workers = {});
             INSERT INTO pgbench_shard_{cid}
             SELECT g, md5(g::text) || md5((g * 17 + {cid})::text)
             FROM generate_series(1, 120000) AS g;",
            vcpus.max(2),
            workers_per_client.max(1),
        ))
        .await?;
        c.batch_execute(&format!("VACUUM ANALYZE pgbench_shard_{cid};"))
            .await?;
        conns.push(c);
    }

    // Prepare statements and prewarm each shard into shared_buffers before timing.
    let mut prepared = Vec::with_capacity(n_clients);
    for (cid, c) in conns.iter().enumerate() {
        let stmt = c
            .prepare(&format!(
                "SELECT SUM(
                     ((hashtextextended(payload, $1) & 16383)
                    + (hashtextextended(md5(payload), $1) & 16383)
                    + (hashtextextended(md5(payload || 'x'), $1) & 16383))
                 )::bigint
                 FROM pgbench_shard_{cid};"
            ))
            .await?;
        let _ = c.query_one(&stmt, &[&1i64]).await?;
        prepared.push(stmt);
    }

    let barrier = Arc::new(tokio::sync::Barrier::new(n_clients + 1));
    let (steps_before, smp_before) = server.sync_telemetry().await;
    let cpu_before = server.capture_cpu();

    let mut handles = Vec::with_capacity(n_clients);
    for (cid, (client, stmt)) in conns.into_iter().zip(prepared).enumerate() {
        let bar = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            let mut lat_ns = Vec::with_capacity(txns);
            bar.wait().await;
            for idx in 0..txns {
                let seed = ((cid * 1024 + idx + 1) as i64) & 0x7fff;
                let t0 = Instant::now();
                let _ = client.query_one(&stmt, &[&seed]).await?;
                lat_ns.push(t0.elapsed().as_nanos() as u64);
            }
            Result::<(Vec<u64>, tokio_postgres::Client)>::Ok((lat_ns, client))
        }));
    }

    barrier.wait().await;
    let wall_t0 = Instant::now();

    let mut all_lat_ns = Vec::with_capacity(n_clients * txns);
    let mut live_clients = Vec::with_capacity(n_clients);
    for h in handles {
        let (samples, client) = h.await.context("join pgbench-select task")??;
        all_lat_ns.extend(samples);
        live_clients.push(client);
    }

    let wall_s = wall_t0.elapsed().as_secs_f64().max(1e-9);
    let wall_ms = wall_s * 1_000.0;
    let cpu_after = server.capture_cpu();
    let (steps_after, smp_after) = server.sync_telemetry().await;
    drop(live_clients);

    let total_txns = (n_clients * txns) as u64;
    let (process_cpu, server_cpu, client_cpu) = cpu_after.delta_since(cpu_before, wall_ms, vcpus);
    Ok(ConcurrentTpsCell {
        workload: "pgbench-select".to_owned(),
        vcpus,
        clients: n_clients,
        total_transactions: total_txns,
        wall_ms,
        tps: (total_txns as f64) / wall_s,
        speedup_vs_1vcpu: 1.0,
        tx_latency: LatencyStats::from_nanos(&all_lat_ns),
        step_turns: steps_after.saturating_sub(steps_before),
        process_cpu,
        server_cpu,
        client_cpu,
        smp_exits: smp_after.zip(smp_before).map(|(a, b)| a.delta_since(b)),
    })
}

async fn run_concurrent_tpcb_cell(
    server: &TargetServer,
    admin: &tokio_postgres::Client,
    vcpus: u32,
    clients: usize,
    txns_per_client: usize,
) -> Result<ConcurrentTpsCell> {
    let n_clients = (clients * 2).max(8);
    let rw_txns = (txns_per_client * 10).max(40);

    let before_sum: i64 = admin
        .query_one("SELECT SUM(abalance)::bigint FROM pgbench_accounts;", &[])
        .await?
        .get(0);

    let mut conns = Vec::with_capacity(n_clients);
    for _ in 0..n_clients {
        let c = server.connect().await?;
        c.batch_execute("SET synchronous_commit = off; SET max_parallel_workers_per_gather = 0;")
            .await?;
        conns.push(c);
    }

    // Single-roundtrip transactional CTE executing the full TPC-B 4-table update/insert/select.
    let mut prepared = Vec::with_capacity(n_clients);
    for c in &conns {
        let stmt = c
            .prepare(
                "WITH u_acct AS (
                     UPDATE pgbench_accounts SET abalance = abalance + $1 WHERE aid = $2 RETURNING abalance
                 ),
                 u_tell AS (
                     UPDATE pgbench_tellers SET tbalance = tbalance + $1 WHERE tid = $3
                 ),
                 u_br AS (
                     UPDATE pgbench_branches SET bbalance = bbalance + $1 WHERE bid = $4
                 ),
                 i_hist AS (
                     INSERT INTO pgbench_history (tid, bid, aid, delta) VALUES ($3, $4, $2, $1)
                 )
                 SELECT abalance FROM u_acct;",
            )
            .await?;
        prepared.push(stmt);
    }

    let barrier = Arc::new(tokio::sync::Barrier::new(n_clients + 1));
    let (steps_before, smp_before) = server.sync_telemetry().await;
    let cpu_before = server.capture_cpu();

    let mut handles = Vec::with_capacity(n_clients);
    let mut expected_delta_sum: i64 = 0;

    for (cid, (client, stmt)) in conns.into_iter().zip(prepared).enumerate() {
        let bar = Arc::clone(&barrier);
        let acct_span = PGBENCH_ACCOUNTS / (n_clients as i32);
        let acct_base = (cid as i32) * acct_span + 1;
        let br_span = (PGBENCH_BRANCHES / (n_clients as i32)).max(1);
        let br_base = ((cid as i32) * br_span) % PGBENCH_BRANCHES + 1;
        let tell_span = (PGBENCH_TELLERS / (n_clients as i32)).max(1);
        let tell_base = ((cid as i32) * tell_span) % PGBENCH_TELLERS + 1;

        // Alternate +7 and -7 so net delta is deterministic.
        if rw_txns % 2 == 1 {
            expected_delta_sum += 7;
        }

        handles.push(tokio::spawn(async move {
            let mut lat_ns = Vec::with_capacity(rw_txns);
            let pipeline_depth = 8usize;
            bar.wait().await;
            let mut done = 0usize;
            while done < rw_txns {
                let batch = (rw_txns - done).min(pipeline_depth);
                let futs = (0..batch).map(|k| {
                    let step = done + k;
                    let delta: i64 = if step.is_multiple_of(2) { 7 } else { -7 };
                    let aid = acct_base + ((step as i32 * 13) % acct_span.max(1));
                    let tid = tell_base + ((step as i32) % tell_span);
                    let bid = br_base + ((step as i32) % br_span);
                    let stmt_ref = &stmt;
                    let client_ref = &client;
                    async move {
                        let t0 = Instant::now();
                        let _ = client_ref
                            .query_one(stmt_ref, &[&delta, &aid, &tid, &bid])
                            .await?;
                        Result::<u64>::Ok(t0.elapsed().as_nanos() as u64)
                    }
                });
                let batch_lat = futures::future::try_join_all(futs).await?;
                lat_ns.extend(batch_lat);
                done += batch;
            }
            Result::<(Vec<u64>, tokio_postgres::Client)>::Ok((lat_ns, client))
        }));
    }

    barrier.wait().await;
    let wall_t0 = Instant::now();

    let mut all_lat_ns = Vec::with_capacity(n_clients * rw_txns);
    let mut live_clients = Vec::with_capacity(n_clients);
    for h in handles {
        let (samples, client) = h.await.context("join pgbench-tpcb task")??;
        all_lat_ns.extend(samples);
        live_clients.push(client);
    }

    let wall_s = wall_t0.elapsed().as_secs_f64().max(1e-9);
    let wall_ms = wall_s * 1_000.0;
    let cpu_after = server.capture_cpu();
    let (steps_after, smp_after) = server.sync_telemetry().await;
    drop(live_clients);

    let after_sum: i64 = admin
        .query_one("SELECT SUM(abalance)::bigint FROM pgbench_accounts;", &[])
        .await?
        .get(0);
    if after_sum != before_sum + expected_delta_sum {
        bail!(
            "MVCC balance invariant violated at {vcpus} vCPUs: got {after_sum}, expected {}",
            before_sum + expected_delta_sum
        );
    }

    let total_txns = (n_clients * rw_txns) as u64;
    let (process_cpu, server_cpu, client_cpu) = cpu_after.delta_since(cpu_before, wall_ms, vcpus);
    Ok(ConcurrentTpsCell {
        workload: "pgbench-tpcb".to_owned(),
        vcpus,
        clients: n_clients,
        total_transactions: total_txns,
        wall_ms,
        tps: (total_txns as f64) / wall_s,
        speedup_vs_1vcpu: 1.0,
        tx_latency: LatencyStats::from_nanos(&all_lat_ns),
        step_turns: steps_after.saturating_sub(steps_before),
        process_cpu,
        server_cpu,
        client_cpu,
        smp_exits: smp_after.zip(smp_before).map(|(a, b)| a.delta_since(b)),
    })
}

async fn run_concurrent_tpcb_steady_cell(
    server: &TargetServer,
    admin: &tokio_postgres::Client,
    vcpus: u32,
    clients: usize,
    steady_secs: f64,
) -> Result<ConcurrentTpsCell> {
    let n_clients = (clients * 2).max(8);
    let duration = Duration::from_secs_f64(steady_secs.max(0.25));

    // Vacuum history from the short burst before timing the steady-state window.
    admin.batch_execute("TRUNCATE pgbench_history;").await?;
    admin
        .batch_execute("VACUUM ANALYZE pgbench_accounts;")
        .await?;

    let before_sum: i64 = admin
        .query_one("SELECT SUM(abalance)::bigint FROM pgbench_accounts;", &[])
        .await?
        .get(0);

    let mut conns = Vec::with_capacity(n_clients);
    for _ in 0..n_clients {
        let c = server.connect().await?;
        c.batch_execute("SET synchronous_commit = off; SET max_parallel_workers_per_gather = 0;")
            .await?;
        conns.push(c);
    }

    let mut prepared = Vec::with_capacity(n_clients);
    for c in &conns {
        let stmt = c
            .prepare(
                "WITH u_acct AS (
                     UPDATE pgbench_accounts SET abalance = abalance + $1 WHERE aid = $2 RETURNING abalance
                 ),
                 u_tell AS (
                     UPDATE pgbench_tellers SET tbalance = tbalance + $1 WHERE tid = $3
                 ),
                 u_br AS (
                     UPDATE pgbench_branches SET bbalance = bbalance + $1 WHERE bid = $4
                 ),
                 i_hist AS (
                     INSERT INTO pgbench_history (tid, bid, aid, delta) VALUES ($3, $4, $2, $1)
                 )
                 SELECT abalance FROM u_acct;",
            )
            .await?;
        prepared.push(stmt);
    }

    let barrier = Arc::new(tokio::sync::Barrier::new(n_clients + 1));
    let (steps_before, smp_before) = server.sync_telemetry().await;
    let cpu_before = server.capture_cpu();

    let mut handles = Vec::with_capacity(n_clients);
    for (cid, (client, stmt)) in conns.into_iter().zip(prepared).enumerate() {
        let bar = Arc::clone(&barrier);
        let acct_span = PGBENCH_ACCOUNTS / (n_clients as i32);
        let acct_base = (cid as i32) * acct_span + 1;
        let br_span = (PGBENCH_BRANCHES / (n_clients as i32)).max(1);
        let br_base = ((cid as i32) * br_span) % PGBENCH_BRANCHES + 1;
        let tell_span = (PGBENCH_TELLERS / (n_clients as i32)).max(1);
        let tell_base = ((cid as i32) * tell_span) % PGBENCH_TELLERS + 1;

        handles.push(tokio::spawn(async move {
            let mut lat_ns = Vec::with_capacity(4_096);
            let pipeline_depth = 8usize;
            bar.wait().await;
            let deadline = Instant::now() + duration;
            let mut done = 0usize;
            while Instant::now() < deadline {
                // Even batch of 8 (+7/-7 pairs) preserves net-zero balance delta per batch.
                let futs = (0..pipeline_depth).map(|k| {
                    let step = done + k;
                    let delta: i64 = if step.is_multiple_of(2) { 7 } else { -7 };
                    let aid = acct_base + ((step as i32 * 13) % acct_span.max(1));
                    let tid = tell_base + ((step as i32) % tell_span);
                    let bid = br_base + ((step as i32) % br_span);
                    let stmt_ref = &stmt;
                    let client_ref = &client;
                    async move {
                        let t0 = Instant::now();
                        let _ = client_ref
                            .query_one(stmt_ref, &[&delta, &aid, &tid, &bid])
                            .await?;
                        Result::<u64>::Ok(t0.elapsed().as_nanos() as u64)
                    }
                });
                let batch_lat = futures::future::try_join_all(futs).await?;
                lat_ns.extend(batch_lat);
                done += pipeline_depth;
            }
            Result::<(Vec<u64>, tokio_postgres::Client)>::Ok((lat_ns, client))
        }));
    }

    barrier.wait().await;
    let wall_t0 = Instant::now();

    let mut all_lat_ns = Vec::new();
    let mut live_clients = Vec::with_capacity(n_clients);
    for h in handles {
        let (samples, client) = h.await.context("join pgbench-tpcb-steady task")??;
        all_lat_ns.extend(samples);
        live_clients.push(client);
    }

    let wall_s = wall_t0.elapsed().as_secs_f64().max(1e-9);
    let wall_ms = wall_s * 1_000.0;
    let cpu_after = server.capture_cpu();
    let (steps_after, smp_after) = server.sync_telemetry().await;
    drop(live_clients);

    let after_sum: i64 = admin
        .query_one("SELECT SUM(abalance)::bigint FROM pgbench_accounts;", &[])
        .await?
        .get(0);
    if after_sum != before_sum {
        bail!(
            "MVCC steady-state balance invariant violated at {vcpus} vCPUs: got {after_sum}, expected {before_sum}"
        );
    }

    let total_txns = all_lat_ns.len() as u64;
    let (process_cpu, server_cpu, client_cpu) = cpu_after.delta_since(cpu_before, wall_ms, vcpus);
    Ok(ConcurrentTpsCell {
        workload: "pgbench-tpcb-steady".to_owned(),
        vcpus,
        clients: n_clients,
        total_transactions: total_txns,
        wall_ms,
        tps: (total_txns as f64) / wall_s,
        speedup_vs_1vcpu: 1.0,
        tx_latency: LatencyStats::from_nanos(&all_lat_ns),
        step_turns: steps_after.saturating_sub(steps_before),
        process_cpu,
        server_cpu,
        client_cpu,
        smp_exits: smp_after.zip(smp_before).map(|(a, b)| a.delta_since(b)),
    })
}

fn hash_file(path: &std::path::Path) -> Result<(u64, String)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((len, hex))
}
