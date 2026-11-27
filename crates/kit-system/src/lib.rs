//! `kit-system`: Plattformübergreifende Live-System- & Hardware-Metriken auf Basis von `sysinfo`.

use std::collections::VecDeque;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sysinfo::{Disks, Networks, System};

pub const HISTORY_CAPACITY: usize = 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskSnapshot {
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PerformanceSnapshot {
    pub cpu_global: f32,
    pub cpu_cores: Vec<f32>,
    pub cpu_brand: String,
    pub ram_used: u64,
    pub ram_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub net_rx_bytes_per_sec: u64,
    pub net_tx_bytes_per_sec: u64,
    pub process_count: usize,
    pub uptime_secs: u64,
    pub os_label: String,
    pub host_name: String,
}

#[derive(Debug, Clone)]
pub struct PerformanceHistory {
    pub cpu: VecDeque<f32>,
    pub ram_pct: VecDeque<f32>,
    pub net_rx_kb: VecDeque<f32>,
    pub net_tx_kb: VecDeque<f32>,
}

impl Default for PerformanceHistory {
    fn default() -> Self {
        Self {
            cpu: VecDeque::with_capacity(HISTORY_CAPACITY),
            ram_pct: VecDeque::with_capacity(HISTORY_CAPACITY),
            net_rx_kb: VecDeque::with_capacity(HISTORY_CAPACITY),
            net_tx_kb: VecDeque::with_capacity(HISTORY_CAPACITY),
        }
    }
}

impl PerformanceHistory {
    pub fn push(&mut self, snap: &PerformanceSnapshot) {
        push_ring(&mut self.cpu, snap.cpu_global.clamp(0.0, 100.0));
        let ram_pct = if snap.ram_total > 0 {
            (snap.ram_used as f64 / snap.ram_total as f64 * 100.0) as f32
        } else {
            0.0
        };
        push_ring(&mut self.ram_pct, ram_pct.clamp(0.0, 100.0));
        push_ring(&mut self.net_rx_kb, snap.net_rx_bytes_per_sec as f32 / 1024.0);
        push_ring(&mut self.net_tx_kb, snap.net_tx_bytes_per_sec as f32 / 1024.0);
    }
}

fn push_ring(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= HISTORY_CAPACITY {
        buf.pop_front();
    }
    buf.push_back(val);
}

#[derive(Debug, Clone)]
pub struct SystemTelemetry {
    pub performance: PerformanceSnapshot,
    pub disks: Vec<DiskSnapshot>,
}

/// Persistenter Collector für akkurate CPU-% und Netzwerk-Raten über mehrere Ticks.
pub struct HardwareCollector {
    networks: Networks,
    disks: Disks,
    last_net_sample: Instant,
}

impl HardwareCollector {
    pub fn new() -> Self {
        Self {
            networks: Networks::new_with_refreshed_list(),
            disks: Disks::new_with_refreshed_list(),
            last_net_sample: Instant::now(),
        }
    }

    pub fn collect_from_system(&mut self, sys: &System, process_count: usize) -> SystemTelemetry {
        self.networks.refresh(true);
        self.disks.refresh(true);

        let elapsed = self.last_net_sample.elapsed().as_secs_f64().max(0.1);
        self.last_net_sample = Instant::now();

        let mut total_rx: u64 = 0;
        let mut total_tx: u64 = 0;
        for (_iface, data) in self.networks.iter() {
            total_rx = total_rx.saturating_add(data.received());
            total_tx = total_tx.saturating_add(data.transmitted());
        }

        let cpu_cores: Vec<f32> = sys.cpus().iter().map(|c| c.cpu_usage()).collect();
        let cpu_brand = sys
            .cpus()
            .first()
            .map(|c| c.brand().to_string())
            .unwrap_or_else(|| "CPU".to_string());

        let performance = PerformanceSnapshot {
            cpu_global: sys.global_cpu_usage(),
            cpu_cores,
            cpu_brand,
            ram_used: sys.used_memory(),
            ram_total: sys.total_memory(),
            swap_used: sys.used_swap(),
            swap_total: sys.total_swap(),
            net_rx_bytes_per_sec: (total_rx as f64 / elapsed) as u64,
            net_tx_bytes_per_sec: (total_tx as f64 / elapsed) as u64,
            process_count,
            uptime_secs: System::uptime(),
            os_label: System::long_os_version().unwrap_or_else(|| std::env::consts::OS.to_string()),
            host_name: System::host_name().unwrap_or_else(|| "localhost".to_string()),
        };

        let disks = self
            .disks
            .iter()
            .map(|d| DiskSnapshot {
                name: d.name().to_string_lossy().to_string(),
                mount_point: d.mount_point().display().to_string(),
                file_system: d.file_system().to_string_lossy().to_string(),
                total_bytes: d.total_space(),
                available_bytes: d.available_space(),
            })
            .collect();

        SystemTelemetry { performance, disks }
    }
}

impl Default for HardwareCollector {
    fn default() -> Self {
        Self::new()
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

pub fn format_duration(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    let s = secs % 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m")
    } else if hours > 0 {
        format!("{hours:02}:{mins:02}:{s:02}")
    } else {
        format!("{mins:02}:{s:02}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoragePlacement {
    /// Genug Platz für Targets + Cargo-Registry auf der RAM-Disk.
    AllOnRamDisk,
    /// Platz reicht für Targets, Cargo-Registry sollte lokal bleiben / bereinigt werden.
    TargetOnlyOnRamDisk,
    /// RAM-Disk ist knapp — lokale Platte empfohlen.
    LocalDiskRecommended,
}

#[derive(Debug, Clone)]
pub struct StorageEvaluation {
    pub mount_point: String,
    pub free_mb: u64,
    pub total_mb: u64,
    pub placement: StoragePlacement,
    pub reason: String,
}

/// Bewertet anhand der `DiskSnapshot`s, ob RAM-Disk (`R:\` / `/r`) genug Platz für
/// Build-Targets und Cargo-Registry bietet.
pub fn evaluate_ramdisk_storage(
    disks: &[DiskSnapshot],
    min_target_mb: u64,
    min_registry_mb: u64,
) -> Option<StorageEvaluation> {
    let ramdisk = disks.iter().find(|d| {
        let mp = d.mount_point.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        mp == "r:" || mp == "/r"
    })?;

    let free_mb = ramdisk.available_bytes / (1024 * 1024);
    let total_mb = ramdisk.total_bytes / (1024 * 1024);

    let (placement, reason) = if free_mb >= min_target_mb.saturating_add(min_registry_mb) {
        (
            StoragePlacement::AllOnRamDisk,
            format!(
                "{} MB frei auf {} — Targets + Cargo-Registry passen locker auf die RAM-Disk.",
                free_mb, ramdisk.mount_point
            ),
        )
    } else if free_mb >= min_target_mb {
        (
            StoragePlacement::TargetOnlyOnRamDisk,
            format!(
                "{} MB frei auf {} — für Targets ok, Cargo-Registry besser lokal oder bereinigen.",
                free_mb, ramdisk.mount_point
            ),
        )
    } else {
        (
            StoragePlacement::LocalDiskRecommended,
            format!(
                "Nur {} MB frei auf {} (< {} MB) — lokale Platte empfohlen.",
                free_mb, ramdisk.mount_point, min_target_mb
            ),
        )
    };

    Some(StorageEvaluation {
        mount_point: ramdisk.mount_point.clone(),
        free_mb,
        total_mb,
        placement,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_performance_history_ringbuffer() {
        let mut hist = PerformanceHistory::default();
        for i in 0..(HISTORY_CAPACITY + 10) {
            hist.push(&PerformanceSnapshot {
                cpu_global: (i % 100) as f32,
                ram_used: 500,
                ram_total: 1000,
                ..Default::default()
            });
        }
        assert_eq!(hist.cpu.len(), HISTORY_CAPACITY);
        assert_eq!(hist.ram_pct.len(), HISTORY_CAPACITY);
    }

    #[test]
    fn test_evaluate_ramdisk_storage() {
        let disks = vec![DiskSnapshot {
            name: "RAMDisk".into(),
            mount_point: "/r".into(),
            file_system: "tmpfs".into(),
            total_bytes: 16 * 1024 * 1024 * 1024,
            available_bytes: 6 * 1024 * 1024 * 1024,
        }];
        let eval = evaluate_ramdisk_storage(&disks, 1024, 2048).unwrap();
        assert_eq!(eval.placement, StoragePlacement::AllOnRamDisk);
    }
}
