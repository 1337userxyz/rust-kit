# AGENT_NOTES — rust-kit Updates

## Neues Crate: `kit-system` (`crates/kit-system`)
Plattformübergreifende Live-System- & Hardware-Telemetrie auf Basis von `sysinfo = "0.33"`:
- `HardwareCollector`: Persistenter Collector für akkurate CPU-% (gesamt & pro Kern), RAM/Swap, Netzwerk-RX/TX-Rate (`bytes/s`) und Laufwerke (`DiskSnapshot`).
- `PerformanceSnapshot` & `PerformanceHistory` (60-Sample-Ringbuffer).
- Format-Helper: `format_bytes`, `format_rate`, `format_duration`.

Bereits genutzt von `admin-workbench` (Dashboard-Live-KPIs) und `aw-taskmgr`.
