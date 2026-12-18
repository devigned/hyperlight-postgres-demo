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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_cpu: Option<ProcessCpuMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cpu: Option<ProcessCpuMetrics>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_cpu: Option<ProcessCpuMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cpu: Option<ProcessCpuMetrics>,
    pub smp_exits: Option<SmpExitTelemetry>,
}

/// Native host PostgreSQL 17 benchmark results collected with identical GUCs,
/// schemas, SQL queries, and `tokio-postgres` TCP concurrency.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeBenchReport {
    pub pg_version: String,
    pub postgres_binary: String,
    pub cold_boot: Vec<ColdBootCell>,
    pub parallel_queries: Vec<ParallelQueryCell>,
    pub concurrent_tps: Vec<ConcurrentTpsCell>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_comparison: Option<NativeBenchReport>,
}

fn compute_suite_scaling(
    parallel_queries: &mut [ParallelQueryCell],
    concurrent_tps: &mut [ConcurrentTpsCell],
) {
    let pq_names: Vec<String> = parallel_queries
        .iter()
        .map(|c| c.query_name.clone())
        .collect();
    for name in pq_names {
        let base_p50 = parallel_queries
            .iter()
            .find(|c| c.query_name == name && c.vcpus == 1)
            .map(|c| c.latency.p50_ms)
            .or_else(|| {
                parallel_queries
                    .iter()
                    .find(|c| c.query_name == name)
                    .map(|c| c.latency.p50_ms)
            })
            .unwrap_or(0.0);
        for cell in parallel_queries.iter_mut().filter(|c| c.query_name == name) {
            cell.speedup_vs_1vcpu = if cell.latency.p50_ms > 0.0 && base_p50 > 0.0 {
                base_p50 / cell.latency.p50_ms
            } else {
                1.0
            };
        }
    }

    let wl_names: Vec<String> = concurrent_tps.iter().map(|c| c.workload.clone()).collect();
    for wl in wl_names {
        let base_tps = concurrent_tps
            .iter()
            .find(|c| c.workload == wl && c.vcpus == 1)
            .map(|c| c.tps)
            .or_else(|| {
                concurrent_tps
                    .iter()
                    .find(|c| c.workload == wl)
                    .map(|c| c.tps)
            })
            .unwrap_or(0.0);
        for cell in concurrent_tps.iter_mut().filter(|c| c.workload == wl) {
            cell.speedup_vs_1vcpu = if base_tps > 0.0 {
                cell.tps / base_tps
            } else {
                1.0
            };
        }
    }
}

