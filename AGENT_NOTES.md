# AGENT_NOTES — rust-kit Updates

## Finalisierung: `kit-fs` (`crates/kit-fs`) & `kit-dialog` (`crates/kit-dialog`)
- **Modulare Struktur in `kit-fs/src/configs/`:** `mod.rs`, `domain.rs`, `resolution.rs`, `remote_cache.rs`. Der ungenutzte Legacy-`ConfigStore` wurde vollständig entfernt; alle Apps nutzen `DomainWorkspace`.
- **Echte `R:`-Prüfung (`drive_r_exists()`):** `resolve_base_root` / `DomainWorkspace::for_app*` prüfen jetzt, ob Laufwerk `R:\` tatsächlich existiert (nicht mehr nur, ob die `.exe` auf `R:` liegt).
- **Finaler Pro-Datei-Config-Flow (`DomainWorkspace::resolve_file` & `resolve_file_with_prompt`):**
  1. **`R:` existiert:** Zuerst auf `R:` suchen (`FoundLocal`) → bei Fehlen gecacht auf `H:\sbetge` suchen und nach `R:` kopieren (`CopiedFromRemote`) → fehlt die Datei auf beiden, erfolgt **keine** stille Erstellung, sondern einmalig `NeedsCreateConfirmation` (über `ConfigPrompter::confirm_create_on_r`).
  2. **`R:` existiert nicht:** Kein stilles Laden aus dem App-Verzeichnis und kein stilles Kopieren. Prüft gecacht, ob die Datei auf `H:` vorliegt (`LocateConfigRequest::remote_source`): falls ja, wird dem Nutzer direkte Nutzung auf `H:` (`UseRemoteDirect`) oder Kopieren an einen Wunschort + Nutzung der Kopie (`CopyRemoteTo`) angeboten; sonst Dateisuche oder Neuerstellung (Startpunkt immer `app_dir`).
  3. **Session-Merkliste pro Datei:** `register_user_file`, `create_file_at`, `mark_file_declined`, `reset_file_decision` verhindern Mehrfach-Rückfragen innerhalb einer Session und behandeln jede Konfigurationsdatei einzeln.
- **`kit-dialog::RfdConfigPrompter`:** Fertige native `rfd`-Implementierung von `ConfigPrompter` sowie `PickRequest`-Builder (`pick_existing_config_request`, `pick_create_config_request`, `pick_existing_for_r_request`) für non-blocking Iced-Apps.
- **Härtungen in `kit-fs`:** UTF-8-sicheres & Same-OS-korrektes `map_from`, kollisionsfreies `write_atomic` mit Cleanup im Fehlerfall, `format_bytes` für `< 1 KB`, `appdirs::resolve_log_file`, dynamische App-Erkennung in `discover_local_domains`, gecachtes `with_domain_unc_fallback`.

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

## Erweiterung: `kit-launcher` (`desktop_registration`)
Einheitlicher Standard für Betriebssystem-Registrierung („Öffnen mit“ / Desktop-Integration) unter Windows (`HKCU\Software\Classes`, ohne Admin-Rechte und ohne Überschreiben bestehender Standard-Apps) und Linux (XDG `.desktop` mit `%F` & `MimeType=` + Icons):
- `DesktopRegistrationSpec`, `DesktopRegistrationPrefs`, `DesktopRegistrationStatus`, `RegistrationOutcome`
- `query_registration_status`, `register_app(spec, force_reregister)`, `unregister_app`, `apply_startup_registration`
- **Standard:** Sowohl `auto_register_on_startup` als auch `auto_reregister_on_path_change` sind per Default `false` (Registrierung ausgeschaltet, Neuregistrierung optional).