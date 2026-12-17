//! `kit-logging`: In-Memory Ringpuffer (`VecDeque`) + gepufferter File-Logger (`BufWriter`)
//! für Desktop-Anwendungen, integriert mit der offiziellen Rust `log`-Facade.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::Local;
use log::{Level, Log, Metadata, Record, SetLoggerError};

pub use log::LevelFilter;

/// Interne Grafik-/UI-/Netzwerk-Crates, deren `Info`/`Debug`/`Trace`-Meldungen
/// standardmäßig ausgeblendet werden (nur `Warn`/`Error` passieren), damit der
/// In-Memory-Ringpuffer und App-Logdateien übersichtlich bleiben.
pub const DEFAULT_NOISY_TARGETS: &[&str] = &[
    "wgpu",
    "naga",
    "iced",
    "cosmic_text",
    "winit",
    "sctk",
    "calloop",
    "zbus",
    "hyper",
    "h2",
    "rustls",
    "mio",
    "fontdb",
    "resvg",
    "usvg",
    "tiny_skia",
    "arboard",
    "notify",
    "polling",
    "async_io",
    "reqwest",
    "ureq",
    "tungstenite",
];

fn is_noisy_target(target: &str) -> bool {
    DEFAULT_NOISY_TARGETS.iter().any(|&prefix| {
        target == prefix
            || target
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with("::") || rest.starts_with('_'))
    })
}

/// Log-Stufen kompatibel mit Rust `log::Level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            LogLevel::Trace => "TRACE",
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        }
    }
}

impl From<Level> for LogLevel {
    fn from(l: Level) -> Self {
        match l {
            Level::Error => LogLevel::Error,
            Level::Warn => LogLevel::Warn,
            Level::Info => LogLevel::Info,
            Level::Debug => LogLevel::Debug,
            Level::Trace => LogLevel::Trace,
        }
    }
}

/// Ein einzelner Log-Eintrag für UI-Anzeige oder Formatierung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

impl LogEntry {
    /// Formatiert den Eintrag als einzeiligen Text (`[HH:MM:SS.mmm] [LEVEL] target: message`).
    pub fn format_line(&self) -> String {
        format!(
            "[{}] [{}] {}: {}",
            self.timestamp,
            self.level.as_str(),
            self.target,
            self.message
        )
    }

    /// Prüft, ob der Eintrag zur Suchanfrage (case-insensitiv über Target, Nachricht und Level) passt.
    pub fn matches_query(&self, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        self.message.to_lowercase().contains(query_lower)
            || self.target.to_lowercase().contains(query_lower)
            || self.level.as_str().to_lowercase().contains(query_lower)
    }
}

/// Zusammenfassung der aktuell im Ringpuffer befindlichen Log-Einträge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogCounts {
    pub total: usize,
    pub errors: usize,
    pub warns: usize,
    pub infos: usize,
    pub debugs: usize,
}

/// Konfigurationsoptionen für die Logger-Initialisierung.
#[derive(Debug, Clone)]
pub struct LoggerOptions {
    pub log_file: Option<PathBuf>,
    pub max_entries: usize,
    pub max_level: LevelFilter,
    pub truncate_on_init: bool,
}

impl Default for LoggerOptions {
    fn default() -> Self {
        Self {
            log_file: None,
            max_entries: 1000,
            max_level: LevelFilter::Info,
            truncate_on_init: false,
        }
    }
}

/// Der zentrale Logger mit `VecDeque`-Ringpuffer und gepuffertem Datei-Writer.
pub struct AppLogger {
    entries: Arc<Mutex<VecDeque<LogEntry>>>,
    max_entries: usize,
    file_sink: Mutex<Option<(PathBuf, BufWriter<File>)>>,
    filter_noisy_targets: AtomicBool,
}

fn open_log_writer(path: &PathBuf, truncate: bool) -> Option<BufWriter<File>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    opts.open(path).ok().map(|file| {
        let mut bw = BufWriter::new(file);
        let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        if truncate {
            let _ = writeln!(bw, "=== Session gestartet: {} ===", now);
        } else {
            let _ = writeln!(bw, "\n=== Session gestartet: {} ===", now);
        }
        let _ = bw.flush();
        bw
    })
}

impl AppLogger {
    pub fn new(log_file: Option<PathBuf>, max_entries: usize) -> Self {
        Self::with_options(log_file, max_entries, false)
    }

