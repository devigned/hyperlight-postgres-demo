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
        Self::capture_self_and_waited(false)
    }

    /// Capture only the live process tree rooted at `root_pid` (excluding the
    /// benchmark harness's own `RUSAGE_SELF`), for isolated server CPU accounting.
    pub fn capture_pid_tree_only(root_pid: u32) -> Self {
        capture_live_process_tree(root_pid)
    }

    /// Sum CPU times and take max RSS across two independent process trees
    /// (for example an isolated server child process and the benchmark client).
    pub fn combine(self, other: Self) -> Self {
        Self {
            user_cpu_ms: self.user_cpu_ms + other.user_cpu_ms,
            sys_cpu_ms: self.sys_cpu_ms + other.sys_cpu_ms,
            max_rss_kb: self.max_rss_kb.max(other.max_rss_kb),
        }
    }

    /// Capture current process + waited-for children + optional live `postmaster`
    /// process tree CPU time and RSS (used by native host PostgreSQL benchmarks).
    pub fn capture_tree(live_root_pid: Option<u32>) -> Self {
        let mut sample = Self::capture_self_and_waited(true);
        if let Some(pid) = live_root_pid {
            let live = capture_live_process_tree(pid);
            sample.user_cpu_ms += live.user_cpu_ms;
            sample.sys_cpu_ms += live.sys_cpu_ms;
            sample.max_rss_kb = sample.max_rss_kb.max(live.max_rss_kb);
        }
        sample
    }

    fn capture_self_and_waited(include_children: bool) -> Self {
        #[cfg(unix)]
        {
            let mut ru = unsafe { std::mem::zeroed::<libc::rusage>() };
            let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
            if rc == 0 {
                let mut user_cpu_ms =
                    (ru.ru_utime.tv_sec as f64) * 1_000.0 + (ru.ru_utime.tv_usec as f64) / 1_000.0;
                let mut sys_cpu_ms =
                    (ru.ru_stime.tv_sec as f64) * 1_000.0 + (ru.ru_stime.tv_usec as f64) / 1_000.0;
                #[cfg(target_os = "macos")]
                let mut max_rss_kb = (ru.ru_maxrss.max(0) as u64) / 1024;
                #[cfg(not(target_os = "macos"))]
                let mut max_rss_kb = ru.ru_maxrss.max(0) as u64;

                if include_children {
                    let mut ru_ch = unsafe { std::mem::zeroed::<libc::rusage>() };
                    if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut ru_ch) } == 0 {
                        user_cpu_ms += (ru_ch.ru_utime.tv_sec as f64) * 1_000.0
                            + (ru_ch.ru_utime.tv_usec as f64) / 1_000.0;
                        sys_cpu_ms += (ru_ch.ru_stime.tv_sec as f64) * 1_000.0
                            + (ru_ch.ru_stime.tv_usec as f64) / 1_000.0;
                        #[cfg(target_os = "macos")]
                        let ch_rss_kb = (ru_ch.ru_maxrss.max(0) as u64) / 1024;
                        #[cfg(not(target_os = "macos"))]
                        let ch_rss_kb = ru_ch.ru_maxrss.max(0) as u64;
                        max_rss_kb = max_rss_kb.max(ch_rss_kb);
                    }
                }

                return Self {
                    user_cpu_ms,
                    sys_cpu_ms,
                    max_rss_kb,
                };
            }
        }
        #[cfg(not(unix))]
        let _ = include_children;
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

