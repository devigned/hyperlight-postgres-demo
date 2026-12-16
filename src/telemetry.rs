// SPDX-License-Identifier: Apache-2.0

//! Host process CPU/RSS accounting, latency distribution statistics, and
//! Hyperlight SMP per-port VM-exit telemetry.

use serde::{Deserialize, Serialize};

/// Summary of latency samples in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LatencyStats {
    pub samples: usize,
    pub min_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub mean_ms: f64,
}

impl LatencyStats {
    /// Compute min, p50, p95, p99, max, and mean from nanosecond samples.
    pub fn from_nanos(samples_ns: &[u64]) -> Self {
        if samples_ns.is_empty() {
            return Self::default();
        }
        let mut sorted = samples_ns.to_vec();
        sorted.sort_unstable();
        let n = sorted.len();
        let sum_ns: u128 = sorted.iter().map(|&v| u128::from(v)).sum();
        let to_ms = |ns: u64| (ns as f64) / 1_000_000.0;
        Self {
            samples: n,
            min_ms: to_ms(sorted[0]),
            p50_ms: to_ms(percentile_sorted(&sorted, 50)),
            p95_ms: to_ms(percentile_sorted(&sorted, 95)),
            p99_ms: to_ms(percentile_sorted(&sorted, 99)),
            max_ms: to_ms(sorted[n - 1]),
            mean_ms: (sum_ns as f64) / (n as f64) / 1_000_000.0,
        }
    }
}

fn percentile_sorted(sorted: &[u64], pct: usize) -> u64 {
    debug_assert!(!sorted.is_empty());
    let n = sorted.len();
    let rank = (pct * n).div_ceil(100).saturating_sub(1);
    sorted[rank.min(n - 1)]
}

/// Snapshot of host process user/kernel CPU time and peak resident set size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessCpuSample {
    pub user_cpu_ms: f64,
    pub sys_cpu_ms: f64,
    pub max_rss_kb: u64,
}

impl ProcessCpuSample {
    /// Capture current process CPU time and peak RSS via `getrusage` (Unix).
    pub fn capture() -> Self {
        #[cfg(unix)]
        {
            let mut ru = unsafe { std::mem::zeroed::<libc::rusage>() };
            let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
            if rc == 0 {
                let user_cpu_ms =
                    (ru.ru_utime.tv_sec as f64) * 1_000.0 + (ru.ru_utime.tv_usec as f64) / 1_000.0;
                let sys_cpu_ms =
                    (ru.ru_stime.tv_sec as f64) * 1_000.0 + (ru.ru_stime.tv_usec as f64) / 1_000.0;
                #[cfg(target_os = "macos")]
                let max_rss_kb = (ru.ru_maxrss.max(0) as u64) / 1024;
                #[cfg(not(target_os = "macos"))]
                let max_rss_kb = ru.ru_maxrss.max(0) as u64;
                return Self {
                    user_cpu_ms,
                    sys_cpu_ms,
                    max_rss_kb,
                };
            }
        }
        Self::default()
    }

    /// Compute CPU utilization delta over `wall_ms` across `vcpus`.
    pub fn delta_since(self, earlier: Self, wall_ms: f64, vcpus: u32) -> ProcessCpuMetrics {
        let user_cpu_ms = (self.user_cpu_ms - earlier.user_cpu_ms).max(0.0);
        let sys_cpu_ms = (self.sys_cpu_ms - earlier.sys_cpu_ms).max(0.0);
        let total_cpu_ms = user_cpu_ms + sys_cpu_ms;
        let cpu_pct_of_wall = if wall_ms > 0.0 {
            (total_cpu_ms / wall_ms) * 100.0
        } else {
            0.0
        };
        let cpu_pct_per_vcpu = cpu_pct_of_wall / (vcpus.max(1) as f64);
        ProcessCpuMetrics {
            user_cpu_ms,
            sys_cpu_ms,
            total_cpu_ms,
            cpu_pct_of_wall,
            cpu_pct_per_vcpu,
            max_rss_kb: self.max_rss_kb,
        }
    }
}

/// Host CPU and RSS metrics over a measured interval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessCpuMetrics {
    pub user_cpu_ms: f64,
    pub sys_cpu_ms: f64,
    pub total_cpu_ms: f64,
    pub cpu_pct_of_wall: f64,
    pub cpu_pct_per_vcpu: f64,
    pub max_rss_kb: u64,
}

/// Hyperlight SMP per-port VM-exit, IPI/SGI, and dormant-AP counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmpExitTelemetry {
    pub host_calls: u64,
    pub vm_exits: u64,
    pub virtq_notify_exits: u64,
    pub halt_exits: u64,
    pub start_vcpu_exits: u64,
    pub send_ipi_exits: u64,
    pub park_vcpu_exits: u64,
    pub kick_eintr_exits: u64,
    pub scalar_out_retirements: u64,
    pub signal_msis: u64,
    pub coalesced_ipis: u64,
    pub dormant_ap_epochs: u64,
}

impl From<hyperlight_unikraft::KvmSmpExitStats> for SmpExitTelemetry {
    fn from(s: hyperlight_unikraft::KvmSmpExitStats) -> Self {
        Self {
            host_calls: s.host_calls,
            vm_exits: s.vm_exits,
            virtq_notify_exits: s.virtq_notify_exits,
            halt_exits: s.halt_exits,
            start_vcpu_exits: s.start_vcpu_exits,
            send_ipi_exits: s.send_ipi_exits,
            park_vcpu_exits: s.park_vcpu_exits,
            kick_eintr_exits: s.kick_eintr_exits,
            scalar_out_retirements: s.scalar_out_retirements,
            signal_msis: s.signal_msis,
            coalesced_ipis: s.coalesced_ipis,
            dormant_ap_epochs: s.dormant_ap_epochs,
        }
    }
}

