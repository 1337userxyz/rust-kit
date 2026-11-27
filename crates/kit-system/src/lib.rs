//! `kit-system`: Plattformübergreifende Live-System- & Hardware-Metriken auf Basis von `sysinfo`.

use std::collections::VecDeque;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sysinfo::{CpuRefreshKind, DiskKind, Disks, Networks, RefreshKind, System};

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

/// Hardware-Leistungsklasse für Worker-/Parallelitäts-Empfehlungen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PerformanceTier {
    /// Schwache / ältere Hardware oder HDD (1–2 lokale Worker, 2 Netzwerk-Worker).
    Low,
    /// Ausgewogene Hardware (bis zu 4 lokale Worker, 3 Netzwerk-Worker).
    #[default]
    Balanced,
    /// Schnelle Hardware ohne primäre HDD (4–8 lokale Worker, 4 Netzwerk-Worker).
    High,
}

/// Abgeleitete Hardware-Richtwerte für parallele lokale & Netzwerk-Operationen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceHints {
    pub tier: PerformanceTier,
    /// Worker für RAM-Disk-Pfade (`/r`, `R:\`) ohne Disk-I/O-Engpass.
    pub ramdisk_jobs: usize,
    /// Worker für reguläre Festplatten-Pfade (SSD/HDD).
    pub local_jobs: usize,
    /// Worker für Netzwerk-Operationen (`git fetch`, Remote-Checks).
    pub network_jobs: usize,
    pub logical_cores: usize,
    pub total_ram_gb: u64,
    pub ramdisk_available: bool,
    pub has_hdd: bool,
}

/// Prüft, ob ein Pfad auf der RAM-Disk (`/r` bzw. `R:\`) liegt.
pub fn is_ramdisk_path(path: &std::path::Path) -> bool {
    let s = path.to_string_lossy();
    let lower = s.trim_start().to_ascii_lowercase();
    lower == "/r"
        || lower.starts_with("/r/")
        || lower == "r:"
        || lower.starts_with("r:\\")
        || lower.starts_with("r:/")
}

/// Klassifiziert Hardware-Eckdaten in ein [`PerformanceTier`] samt getrennten Worker-Limits
/// für RAM-Disk (`/r`), reguläre Festplatten und Netzwerk.
pub fn classify_resource_hints(
    logical_cores: usize,
    total_ram_bytes: u64,
    has_hdd: bool,
) -> ResourceHints {
    classify_resource_hints_ex(logical_cores, total_ram_bytes, false, has_hdd)
}

/// Erweiterte Klassifizierung mit separater Berücksichtigung einer RAM-Disk (`/r`).
pub fn classify_resource_hints_ex(
    logical_cores: usize,
    total_ram_bytes: u64,
    ramdisk_available: bool,
    has_hdd: bool,
) -> ResourceHints {
    const GIB: u64 = 1024 * 1024 * 1024;
    let cores = logical_cores.max(1);
    // Wenn eine RAM-Disk (`/r`) aktiv genutzt wird, zieht eine vorhandene System-HDD
    // das Gesamt-Profil nicht auf Low herunter — nur `local_jobs` (HDD) bleibt gedrosselt.
    let effective_hdd_for_tier = has_hdd && !ramdisk_available;
    let tier = if cores <= 2
        || (total_ram_bytes > 0 && total_ram_bytes <= 6 * GIB)
        || effective_hdd_for_tier
    {
        PerformanceTier::Low
    } else if cores >= 8 && total_ram_bytes >= 15 * GIB {
        PerformanceTier::High
    } else {
        PerformanceTier::Balanced
    };
    hints_for_tier_ex(tier, cores, total_ram_bytes, ramdisk_available, has_hdd)
}

/// Berechnet [`ResourceHints`] für eine vorgegebene [`PerformanceTier`].
pub fn hints_for_tier(
    tier: PerformanceTier,
    logical_cores: usize,
    total_ram_bytes: u64,
    has_hdd: bool,
) -> ResourceHints {
    hints_for_tier_ex(tier, logical_cores, total_ram_bytes, false, has_hdd)
}

/// Berechnet [`ResourceHints`] für eine vorgegebene [`PerformanceTier`] inkl. RAM-Disk-Trennung.
pub fn hints_for_tier_ex(
    tier: PerformanceTier,
    logical_cores: usize,
    total_ram_bytes: u64,
    ramdisk_available: bool,
    has_hdd: bool,
) -> ResourceHints {
    const GIB: u64 = 1024 * 1024 * 1024;
    let cores = logical_cores.max(1);
    let (ramdisk_jobs, mut local_jobs, network_jobs) = match tier {
        PerformanceTier::Low => {
            let j = if cores <= 2 { 1 } else { 2 };
            (j, j, 2)
        }
        PerformanceTier::Balanced => (cores.clamp(2, 4), cores.clamp(2, 4), 3),
        PerformanceTier::High => ((cores / 2).clamp(4, 8), (cores / 2).clamp(4, 6), 4),
    };
    if has_hdd && tier != PerformanceTier::High {
        local_jobs = local_jobs.min(2);
    } else if has_hdd {
        // Auch bei manuellem High-Profil oder RAM-Disk-High bleiben HDD-Pfade moderat
        local_jobs = local_jobs.min(if ramdisk_available { 2 } else { 4 });
    }
    ResourceHints {
        tier,
        ramdisk_jobs,
        local_jobs,
        network_jobs,
        logical_cores: cores,
        total_ram_gb: total_ram_bytes / GIB,
        ramdisk_available,
        has_hdd,
    }
}