#[cfg(target_os = "macos")]
fn capture_live_process_tree(root_pid: u32) -> ProcessCpuSample {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RusageInfoV4 {
        ri_uuid: [u8; 16],
        ri_user_time: u64,
        ri_system_time: u64,
        ri_pkg_idle_wkups: u64,
        ri_interrupt_wkups: u64,
        ri_pageins: u64,
        ri_wired_size: u64,
        ri_resident_size: u64,
        ri_phys_footprint: u64,
        ri_proc_start_abstime: u64,
        ri_proc_exit_abstime: u64,
        ri_child_user_time: u64,
        ri_child_system_time: u64,
        _rest: [u64; 24],
    }

    const RUSAGE_INFO_V4: libc::c_int = 4;

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
        fn proc_pid_rusage(
            pid: libc::c_int,
            flavor: libc::c_int,
            buffer: *mut RusageInfoV4,
        ) -> libc::c_int;
        fn proc_listchildpids(
            ppid: libc::pid_t,
            buffer: *mut libc::c_void,
            buffersize: libc::c_int,
        ) -> libc::c_int;
    }

    let mut tb = MachTimebaseInfo { numer: 1, denom: 1 };
    let _ = unsafe { mach_timebase_info(&raw mut tb) };
    let ticks_to_ms = |ticks: u64| -> f64 {
        if tb.denom == 0 {
            0.0
        } else {
            ((u128::from(ticks) * u128::from(tb.numer)) as f64)
                / (f64::from(tb.denom) * 1_000_000.0)
        }
    };

    let mut root_ri = unsafe { std::mem::zeroed::<RusageInfoV4>() };
    if unsafe { proc_pid_rusage(root_pid as libc::c_int, RUSAGE_INFO_V4, &raw mut root_ri) } != 0 {
        return ProcessCpuSample::default();
    }

    let mut user_ticks = root_ri
        .ri_user_time
        .saturating_add(root_ri.ri_child_user_time);
    let mut sys_ticks = root_ri
        .ri_system_time
        .saturating_add(root_ri.ri_child_system_time);
    // Do not sum `cri.ri_resident_size` across forked child processes: in a
    // multi-process PostgreSQL cluster, every backend maps the same `MAP_SHARED`
    // `shared_buffers` region, so summing per-PID RSS multiplies shared pages.
    let rss_bytes = root_ri.ri_resident_size;

    let mut child_pids = [0 as libc::pid_t; 128];
    let buf_bytes = std::mem::size_of_val(&child_pids) as libc::c_int;
    let count = unsafe {
        proc_listchildpids(
            root_pid as libc::pid_t,
            child_pids.as_mut_ptr().cast(),
            buf_bytes,
        )
    };
    if count > 0 {
        for &cpid in &child_pids[..(count as usize).min(child_pids.len())] {
            if cpid <= 0 {
                continue;
            }
            let mut cri = unsafe { std::mem::zeroed::<RusageInfoV4>() };
            if unsafe { proc_pid_rusage(cpid, RUSAGE_INFO_V4, &raw mut cri) } == 0 {
                user_ticks = user_ticks.saturating_add(cri.ri_user_time);
                sys_ticks = sys_ticks.saturating_add(cri.ri_system_time);
            }
        }
    }

    ProcessCpuSample {
        user_cpu_ms: ticks_to_ms(user_ticks),
        sys_cpu_ms: ticks_to_ms(sys_ticks),
        max_rss_kb: rss_bytes / 1024,
    }
}

#[cfg(target_os = "linux")]
fn read_linux_pss_kb(pid: u32) -> Option<u64> {
    let txt = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn capture_live_process_tree(root_pid: u32) -> ProcessCpuSample {
    let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let page_kb = (unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64) / 1024;
    let ticks_to_ms = |t: u64| (t as f64) * 1_000.0 / clk_tck;

    let read_stat = |pid: u32, include_cutime: bool| -> (u64, u64, u64) {
        let Ok(txt) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return (0, 0, 0);
        };
        let Some((_, rest)) = txt.rfind(')').map(|idx| txt.split_at(idx + 1)) else {
            return (0, 0, 0);
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() < 22 {
            return (0, 0, 0);
        }
        let utime = fields[11].parse::<u64>().unwrap_or(0);
        let stime = fields[12].parse::<u64>().unwrap_or(0);
        let cutime = if include_cutime {
            fields[13].parse::<u64>().unwrap_or(0)
        } else {
            0
        };
        let cstime = if include_cutime {
            fields[14].parse::<u64>().unwrap_or(0)
        } else {
            0
        };
        let rss_pages = fields[21].parse::<u64>().unwrap_or(0);
        (utime + cutime, stime + cstime, rss_pages * page_kb)
    };

    let (mut u, mut s, root_rss_kb) = read_stat(root_pid, true);
    let mut child_pids = Vec::new();
    if let Ok(children) =
        std::fs::read_to_string(format!("/proc/{root_pid}/task/{root_pid}/children"))
    {
        for tok in children.split_whitespace() {
            if let Ok(cpid) = tok.parse::<u32>() {
                let (cu, cs, _) = read_stat(cpid, false);
                u += cu;
                s += cs;
                child_pids.push(cpid);
            }
        }
    }

    // Sum Proportional Set Size (`Pss`) from `/proc/<pid>/smaps_rollup` so
    // `MAP_SHARED` regions (`shared_buffers`, DSM) are counted once across the
    // `postmaster` tree; fall back to `root_pid` VmRSS if `smaps_rollup` is absent.
    let rss_kb = if let Some(root_pss) = read_linux_pss_kb(root_pid) {
        let child_pss: u64 = child_pids
            .iter()
            .filter_map(|&cpid| read_linux_pss_kb(cpid))
            .sum();
        root_pss.saturating_add(child_pss)
    } else {
        root_rss_kb
    };

    ProcessCpuSample {
        user_cpu_ms: ticks_to_ms(u),
        sys_cpu_ms: ticks_to_ms(s),
        max_rss_kb: rss_kb,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn capture_live_process_tree(_root_pid: u32) -> ProcessCpuSample {
    ProcessCpuSample::default()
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