impl SmpExitTelemetry {
    /// Compute monotonically saturated difference since `earlier`.
    pub fn delta_since(self, earlier: Self) -> Self {
        Self {
            host_calls: self.host_calls.saturating_sub(earlier.host_calls),
            vm_exits: self.vm_exits.saturating_sub(earlier.vm_exits),
            virtq_notify_exits: self
                .virtq_notify_exits
                .saturating_sub(earlier.virtq_notify_exits),
            halt_exits: self.halt_exits.saturating_sub(earlier.halt_exits),
            start_vcpu_exits: self
                .start_vcpu_exits
                .saturating_sub(earlier.start_vcpu_exits),
            send_ipi_exits: self.send_ipi_exits.saturating_sub(earlier.send_ipi_exits),
            park_vcpu_exits: self.park_vcpu_exits.saturating_sub(earlier.park_vcpu_exits),
            kick_eintr_exits: self
                .kick_eintr_exits
                .saturating_sub(earlier.kick_eintr_exits),
            scalar_out_retirements: self
                .scalar_out_retirements
                .saturating_sub(earlier.scalar_out_retirements),
            signal_msis: self.signal_msis.saturating_sub(earlier.signal_msis),
            coalesced_ipis: self.coalesced_ipis.saturating_sub(earlier.coalesced_ipis),
            dormant_ap_epochs: self
                .dormant_ap_epochs
                .saturating_sub(earlier.dormant_ap_epochs),
        }
    }

    /// Accumulate counters across multiple iterations.
    pub fn add_assign(&mut self, rhs: Self) {
        self.host_calls = self.host_calls.saturating_add(rhs.host_calls);
        self.vm_exits = self.vm_exits.saturating_add(rhs.vm_exits);
        self.virtq_notify_exits = self
            .virtq_notify_exits
            .saturating_add(rhs.virtq_notify_exits);
        self.halt_exits = self.halt_exits.saturating_add(rhs.halt_exits);
        self.start_vcpu_exits = self.start_vcpu_exits.saturating_add(rhs.start_vcpu_exits);
        self.send_ipi_exits = self.send_ipi_exits.saturating_add(rhs.send_ipi_exits);
        self.park_vcpu_exits = self.park_vcpu_exits.saturating_add(rhs.park_vcpu_exits);
        self.kick_eintr_exits = self.kick_eintr_exits.saturating_add(rhs.kick_eintr_exits);
        self.scalar_out_retirements = self
            .scalar_out_retirements
            .saturating_add(rhs.scalar_out_retirements);
        self.signal_msis = self.signal_msis.saturating_add(rhs.signal_msis);
        self.coalesced_ipis = self.coalesced_ipis.saturating_add(rhs.coalesced_ipis);
        self.dormant_ap_epochs = self.dormant_ap_epochs.saturating_add(rhs.dormant_ap_epochs);
    }
}

/// Detect `(os, kernel_release, cpu_model)` on macOS, Linux, or Windows.
pub fn detect_host_identity() -> (String, String, String) {
    let os = std::env::consts::OS.to_owned();
    #[cfg(target_os = "macos")]
    {
        let kernel = sysctl_string("kern.osrelease").unwrap_or_else(|| "unknown".to_owned());
        let cpu = sysctl_string("machdep.cpu.brand_string").unwrap_or_else(|| "arm64".to_owned());
        (os, format!("Darwin {kernel}"), cpu)
    }
    #[cfg(target_os = "linux")]
    {
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| format!("Linux {}", s.trim()))
            .unwrap_or_else(|_| "Linux".to_owned());
        let cpu = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|txt| {
                txt.lines()
                    .find(|l| l.starts_with("model name") || l.starts_with("Model"))
                    .and_then(|l| l.split_once(':'))
                    .map(|(_, v)| v.trim().to_owned())
            })
            .unwrap_or_else(|| std::env::consts::ARCH.to_owned());
        (os, kernel, cpu)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        (os, "unknown".to_owned(), std::env::consts::ARCH.to_owned())
    }
}

#[cfg(target_os = "macos")]
fn sysctl_string(name: &str) -> Option<String> {
    let c_name = std::ffi::CString::new(name).ok()?;
    let mut len: libc::size_t = 0;
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf8(buf).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_percentiles_and_smp_deltas_are_exact() {
        let samples: Vec<u64> = (1..=100).map(|i| i * 100_000).collect();
        let st = LatencyStats::from_nanos(&samples);
        assert_eq!(st.samples, 100);
        assert!((st.min_ms - 0.1).abs() < 1e-9);
        assert!((st.p50_ms - 5.0).abs() < 1e-9);
        assert!((st.p95_ms - 9.5).abs() < 1e-9);
        assert!((st.max_ms - 10.0).abs() < 1e-9);

        let a = SmpExitTelemetry {
            vm_exits: 100,
            send_ipi_exits: 12,
            dormant_ap_epochs: 4,
            ..Default::default()
        };
        let b = SmpExitTelemetry {
            vm_exits: 260,
            send_ipi_exits: 30,
            dormant_ap_epochs: 11,
            ..Default::default()
        };
        let d = b.delta_since(a);
        assert_eq!(d.vm_exits, 160);
        assert_eq!(d.send_ipi_exits, 18);
        assert_eq!(d.dormant_ap_epochs, 7);
    }
}
