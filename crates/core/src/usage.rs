//! Live usage figures for a running VM.

use crate::vm::{Config, Folder};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

/// A guest memory report older than this many seconds is stale unless the guest is paused,
/// or was started or resumed within that time.
pub(crate) const FRESH_SECONDS: u64 = 10;

/// What a running VM has used up to one moment. Rates come from two samples: see [`rates`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// Milliseconds since the VM's supervisor started, from a clock that never jumps.
    pub at_ms: u64,
    /// Total time the guest's processors have run, in milliseconds.
    pub cpu_ms: u64,
    /// How many processors that time is the sum of.
    pub cpus: u32,
    /// Memory as the guest itself reports it. `None` when the guest sends no report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<GuestMemory>,
    /// Bytes of this computer's memory the VM holds.
    pub memory_held: u64,
    /// Bytes read from and written to the VM's disk since it started.
    pub disk_read: u64,
    pub disk_written: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestMemory {
    pub total: u64,
    pub available: u64,
}

impl GuestMemory {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    /// How busy the guest's processors were, 0.0 to 1.0 (1.0: all of them fully busy).
    pub cpu: f64,
    /// Bytes per second.
    pub disk_read: f64,
    pub disk_written: f64,
}

/// `None` when `after` is not later than `before` or a counter went backwards (the VM was restarted).
pub fn rates(before: &Sample, after: &Sample) -> Option<Rates> {
    let elapsed_ms = after.at_ms.checked_sub(before.at_ms)?;
    if elapsed_ms == 0 || after.cpus == 0 {
        return None;
    }
    let cpu_ms = after.cpu_ms.checked_sub(before.cpu_ms)?;
    let read = after.disk_read.checked_sub(before.disk_read)?;
    let written = after.disk_written.checked_sub(before.disk_written)?;
    let elapsed = elapsed_ms as f64;
    let cpu = (cpu_ms as f64 / (elapsed * after.cpus as f64)).clamp(0.0, 1.0);
    Some(Rates { cpu, disk_read: read as f64 * 1000.0 / elapsed, disk_written: written as f64 * 1000.0 / elapsed })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    pub used: u64,
    pub size: u64,
}

/// Space the VM's disk takes on this computer, and the size the guest sees.
/// `None` if the file cannot be read or is not qcow2.
pub fn disk(folder: &Folder, config: &Config) -> Option<Disk> {
    let mut file = fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(folder.disk_path(config)).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let used = metadata.blocks().checked_mul(512)?;
    let mut header = [0u8; 32];
    file.read_exact(&mut header).ok()?;
    Some(Disk { used, size: parse_qcow2_size(&header)? })
}

/// The clock ticks per second this kernel counts processor time in.
pub(crate) fn clock_ticks() -> Option<u64> {
    // SAFETY: `sysconf` with `_SC_CLK_TCK` has no preconditions.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    (ticks > 0).then_some(ticks as u64)
}

/// Processor time one QEMU thread has used so far, in clock ticks.
pub(crate) fn thread_ticks(pid: u32, tid: u64) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/task/{tid}/stat")).ok()?;
    parse_proc_stat(&text)
}

/// Resident memory of one process, in bytes.
pub(crate) fn process_rss(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    parse_vm_rss(&text)
}

/// `utime` plus `stime` from one `/proc/<pid>/task/<tid>/stat` line, in clock ticks.
fn parse_proc_stat(line: &str) -> Option<u64> {
    // The command name can contain spaces and parentheses, so fields resume after the last ')'.
    let (_, fields) = line.rsplit_once(')')?;
    let mut fields = fields.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    utime.checked_add(stime)
}

/// `VmRSS` from a `/proc/<pid>/status` file, in bytes.
fn parse_vm_rss(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().next()?.parse().ok()?;
    kb.checked_mul(1024)
}

/// Guest memory from a `guest-stats` QOM property, when the report is usable and fresh enough.
pub(crate) fn guest_memory(
    stats: &serde_json::Value,
    now: u64,
    paused: bool,
    recently_resumed: bool,
) -> Option<GuestMemory> {
    let updated = stats.get("last-update")?.as_u64()?;
    if updated == 0 {
        return None;
    }
    if !paused && !recently_resumed && now.checked_sub(updated)? > FRESH_SECONDS {
        return None;
    }
    let report = stats.get("stats")?;
    let total = report.get("stat-total-memory")?.as_u64()?;
    let available = report.get("stat-available-memory")?.as_u64()?;
    if total == 0 || total == u64::MAX || available == u64::MAX || available > total {
        return None;
    }
    Some(GuestMemory { total, available })
}