impl PostgresBenchReport {
    /// Populate `speedup_vs_1vcpu` across parallel query and concurrent TPS tables.
    pub fn compute_scaling(&mut self) {
        compute_suite_scaling(&mut self.parallel_queries, &mut self.concurrent_tps);
        if let Some(ref mut nat) = self.native_comparison {
            compute_suite_scaling(&mut nat.parallel_queries, &mut nat.concurrent_tps);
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

        let has_hl_rows = !self.cold_boot.is_empty()
            || !self.parallel_queries.is_empty()
            || !self.concurrent_tps.is_empty();
        if has_hl_rows {
            if !self.cold_boot.is_empty() {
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
            }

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
        }

        if let Some(ref nat) = self.native_comparison {
            writeln!(out).unwrap();
            render_native_and_comparison(&mut out, self, nat);
        }

        out
    }
}

fn render_native_and_comparison(
    out: &mut String,
    hl: &PostgresBenchReport,
    nat: &NativeBenchReport,
) {
    writeln!(
        out,
        "## 5. Native Host PostgreSQL 17 Baseline (`{}`)\n",
        nat.pg_version
    )
    .unwrap();
    writeln!(out, "### 5.1 Native Cold-Boot-to-SQL-Ready (`SELECT 1`)\n").unwrap();
    writeln!(
        out,
        "| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |"
    )
    .unwrap();
    writeln!(out, "|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
    for c in &nat.cold_boot {
        writeln!(
            out,
            "| {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {} |",
            c.vcpus,
            c.iterations,
            c.latency.min_ms,
            c.latency.p50_ms,
            c.latency.p95_ms,
            c.latency.mean_ms,
            c.process_cpu.total_cpu_ms,
            c.process_cpu.max_rss_kb,
        )
        .unwrap();
    }
    writeln!(out).unwrap();

    writeln!(
        out,
        "### 5.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | CPU % Wall | Digest |"
    )
    .unwrap();
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---|").unwrap();
    for q in &nat.parallel_queries {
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
        "### 5.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | CPU % Wall |"
    )
    .unwrap();
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
    for t in &nat.concurrent_tps {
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

    if hl.cold_boot.is_empty() && hl.parallel_queries.is_empty() && hl.concurrent_tps.is_empty() {
        return;
    }

    writeln!(
        out,
        "\n## 6. Side-by-Side Hyperlight SMP vs. Native Comparison\n"
    )
    .unwrap();
    writeln!(out, "### 6.1 Cold-Boot-to-SQL-Ready Overhead\n").unwrap();
    writeln!(
        out,
        "| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native |"
    )
    .unwrap();
    writeln!(out, "|---:|---:|---:|---:|---:|").unwrap();
    for hc in &hl.cold_boot {
        if let Some(nc) = nat.cold_boot.iter().find(|n| n.vcpus == hc.vcpus) {
            let ratio = if nc.latency.p50_ms > 0.0 {
                hc.latency.p50_ms / nc.latency.p50_ms
            } else {
                0.0
            };
            writeln!(
                out,
                "| {} | {:.2} | {:.2} | {:+.2} | {:.2}x |",
                hc.vcpus,
                hc.latency.p50_ms,
                nc.latency.p50_ms,
                hc.latency.p50_ms - nc.latency.p50_ms,
                ratio,
            )
            .unwrap();
        }
    }
    writeln!(out).unwrap();

    writeln!(
        out,
        "### 6.2 Parallel Analytical SQL: Hyperlight vs. Native\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Query | vCPUs / `N` | Workers | HL p50 (ms) | Native p50 (ms) | HL / Native | HL Rows/s | Native Rows/s | % of Native | Digest Parity |"
    )
    .unwrap();
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---|").unwrap();
    for hq in &hl.parallel_queries {
        if let Some(nq) = nat
            .parallel_queries
            .iter()
            .find(|n| n.query_name == hq.query_name && n.vcpus == hq.vcpus)
        {
            let lat_ratio = if nq.latency.p50_ms > 0.0 {
                hq.latency.p50_ms / nq.latency.p50_ms
            } else {
                0.0
            };
            let pct_native = if nq.rows_per_sec > 0.0 {
                (hq.rows_per_sec / nq.rows_per_sec) * 100.0
            } else {
                0.0
            };
            let parity = if hq.result_digest == nq.result_digest {
                "exact"
            } else {
                "MISMATCH"
            };
            writeln!(
                out,
                "| `{}` | {} | {} | {:.2} | {:.2} | {:.2}x | {:.0} | {:.0} | {:.1}% | `{}` |",
                hq.query_name,
                hq.vcpus,
                hq.workers_launched,
                hq.latency.p50_ms,
                nq.latency.p50_ms,
                lat_ratio,
                hq.rows_per_sec,
                nq.rows_per_sec,
                pct_native,
                parity,
            )
            .unwrap();
        }
    }
    writeln!(out).unwrap();

    writeln!(
        out,
        "### 6.3 Concurrent Multi-Client TCP: Hyperlight vs. Native\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native |"
    )
    .unwrap();
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
    for ht in &hl.concurrent_tps {
        if let Some(nt) = nat
            .concurrent_tps
            .iter()
            .find(|n| n.workload == ht.workload && n.vcpus == ht.vcpus)
        {
            let pct_native = if nt.tps > 0.0 {
                (ht.tps / nt.tps) * 100.0
            } else {
                0.0
            };
            let lat_ratio = if nt.tx_latency.p50_ms > 0.0 {
                ht.tx_latency.p50_ms / nt.tx_latency.p50_ms
            } else {
                0.0
            };
            writeln!(
                out,
                "| `{}` | {} | {} | {:.1} | {:.1} | {:.1}% | {:.3} | {:.3} | {:.2}x |",
                ht.workload,
                ht.vcpus,
                ht.clients,
                ht.tps,
                nt.tps,
                pct_native,
                ht.tx_latency.p50_ms,
                nt.tx_latency.p50_ms,
                lat_ratio,
            )
            .unwrap();
        }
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
