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

/// Compute throughput in rows/s directly from median (`p50`) query latency so
/// throughput and `% of Native` agree with `HL p50 / Native p50` even when a
/// single iteration experiences a scheduler spike.
pub fn median_rows_per_sec(rows_scanned: u64, p50_ms: f64) -> f64 {
    if p50_ms > 0.0 {
        (rows_scanned as f64) / (p50_ms / 1_000.0)
    } else {
        0.0
    }
}

/// Format server CPU utilization (`server_cpu` when isolated process-tree
/// accounting is available, falling back to `process_cpu` for in-process runs).
/// On `< 100 ms` micro-bursts where `10 ms` Linux `/proc/<pid>/stat` jiffies
/// either underflow to `0` or quantize coarsely, return `"n/a (<100ms)"`.
pub fn format_server_cpu_pct(
    wall_ms: f64,
    server_cpu: Option<&ProcessCpuMetrics>,
    fallback_process_cpu: &ProcessCpuMetrics,
) -> String {
    if let Some(srv) = server_cpu {
        if wall_ms < 100.0 {
            "n/a (<100ms)".to_owned()
        } else {
            format!("{:.1}%", srv.cpu_pct_of_wall)
        }
    } else {
        format!("{:.1}%", fallback_process_cpu.cpu_pct_of_wall)
    }
}

/// Format `TPS / Core` (`tps / (srv_cpu.cpu_pct_of_wall / 100.0)`), returning
/// `"n/a (<100ms)"` on `< 100 ms` micro-bursts (where `10 ms` Linux `/proc`
/// jiffy quantization makes per-core rates noisy) or `"n/a"` when isolated
/// server CPU accounting is unavailable.
pub fn format_tps_per_core(
    tps: f64,
    wall_ms: f64,
    server_cpu: Option<&ProcessCpuMetrics>,
) -> String {
    let Some(srv) = server_cpu else {
        return "n/a".to_owned();
    };
    if wall_ms < 100.0 {
        return "n/a (<100ms)".to_owned();
    }
    let cores = srv.cpu_pct_of_wall / 100.0;
    if cores <= 0.0 {
        return "n/a".to_owned();
    }
    format!("{:.0}", tps / cores)
}

