// SPDX-License-Identifier: Apache-2.0

//! End-to-end PostgreSQL 17 integration tests inside Hyperlight + Unikraft SMP:
//! - DDL, ACID transactions (`COMMIT` & `ROLLBACK`), joins, and `EXPLAIN ANALYZE`
//!   parallel query worker verification across 4 vCPUs,
//! - Concurrent multi-connection `tokio-postgres` TCP workload,
//! - `hostfs`-backed `--pgdata` durability across fresh micro-VM restarts.

use std::sync::Arc;

use hyperlight_postgres_demo::bench::{
    BenchBackend, BenchConfig, extract_parallel_workers, parse_cpu_list, run_benchmark_suite,
};
use hyperlight_postgres_demo::native::discover_native_postgres;
use hyperlight_postgres_demo::sandbox::{
    DEFAULT_POSTGRES_MEMORY_MB, PostgresSandboxConfig, PostgresServer, default_initrd_path,
};

/// Apple's `Hypervisor.framework` permits at most one live `hv_vm` per host process;
/// serialize live VM integration tests within the test binary.
static VM_SERIAL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn smp_enabled() -> bool {
    cfg!(all(
        feature = "smp",
        any(
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        )
    ))
}

#[test]
fn parses_valid_and_rejects_invalid_cpu_lists() {
    assert_eq!(parse_cpu_list("1,2,4,8").unwrap(), vec![1, 2, 4, 8]);
    assert_eq!(parse_cpu_list(" 4 , 4 , 2 ").unwrap(), vec![4, 2]);
    assert!(parse_cpu_list("").is_err());
    assert!(parse_cpu_list("0").is_err());
    assert!(parse_cpu_list("16").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres17_smp_ddl_transactions_joins_parallel_workers_and_concurrency() {
    let _guard = VM_SERIAL_LOCK.lock().await;

    let initrd = default_initrd_path();
    assert!(
        initrd.is_file(),
        "missing initrd {}; run ./scripts/build-postgres-initrd.sh",
        initrd.display()
    );

    let vcpus = if smp_enabled() { 4 } else { 1 };
    let cfg = PostgresSandboxConfig {
        initrd_path: initrd,
        vcpus,
        memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
        host_port: 0,
        host_pgdata: None,
        durable_sync: false,
        stream_logs: false,
        parallel_workers_per_gather: Some(vcpus.saturating_sub(1)),
        ..Default::default()
    };

    let server = PostgresServer::start(cfg)
        .await
        .expect("boot PostgreSQL 17 Hyperlight sandbox");
    assert!(server.cold_boot_to_ready_ms() > 0.0);

    let client = server.connect().await.expect("connect to PostgreSQL 17");

    // 1. Verify PostgreSQL 17 version, DDL, and ACID commit/rollback semantics.
    let ver: String = client
        .query_one("SHOW server_version;", &[])
        .await
        .expect("query server_version")
        .get(0);
    assert!(
        ver.starts_with("17."),
        "expected PostgreSQL 17.x, got {ver:?}"
    );

    client
        .batch_execute(
            "CREATE TABLE departments (
                 dept_id integer PRIMARY KEY,
                 name text NOT NULL
             );
             CREATE TABLE ledger (
                 entry_id serial PRIMARY KEY,
                 dept_id integer NOT NULL REFERENCES departments(dept_id),
                 amount bigint NOT NULL,
                 note text NOT NULL
             ) WITH (parallel_workers = 3);

             INSERT INTO departments VALUES (1, 'kernel'), (2, 'storage'), (3, 'network');",
        )
        .await
        .expect("create schema and seed departments");

    client
        .batch_execute(
            "BEGIN;
             INSERT INTO ledger (dept_id, amount, note) VALUES (1, 100, 'committed-a'), (2, 250, 'committed-b');
             COMMIT;
             BEGIN;
             INSERT INTO ledger (dept_id, amount, note) VALUES (3, 9999, 'rolled-back');
             ROLLBACK;",
        )
        .await
        .expect("run committed and rolled-back transactions");

    let total_after_tx: i64 = client
        .query_one("SELECT COALESCE(SUM(amount), 0)::bigint FROM ledger;", &[])
        .await
        .expect("sum ledger")
        .get(0);
    assert_eq!(total_after_tx, 350, "rolled-back row must not be visible");

    // 2. Seed analytical rows, verify JOIN +Parallel Workers Launched via EXPLAIN ANALYZE.
    client
        .batch_execute(
            "INSERT INTO ledger (dept_id, amount, note)
             SELECT ((g % 3) + 1), (g % 97)::bigint, md5(g::text)
             FROM generate_series(1, 60000) AS g;
             SET max_parallel_workers = 4;
             SET max_parallel_workers_per_gather = 3;
             SET parallel_setup_cost = 0;
             SET parallel_tuple_cost = 0;
             SET min_parallel_table_scan_size = 0;",
        )
        .await
        .expect("populate ledger for parallel query");
    client
        .batch_execute("VACUUM ANALYZE departments;")
        .await
        .expect("vacuum departments");
    client
        .batch_execute("VACUUM ANALYZE ledger;")
        .await
        .expect("vacuum ledger");

    let explain_row = client
        .query_one(
            "EXPLAIN (ANALYZE, FORMAT JSON)
             SELECT d.name, COUNT(*)::bigint, SUM(hashtextextended(l.note, l.dept_id) & 1023)::bigint
             FROM ledger l
             JOIN departments d ON l.dept_id = d.dept_id
             GROUP BY d.name
             ORDER BY d.name;",
            &[],
        )
        .await
        .expect("run EXPLAIN ANALYZE parallel join");
    let plan: tokio_postgres::types::Json<serde_json::Value> = explain_row.get(0);
    let (planned, launched) = extract_parallel_workers(&plan.0);
    if vcpus >= 2 {
        assert!(
            planned >= 2 && launched >= 1,
            "expected parallel workers to launch on {vcpus} vCPUs (planned={planned}, launched={launched}); plan={}",
            serde_json::to_string_pretty(&plan.0).unwrap_or_default()
        );
    }

    // 3. Concurrent multi-connection TCP queries across 6 independent clients.
    let n_clients = 6usize;
    let barrier = Arc::new(tokio::sync::Barrier::new(n_clients));
    let mut tasks = Vec::with_capacity(n_clients);
    for cid in 0..n_clients {
        let c = server.connect().await.expect("connect concurrent client");
        let bar = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            bar.wait().await;
            for step in 0..20i64 {
                let dept = ((cid as i32 + step as i32) % 3) + 1;
                c.execute(
                    "INSERT INTO ledger (dept_id, amount, note) VALUES ($1, $2, $3);",
                    &[&dept, &10i64, &format!("conc-{cid}-{step}")],
                )
                .await
                .expect("concurrent insert");
            }
            let cnt: i64 = c
                .query_one(
                    "SELECT COUNT(*)::bigint FROM ledger WHERE note LIKE $1;",
                    &[&format!("conc-{cid}-%")],
                )
                .await
                .expect("verify client rows")
                .get(0);
            assert_eq!(cnt, 20);
        }));
    }
    for t in tasks {
        t.await.expect("concurrent client task panicked");
    }

    let conc_total: i64 = client
        .query_one(
            "SELECT COUNT(*)::bigint FROM ledger WHERE note LIKE 'conc-%';",
            &[],
        )
        .await
        .expect("count concurrent inserts")
        .get(0);
    assert_eq!(conc_total, (n_clients * 20) as i64);

    drop(client);
    let report = server.shutdown().await.expect("clean sandbox shutdown");
    if vcpus >= 2 {
        let smp = report
            .smp_exits
            .expect("SMP exit telemetry must be present on multi-vCPU sandbox");
        assert!(smp.vm_exits > 0, "expected non-zero VM exits");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres17_hostfs_pgdata_persists_across_restarts() {
    let _guard = VM_SERIAL_LOCK.lock().await;

    let initrd = default_initrd_path();
    assert!(initrd.is_file(), "missing initrd {}", initrd.display());

    let tmp_pgdata = tempfile::tempdir().expect("create temp hostfs pgdata");
    let vcpus = if smp_enabled() { 2 } else { 1 };

    // Boot #1: initialize hostfs PGDATA, create table, commit rows, verify .hlpg.lock
    // contention rejects a second instance without deleting postmaster.pid, and checkpoint.
    {
        let cfg = PostgresSandboxConfig {
            initrd_path: initrd.clone(),
            vcpus,
            memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
            host_port: 0,
            host_pgdata: Some(tmp_pgdata.path().to_path_buf()),
            durable_sync: true,
            stream_logs: false,
            ..Default::default()
        };
        let server = PostgresServer::start(cfg)
            .await
            .expect("boot #1 against hostfs pgdata");
        let client = server.connect().await.expect("connect #1");
        client
            .batch_execute(
                "CREATE TABLE durable_kv (k text PRIMARY KEY, v bigint NOT NULL);
                 INSERT INTO durable_kv VALUES ('alpha', 42), ('beta', 99);",
            )
            .await
            .expect("insert durable rows");

        let pid_file = tmp_pgdata.path().join("postmaster.pid");
        let lock_file = tmp_pgdata.path().join(".hlpg.lock");
        assert!(pid_file.exists(), "postmaster.pid must exist while running");
        assert!(lock_file.exists(), ".hlpg.lock must exist while running");

        let contend_cfg = PostgresSandboxConfig {
            initrd_path: initrd.clone(),
            vcpus: 1,
            memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
            host_port: 0,
            host_pgdata: Some(tmp_pgdata.path().to_path_buf()),
            durable_sync: true,
            stream_logs: false,
            ..Default::default()
        };
        let contend_err = match PostgresServer::start(contend_cfg).await {
            Ok(_) => panic!("concurrent start against locked --pgdata unexpectedly succeeded"),
            Err(e) => e.to_string(),
        };
        assert!(
            contend_err.contains(".hlpg.lock") || contend_err.contains("already locked"),
            "unexpected contention error: {contend_err}"
        );
        assert!(
            pid_file.exists(),
            "failed concurrent start must not delete live postmaster.pid"
        );

        let live_sum: i64 = client
            .query_one("SELECT SUM(v)::bigint FROM durable_kv;", &[])
            .await
            .expect("live server #1 still healthy after lock contention")
            .get(0);
        assert_eq!(live_sum, 141);

        drop(client);
        server.shutdown().await.expect("shutdown #1");
    }

    // Inject wildcard listen_addresses into both postgresql.conf and postgresql.auto.conf
    // to verify `-h 127.0.0.1` forces loopback binding even when host_port != 0.
    {
        use std::io::Write as _;
        let mut conf = std::fs::OpenOptions::new()
            .append(true)
            .open(tmp_pgdata.path().join("postgresql.conf"))
            .expect("open postgresql.conf");
        writeln!(conf, "\nlisten_addresses = '*'").expect("append wildcard listen_addresses");
        std::fs::write(
            tmp_pgdata.path().join("postgresql.auto.conf"),
            "listen_addresses = '*'\n",
        )
        .expect("write postgresql.auto.conf");
    }

    let explicit_port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe ephemeral loopback port")
        .local_addr()
        .expect("local_addr")
        .port();

    // Boot #2: mount the same hostfs directory on an explicit port, verify loopback
    // override + full_page_writes, and read back persisted rows.
    {
        let cfg = PostgresSandboxConfig {
            initrd_path: initrd,
            vcpus,
            memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
            host_port: explicit_port,
            host_pgdata: Some(tmp_pgdata.path().to_path_buf()),
            durable_sync: true,
            stream_logs: false,
            ..Default::default()
        };
        let server = PostgresServer::start(cfg)
            .await
            .expect("boot #2 against persisted hostfs pgdata");
        assert_eq!(
            server.listen_addr(),
            std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, explicit_port)),
            "explicit port must bind strictly to 127.0.0.1"
        );

        let client = server.connect().await.expect("connect #2");
        let listen_guc: String = client
            .query_one("SHOW listen_addresses;", &[])
            .await
            .expect("query listen_addresses")
            .get(0);
        assert_eq!(listen_guc, "127.0.0.1");

        let fpw_guc: String = client
            .query_one("SHOW full_page_writes;", &[])
            .await
            .expect("query full_page_writes")
            .get(0);
        assert_eq!(fpw_guc, "on");

        let sum: i64 = client
            .query_one("SELECT SUM(v)::bigint FROM durable_kv;", &[])
            .await
            .expect("read persisted rows")
            .get(0);
        assert_eq!(
            sum, 141,
            "committed rows must survive across micro-VM restarts"
        );
        drop(client);
        server.shutdown().await.expect("shutdown #2");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres17_hyperlight_vs_native_digest_parity() {
    let _guard = VM_SERIAL_LOCK.lock().await;

    let Ok(native_bin) = discover_native_postgres(None) else {
        return;
    };
    let initrd = default_initrd_path();
    assert!(initrd.is_file(), "missing initrd {}", initrd.display());

    let cpus = if smp_enabled() { vec![1, 4] } else { vec![1] };
    let cfg = BenchConfig {
        backend: BenchBackend::Both,
        initrd_path: initrd,
        cpus: cpus.clone(),
        memory_mb: DEFAULT_POSTGRES_MEMORY_MB,
        boot_iterations: 1,
        query_iterations: 1,
        analytical_rows: 20_000,
        concurrent_clients: 2,
        txns_per_client: 1,
        native_postgres: Some(native_bin),
        ..Default::default()
    };

    let report = run_benchmark_suite(&cfg)
        .await
        .expect("run side-by-side Hyperlight vs Native benchmark suite");
    let nat = report
        .native_comparison
        .as_ref()
        .expect("native comparison must be populated for BenchBackend::Both");

    assert_eq!(report.cold_boot.len(), cpus.len());
    assert_eq!(nat.cold_boot.len(), cpus.len());
    assert_eq!(report.parallel_queries.len(), nat.parallel_queries.len());
    for (hq, nq) in report.parallel_queries.iter().zip(&nat.parallel_queries) {
        assert_eq!(hq.query_name, nq.query_name);
        assert_eq!(hq.vcpus, nq.vcpus);
        assert_eq!(
            hq.result_digest, nq.result_digest,
            "Hyperlight vs Native digest mismatch on {} at N={}",
            hq.query_name, hq.vcpus
        );
    }

    let md = report.render_markdown();
    assert!(md.contains("Side-by-Side Hyperlight SMP vs. Native Comparison"));
}
