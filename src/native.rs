// SPDX-License-Identifier: Apache-2.0

//! Native host PostgreSQL 17 server runner for apples-to-apples latency,
//! parallel query, and concurrent TCP throughput comparison against Hyperlight.

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio_postgres::NoTls;

use crate::sandbox::DEFAULT_POSTGRES_MEMORY_MB;

/// Configuration for spawning a native host PostgreSQL 17 instance.
#[derive(Clone, Debug)]
pub struct NativePostgresConfig {
    pub postgres_bin: Option<PathBuf>,
    pub pgdata_template: Option<PathBuf>,
    /// Degree `N` (`1..=8`): configures `max_parallel_workers = N.max(2)` and
    /// `max_parallel_workers_per_gather = N - 1` matching Hyperlight's `N`-vCPU run.
    pub vcpus: u32,
    pub memory_mb: usize,
    pub host_port: u16,
    pub parallel_workers_per_gather: Option<u32>,
}

impl Default for NativePostgresConfig {
    fn default() -> Self {
        Self {
            postgres_bin: std::env::var_os("HLPG_NATIVE_POSTGRES").map(PathBuf::from),
            pgdata_template: std::env::var_os("HLPG_NATIVE_PGDATA_TEMPLATE").map(PathBuf::from),
            vcpus: 4,
            memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
            host_port: 0,
            parallel_workers_per_gather: None,
        }
    }
}

/// Discover a native PostgreSQL 17 `postgres` executable from explicit CLI/env
/// override, `.build/native-pg17/bin/postgres`, Homebrew `postgresql@17`, or `PATH`.
pub fn discover_native_postgres(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        bail!("--native-postgres binary not found at {}", p.display());
    }
    if let Some(env_p) = std::env::var_os("HLPG_NATIVE_POSTGRES") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Ok(p);
        }
        bail!("HLPG_NATIVE_POSTGRES binary not found at {}", p.display());
    }

    let pg_exe = format!("postgres{}", std::env::consts::EXE_SUFFIX);
    let candidates = [
        PathBuf::from(format!(".build/native-pg17/bin/{pg_exe}")),
        PathBuf::from("/opt/homebrew/opt/postgresql@17/bin/postgres"),
        PathBuf::from("/usr/local/opt/postgresql@17/bin/postgres"),
        PathBuf::from("/usr/lib/postgresql/17/bin/postgres"),
    ];
    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(&pg_exe);
            if cand.is_file()
                && let Ok(out) = Command::new(&cand).arg("-V").output()
                && out.status.success()
            {
                let ver = String::from_utf8_lossy(&out.stdout);
                if ver.contains(" 17.") {
                    return Ok(cand);
                }
            }
        }
    }

    bail!(
        "native PostgreSQL 17 binary not found; run `./scripts/build-native-postgres.sh`, \
         install `postgresql@17`, or pass `--native-postgres <path>`"
    )
}