fn compute_suite_scaling(
    parallel_queries: &mut [ParallelQueryCell],
    concurrent_tps: &mut [ConcurrentTpsCell],
) {
    for cell in parallel_queries.iter_mut() {
        if cell.latency.p50_ms > 0.0 {
            cell.rows_per_sec = median_rows_per_sec(cell.rows_scanned, cell.latency.p50_ms);
        }
    }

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

            let hl_pq_cpu_col = if self.parallel_queries.iter().any(|q| q.server_cpu.is_some()) {
                "Server CPU %"
            } else {
                "CPU % Wall"
            };
            writeln!(
                out,
                "## 2. Parallel Analytical SQL Scaling (`Gather` + `Parallel Seq Scan`)\n"
            )
            .unwrap();
            writeln!(
                out,
                "| Query | vCPUs | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs 1v | {hl_pq_cpu_col} | Digest |"
            )
            .unwrap();
            writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---|").unwrap();
            for q in &self.parallel_queries {
                let wall_est_ms = q.latency.mean_ms * (q.iterations.max(1) as f64);
                let cpu_str =
                    format_server_cpu_pct(wall_est_ms, q.server_cpu.as_ref(), &q.process_cpu);
                writeln!(
                    out,
                    "| `{}` | {} | {}/{} | {:.2} | {:.2} | {:.2} | {:.0} | {:.2}x | {} | `{}` |",
                    q.query_name,
                    q.vcpus,
                    q.workers_planned,
                    q.workers_launched,
                    q.latency.min_ms,
                    q.latency.p50_ms,
                    q.latency.p95_ms,
                    q.rows_per_sec,
                    q.speedup_vs_1vcpu,
                    cpu_str,
                    q.result_digest,
                )
                .unwrap();
            }
            writeln!(out).unwrap();

            let hl_ct_cpu_col = if self.concurrent_tps.iter().any(|t| t.server_cpu.is_some()) {
                "Server CPU %"
            } else {
                "CPU % Wall"
            };
            writeln!(
                out,
                "## 3. Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)\n"
            )
            .unwrap();
            writeln!(
                out,
                "| Workload | vCPUs | Clients | Txns | TPS | Speedup vs 1v | p50 (ms) | p95 (ms) | {hl_ct_cpu_col} |"
            )
            .unwrap();
            writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
            for t in &self.concurrent_tps {
                let cpu_str =
                    format_server_cpu_pct(t.wall_ms, t.server_cpu.as_ref(), &t.process_cpu);
                writeln!(
                    out,
                    "| `{}` | {} | {} | {} | {:.1} | {:.2}x | {:.3} | {:.3} | {} |",
                    t.workload,
                    t.vcpus,
                    t.clients,
                    t.total_transactions,
                    t.tps,
                    t.speedup_vs_1vcpu,
                    t.tx_latency.p50_ms,
                    t.tx_latency.p95_ms,
                    cpu_str,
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
    let show_nat_boot_rss = nat.cold_boot.iter().any(|c| c.process_cpu.max_rss_kb > 0);
    if show_nat_boot_rss {
        writeln!(
            out,
            "| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |"
        )
        .unwrap();
        writeln!(out, "|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
    } else {
        writeln!(
            out,
            "| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) |"
        )
        .unwrap();
        writeln!(out, "|---:|---:|---:|---:|---:|---:|---:|").unwrap();
    }
    for c in &nat.cold_boot {
        if show_nat_boot_rss {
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
        } else {
            writeln!(
                out,
                "| {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} |",
                c.vcpus,
                c.iterations,
                c.latency.min_ms,
                c.latency.p50_ms,
                c.latency.p95_ms,
                c.latency.mean_ms,
                c.process_cpu.total_cpu_ms,
            )
            .unwrap();
        }
    }
    writeln!(out).unwrap();

    let nat_pq_cpu_col = if nat.parallel_queries.iter().any(|q| q.server_cpu.is_some()) {
        "Server CPU %"
    } else {
        "CPU % Wall"
    };
    writeln!(
        out,
        "### 5.2 Native Parallel Analytical SQL (`Gather` + `Parallel Seq Scan`)\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Query | Parallel Degree (`N`) | Workers (Plan/Launch) | min (ms) | p50 (ms) | p95 (ms) | Rows/s | Speedup vs N=1 | {nat_pq_cpu_col} | Digest |"
    )
    .unwrap();
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---|").unwrap();
    for q in &nat.parallel_queries {
        let wall_est_ms = q.latency.mean_ms * (q.iterations.max(1) as f64);
        let cpu_str = format_server_cpu_pct(wall_est_ms, q.server_cpu.as_ref(), &q.process_cpu);
        writeln!(
            out,
            "| `{}` | {} | {}/{} | {:.2} | {:.2} | {:.2} | {:.0} | {:.2}x | {} | `{}` |",
            q.query_name,
            q.vcpus,
            q.workers_planned,
            q.workers_launched,
            q.latency.min_ms,
            q.latency.p50_ms,
            q.latency.p95_ms,
            q.rows_per_sec,
            q.speedup_vs_1vcpu,
            cpu_str,
            q.result_digest,
        )
        .unwrap();
    }
    writeln!(out).unwrap();

    let nat_ct_cpu_col = if nat.concurrent_tps.iter().any(|t| t.server_cpu.is_some()) {
        "Server CPU %"
    } else {
        "CPU % Wall"
    };
    writeln!(
        out,
        "### 5.3 Native Concurrent Multi-Client Throughput (`tokio-postgres` over TCP)\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Workload | Parallel Degree (`N`) | Clients | Txns | TPS | Speedup vs N=1 | p50 (ms) | p95 (ms) | {nat_ct_cpu_col} |"
    )
    .unwrap();
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---:|").unwrap();
    for t in &nat.concurrent_tps {
        let cpu_str = format_server_cpu_pct(t.wall_ms, t.server_cpu.as_ref(), &t.process_cpu);
        writeln!(
            out,
            "| `{}` | {} | {} | {} | {:.1} | {:.2}x | {:.3} | {:.3} | {} |",
            t.workload,
            t.vcpus,
            t.clients,
            t.total_transactions,
            t.tps,
            t.speedup_vs_1vcpu,
            t.tx_latency.p50_ms,
            t.tx_latency.p95_ms,
            cpu_str,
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
    writeln!(out, "### 6.1 Cold-Boot-to-SQL-Ready & Sandbox RSS\n").unwrap();
    writeln!(
        out,
        "| vCPUs / Degree (`N`) | HL p50 (ms) | Native p50 (ms) | Delta (ms) | HL / Native | HL Cold RSS (MiB) |"
    )
    .unwrap();
    writeln!(out, "|---:|---:|---:|---:|---:|---:|").unwrap();
    for hc in &hl.cold_boot {
        if let Some(nc) = nat.cold_boot.iter().find(|n| n.vcpus == hc.vcpus) {
            let ratio = if nc.latency.p50_ms > 0.0 {
                hc.latency.p50_ms / nc.latency.p50_ms
            } else {
                0.0
            };
            let hl_mib = (hc.process_cpu.max_rss_kb as f64) / 1024.0;
            writeln!(
                out,
                "| {} | {:.2} | {:.2} | {:+.2} | {:.2}x | {:.1} |",
                hc.vcpus,
                hc.latency.p50_ms,
                nc.latency.p50_ms,
                hc.latency.p50_ms - nc.latency.p50_ms,
                ratio,
                hl_mib,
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
            let pct_native = if hq.latency.p50_ms > 0.0 && nq.latency.p50_ms > 0.0 {
                (nq.latency.p50_ms / hq.latency.p50_ms) * 100.0
            } else {
                0.0
            };
            let hl_rps = median_rows_per_sec(hq.rows_scanned, hq.latency.p50_ms);
            let nat_rps = median_rows_per_sec(nq.rows_scanned, nq.latency.p50_ms);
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
                hl_rps,
                nat_rps,
                pct_native,
                parity,
            )
            .unwrap();
        }
    }
    writeln!(out).unwrap();

    let hl_cmp_cpu_col = if hl.concurrent_tps.iter().any(|t| t.server_cpu.is_some()) {
        "HL Server CPU %"
    } else {
        "HL Total CPU %"
    };
    writeln!(
        out,
        "### 6.3 Concurrent Multi-Client TCP: Hyperlight vs. Native\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Workload | vCPUs / `N` | Clients | HL TPS | Native TPS | % of Native | HL p50 (ms) | Native p50 (ms) | HL / Native | {hl_cmp_cpu_col} | Native Server CPU % | HL TPS / Core | Native TPS / Core |"
    )
    .unwrap();
    writeln!(
        out,
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
    )
    .unwrap();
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
            let hl_srv = format_server_cpu_pct(ht.wall_ms, ht.server_cpu.as_ref(), &ht.process_cpu);
            let nt_srv = format_server_cpu_pct(nt.wall_ms, nt.server_cpu.as_ref(), &nt.process_cpu);
            let hl_tpc = format_tps_per_core(ht.tps, ht.wall_ms, ht.server_cpu.as_ref());
            let nt_tpc = format_tps_per_core(nt.tps, nt.wall_ms, nt.server_cpu.as_ref());
            writeln!(
                out,
                "| `{}` | {} | {} | {:.1} | {:.1} | {:.1}% | {:.3} | {:.3} | {:.2}x | {} | {} | {} | {} |",
                ht.workload,
                ht.vcpus,
                ht.clients,
                ht.tps,
                nt.tps,
                pct_native,
                ht.tx_latency.p50_ms,
                nt.tx_latency.p50_ms,
                lat_ratio,
                hl_srv,
                nt_srv,
                hl_tpc,
                nt_tpc,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_rows_per_sec_matches_p50_native_percentage_despite_outlier_spike() {
        // Reproduces the exact failure mode where HL p50 = 106.59 ms and Native
        // p50 = 106.16 ms (`1.00x`), while one Native outlier pushed mean batch
        // wall time higher.
        let mut report = PostgresBenchReport {
            schema_version: REPORT_SCHEMA_VERSION,
            generated_unix_s: 0,
            host_os: "linux".to_owned(),
            host_arch: "x86_64".to_owned(),
            kernel_release: "Linux 7.0".to_owned(),
            cpu_model: "Xeon".to_owned(),
            pg_version: "PostgreSQL 17.4".to_owned(),
            initrd_bytes: 1,
            initrd_sha256: "00".repeat(32),
            memory_mb: 768,
            vcpus_tested: vec![4],
            cold_boot: Vec::new(),
            parallel_queries: vec![ParallelQueryCell {
                query_name: "parallel-hash-join".to_owned(),
                vcpus: 4,
                workers_planned: 3,
                workers_launched: 3,
                rows_scanned: 600_000,
                iterations: 5,
                latency: LatencyStats {
                    samples: 5,
                    min_ms: 105.0,
                    p50_ms: 106.59,
                    p95_ms: 110.0,
                    p99_ms: 110.0,
                    max_ms: 110.0,
                    mean_ms: 107.0,
                },
                rows_per_sec: 1.0, // stale pre-recompute value
                speedup_vs_1vcpu: 1.0,
                result_digest: "0x84f6dce2a1f6dd6c".to_owned(),
                step_turns: 9,
                process_cpu: ProcessCpuMetrics::default(),
                server_cpu: None,
                client_cpu: None,
                smp_exits: None,
            }],
            concurrent_tps: Vec::new(),
            native_comparison: Some(NativeBenchReport {
                pg_version: "PostgreSQL 17.4 (native)".to_owned(),
                postgres_binary: "postgres".to_owned(),
                cold_boot: Vec::new(),
                parallel_queries: vec![ParallelQueryCell {
                    query_name: "parallel-hash-join".to_owned(),
                    vcpus: 4,
                    workers_planned: 3,
                    workers_launched: 3,
                    rows_scanned: 600_000,
                    iterations: 5,
                    latency: LatencyStats {
                        samples: 5,
                        min_ms: 105.0,
                        p50_ms: 106.16,
                        p95_ms: 165.0,
                        p99_ms: 165.0,
                        max_ms: 165.0,
                        mean_ms: 118.4,
                    },
                    rows_per_sec: 1.0,
                    speedup_vs_1vcpu: 1.0,
                    result_digest: "0x84f6dce2a1f6dd6c".to_owned(),
                    step_turns: 0,
                    process_cpu: ProcessCpuMetrics::default(),
                    server_cpu: None,
                    client_cpu: None,
                    smp_exits: None,
                }],
                concurrent_tps: Vec::new(),
            }),
        };

        report.compute_scaling();
        let md = report.render_markdown();
        // 106.16 / 106.59 * 100 = 99.6% (never >100% when HL p50 > Native p50).
        assert!(
            md.contains("| `parallel-hash-join` | 4 | 3 | 106.59 | 106.16 | 1.00x | 5629046 | 5651846 | 99.6% | `exact` |"),
            "unexpected markdown:\n{md}"
        );
    }

    #[test]
    fn server_cpu_and_tps_per_core_guard_short_burst_proc_underflow() {
        let fallback = ProcessCpuMetrics {
            user_cpu_ms: 5.0,
            sys_cpu_ms: 2.0,
            total_cpu_ms: 7.0,
            cpu_pct_of_wall: 70.0,
            cpu_pct_per_vcpu: 17.5,
            max_rss_kb: 250_000,
        };
        let zero_srv = ProcessCpuMetrics {
            total_cpu_ms: 0.0,
            cpu_pct_of_wall: 0.0,
            ..ProcessCpuMetrics::default()
        };
        assert_eq!(
            format_server_cpu_pct(14.7, Some(&zero_srv), &fallback),
            "n/a (<100ms)"
        );
        assert_eq!(
            format_tps_per_core(21_792.9, 14.7, Some(&zero_srv)),
            "n/a (<100ms)"
        );

        // Non-zero jiffy-quantized `< 100 ms` burst (e.g. 5 x 10 ms ticks over 45.5 ms = 109.9%)
        // must also emit `n/a (<100ms)` rather than a quantized percentage.
        let quantized_srv = ProcessCpuMetrics {
            user_cpu_ms: 40.0,
            sys_cpu_ms: 10.0,
            total_cpu_ms: 50.0,
            cpu_pct_of_wall: 109.9,
            cpu_pct_per_vcpu: 109.9,
            max_rss_kb: 320_000,
        };
        assert_eq!(
            format_server_cpu_pct(45.5, Some(&quantized_srv), &fallback),
            "n/a (<100ms)"
        );
        assert_eq!(
            format_tps_per_core(7_034.7, 45.5, Some(&quantized_srv)),
            "n/a (<100ms)"
        );

        let steady_srv = ProcessCpuMetrics {
            user_cpu_ms: 11_700.0,
            sys_cpu_ms: 2_691.0,
            total_cpu_ms: 14_391.0,
            cpu_pct_of_wall: 479.4,
            cpu_pct_per_vcpu: 119.85,
            max_rss_kb: 326_440,
        };
        assert_eq!(
            format_server_cpu_pct(3_001.8, Some(&steady_srv), &fallback),
            "479.4%"
        );
        assert_eq!(
            format_tps_per_core(24_103.2, 3_001.8, Some(&steady_srv)),
            "5028"
        );
    }

    #[test]
    fn committed_result_jsons_have_p50_consistent_rows_per_sec_and_clean_markdown() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("benchmarks/results");
        for file in ["macos-hvf.json", "linux-kvm.json", "linux-mshv.json"] {
            let raw = std::fs::read_to_string(root.join(file)).expect("read canonical result JSON");
            let report: PostgresBenchReport =
                serde_json::from_str(&raw).expect("parse canonical result JSON");
            for q in &report.parallel_queries {
                let want = median_rows_per_sec(q.rows_scanned, q.latency.p50_ms);
                assert!(
                    (q.rows_per_sec - want).abs() < 1e-6,
                    "{file} {} v={}: got {}, want {want}",
                    q.query_name,
                    q.vcpus,
                    q.rows_per_sec
                );
            }
            if let Some(ref nat) = report.native_comparison {
                for c in &nat.cold_boot {
                    assert_eq!(
                        c.process_cpu.max_rss_kb, 0,
                        "{file} native cold_boot v={} should not carry stale RUSAGE_CHILDREN RSS",
                        c.vcpus
                    );
                }
                for q in &nat.parallel_queries {
                    let want = median_rows_per_sec(q.rows_scanned, q.latency.p50_ms);
                    assert!(
                        (q.rows_per_sec - want).abs() < 1e-6,
                        "{file} native {} v={}: got {}, want {want}",
                        q.query_name,
                        q.vcpus,
                        q.rows_per_sec
                    );
                }
            }
            let md = report.render_markdown();
            assert!(
                !md.contains("| Parallel Degree (`N`) | Iters | min (ms) | p50 (ms) | p95 (ms) | mean (ms) | Total CPU (ms) | Max RSS (KiB) |"),
                "{file} should omit Native cold-boot Max RSS column when max_rss_kb == 0"
            );
            assert!(
                md.contains("n/a (<100ms)"),
                "{file} should guard <100ms micro-burst server CPU percentages"
            );
        }
    }

    #[test]
    fn markdown_reports_and_readme_match_canonical_jsons_with_rust_f64_formatting() {
        fn parse_tables(md: &str) -> Vec<Vec<Vec<String>>> {
            let mut tables = Vec::new();
            let mut cur: Vec<Vec<String>> = Vec::new();
            for ln in md.lines() {
                if ln.starts_with('|') {
                    let cols = ln
                        .trim_matches('|')
                        .split('|')
                        .map(|c| c.trim().to_owned())
                        .collect::<Vec<_>>();
                    cur.push(cols);
                } else if !cur.is_empty() {
                    if cur.len() >= 3 {
                        tables.push(cur[2..].to_vec());
                    }
                    cur.clear();
                }
            }
            if cur.len() >= 3 {
                tables.push(cur[2..].to_vec());
            }
            tables
        }

        fn check_platform(
            d: &PostgresBenchReport,
            startup: &[Vec<String>],
            anal: &[Vec<String>],
            sel: &[Vec<String>],
            steady: &[Vec<String>],
            exits: &[Vec<String>],
        ) {
            let nat = d.native_comparison.as_ref().unwrap();
            let guest_mb = d.memory_mb as f64;
            assert_eq!(startup.len(), d.cold_boot.len());
            for (row, hc) in startup.iter().zip(&d.cold_boot) {
                let nc = nat.cold_boot.iter().find(|c| c.vcpus == hc.vcpus).unwrap();
                let st = d
                    .concurrent_tps
                    .iter()
                    .find(|t| t.workload == "pgbench-tpcb-steady" && t.vcpus == hc.vcpus)
                    .unwrap();
                let cold_mib = (hc.process_cpu.max_rss_kb as f64) / 1024.0;
                let act_mib = (st.server_cpu.as_ref().unwrap().max_rss_kb as f64) / 1024.0;
                assert_eq!(row[0], hc.vcpus.to_string());
                assert_eq!(row[1], format!("{:.2}", hc.latency.p50_ms));
                assert_eq!(row[2], format!("{:.2}", hc.latency.p95_ms));
                assert_eq!(row[3], format!("{:.2}", nc.latency.p50_ms));
                assert_eq!(row[4], format!("{:.2}", nc.latency.p95_ms));
                assert_eq!(
                    row[5],
                    format!("{:+.2}", hc.latency.p50_ms - nc.latency.p50_ms)
                );
                assert_eq!(
                    row[6],
                    format!("{:.2}x", hc.latency.p50_ms / nc.latency.p50_ms)
                );
                assert_eq!(row[7], format!("{:.1}", cold_mib));
                assert_eq!(row[8], format!("{:.1}", act_mib));
                assert_eq!(
                    row[9],
                    format!(
                        "{:.1}% -> {:.1}%",
                        100.0 * cold_mib / guest_mb,
                        100.0 * act_mib / guest_mb
                    )
                );
            }

            assert_eq!(anal.len(), d.parallel_queries.len());
            for (row, hq) in anal.iter().zip(&d.parallel_queries) {
                let nq = nat
                    .parallel_queries
                    .iter()
                    .find(|q| q.query_name == hq.query_name && q.vcpus == hq.vcpus)
                    .unwrap();
                assert_eq!(row[0], format!("`{}`", hq.query_name));
                assert_eq!(row[1], hq.vcpus.to_string());
                assert_eq!(row[2], hq.workers_launched.to_string());
                assert_eq!(row[3], format!("{:.2}", hq.latency.p50_ms));
                assert_eq!(row[4], format!("{:.2}", nq.latency.p50_ms));
                assert_eq!(row[5], format!("{:.0}", hq.rows_per_sec));
                assert_eq!(row[6], format!("{:.0}", nq.rows_per_sec));
                assert_eq!(
                    row[7],
                    format!("{:.1}%", (nq.latency.p50_ms / hq.latency.p50_ms) * 100.0)
                );
                assert_eq!(row[8], format!("{:.2}x", hq.speedup_vs_1vcpu));
                assert_eq!(row[9], "`exact`");
            }

            let sels: Vec<_> = d
                .concurrent_tps
                .iter()
                .filter(|t| t.workload == "pgbench-select")
                .collect();
            assert_eq!(sel.len(), sels.len());
            for (row, ht) in sel.iter().zip(sels) {
                let nt = nat
                    .concurrent_tps
                    .iter()
                    .find(|t| t.workload == "pgbench-select" && t.vcpus == ht.vcpus)
                    .unwrap();
                assert_eq!(row[0], ht.vcpus.to_string());
                assert_eq!(row[1], ht.clients.to_string());
                assert_eq!(row[2], ht.total_transactions.to_string());
                assert_eq!(row[3], format!("{:.1}", ht.tps));
                assert_eq!(row[4], format!("{:.1}", nt.tps));
                assert_eq!(row[5], format!("{:.1}%", (ht.tps / nt.tps) * 100.0));
                assert_eq!(row[6], format!("{:.3}", ht.tx_latency.p50_ms));
                assert_eq!(row[7], format!("{:.3}", nt.tx_latency.p50_ms));
                assert_eq!(
                    row[8],
                    format!("{:.1}%", ht.server_cpu.as_ref().unwrap().cpu_pct_of_wall)
                );
                assert_eq!(
                    row[9],
                    format!("{:.1}%", nt.server_cpu.as_ref().unwrap().cpu_pct_of_wall)
                );
            }

            let steadies: Vec<_> = d
                .concurrent_tps
                .iter()
                .filter(|t| t.workload == "pgbench-tpcb-steady")
                .collect();
            assert_eq!(steady.len(), steadies.len());
            for (row, ht) in steady.iter().zip(steadies) {
                let nt = nat
                    .concurrent_tps
                    .iter()
                    .find(|t| t.workload == "pgbench-tpcb-steady" && t.vcpus == ht.vcpus)
                    .unwrap();
                let hs = ht.server_cpu.as_ref().unwrap();
                let ns = nt.server_cpu.as_ref().unwrap();
                let hcores = hs.cpu_pct_of_wall / 100.0;
                let ncores = ns.cpu_pct_of_wall / 100.0;
                assert_eq!(row[0], ht.vcpus.to_string());
                assert_eq!(row[1], format!("{:.1}", ht.tps));
                assert_eq!(row[2], format!("{:.1}", nt.tps));
                assert_eq!(row[3], format!("{:.1}%", (ht.tps / nt.tps) * 100.0));
                assert_eq!(
                    row[4],
                    format!("{:.3} / {:.3}", ht.tx_latency.p50_ms, ht.tx_latency.p95_ms)
                );
                assert_eq!(
                    row[5],
                    format!("{:.3} / {:.3}", nt.tx_latency.p50_ms, nt.tx_latency.p95_ms)
                );
                assert_eq!(row[6], format!("{:.2}", hcores));
                assert_eq!(row[7], format!("{:.2}", ncores));
                assert_eq!(row[8], format!("{:.0}", ht.tps / hcores));
                assert_eq!(row[9], format!("{:.0}", nt.tps / ncores));
                assert_eq!(row[10], format!("{:.1}", (hs.max_rss_kb as f64) / 1024.0));
            }
            assert_eq!(exits.len(), 25);
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let load = |name: &str| -> PostgresBenchReport {
            let txt = std::fs::read_to_string(root.join("benchmarks/results").join(name)).unwrap();
            serde_json::from_str(&txt).unwrap()
        };
        let hvf = load("macos-hvf.json");
        let kvm = load("linux-kvm.json");
        let mshv = load("linux-mshv.json");

        let mac_md =
            std::fs::read_to_string(root.join("benchmarks/macos-hvf-postgres-smp-report.md"))
                .unwrap();
        let lin_md =
            std::fs::read_to_string(root.join("benchmarks/linux-kvm-mshv-postgres-smp-report.md"))
                .unwrap();
        let readme_md = std::fs::read_to_string(root.join("README.md")).unwrap();

        let mac_t = parse_tables(&mac_md);
        let lin_t = parse_tables(&lin_md);
        let rd_t = parse_tables(&readme_md);
        assert_eq!(mac_t.len(), 5);
        assert_eq!(lin_t.len(), 10);
        assert_eq!(rd_t.len(), 3);

        check_platform(&hvf, &mac_t[0], &mac_t[1], &mac_t[2], &mac_t[3], &mac_t[4]);
        check_platform(&kvm, &lin_t[0], &lin_t[2], &lin_t[4], &lin_t[6], &lin_t[8]);
        check_platform(&mshv, &lin_t[1], &lin_t[3], &lin_t[5], &lin_t[7], &lin_t[9]);
    }
}