/// Ermittelt schnell (ohne Prozess-Scan) die aktuelle Hardware-Klasse und getrennte Worker-Limits.
pub fn detect_resource_hints() -> ResourceHints {
    let sys = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(sysinfo::MemoryRefreshKind::everything()),
    );
    let cores = sys
        .cpus()
        .len()
        .max(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2));
    let total_ram = sys.total_memory();
    let disks = Disks::new_with_refreshed_list();
    let ramdisk_available = disks.iter().any(|d| {
        let mp = d.mount_point().to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase();
        mp == "r:" || mp == "/r"
    }) || std::path::Path::new("/r").is_dir()
        || std::path::Path::new("R:\\").is_dir();
    let has_hdd = disks.iter().any(|d| d.kind() == DiskKind::HDD);
    classify_resource_hints_ex(cores, total_ram, ramdisk_available, has_hdd)
}

/// Semantische Bewertungsstufe für UI-Badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalLevel {
    Ok,
    Info,
    Warn,
}

/// Einzelzeile der tabellarischen Hardware-Bewertung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareEvalRow {
    pub criterion: &'static str,
    pub detected: String,
    pub rating: &'static str,
    pub points: u8,
    pub level: EvalLevel,
    pub impact: &'static str,
}

/// Bewertet [`ResourceHints`] in punktbasierten Tabellenzeilen (CPU, RAM, optional RAM-Disk, Festplatte).
pub fn evaluate_hardware_rows(hw: ResourceHints) -> Vec<HardwareEvalRow> {
    let (cpu_rating, cpu_pts, cpu_level) = if hw.logical_cores >= 8 {
        ("Optimal (>= 8)", 3, EvalLevel::Ok)
    } else if hw.logical_cores >= 3 {
        ("Solide (3-7)", 2, EvalLevel::Info)
    } else {
        ("Begrenzt (<= 2)", 1, EvalLevel::Warn)
    };

    let (ram_rating, ram_pts, ram_level) = if hw.total_ram_gb >= 15 {
        ("Reichlich (>= 15 GB)", 3, EvalLevel::Ok)
    } else if hw.total_ram_gb >= 7 {
        ("Ausreichend (7-14 GB)", 2, EvalLevel::Info)
    } else {
        ("Knapp (<= 6 GB)", 1, EvalLevel::Warn)
    };

    let (disk_detected, disk_rating, disk_pts, disk_level, disk_impact) = if hw.has_hdd {
        (
            "HDD erkannt".to_string(),
            "Gedrosselt (HDD)",
            1,
            EvalLevel::Warn,
            if hw.ramdisk_available {
                "Drosselt nur Nicht-/r-Pfade auf Festplatte"
            } else {
                "Bremst parallele Scans -> drosselt Auto auf Sparsam"
            },
        )
    } else {
        (
            "SSD / NVMe".to_string(),
            "Schnell (SSD/NVMe)",
            3,
            EvalLevel::Ok,
            "Kein I/O-Engpass bei parallelen Scans",
        )
    };

    let mut rows = vec![
        HardwareEvalRow {
            criterion: "CPU-Kerne",
            detected: format!("{} logische Kerne", hw.logical_cores),
            rating: cpu_rating,
            points: cpu_pts,
            level: cpu_level,
            impact: "Bestimmt maximale parallele Worker-Threads",
        },
        HardwareEvalRow {
            criterion: "Arbeitsspeicher",
            detected: format!("{} GB RAM", hw.total_ram_gb),
            rating: ram_rating,
            points: ram_pts,
            level: ram_level,
            impact: "Puffer für parallele Hintergrund-Prozesse",
        },
    ];

    if hw.ramdisk_available {
        rows.push(HardwareEvalRow {
            criterion: "RAM-Disk (/r)",
            detected: "Aktiv (/r / R:\\)".to_string(),
            rating: "Optimal (RAM)",
            points: 3,
            level: EvalLevel::Ok,
            impact: "Volles Tempo für /r-Operationen ohne Disk-Limit",
        });
    }

    rows.push(HardwareEvalRow {
        criterion: "Festplatte (I/O)",
        detected: disk_detected,
        rating: disk_rating,
        points: disk_pts,
        level: disk_level,
        impact: disk_impact,
    });

    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_resource_hints_tiers() {
        const GIB: u64 = 1024 * 1024 * 1024;

        let low_cpu = classify_resource_hints(2, 16 * GIB, false);
        assert_eq!(low_cpu.tier, PerformanceTier::Low);
        assert_eq!(low_cpu.local_jobs, 1);
        assert_eq!(low_cpu.network_jobs, 2);

        let low_hdd = classify_resource_hints(8, 32 * GIB, true);
        assert_eq!(low_hdd.tier, PerformanceTier::Low);
        assert_eq!(low_hdd.local_jobs, 2);

        let balanced = classify_resource_hints(4, 8 * GIB, false);
        assert_eq!(balanced.tier, PerformanceTier::Balanced);
        assert_eq!(balanced.local_jobs, 4);
        assert_eq!(balanced.network_jobs, 3);

        let high = classify_resource_hints(16, 32 * GIB, false);
        assert_eq!(high.tier, PerformanceTier::High);
        assert_eq!(high.ramdisk_jobs, 8);
        assert_eq!(high.local_jobs, 6);
        assert_eq!(high.network_jobs, 4);
    }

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