    pub fn with_options(
        log_file: Option<PathBuf>,
        max_entries: usize,
        truncate_on_init: bool,
    ) -> Self {
        let sink = log_file.and_then(|path| {
            open_log_writer(&path, truncate_on_init).map(|bw| (path, bw))
        });

        Self {
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(max_entries))),
            max_entries,
            file_sink: Mutex::new(sink),
            filter_noisy_targets: AtomicBool::new(true),
        }
    }

    /// Aktiviert oder deaktiviert die Dateiprotokollierung zur Laufzeit.
    /// Gibt `true` zurück, wenn die gewünschte Einstellung erfolgreich übernommen wurde.
    pub fn set_log_file(&self, log_file: Option<PathBuf>, truncate: bool) -> bool {
        let Ok(mut guard) = self.file_sink.lock() else {
            return false;
        };
        if let Some((_, ref mut old_writer)) = *guard {
            let _ = old_writer.flush();
        }
        match log_file {
            None => {
                *guard = None;
                true
            }
            Some(path) => {
                if !truncate {
                    if let Some((ref cur_path, _)) = *guard {
                        if cur_path == &path {
                            return true;
                        }
                    }
                }
                if let Some(bw) = open_log_writer(&path, truncate) {
                    *guard = Some((path, bw));
                    true
                } else {
                    *guard = None;
                    false
                }
            }
        }
    }

    /// `true`, wenn aktuell zusätzlich in eine Logdatei geschrieben wird.
    pub fn is_file_logging_enabled(&self) -> bool {
        self.file_sink
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    /// Pfad zur aktiven Logdatei, sofern Dateiprotokollierung aktiv ist.
    pub fn log_file_path(&self) -> Option<PathBuf> {
        self.file_sink
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(p, _)| p.clone()))
    }

    /// Steuert, ob bekannte laute Render-/Netzwerk-Crates (`wgpu`, `iced`, `hyper`, ...)
    /// unterhalb von `Warn` automatisch ausgeblendet werden (Standard: `true`).
    pub fn set_noise_filter(&self, enabled: bool) {
        self.filter_noisy_targets.store(enabled, Ordering::Relaxed);
    }

    /// Fügt einen Log-Eintrag direkt hinzu (thread-safe).
    pub fn add(&self, level: LogLevel, target: &str, message: &str) {
        let now = Local::now();
        let entry = LogEntry {
            timestamp: now.format("%H:%M:%S%.3f").to_string(),
            level,
            target: target.to_string(),
            message: message.to_string(),
        };

        if let Ok(mut sink_guard) = self.file_sink.lock() {
            if let Some((_, ref mut writer)) = *sink_guard {
                let full_ts = now.format("%Y-%m-%d %H:%M:%S%.3f");
                let _ = writeln!(
                    writer,
                    "[{}] [{}] {}: {}",
                    full_ts,
                    level.as_str(),
                    target,
                    message
                );
                let _ = writer.flush();
            }
        }

        if self.max_entries > 0 {
            if let Ok(mut lock) = self.entries.lock() {
                while lock.len() >= self.max_entries {
                    lock.pop_front();
                }
                lock.push_back(entry);
            }
        }
    }

    /// Anzahl der aktuell im Ringpuffer gespeicherten Einträge.
    pub fn len(&self) -> usize {
        self.entries.lock().map(|l| l.len()).unwrap_or(0)
    }

    /// `true`, wenn der Ringpuffer leer ist.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Zählt Einträge nach Log-Stufe für kompakte UI-Badges.
    pub fn counts(&self) -> LogCounts {
        let mut counts = LogCounts::default();
        if let Ok(lock) = self.entries.lock() {
            counts.total = lock.len();
            for e in lock.iter() {
                match e.level {
                    LogLevel::Error => counts.errors += 1,
                    LogLevel::Warn => counts.warns += 1,
                    LogLevel::Info => counts.infos += 1,
                    LogLevel::Debug | LogLevel::Trace => counts.debugs += 1,
                }
            }
        }
        counts
    }

    /// Liefert den zuletzt geschriebenen Log-Eintrag (z. B. für eine kompakte Statusleiste).
    pub fn latest_entry(&self) -> Option<LogEntry> {
        self.entries.lock().ok().and_then(|l| l.back().cloned())
    }

    /// Holt alle Einträge, optional gefiltert nach Mindest-Stufe.
    pub fn get_entries(&self, min_level: Option<LogLevel>) -> Vec<LogEntry> {
        if let Ok(lock) = self.entries.lock() {
            match min_level {
                None => lock.iter().cloned().collect(),
                Some(min) => lock.iter().filter(|e| e.level >= min).cloned().collect(),
            }
        } else {
            Vec::new()
        }
    }

    /// Holt Einträge gefiltert nach optionaler Mindest-Stufe und Suchbegriff (Target/Nachricht/Level).
    pub fn get_filtered_entries(&self, min_level: Option<LogLevel>, query: &str) -> Vec<LogEntry> {
        let q = query.trim().to_lowercase();
        if let Ok(lock) = self.entries.lock() {
            lock.iter()
                .filter(|e| min_level.is_none_or(|min| e.level >= min))
                .filter(|e| e.matches_query(&q))
                .cloned()
                .collect()
        } else {
            Vec::new()
        }
    }

    /// Formatiert die Log-Einträge als mehrzeiligen String.
    pub fn format_text(&self, min_level: Option<LogLevel>) -> String {
        self.get_entries(min_level)
            .iter()
            .map(LogEntry::format_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Formatiert gefilterte Log-Einträge als mehrzeiligen String.
    pub fn format_filtered_text(&self, min_level: Option<LogLevel>, query: &str) -> String {
        self.get_filtered_entries(min_level, query)
            .iter()
            .map(LogEntry::format_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Leert den In-Memory Puffer.
    pub fn clear(&self) {
        if let Ok(mut lock) = self.entries.lock() {
            lock.clear();
        }
    }
}

impl Log for AppLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        if self.filter_noisy_targets.load(Ordering::Relaxed)
            && metadata.level() > Level::Warn
            && is_noisy_target(metadata.target())
        {
            return false;
        }
        true
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let level = LogLevel::from(record.level());
            let target = record.target();
            let msg = format!("{}", record.args());
            self.add(level, target, &msg);
        }
    }

    fn flush(&self) {
        if let Ok(mut sink_guard) = self.file_sink.lock() {
            if let Some((_, ref mut writer)) = *sink_guard {
                let _ = writer.flush();
            }
        }
    }
}

