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
    /// Degree `N` (`1..=8`): configures `max_parallel_workers = N.max(2)`,
    /// `max_parallel_workers_per_gather = N - 1`, and (on Linux when `pin_cpus`
    /// is `true`) `sched_setaffinity` across `N` physical-core-first host CPUs.
    pub vcpus: u32,
    pub memory_mb: usize,
    pub host_port: u16,
    pub parallel_workers_per_gather: Option<u32>,
    /// Restrict `postmaster` and all forked child processes (`BackendMain`,
    /// `ParallelWorkerMain`, `walwriter`, `checkpointer`) to `N = vcpus`
    /// physical-core-first logical CPUs via `sched_setaffinity` on Linux.
    pub pin_cpus: bool,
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
            pin_cpus: true,
        }
    }
}

/// Physical package and core identity of a logical CPU from Linux `sysfs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuCoreId {
    pub package_id: u32,
    pub core_id: u32,
}

/// Select up to `n` logical CPUs from `allowed_cpus` physical-core-first:
/// picks one hardware thread per distinct `(package_id, core_id)` before
/// pairing SMT siblings, keeping CPUs co-located on the lowest `package_id`
/// first and falling back to ascending logical CPU ID order when topology
/// metadata is unavailable (`None`).
pub fn select_n_cpus<F>(allowed_cpus: &[usize], n: usize, mut topology_of: F) -> Vec<usize>
where
    F: FnMut(usize) -> Option<CpuCoreId>,
{
    if n == 0 || allowed_cpus.is_empty() {
        return Vec::new();
    }
    let mut sorted_allowed = allowed_cpus.to_vec();
    sorted_allowed.sort_unstable();
    sorted_allowed.dedup();
    if n >= sorted_allowed.len() {
        return sorted_allowed;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum CoreKey {
        Known(CpuCoreId),
        Unknown(usize),
    }

    struct CoreGroup {
        key: CoreKey,
        sort_pkg: u64,
        first_cpu: usize,
        siblings: Vec<usize>,
    }

    let mut groups: Vec<CoreGroup> = Vec::new();
    for cpu in sorted_allowed {
        let key = match topology_of(cpu) {
            Some(topo) => CoreKey::Known(topo),
            None => CoreKey::Unknown(cpu),
        };
        if let Some(existing) = groups.iter_mut().find(|g| g.key == key) {
            existing.siblings.push(cpu);
        } else {
            let sort_pkg = match key {
                CoreKey::Known(topo) => u64::from(topo.package_id),
                CoreKey::Unknown(_) => u64::from(u32::MAX) + 1,
            };
            groups.push(CoreGroup {
                key,
                sort_pkg,
                first_cpu: cpu,
                siblings: vec![cpu],
            });
        }
    }
    groups.sort_by_key(|g| (g.sort_pkg, g.first_cpu));

    let mut selected = Vec::with_capacity(n);
    let mut sibling_idx = 0usize;
    while selected.len() < n {
        let mut progressed = false;
        for g in &groups {
            if let Some(&cpu) = g.siblings.get(sibling_idx) {
                selected.push(cpu);
                progressed = true;
                if selected.len() == n {
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
        sibling_idx += 1;
    }
    selected.sort_unstable();
    selected
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn read_sysfs_cpu_topology_from(sysfs_cpu_root: &Path, cpu: usize) -> Option<CpuCoreId> {
    let topo_dir = sysfs_cpu_root.join(format!("cpu{cpu}/topology"));
    let pkg_raw = std::fs::read_to_string(topo_dir.join("physical_package_id")).ok()?;
    let core_raw = std::fs::read_to_string(topo_dir.join("core_id")).ok()?;
    let pkg: i64 = pkg_raw.trim().parse().ok()?;
    let core: i64 = core_raw.trim().parse().ok()?;
    if pkg < 0 || core < 0 {
        return None;
    }
    Some(CpuCoreId {
        package_id: u32::try_from(pkg).ok()?,
        core_id: u32::try_from(core).ok()?,
    })
}

#[cfg(target_os = "linux")]
fn query_linux_allowed_cpus() -> Result<Vec<usize>> {
    let word_bytes = std::mem::size_of::<libc::c_ulong>();
    let word_bits = word_bytes * 8;
    let mut words_len = std::mem::size_of::<libc::cpu_set_t>() / word_bytes;
    let max_words = (65_536 / word_bits).max(words_len);

    loop {
        let mut mask = vec![0 as libc::c_ulong; words_len];
        let byte_len = words_len * word_bytes;
        let rc = unsafe {
            libc::sched_getaffinity(0, byte_len, mask.as_mut_ptr().cast::<libc::cpu_set_t>())
        };
        if rc == 0 {
            let mut allowed = Vec::new();
            for (w_idx, &word) in mask.iter().enumerate() {
                if word == 0 {
                    continue;
                }
                for bit in 0..word_bits {
                    if (word & ((1 as libc::c_ulong) << bit)) != 0 {
                        allowed.push(w_idx * word_bits + bit);
                    }
                }
            }
            return Ok(allowed);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINVAL) && words_len < max_words {
            words_len *= 2;
            continue;
        }
        return Err(err).context("sched_getaffinity(0) for native PostgreSQL CPU pinning");
    }
}

#[cfg(target_os = "linux")]
fn build_linux_cpu_affinity(vcpus: u32) -> Result<Option<(Vec<libc::c_ulong>, Vec<usize>)>> {
    let allowed = query_linux_allowed_cpus()?;
    let target_n = vcpus as usize;
    if allowed.is_empty() || target_n >= allowed.len() {
        return Ok(None);
    }
    let sysfs_root = Path::new("/sys/devices/system/cpu");
    let selected = select_n_cpus(&allowed, target_n, |cpu| {
        read_sysfs_cpu_topology_from(sysfs_root, cpu)
    });
    if selected.is_empty() {
        return Ok(None);
    }
    let word_bytes = std::mem::size_of::<libc::c_ulong>();
    let word_bits = word_bytes * 8;
    let max_cpu = *selected.iter().max().unwrap_or(&0);
    let min_words = std::mem::size_of::<libc::cpu_set_t>() / word_bytes;
    let needed_words = (max_cpu / word_bits + 1).max(min_words);
    let mut mask = vec![0 as libc::c_ulong; needed_words];
    for &cpu in &selected {
        mask[cpu / word_bits] |= (1 as libc::c_ulong) << (cpu % word_bits);
    }
    Ok(Some((mask, selected)))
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
    pinned_cpus: Option<Vec<usize>>,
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

        #[cfg(target_os = "linux")]
        let linux_affinity = if cfg.pin_cpus {
            build_linux_cpu_affinity(cfg.vcpus)?
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let pinned_cpus = linux_affinity.as_ref().map(|(_, cpus)| cpus.clone());
        #[cfg(not(target_os = "linux"))]
        let pinned_cpus: Option<Vec<usize>> = None;

        // Start timing at `postgres` process spawn (after PGDATA staging and
        // sysfs CPU topology inspection, matching Hyperlight's pre-sealed initrd
        // boot timer).
        let boot_t0 = Instant::now();
        let mut cmd = Command::new(&postgres_bin);
        cmd.arg("-D")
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
            .stderr(Stdio::from(log_err));

        #[cfg(target_os = "linux")]
        if let Some((ref mask_words, _)) = linux_affinity {
            use std::os::unix::process::CommandExt as _;
            let mask_ptr = mask_words.as_ptr().cast::<libc::cpu_set_t>();
            let mask_bytes = mask_words.len() * std::mem::size_of::<libc::c_ulong>();
            // Keep `mask_words` alive across `cmd.spawn()` while passing only a
            // Copy raw pointer + byte length into the async-signal-safe `pre_exec` closure.
            let mask_addr = mask_ptr as usize;
            unsafe {
                cmd.pre_exec(move || {
                    let ptr = mask_addr as *const libc::cpu_set_t;
                    if libc::sched_setaffinity(0, mask_bytes, ptr) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        let child = cmd
            .spawn()
            .with_context(|| format!("spawn native PostgreSQL {}", postgres_bin.display()))?;
        #[cfg(target_os = "linux")]
        drop(linux_affinity);

        // Own `child` inside `Self` before awaiting readiness so `Drop` terminates
        // and reaps the OS process on any timeout, error, or cancellation.
        let mut server = Self {
            listen_addr,
            cold_boot_to_ready_ms: 0.0,
            postgres_bin,
            pinned_cpus,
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

    pub fn pinned_cpus(&self) -> Option<&[usize]> {
        self.pinned_cpus.as_deref()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_n_cpus_adjacent_smt_siblings_prefers_distinct_physical_cores() {
        // 4 physical cores x 2 adjacent SMT siblings: (0,1), (2,3), (4,5), (6,7).
        let allowed: Vec<usize> = (0..8).collect();
        let topo = |cpu: usize| {
            Some(CpuCoreId {
                package_id: 0,
                core_id: (cpu / 2) as u32,
            })
        };

        assert_eq!(select_n_cpus(&allowed, 0, topo), Vec::<usize>::new());
        assert_eq!(select_n_cpus(&allowed, 1, topo), vec![0]);
        assert_eq!(select_n_cpus(&allowed, 2, topo), vec![0, 2]);
        assert_eq!(select_n_cpus(&allowed, 4, topo), vec![0, 2, 4, 6]);
        assert_eq!(select_n_cpus(&allowed, 6, topo), vec![0, 1, 2, 3, 4, 6]);
        assert_eq!(select_n_cpus(&allowed, 7, topo), vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(
            select_n_cpus(&allowed, 8, topo),
            vec![0, 1, 2, 3, 4, 5, 6, 7]
        );
    }

    #[test]
    fn select_n_cpus_split_smt_siblings_picks_primary_threads_first() {
        // 4 physical cores x 2 split SMT siblings: (0,4), (1,5), (2,6), (3,7).
        let allowed: Vec<usize> = (0..8).collect();
        let topo = |cpu: usize| {
            Some(CpuCoreId {
                package_id: 0,
                core_id: (cpu % 4) as u32,
            })
        };

        assert_eq!(select_n_cpus(&allowed, 1, topo), vec![0]);
        assert_eq!(select_n_cpus(&allowed, 2, topo), vec![0, 1]);
        assert_eq!(select_n_cpus(&allowed, 4, topo), vec![0, 1, 2, 3]);
        assert_eq!(select_n_cpus(&allowed, 6, topo), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(
            select_n_cpus(&allowed, 8, topo),
            vec![0, 1, 2, 3, 4, 5, 6, 7]
        );
    }

    #[test]
    fn select_n_cpus_respects_restricted_mask_and_missing_sysfs_fallback() {
        // Restricted parent taskset/cgroup mask: [7, 3, 2, 5, 6] (unsorted input)
        // on adjacent-SMT topology (0,1)->0, (2,3)->1, (4,5)->2, (6,7)->3.
        let restricted = vec![7, 3, 2, 5, 6, 2];
        let topo = |cpu: usize| {
            Some(CpuCoreId {
                package_id: 0,
                core_id: (cpu / 2) as u32,
            })
        };
        assert_eq!(select_n_cpus(&restricted, 2, topo), vec![2, 5]);
        assert_eq!(select_n_cpus(&restricted, 3, topo), vec![2, 5, 6]);
        assert_eq!(select_n_cpus(&restricted, 4, topo), vec![2, 3, 5, 6]);
        assert_eq!(select_n_cpus(&restricted, 8, topo), vec![2, 3, 5, 6, 7]);

        // Missing-sysfs fallback (`None`) selects ascending CPU IDs cleanly.
        let all8: Vec<usize> = (0..8).collect();
        assert_eq!(select_n_cpus(&all8, 4, |_| None), vec![0, 1, 2, 3]);
        assert_eq!(select_n_cpus(&restricted, 3, |_| None), vec![2, 3, 5]);

        // Fake sysfs directory test covering valid IDs, `-1` unknown sentinel, and missing dirs.
        let fake_sysfs = tempfile::tempdir().unwrap();
        for (cpu, pkg, core) in [
            (0usize, "0\n", "0\n"),
            (1, "0\n", "0\n"),
            (2, "-1\n", "0\n"),
        ] {
            let dir = fake_sysfs.path().join(format!("cpu{cpu}/topology"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("physical_package_id"), pkg).unwrap();
            std::fs::write(dir.join("core_id"), core).unwrap();
        }
        assert_eq!(
            read_sysfs_cpu_topology_from(fake_sysfs.path(), 0),
            Some(CpuCoreId {
                package_id: 0,
                core_id: 0
            })
        );
        assert_eq!(read_sysfs_cpu_topology_from(fake_sysfs.path(), 2), None);
        assert_eq!(read_sysfs_cpu_topology_from(fake_sysfs.path(), 99), None);
        assert_eq!(
            select_n_cpus(&[0, 1, 2], 2, |cpu| {
                read_sysfs_cpu_topology_from(fake_sysfs.path(), cpu)
            }),
            vec![0, 2]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_pre_exec_sched_setaffinity_restricts_child_process() {
        use std::os::unix::process::CommandExt as _;

        let allowed = query_linux_allowed_cpus().unwrap();
        assert!(!allowed.is_empty());
        if let Some((mask_words, selected)) = build_linux_cpu_affinity(1).unwrap() {
            assert_eq!(selected.len(), 1);
            let mask_addr = mask_words.as_ptr().cast::<libc::cpu_set_t>() as usize;
            let mask_bytes = mask_words.len() * std::mem::size_of::<libc::c_ulong>();
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "grep '^Cpus_allowed_list:' /proc/self/status"]);
            unsafe {
                cmd.pre_exec(move || {
                    let ptr = mask_addr as *const libc::cpu_set_t;
                    if libc::sched_setaffinity(0, mask_bytes, ptr) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let out = cmd.output().unwrap();
            drop(mask_words);
            assert!(out.status.success());
            let stdout = String::from_utf8_lossy(&out.stdout);
            let list = stdout
                .trim()
                .strip_prefix("Cpus_allowed_list:")
                .unwrap()
                .trim();
            assert_eq!(list, selected[0].to_string());
        }
    }
}
