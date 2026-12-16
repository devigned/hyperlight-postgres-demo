// SPDX-License-Identifier: Apache-2.0

//! Structured JSON and Markdown benchmark report generation for the
//! Hyperlight + Unikraft SMP PostgreSQL 17 suite.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::telemetry::{LatencyStats, ProcessCpuMetrics, SmpExitTelemetry};

pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// Cold-boot-to-SQL-ready benchmark row for one vCPU configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColdBootCell {
    pub vcpus: u32,
    pub iterations: usize,
    pub latency: LatencyStats,
    pub step_turns_mean: f64,
    pub process_cpu: ProcessCpuMetrics,
    pub smp_exits: Option<SmpExitTelemetry>,
}

/// Parallel analytical SQL (`Parallel Seq Scan` + `Parallel Aggregate` / `Parallel Hash Join`)
/// benchmark row for one vCPU configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParallelQueryCell {
    pub query_name: String,
    pub vcpus: u32,
    pub workers_planned: u32,
    pub workers_launched: u32,
    pub rows_scanned: u64,
    pub iterations: usize,
    pub latency: LatencyStats,
    pub rows_per_sec: f64,
    pub speedup_vs_1vcpu: f64,
    pub result_digest: String,
    pub step_turns: u64,
    pub process_cpu: ProcessCpuMetrics,
    pub smp_exits: Option<SmpExitTelemetry>,
}

/// Concurrent multi-client `pgbench`-style TCP workload row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConcurrentTpsCell {
    pub workload: String,
    pub vcpus: u32,
    pub clients: usize,
    pub total_transactions: u64,
    pub wall_ms: f64,
    pub tps: f64,
    pub speedup_vs_1vcpu: f64,
    pub tx_latency: LatencyStats,
    pub step_turns: u64,
    pub process_cpu: ProcessCpuMetrics,
    pub smp_exits: Option<SmpExitTelemetry>,
}

/// Complete multi-vCPU PostgreSQL 17 benchmark report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostgresBenchReport {
    pub schema_version: u32,
    pub generated_unix_s: u64,
    pub host_os: String,
    pub host_arch: String,
    pub kernel_release: String,
    pub cpu_model: String,
    pub pg_version: String,
    pub initrd_bytes: u64,
    pub initrd_sha256: String,
    pub memory_mb: usize,
    pub vcpus_tested: Vec<u32>,
    pub cold_boot: Vec<ColdBootCell>,
    pub parallel_queries: Vec<ParallelQueryCell>,
    pub concurrent_tps: Vec<ConcurrentTpsCell>,
}

impl PostgresBenchReport {
    /// Populate `speedup_vs_1vcpu` across parallel query and concurrent TPS tables.
    pub fn compute_scaling(&mut self) {
        let pq_names: Vec<String> = self
            .parallel_queries
            .iter()
            .map(|c| c.query_name.clone())
            .collect();
        for name in pq_names {
            let base_p50 = self
                .parallel_queries
                .iter()
                .find(|c| c.query_name == name && c.vcpus == 1)
                .map(|c| c.latency.p50_ms)
                .or_else(|| {
                    self.parallel_queries
                        .iter()
                        .find(|c| c.query_name == name)
                        .map(|c| c.latency.p50_ms)
                })
                .unwrap_or(0.0);
            for cell in self
                .parallel_queries
                .iter_mut()
                .filter(|c| c.query_name == name)
            {
                cell.speedup_vs_1vcpu = if cell.latency.p50_ms > 0.0 && base_p50 > 0.0 {
                    base_p50 / cell.latency.p50_ms
                } else {
                    1.0
                };
            }
        }

        let wl_names: Vec<String> = self
            .concurrent_tps
            .iter()
            .map(|c| c.workload.clone())
            .collect();
        for wl in wl_names {
            let base_tps = self
                .concurrent_tps
                .iter()
                .find(|c| c.workload == wl && c.vcpus == 1)
                .map(|c| c.tps)
                .or_else(|| {
                    self.concurrent_tps
                        .iter()
                        .find(|c| c.workload == wl)
                        .map(|c| c.tps)
                })
                .unwrap_or(0.0);
            for cell in self.concurrent_tps.iter_mut().filter(|c| c.workload == wl) {
                cell.speedup_vs_1vcpu = if base_tps > 0.0 {
                    cell.tps / base_tps
                } else {
                    1.0
                };
            }
        }
    }