static GLOBAL_LOGGER: OnceLock<AppLogger> = OnceLock::new();

/// Initialisiert den globalen Logger und registriert ihn bei der `log`-Facade.
pub fn init_logger(
    log_file: Option<PathBuf>,
    max_entries: usize,
    max_level: LevelFilter,
) -> Result<&'static AppLogger, SetLoggerError> {
    init_logger_with_options(LoggerOptions {
        log_file,
        max_entries,
        max_level,
        truncate_on_init: false,
    })
}

/// Initialisiert den globalen Logger mit erweiterten Optionen (z. B. `truncate_on_init`).
pub fn init_logger_with_options(
    opts: LoggerOptions,
) -> Result<&'static AppLogger, SetLoggerError> {
    let max_level = opts.max_level;
    let logger = GLOBAL_LOGGER.get_or_init(|| {
        AppLogger::with_options(opts.log_file, opts.max_entries, opts.truncate_on_init)
    });
    log::set_logger(logger)?;
    log::set_max_level(max_level);
    Ok(logger)
}

/// Holt den globalen Logger (erzeugt einen Standard-Logger, falls noch nicht initiiert).
pub fn get_logger() -> &'static AppLogger {
    GLOBAL_LOGGER.get_or_init(|| AppLogger::new(None, 1000))
}

pub fn log_trace(target: &str, msg: &str) {
    get_logger().add(LogLevel::Trace, target, msg);
}

pub fn log_info(target: &str, msg: &str) {
    get_logger().add(LogLevel::Info, target, msg);
}

pub fn log_warn(target: &str, msg: &str) {
    get_logger().add(LogLevel::Warn, target, msg);
}

pub fn log_error(target: &str, msg: &str) {
    get_logger().add(LogLevel::Error, target, msg);
}

