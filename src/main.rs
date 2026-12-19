// SPDX-License-Identifier: Apache-2.0

//! CLI entrypoint for `hyperlight-postgres-demo`:
//! - `serve`: run a live PostgreSQL 17 TCP server inside Hyperlight SMP
//! - `sql`: run one-shot or interactive SQL against a freshly booted sandbox
//! - `bench`: run the `1, 2, 4, 8`-vCPU cold-boot, parallel SQL, and concurrent TPS suite

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use hyperlight_postgres_demo::bench::{
    BenchBackend, BenchConfig, WorkerReadyMsg, WorkerTelemetryMsg, parse_cpu_list,
    run_benchmark_suite,
};
use hyperlight_postgres_demo::sandbox::{
    DEFAULT_HOST_PORT, DEFAULT_POSTGRES_MEMORY_MB, PostgresSandboxConfig, PostgresServer,
    default_initrd_path,
};
use hyperlight_postgres_demo::telemetry::SmpExitTelemetry;
use tokio_postgres::SimpleQueryMessage;

#[derive(Parser, Debug)]
#[command(
    name = "hyperlight-postgres-demo",
    version,
    about = "Run PostgreSQL 17 inside Hyperlight + Unikraft SMP micro-VMs"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Boot PostgreSQL 17 inside Hyperlight SMP and serve the v3 wire protocol over TCP.
    Serve {
        /// Number of guest vCPUs (`1..=8`).
        #[arg(long, default_value_t = 4)]
        cpus: u32,

        /// Host loopback TCP port (`0` picks an ephemeral port).
        #[arg(long, default_value_t = DEFAULT_HOST_PORT)]
        port: u16,

        /// Guest RAM in MiB.
        #[arg(long, default_value_t = DEFAULT_POSTGRES_MEMORY_MB)]
        memory_mb: usize,

        /// Optional host directory mounted RW as PGDATA via `hostfs`.
        #[arg(long)]
        pgdata: Option<PathBuf>,

        /// Enable `fsync` and `synchronous_commit`.
        #[arg(long)]
        durable_sync: bool,

        /// Path to PostgreSQL 17 CPIO initrd.
        #[arg(long, default_value_os_t = default_initrd_path())]
        initrd: PathBuf,

        /// Disable `LD_PRELOAD=/usr/local/lib/libfastmem.so` on `x86_64` guests.
        #[arg(long)]
        no_fast_memcpy: bool,

        /// Optional external SMP kernel ELF override.
        #[arg(long, env = "HLUK_SMP_SYSCALL_KERNEL")]
        smp_kernel: Option<PathBuf>,
    },

    /// Boot a fresh PostgreSQL 17 sandbox and execute one-shot or interactive SQL.
    Sql {
        /// Number of guest vCPUs (`1..=8`).
        #[arg(long, default_value_t = 4)]
        cpus: u32,

        /// SQL query string to execute (if omitted, starts an interactive SQL prompt).
        #[arg(short = 'q', long)]
        query: Option<String>,

        /// Guest RAM in MiB.
        #[arg(long, default_value_t = DEFAULT_POSTGRES_MEMORY_MB)]
        memory_mb: usize,

        /// Optional host directory mounted RW as PGDATA via `hostfs`.
        #[arg(long)]
        pgdata: Option<PathBuf>,

        /// Path to PostgreSQL 17 CPIO initrd.
        #[arg(long, default_value_os_t = default_initrd_path())]
        initrd: PathBuf,

        /// Disable `LD_PRELOAD=/usr/local/lib/libfastmem.so` on `x86_64` guests.
        #[arg(long)]
        no_fast_memcpy: bool,

        /// Optional external SMP kernel ELF override.
        #[arg(long, env = "HLUK_SMP_SYSCALL_KERNEL")]
        smp_kernel: Option<PathBuf>,
    },

    /// Run automated multi-vCPU cold-boot, parallel SQL, and concurrent TPS benchmarks.
    Bench {
        /// Execution backend (`hyperlight`, `native`, or `both`).
        #[arg(long, default_value = "hyperlight")]
        backend: String,

        /// Run both Hyperlight SMP and native host PostgreSQL head-to-head (`--backend both`).
        #[arg(long)]
        compare_native: bool,

        /// Comma-separated vCPU / parallel degree counts to test.
        #[arg(long, default_value = "1,2,4,8")]
        cpus: String,

        /// Guest / server RAM budget in MiB (`shared_buffers = memory_mb / 3`).
        #[arg(long, default_value_t = DEFAULT_POSTGRES_MEMORY_MB)]
        memory_mb: usize,

        /// Cold-boot iterations per vCPU count.
        #[arg(long, default_value_t = 3)]
        boot_iterations: usize,

        /// Parallel analytical query iterations per vCPU count.
        #[arg(long, default_value_t = 5)]
        query_iterations: usize,

        /// Analytical fact table row count.
        #[arg(long, default_value_t = 600_000)]
        rows: u64,

        /// Concurrent `tokio-postgres` TCP clients for `pgbench` workloads.
        #[arg(long, default_value_t = 4)]
        clients: usize,

        /// Per-client query count for concurrent `pgbench` workloads.
        #[arg(long, default_value_t = 4)]
        txns_per_client: usize,

        /// Optional steady-state TPC-B duration in seconds (for example `3.0`).
        #[arg(long, default_value_t = 0.0)]
        tpcb_steady_secs: f64,

        /// Run the Hyperlight VM server in a separate OS child process so server and client CPU are accounted separately.
        #[arg(long)]
        isolate_server: bool,

        /// Disable `LD_PRELOAD=/usr/local/lib/libfastmem.so` on `x86_64` guests.
        #[arg(long)]
        no_fast_memcpy: bool,

        /// Path to PostgreSQL 17 CPIO initrd.
        #[arg(long, default_value_os_t = default_initrd_path())]
        initrd: PathBuf,

        /// Optional path to native `postgres` binary for `--compare-native` / `--backend native`.
        #[arg(long, env = "HLPG_NATIVE_POSTGRES")]
        native_postgres: Option<PathBuf>,

        /// Optional path to native PGDATA template directory.
        #[arg(long, env = "HLPG_NATIVE_PGDATA_TEMPLATE")]
        native_pgdata_template: Option<PathBuf>,

        /// Optional path to write structured JSON report.
        #[arg(long)]
        output_json: Option<PathBuf>,

        /// Optional path to write rendered Markdown report.
        #[arg(long)]
        output_md: Option<PathBuf>,

        /// Optional external SMP kernel ELF override.
        #[arg(long, env = "HLUK_SMP_SYSCALL_KERNEL")]
        smp_kernel: Option<PathBuf>,
    },

    #[command(hide = true)]
    ServeWorker {
        #[arg(long)]
        cpus: u32,
        #[arg(long)]
        memory_mb: usize,
        #[arg(long)]
        parallel_workers_per_gather: Option<u32>,
        #[arg(long)]
        no_fast_memcpy: bool,
        #[arg(long)]
        initrd: PathBuf,
        #[arg(long)]
        smp_kernel: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    #[cfg(windows)]
    hyperlight_unikraft::configure_surrogates(0);

    let cli = Cli::parse();
    match cli.command {
        Commands::Serve {
            cpus,
            port,
            memory_mb,
            pgdata,
            durable_sync,
            initrd,
            no_fast_memcpy,
            smp_kernel,
        } => {
            let cfg = PostgresSandboxConfig {
                initrd_path: initrd,
                vcpus: cpus,
                memory_mb,
                host_port: port,
                host_pgdata: pgdata,
                durable_sync,
                stream_logs: true,
                no_fast_memcpy,
                smp_kernel,
                ..Default::default()
            };
            let server = PostgresServer::start(cfg).await?;
            let addr = server.listen_addr();
            println!(
                "PostgreSQL 17 ready in {:.2} ms ({} vCPU{}, {} MiB)",
                server.cold_boot_to_ready_ms(),
                server.vcpus(),
                if server.vcpus() == 1 { "" } else { "s" },
                memory_mb
            );
            println!("Connect with:");
            println!("  psql -h {} -p {} -U postgres", addr.ip(), addr.port());
            println!("Press Ctrl-C to checkpoint and shut down.");

            tokio::signal::ctrl_c()
                .await
                .context("wait for Ctrl-C signal")?;
            println!("\nShutting down PostgreSQL sandbox...");
            let report = server.shutdown().await?;
            print_exit_summary(report.step_turns, report.smp_exits.as_ref());
        }

        Commands::Sql {
            cpus,
            query,
            memory_mb,
            pgdata,
            initrd,
            no_fast_memcpy,
            smp_kernel,
        } => {
            let cfg = PostgresSandboxConfig {
                initrd_path: initrd,
                vcpus: cpus,
                memory_mb,
                host_port: 0,
                host_pgdata: pgdata,
                durable_sync: false,
                stream_logs: false,
                no_fast_memcpy,
                smp_kernel,
                ..Default::default()
            };
            let server = PostgresServer::start(cfg).await?;
            let client = server.connect().await?;

            if let Some(sql) = query {
                let q_t0 = Instant::now();
                let messages = client
                    .simple_query(&sql)
                    .await
                    .context("execute SQL query")?;
                let query_ms = q_t0.elapsed().as_secs_f64() * 1_000.0;
                print_simple_query_messages(&messages);
                println!(
                    "\nCold boot: {:.2} ms | Query: {:.2} ms | vCPUs: {}",
                    server.cold_boot_to_ready_ms(),
                    query_ms,
                    server.vcpus()
                );
            } else {
                println!(
                    "PostgreSQL 17 interactive session ({} vCPUs, booted in {:.2} ms). Enter SQL (`\\q` to quit):",
                    server.vcpus(),
                    server.cold_boot_to_ready_ms()
                );
                let stdin = std::io::stdin();
                loop {
                    print!("hlpg> ");
                    std::io::stdout().flush()?;
                    let mut line = String::new();
                    if stdin.lock().read_line(&mut line)? == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if trimmed == "\\q"
                        || trimmed.eq_ignore_ascii_case("quit")
                        || trimmed.eq_ignore_ascii_case("exit")
                    {
                        break;
                    }
                    let q_t0 = Instant::now();
                    match client.simple_query(trimmed).await {
                        Ok(msgs) => {
                            let query_ms = q_t0.elapsed().as_secs_f64() * 1_000.0;
                            print_simple_query_messages(&msgs);
                            println!("({query_ms:.2} ms)");
                        }
                        Err(e) => eprintln!("ERROR: {e}"),
                    }
                }
            }

            drop(client);
            let report = server.shutdown().await?;
            print_exit_summary(report.step_turns, report.smp_exits.as_ref());
        }

        Commands::Bench {
            backend,
            compare_native,
            cpus,
            memory_mb,
            boot_iterations,
            query_iterations,
            rows,
            clients,
            txns_per_client,
            tpcb_steady_secs,
            isolate_server,
            no_fast_memcpy,
            initrd,
            native_postgres,
            native_pgdata_template,
            output_json,
            output_md,
            smp_kernel,
        } => {
            let resolved_backend = if compare_native {
                BenchBackend::Both
            } else {
                BenchBackend::parse(&backend)?
            };
            let cpu_list = parse_cpu_list(&cpus)?;
            let bench_cfg = BenchConfig {
                backend: resolved_backend,
                initrd_path: initrd,
                cpus: cpu_list,
                memory_mb,
                boot_iterations,
                query_iterations,
                analytical_rows: rows,
                concurrent_clients: clients,
                txns_per_client,
                tpcb_steady_secs,
                isolate_server,
                no_fast_memcpy,
                smp_kernel,
                up_kernel: None,
                native_postgres,
                native_pgdata_template,
            };

            let report = run_benchmark_suite(&bench_cfg).await?;
            let md = report.render_markdown();
            print!("{md}");

            if let Some(json_path) = output_json {
                if let Some(parent) = json_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)?;
                }
                let json = serde_json::to_string_pretty(&report)?;
                std::fs::write(&json_path, json)
                    .with_context(|| format!("write {}", json_path.display()))?;
            }
            if let Some(md_path) = output_md {
                if let Some(parent) = md_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&md_path, &md)
                    .with_context(|| format!("write {}", md_path.display()))?;
            }
        }

        Commands::ServeWorker {
            cpus,
            memory_mb,
            parallel_workers_per_gather,
            no_fast_memcpy,
            initrd,
            smp_kernel,
        } => {
            let cfg = PostgresSandboxConfig {
                initrd_path: initrd,
                vcpus: cpus,
                memory_mb,
                host_port: 0,
                host_pgdata: None,
                durable_sync: false,
                stream_logs: false,
                parallel_workers_per_gather,
                no_fast_memcpy,
                smp_kernel,
                ..Default::default()
            };
            let server = PostgresServer::start(cfg).await?;
            let ready = WorkerReadyMsg {
                listen_addr: server.listen_addr(),
                cold_boot_to_ready_ms: server.cold_boot_to_ready_ms(),
                pid: std::process::id(),
            };
            println!("{}", serde_json::to_string(&ready)?);
            std::io::stdout().flush()?;

            let mut server = Some(server);
            let stdin = std::io::stdin();
            let mut line = String::new();
            while stdin.read_line(&mut line)? > 0 {
                match line.trim() {
                    "SYNC" => {
                        if let Some(ref srv) = server {
                            let (steps, smp_exits) = srv.sync_telemetry().await;
                            let msg = WorkerTelemetryMsg { steps, smp_exits };
                            println!("{}", serde_json::to_string(&msg)?);
                            std::io::stdout().flush()?;
                        }
                    }
                    "SHUTDOWN" => {
                        if let Some(srv) = server.take() {
                            let rep = srv.shutdown().await?;
                            let msg = WorkerTelemetryMsg {
                                steps: rep.step_turns,
                                smp_exits: rep.smp_exits,
                            };
                            println!("{}", serde_json::to_string(&msg)?);
                            std::io::stdout().flush()?;
                        }
                        break;
                    }
                    _ => {}
                }
                line.clear();
            }
            if let Some(srv) = server.take() {
                let _ = srv.shutdown().await;
            }
        }
    }

    Ok(())
}