    /// Render the report in concise Markdown tables.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        writeln!(
            out,
            "# PostgreSQL 17 on Hyperlight SMP — Benchmark Report\n"
        )
        .unwrap();
        writeln!(out, "## Testbed\n").unwrap();
        writeln!(
            out,
            "- **Host:** `{}` / `{}` (`{}`)",
            self.host_os, self.host_arch, self.kernel_release
        )
        .unwrap();
        writeln!(out, "- **Processor:** `{}`", self.cpu_model).unwrap();
        writeln!(out, "- **Database:** `{}`", self.pg_version).unwrap();
        writeln!(
            out,
            "- **Initrd:** `{}` bytes (SHA-256 `{}`)",
            self.initrd_bytes, self.initrd_sha256
        )
        .unwrap();
        writeln!(out, "- **Guest Memory:** `{}` MiB\n", self.memory_mb).unwrap();

        writeln!(out, "## 1. Cold-Boot-to-SQL-Ready Latency (`SELECT 1`)\n").unwrap();
        writeln!(
            out,
            "| vCPUs | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Host Steps | Total CPU (ms) | Max RSS (KiB) |"
        )
        .unwrap();
        writeln!(out, "|---:|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
        for c in &self.cold_boot {
            writeln!(
                out,
                "| {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1} | {:.2} | {} |",
                c.vcpus,
                c.iterations,
                c.latency.min_ms,
                c.latency.p50_ms,
                c.latency.p95_ms,
                c.latency.mean_ms,
                c.step_turns_mean,
                c.process_cpu.total_cpu_ms,
                c.process_cpu.max_rss_kb,
            )
            .unwrap();
        }
        writeln!(out).unwrap();

        writeln!(
            out,
            "## 2. Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`)\n"
        )
        .unwrap();
        writeln!(
            out,
            "| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | CPU % Wall | Digest |"
        )
        .unwrap();
        writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---|").unwrap();
        for q in &self.parallel_queries {
            writeln!(
                out,
                "| `{}` | {} | {}/{} | {:.2} | {:.2} | {:.2} | {:.0} | {:.2}x | {:.1}% | `{}` |",
                q.query_name,
                q.vcpus,
                q.workers_planned,
                q.workers_launched,
                q.latency.min_ms,
                q.latency.p50_ms,
                q.latency.p95_ms,
                q.rows_per_sec,
                q.speedup_vs_1vcpu,
                q.process_cpu.cpu_pct_of_wall,
                q.result_digest,
            )
            .unwrap();
        }
        writeln!(out).unwrap();

        writeln!(
            out,
            "## 3. Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)\n"
        )
        .unwrap();
        writeln!(
            out,
            "| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | CPU % Wall |"
        )
        .unwrap();
        writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
        for t in &self.concurrent_tps {
            writeln!(
                out,
                "| `{}` | {} | {} | {} | {:.1} | {:.2}x | {:.3} | {:.3} | {:.1}% |",
                t.workload,
                t.vcpus,
                t.clients,
                t.total_transactions,
                t.tps,
                t.speedup_vs_1vcpu,
                t.tx_latency.p50_ms,
                t.tx_latency.p95_ms,
                t.process_cpu.cpu_pct_of_wall,
            )
            .unwrap();
        }
        writeln!(out).unwrap();

        writeln!(out, "## 4. Hyperlight SMP VM-Exit Breakdown\n").unwrap();
        writeln!(
            out,
            "| Phase | vCPUs | VM Exits | Host Calls | VirtqNotify | Halt | SendIpi | ParkVcpu | Kick EINTR | Signal SGIs | Coalesced IPIs | Dormant AP Epochs |"
        )
        .unwrap();
        writeln!(
            out,
            "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
        )
        .unwrap();
        for c in &self.cold_boot {
            if let Some(ref s) = c.smp_exits {
                write_smp_row(&mut out, "cold-boot", c.vcpus, s);
            }
        }
        for q in &self.parallel_queries {
            if let Some(ref s) = q.smp_exits {
                write_smp_row(&mut out, &q.query_name, q.vcpus, s);
            }
        }
        for t in &self.concurrent_tps {
            if let Some(ref s) = t.smp_exits {
                write_smp_row(&mut out, &t.workload, t.vcpus, s);
            }
        }

        out
    }
}

fn write_smp_row(out: &mut String, label: &str, vcpus: u32, s: &SmpExitTelemetry) {
    writeln!(
        out,
        "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
        label,
        vcpus,
        s.vm_exits,
        s.host_calls,
        s.virtq_notify_exits,
        s.halt_exits,
        s.send_ipi_exits,
        s.park_vcpu_exits,
        s.kick_eintr_exits,
        s.signal_msis,
        s.coalesced_ipis,
        s.dormant_ap_epochs,
    )
    .unwrap();
}