/// The virtual size from the first 32 bytes of a qcow2 image.
fn parse_qcow2_size(header: &[u8]) -> Option<u64> {
    if header.len() < 32 || &header[..4] != b"QFI\xfb" {
        return None;
    }
    Some(u64::from_be_bytes(header[24..32].try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use crate::vm::{self, example_config};

    #[test]
    fn reads_processor_time_after_a_name_with_spaces_and_parentheses() {
        let line = "4242 (kworker (weird name) ) S 1 100 1 0 -1 4194560 0 0 0 0 7 13 0 0 20 0 1 0";
        assert_eq!(parse_proc_stat(line), Some(20));
        assert_eq!(parse_proc_stat("1 (short) S 1"), None);
        assert_eq!(parse_proc_stat("no parentheses 1 2 3"), None);
    }

    #[test]
    fn reads_resident_memory_from_proc_status() {
        let status = "Name:\tfake-qemu\nState:\tS (sleeping)\nVmRSS:\t   12345 kB\nThreads:\t3\n";
        assert_eq!(parse_vm_rss(status), Some(12_345 * 1024));
        assert_eq!(parse_vm_rss("Name:\tnothing\n"), None);
    }

    #[test]
    fn guest_memory_needs_real_values_and_a_fresh_report() {
        let stats = |updated: u64, total: u64, available: u64| {
            serde_json::json!({
                "last-update": updated,
                "stats": { "stat-total-memory": total, "stat-available-memory": available }
            })
        };
        let (total, available) = (4_000_000_000u64, 1_500_000_000u64);
        let good = stats(1_000, total, available);
        assert_eq!(guest_memory(&good, 1_010, false, false), Some(GuestMemory { total, available }));
        assert_eq!(guest_memory(&good, 1_009, false, false), Some(GuestMemory { total, available }));
        assert_eq!(guest_memory(&good, 1_011, false, false), None);
        assert_eq!(guest_memory(&good, 999, false, false), None);
        assert_eq!(guest_memory(&good, 0, false, false), None);
        assert_eq!(guest_memory(&good, 999, true, false), Some(GuestMemory { total, available }));
        assert_eq!(guest_memory(&good, 0, false, true), Some(GuestMemory { total, available }));
        assert_eq!(guest_memory(&good, 1_011, true, false), Some(GuestMemory { total, available }));
        assert_eq!(guest_memory(&good, 1_011, false, true), Some(GuestMemory { total, available }));
        assert_eq!(guest_memory(&stats(0, total, available), 1_000, true, true), None);
        assert_eq!(guest_memory(&stats(1_000, u64::MAX, available), 1_000, false, false), None);
        assert_eq!(guest_memory(&stats(1_000, total, u64::MAX), 1_000, false, false), None);
        assert_eq!(guest_memory(&stats(1_000, 100, 200), 1_000, false, false), None);
        assert_eq!(guest_memory(&stats(1_000, 0, 0), 1_000, false, false), None);
        assert_eq!(guest_memory(&serde_json::json!({}), 1_000, true, true), None);
        assert_eq!(GuestMemory { total, available }.used(), total - available);
    }

    #[test]
    fn rates_come_from_two_samples() {
        let sample = |at_ms, cpu_ms, cpus, disk_read, disk_written| Sample {
            at_ms,
            cpu_ms,
            cpus,
            memory: None,
            memory_held: 0,
            disk_read,
            disk_written,
        };
        let before = sample(1_000, 500, 4, 1_000, 2_000);
        let after = sample(2_000, 2_500, 4, 11_000, 22_000);
        let measured = rates(&before, &after).unwrap();
        assert!((measured.cpu - 0.5).abs() < 1e-12);
        assert!((measured.disk_read - 10_000.0).abs() < 1e-9);
        assert!((measured.disk_written - 20_000.0).abs() < 1e-9);

        let overspent = sample(2_000, 10_500, 4, 11_000, 22_000);
        assert_eq!(rates(&before, &overspent).unwrap().cpu, 1.0);
        assert_eq!(rates(&before, &sample(2_000, 400, 4, 11_000, 22_000)), None);
        assert_eq!(rates(&before, &sample(2_000, 2_500, 4, 900, 22_000)), None);
        assert_eq!(rates(&before, &sample(1_000, 600, 4, 1_000, 2_000)), None);
        assert_eq!(rates(&before, &sample(2_000, 2_500, 0, 11_000, 22_000)), None);
    }

    #[test]
    fn disk_reads_the_qcow2_header_and_the_files_blocks() {
        let dir = TempDir::new("usage-disk");
        let config = example_config();
        fs::write(dir.join(vm::CONFIG_FILE), config.to_toml()).unwrap();
        let folder = Folder::open(&dir).unwrap();
        let disk_path = folder.disk_path(&config);
        let mut header = [0u8; 64];
        header[..4].copy_from_slice(b"QFI\xfb");
        header[24..32].copy_from_slice(&(20u64 << 30).to_be_bytes());
        fs::write(&disk_path, header).unwrap();

        let found = disk(&folder, &config).unwrap();
        assert_eq!(found.size, 20u64 << 30);
        assert_eq!(found.used, fs::metadata(&disk_path).unwrap().blocks() * 512);

        header[0] = 0;
        fs::write(&disk_path, header).unwrap();
        assert_eq!(disk(&folder, &config), None);
        fs::write(&disk_path, b"not a qcow2 image").unwrap();
        assert_eq!(disk(&folder, &config), None);
        fs::remove_file(&disk_path).unwrap();
        assert_eq!(disk(&folder, &config), None);
    }
}