/// Ensure a pre-initialized native `PGDATA` template matching `postgres_bin` exists,
/// returning its directory path.
pub fn ensure_native_pgdata_template(
    postgres_bin: &Path,
    explicit_template: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(dir) = explicit_template {
        if dir.join("PG_VERSION").is_file() {
            return Ok(dir.to_path_buf());
        }
        bail!(
            "--native-pgdata-template {} does not contain PG_VERSION",
            dir.display()
        );
    }

    let canonical_pg = std::fs::canonicalize(postgres_bin)
        .unwrap_or_else(|_| postgres_bin.to_path_buf())
        .display()
        .to_string();
    let template_dir = PathBuf::from(".build/native-pgdata-template");
    let origin_marker = template_dir.join(".hlpg-native-origin");

    if template_dir.join("PG_VERSION").is_file()
        && let Ok(recorded) = std::fs::read_to_string(&origin_marker)
    {
        let recorded_canon = std::fs::canonicalize(recorded.trim())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| recorded.trim().to_owned());
        if recorded_canon == canonical_pg {
            return Ok(template_dir);
        }
    }

    let initdb_bin = postgres_bin.with_file_name(format!("initdb{}", std::env::consts::EXE_SUFFIX));
    if !initdb_bin.is_file() {
        bail!(
            "cannot initialize native PGDATA template: sibling `initdb` not found at {}",
            initdb_bin.display()
        );
    }

    if template_dir.exists() {
        std::fs::remove_dir_all(&template_dir)
            .with_context(|| format!("clean stale {}", template_dir.display()))?;
    }
    std::fs::create_dir_all(&template_dir)
        .with_context(|| format!("create {}", template_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&template_dir, std::fs::Permissions::from_mode(0o700))?;
    }

    let out = Command::new(&initdb_bin)
        .args([
            "-D",
            template_dir
                .to_str()
                .context("non-UTF-8 template directory")?,
            "-U",
            "postgres",
            "--encoding=UTF8",
            "--locale=C",
            "--wal-segsize=1",
            "--no-sync",
            "-A",
            "trust",
        ])
        .output()
        .with_context(|| format!("execute {}", initdb_bin.display()))?;
    if !out.status.success() {
        bail!(
            "native `initdb` failed ({}):\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let mut conf = std::fs::OpenOptions::new()
        .append(true)
        .open(template_dir.join("postgresql.conf"))
        .context("open native template postgresql.conf")?;
    writeln!(
        conf,
        "\n# Apples-to-apples Hyperlight comparison defaults\n\
         listen_addresses = '127.0.0.1'\n\
         port = 5432\n\
         unix_socket_directories = ''\n\
         max_connections = 32\n\
         shared_buffers = 256MB\n\
         work_mem = 8MB\n\
         maintenance_work_mem = 16MB\n\
         min_dynamic_shared_memory = 16MB\n\
         max_worker_processes = 16\n\
         max_parallel_workers = 8\n\
         max_parallel_workers_per_gather = 4\n\
         parallel_setup_cost = 0\n\
         parallel_tuple_cost = 0\n\
         min_parallel_table_scan_size = 0\n\
         min_parallel_index_scan_size = 0\n\
         fsync = off\n\
         synchronous_commit = off\n\
         full_page_writes = off\n\
         autovacuum = off\n\
         timezone = 'UTC'\n\
         log_timezone = 'UTC'\n\
         logging_collector = off\n\
         log_min_messages = warning"
    )?;
    drop(conf);

    std::fs::write(&origin_marker, format!("{canonical_pg}\n"))?;
    Ok(template_dir)
}

/// Handle to a running native host PostgreSQL 17 instance with RAII cleanup.
pub struct NativePostgresServer {
    listen_addr: SocketAddr,
    cold_boot_to_ready_ms: f64,
    postgres_bin: PathBuf,
    child: Option<Child>,
    log_path: PathBuf,
    _temp_dir: tempfile::TempDir,
}

impl NativePostgresServer {
    /// Copy the native `PGDATA` template into an isolated temporary directory,
    /// spawn `postgres` bound strictly to `127.0.0.1`, and wait for `SELECT 1;`.
    pub async fn start(cfg: NativePostgresConfig) -> Result<Self> {
        if cfg.vcpus == 0 || cfg.vcpus > 8 {
            bail!("--cpus must be in 1..=8 (got {})", cfg.vcpus);
        }
        let postgres_bin = discover_native_postgres(cfg.postgres_bin.as_deref())?;
        let template_dir =
            ensure_native_pgdata_template(&postgres_bin, cfg.pgdata_template.as_deref())?;

        let temp_dir = tempfile::tempdir().context("create temporary native PGDATA dir")?;
        let pgdata_dir = temp_dir.path().join("pgdata");
        copy_dir_recursive(&template_dir, &pgdata_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&pgdata_dir, std::fs::Permissions::from_mode(0o700))?;
        }

        let port = if cfg.host_port != 0 {
            cfg.host_port
        } else {
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .context("probe ephemeral loopback port")?
                .local_addr()?
                .port()
        };
        let listen_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let log_path = temp_dir.path().join("postgres.log");
        let log_file = std::fs::File::create(&log_path).context("create native postgres.log")?;
        let log_err = log_file.try_clone().context("clone native postgres.log")?;

        let workers_per_gather = cfg
            .parallel_workers_per_gather
            .unwrap_or_else(|| cfg.vcpus.saturating_sub(1));
        let max_parallel = cfg.vcpus.max(2);
        let shared_buffers_mb = (cfg.memory_mb / 3).clamp(32, 512);

        // Start timing at `postgres` process spawn (after PGDATA staging, matching
        // Hyperlight's pre-sealed initrd boot timer).
        let boot_t0 = Instant::now();
        let child = Command::new(&postgres_bin)
            .arg("-D")
            .arg(&pgdata_dir)
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                &port.to_string(),
                "-c",
                "unix_socket_directories=",
                "-c",
                &format!("shared_buffers={shared_buffers_mb}MB"),
                "-c",
                "max_worker_processes=16",
                "-c",
                &format!("max_parallel_workers={max_parallel}"),
                "-c",
                &format!("max_parallel_workers_per_gather={workers_per_gather}"),
                "-c",
                "fsync=off",
                "-c",
                "synchronous_commit=off",
                "-c",
                "full_page_writes=off",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .spawn()
            .with_context(|| format!("spawn native PostgreSQL {}", postgres_bin.display()))?;

        // Own `child` inside `Self` before awaiting readiness so `Drop` terminates
        // and reaps the OS process on any timeout, error, or cancellation.
        let mut server = Self {
            listen_addr,
            cold_boot_to_ready_ms: 0.0,
            postgres_bin,
            child: Some(child),
            log_path,
            _temp_dir: temp_dir,
        };

        server.wait_until_sql_ready().await?;
        server.cold_boot_to_ready_ms = boot_t0.elapsed().as_secs_f64() * 1_000.0;
        Ok(server)
    }

    pub const fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    pub const fn cold_boot_to_ready_ms(&self) -> f64 {
        self.cold_boot_to_ready_ms
    }

    pub fn postgres_bin(&self) -> &Path {
        &self.postgres_bin
    }

    pub fn postmaster_pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub async fn connect(&self) -> Result<tokio_postgres::Client> {
        let conn_str = format!(
            "host={} port={} user=postgres dbname=postgres connect_timeout=10",
            self.listen_addr.ip(),
            self.listen_addr.port()
        );
        let (client, connection) = tokio_postgres::connect(&conn_str, NoTls)
            .await
            .with_context(|| format!("connect to native PostgreSQL at {}", self.listen_addr))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    }

    /// Perform fast shutdown (`SIGINT` to `postmaster`) and reap the child process.
    pub async fn shutdown(mut self) -> Result<()> {
        if let Some(child) = self.child.take() {
            tokio::task::spawn_blocking(move || terminate_and_wait(child))
                .await
                .context("join native PostgreSQL shutdown task")?;
        }
        Ok(())
    }

    async fn wait_until_sql_ready(&mut self) -> Result<()> {
        let conn_str = format!(
            "host={} port={} user=postgres dbname=postgres connect_timeout=2",
            self.listen_addr.ip(),
            self.listen_addr.port()
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last_err = String::new();

        while Instant::now() < deadline {
            if let Some(ref mut child) = self.child
                && let Some(status) = child.try_wait()?
            {
                let logs = std::fs::read_to_string(&self.log_path).unwrap_or_default();
                bail!("native PostgreSQL exited early with {status}; logs:\n{logs}");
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
                Err(e) => last_err = e.to_string(),
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let logs = std::fs::read_to_string(&self.log_path).unwrap_or_default();
        bail!(
            "timed out waiting for native PostgreSQL at {} (last error: {last_err}); logs:\n{logs}",
            self.listen_addr
        )
    }
}

impl Drop for NativePostgresServer {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            terminate_and_wait(child);
        }
    }
}

fn terminate_and_wait(mut child: Child) {
    #[cfg(unix)]
    {
        // PostgreSQL `postmaster` treats SIGINT as "fast shutdown", aborting open
        // sessions cleanly and exiting without waiting for client disconnects.
        let pid = child.id() as libc::pid_t;
        if pid > 0 {
            unsafe {
                let _ = libc::kill(pid, libc::SIGINT);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".hlpg-native-origin" {
            continue;
        }
        let ty = entry.file_type()?;
        let dest_path = dst.join(name);
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &dest_path)?;
        }
    }
    Ok(())
}