fn print_simple_query_messages(messages: &[SimpleQueryMessage]) {
    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut command_tags: Vec<u64> = Vec::new();
    let mut printed_any_table = false;

    let mut flush_table = |cols: &mut Vec<String>, rws: &mut Vec<Vec<String>>| {
        if cols.is_empty() && rws.is_empty() {
            return;
        }
        printed_any_table = true;
        let ncols = cols.len().max(rws.first().map_or(0, Vec::len));
        let mut widths = vec![0usize; ncols];
        for (i, c) in cols.iter().enumerate() {
            widths[i] = widths[i].max(c.len());
        }
        for r in rws.iter() {
            for (i, cell) in r.iter().enumerate() {
                if i < ncols {
                    widths[i] = widths[i].max(cell.len());
                }
            }
        }
        if !cols.is_empty() {
            let hdr: Vec<String> = cols
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{c:<width$}", width = widths[i]))
                .collect();
            println!(" {} ", hdr.join(" | "));
            let sep: Vec<String> = widths.iter().map(|&w| "-".repeat(w + 2)).collect();
            println!("{}", sep.join("+"));
        }
        for r in rws.iter() {
            let line: Vec<String> = (0..ncols)
                .map(|i| {
                    let v = r.get(i).map_or("", String::as_str);
                    format!("{v:<width$}", width = widths[i])
                })
                .collect();
            println!(" {} ", line.join(" | "));
        }
        println!(
            "({} row{})",
            rws.len(),
            if rws.len() == 1 { "" } else { "s" }
        );
        cols.clear();
        rws.clear();
    };

    for msg in messages {
        match msg {
            SimpleQueryMessage::RowDescription(desc) => {
                flush_table(&mut columns, &mut rows);
                columns = desc.iter().map(|f| f.name().to_owned()).collect();
            }
            SimpleQueryMessage::Row(row) => {
                if columns.is_empty() {
                    columns = row.columns().iter().map(|c| c.name().to_owned()).collect();
                }
                let vals = (0..row.len())
                    .map(|i| row.get(i).unwrap_or("NULL").to_owned())
                    .collect();
                rows.push(vals);
            }
            SimpleQueryMessage::CommandComplete(affected) => {
                flush_table(&mut columns, &mut rows);
                command_tags.push(*affected);
            }
            _ => {}
        }
    }
    flush_table(&mut columns, &mut rows);
    if !printed_any_table && !command_tags.is_empty() {
        for n in command_tags {
            println!("COMMAND COMPLETE ({n})");
        }
    }
}

fn print_exit_summary(step_turns: u64, smp: Option<&SmpExitTelemetry>) {
    match smp {
        Some(s) => {
            println!(
                "Telemetry: steps={} vm_exits={} host_calls={} virtq_notify={} send_ipi={} park_vcpu={} halt={} dormant_ap_epochs={}",
                step_turns,
                s.vm_exits,
                s.host_calls,
                s.virtq_notify_exits,
                s.send_ipi_exits,
                s.park_vcpu_exits,
                s.halt_exits,
                s.dormant_ap_epochs
            );
        }
        None => {
            println!("Telemetry: steps={step_turns} (1-vCPU mode)");
        }
    }
}