pub fn log_debug(target: &str, msg: &str) {
    get_logger().add(LogLevel::Debug, target, msg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_log(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("kit_logging_test_{name}_{nanos}.log"))
    }

    #[test]
    fn test_ring_buffer_and_level_filter() {
        let logger = AppLogger::new(None, 3);
        logger.add(LogLevel::Debug, "T0", "msg 0");
        logger.add(LogLevel::Info, "T1", "msg 1");
        logger.add(LogLevel::Warn, "T2", "msg 2");
        assert_eq!(logger.get_entries(None).len(), 3);

        // 4. Eintrag schiebt den ersten Eintrag in O(1) heraus
        logger.add(LogLevel::Error, "T3", "msg 3");
        let entries = logger.get_entries(None);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].message, "msg 1");
        assert_eq!(entries[2].message, "msg 3");

        let counts = logger.counts();
        assert_eq!(counts.total, 3);
        assert_eq!(counts.infos, 1);
        assert_eq!(counts.warns, 1);
        assert_eq!(counts.errors, 1);
        assert_eq!(logger.latest_entry().unwrap().message, "msg 3");

        // Filter nach Warn oder höher
        let warn_or_above = logger.get_entries(Some(LogLevel::Warn));
        assert_eq!(warn_or_above.len(), 2);
        assert_eq!(warn_or_above[0].level, LogLevel::Warn);
        assert_eq!(warn_or_above[1].level, LogLevel::Error);

        // Suchfilter
        let filtered = logger.get_filtered_entries(Some(LogLevel::Info), "t2");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].target, "T2");

        let text = logger.format_text(Some(LogLevel::Error));
        assert!(text.contains("[ERROR] T3: msg 3"));

        logger.clear();
        assert!(logger.get_entries(None).is_empty());
        assert!(logger.is_empty());
    }

    #[test]
    fn test_noisy_target_filter() {
        let logger = AppLogger::new(None, 10);
        let wgpu_info = log::Metadata::builder()
            .level(Level::Info)
            .target("wgpu_core::device")
            .build();
        let wgpu_warn = log::Metadata::builder()
            .level(Level::Warn)
            .target("wgpu_core::device")
            .build();
        let app_debug = log::Metadata::builder()
            .level(Level::Debug)
            .target("net_atlas::app")
            .build();

        assert!(!logger.enabled(&wgpu_info));
        assert!(logger.enabled(&wgpu_warn));
        assert!(logger.enabled(&app_debug));

        logger.set_noise_filter(false);
        assert!(logger.enabled(&wgpu_info));
    }

    #[test]
    fn test_truncate_on_init_and_log_path() {
        let log_path = unique_temp_log("truncate");
        std::fs::write(&log_path, "ALTER_INHALT_DER_WEG_MUSS\n").unwrap();

        let logger = AppLogger::with_options(Some(log_path.clone()), 10, true);
        assert_eq!(logger.log_file_path(), Some(log_path.clone()));
        logger.add(LogLevel::Info, "App", "Neuer Eintrag");
        logger.flush();

        let content = std::fs::read_to_string(&log_path).unwrap();
        assert!(!content.contains("ALTER_INHALT_DER_WEG_MUSS"));
        assert!(content.contains("Neuer Eintrag"));

        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn test_append_without_truncate() {
        let log_path = unique_temp_log("append");
        std::fs::write(&log_path, "BESTEHENDER_INHALT\n").unwrap();

        let logger = AppLogger::with_options(Some(log_path.clone()), 10, false);
        logger.add(LogLevel::Info, "App", "Angehaengt");
        logger.flush();

        let content = std::fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("BESTEHENDER_INHALT"));
        assert!(content.contains("Angehaengt"));

        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn test_runtime_toggle_file_logging() {
        let log_path = unique_temp_log("toggle");
        let logger = AppLogger::new(None, 10);
        assert!(!logger.is_file_logging_enabled());
        assert_eq!(logger.log_file_path(), None);

        logger.add(LogLevel::Info, "App", "Nur im Speicher");
        assert!(!log_path.exists());

        assert!(logger.set_log_file(Some(log_path.clone()), true));
        assert!(logger.is_file_logging_enabled());
        assert_eq!(logger.log_file_path(), Some(log_path.clone()));
        logger.add(LogLevel::Info, "App", "In Datei geschrieben");

        assert!(logger.set_log_file(None, false));
        assert!(!logger.is_file_logging_enabled());
        logger.add(LogLevel::Info, "App", "Wieder nur im Speicher");

        let content = std::fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("In Datei geschrieben"));
        assert!(!content.contains("Wieder nur im Speicher"));

        let _ = std::fs::remove_file(&log_path);
    }
}
