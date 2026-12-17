# AGENT_NOTES — rust-kit Updates

## Neues Crate: `kit-system` (`crates/kit-system`)
Plattformübergreifende Live-System- & Hardware-Telemetrie auf Basis von `sysinfo = "0.33"`:
- `HardwareCollector`: Persistenter Collector für akkurate CPU-% (gesamt & pro Kern), RAM/Swap, Netzwerk-RX/TX-Rate (`bytes/s`) und Laufwerke (`DiskSnapshot`).
- `PerformanceSnapshot` & `PerformanceHistory` (60-Sample-Ringbuffer).
- Format-Helper: `format_bytes`, `format_rate`, `format_duration`.

Bereits genutzt von `admin-workbench` (Dashboard-Live-KPIs) und `aw-taskmgr`.

## Erweiterung: `kit-logging` (`crates/kit-logging`)
- Automatischer Rauschfilter für interne Render-/UI-/Netzwerk-Crates (`wgpu`, `naga`, `iced`, `cosmic_text`, `winit`, `hyper`, `rustls`, …): unterhalb von `Warn` werden sie standardmäßig ausgeblendet (über `AppLogger::set_noise_filter(bool)` umschaltbar), sodass `LevelFilter::Debug` im Ringpuffer und in der Logdatei sauber nutzbar bleibt.
- Neue Abfrage-/UI-Helper auf `AppLogger`: `log_file_path()`, `len()`, `is_empty()`, `counts() -> LogCounts`, `latest_entry()`, `get_filtered_entries(min_level, query)` und `format_filtered_text(min_level, query)`.
- Zusätzlich `log_trace` und Re-Export von `log::LevelFilter`.