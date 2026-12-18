//! Einheitliche Betriebssystem-Registrierung („Öffnen mit“ & Desktop-Integration)
//! für Windows (Benutzer-Registry `HKCU\Software\Classes`) und Linux (XDG `.desktop` + Icons).
//!
//! ## Design-Prinzipien (Kit-Standard)
//! - **Per Default ausgeschaltet**: [`DesktopRegistrationPrefs::default`] setzt sowohl die
//!   automatische Start-Registrierung als auch die automatische Neuregistrierung auf `false`.
//! - **Neuregistrierung optional**: Selbst wenn eine Registrierung aktiv ist, wird ein
//!   veralteter Binary-Pfad nur dann automatisch überschrieben, wenn
//!   `auto_reregister_on_path_change == true` ist – ansonsten kann der Nutzer manuell über
//!   `register_app(spec, true)` neu registrieren.
//! - **Kein Admin/Root erforderlich**: Unter Windows wird ausschließlich in `HKCU\Software\Classes`
//!   geschrieben (ohne bestehende Standard-Apps zu überschreiben – via `Applications` &
//!   `OpenWithProgids`), unter Linux in `$XDG_DATA_HOME` bzw. `~/.local/share`.

use std::path::{Path, PathBuf};

/// Deklarative Beschreibung einer Desktop-App für die Betriebssystem-Registrierung.
#[derive(Debug, Clone)]
pub struct DesktopRegistrationSpec<'a> {
    /// Technische App-ID / Binärname (z. B. `"editor-iced"`, `"ccsva-iced"`).
    pub app_id: &'a str,
    /// Anzeigename im Betriebssystem (z. B. `"editor-iced"`, `"CCSVA (iced)"`).
    pub display_name: &'a str,
    /// Kurze Beschreibung (Linux `Comment=`, Windows-Beschreibung).
    pub comment: &'a str,
    /// Unterstützte Dateiendungen ohne führenden Punkt (z. B. `&["csv", "tsv", "ods"]`).
    pub file_extensions: &'a [&'a str],
    /// MIME-Typen für Linux `.desktop` `MimeType=...` (z. B. `&["text/csv", "text/plain"]`).
    pub mime_types: &'a [&'a str],
    /// Linux `.desktop` `Categories=...` (z. B. `&["Utility", "TextEditor"]`).
    pub categories: &'a [&'a str],
    /// Ob zusätzlich Ordner über Dateimanager/Kontextmenü geöffnet werden können.
    pub supports_directories: bool,
    /// Ob unter Windows zusätzlich ein eigener Explorer-Kontextmenü-Eintrag
    /// („Mit <display_name> öffnen“) für Dateien (und optional Ordner) angelegt werden soll.
    pub windows_context_menu: bool,
    /// Optionales skalierbares SVG-Icon (Linux `icons/hicolor/scalable/apps/<app_id>.svg`).
    pub icon_svg: Option<&'a [u8]>,
    /// Optionales 256×256 PNG-Icon (Linux `icons/hicolor/256x256/apps/<app_id>.png`).
    pub icon_png_256: Option<&'a [u8]>,
}

impl<'a> DesktopRegistrationSpec<'a> {
    /// Gibt eine kompakte, lesbare Zusammenfassung der registrierten Endungen zurück
    /// (z. B. `".csv, .tsv, .ods"`).
    pub fn extensions_summary(&self, max_items: usize) -> String {
        if self.file_extensions.is_empty() {
            return "Keine festen Dateiendungen".to_string();
        }
        let limit = max_items.max(1);
        let mut parts: Vec<String> = self
            .file_extensions
            .iter()
            .take(limit)
            .map(|e| format!(".{}", e.trim_start_matches('.')))
            .collect();
        if self.file_extensions.len() > limit {
            parts.push(format!("+{} weitere", self.file_extensions.len() - limit));
        }
        parts.join(", ")
    }
}

/// Persistierbare Benutzereinstellungen für die OS-Registrierung.
///
/// Standardmäßig sind **alle automatischen Registrierungen deaktiviert** (`false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DesktopRegistrationPrefs {
    /// Beim App-Start automatisch prüfen und registrieren, falls noch nicht registriert.
    /// Standard: `false` (ausgeschaltet).
    pub auto_register_on_startup: bool,
    /// Wenn `auto_register_on_startup` aktiv ist und sich der Pfad der ausführbaren Datei
    /// geändert hat, automatisch neu registrieren.
    /// Standard: `false` (Neuregistrierung bleibt optional).
    pub auto_reregister_on_path_change: bool,
}

/// Aktuell im Betriebssystem erkannter Registrierungsstatus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopRegistrationStatus {
    /// App ist aktuell nicht im System registriert.
    NotRegistered,
    /// App ist mit dem aktuellen Binary-Pfad registriert.
    Registered { exe_path: PathBuf },
    /// App ist registriert, zeigt aber auf einen anderen (veralteten) Binary-Pfad.
    OutdatedPath {
        registered_exe: PathBuf,
        current_exe: PathBuf,
    },
    /// Plattform wird aktuell nicht automatisch unterstützt (z. B. macOS).
    Unsupported,
}

impl DesktopRegistrationStatus {
    pub fn is_registered(&self) -> bool {
        matches!(self, Self::Registered { .. } | Self::OutdatedPath { .. })
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::NotRegistered => "Nicht registriert",
            Self::Registered { .. } => "Registriert",
            Self::OutdatedPath { .. } => "Pfad veraltet",
            Self::Unsupported => "Nicht unterstützt",
        }
    }
}

/// Ergebnis eines Registrierungs- oder Startup-Aufrufs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistrationOutcome {
    /// Neu im Betriebssystem registriert.
    Registered { exe_path: PathBuf },
    /// Bestehende Registrierung wurde explizit neu geschrieben / aktualisiert.
    Reregistered { exe_path: PathBuf },
    /// Bereits mit dem aktuellen Pfad registriert – keine Änderung nötig.
    AlreadyUpToDate { exe_path: PathBuf },
    /// Registrierung existiert mit anderem Pfad, wurde aber wegen optionaler
    /// Neuregistrierung nicht überschrieben.
    SkippedOutdatedPath {
        registered_exe: PathBuf,
        current_exe: PathBuf,
    },
    /// Plattform nicht unterstützt.
    Unsupported,
}

impl RegistrationOutcome {
    pub fn summary(&self) -> String {
        match self {
            Self::Registered { exe_path } => {
                format!("Registriert ({})", exe_path.display())
            }
            Self::Reregistered { exe_path } => {
                format!("Neu registriert ({})", exe_path.display())
            }
            Self::AlreadyUpToDate { .. } => "Bereits aktuell registriert".to_string(),
            Self::SkippedOutdatedPath { registered_exe, .. } => format!(
                "Bereits registriert unter {} (Neuregistrierung optional)",
                registered_exe.display()
            ),
            Self::Unsupported => {
                "Automatische OS-Registrierung auf dieser Plattform nicht unterstützt".to_string()
            }
        }
    }
}

/// Bereinigt Windows-Extended-Length-Präfixe (`\\?\` / `\\?\UNC\`).
pub fn clean_exe_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

fn current_clean_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Konnte eigenen Programmpfad nicht ermitteln: {e}"))?;
    Ok(clean_exe_path(&exe))
}

fn paths_match(a: &Path, b: &Path) -> bool {
    let a = clean_exe_path(a);
    let b = clean_exe_path(b);
    #[cfg(target_os = "windows")]
    {
        let sa = a.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        let sb = b.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        sa == sb
    }
    #[cfg(not(target_os = "windows"))]
    {
        a == b
    }
}

/// Extrahiert den Programmpfad aus einem Shell-Kommando wie `"C:\app\foo.exe" "%1"`
/// oder `"/usr/bin/foo" %F`.
pub fn extract_exe_from_command(cmd: &str) -> Option<PathBuf> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        if next == '"' || next == '\\' {
                            out.push(next);
                        } else {
                            out.push('\\');
                            out.push(next);
                        }
                    } else {
                        out.push('\\');
                    }
                }
                '"' => break,
                _ => out.push(c),
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(clean_exe_path(Path::new(&out)))
        }
    } else {
        let first = trimmed.split_whitespace().next()?;
        if first.is_empty() {
            None
        } else {
            Some(clean_exe_path(Path::new(first)))
        }
    }
}

/// Erzeugt den Inhalt einer Freedesktop-`.desktop`-Datei (Linux).
pub fn render_linux_desktop_entry(spec: &DesktopRegistrationSpec<'_>, exe_path: &Path) -> String {
    let exe_clean = clean_exe_path(exe_path);
    let exe_str = exe_clean.to_string_lossy();
    let escaped_exe = exe_str.replace('\\', r"\\").replace('"', r#"\""#);

    let mut categories = spec.categories.join(";");
    if !categories.is_empty() && !categories.ends_with(';') {
        categories.push(';');
    }

    let mut mimes: Vec<&str> = spec
        .mime_types
        .iter()
        .copied()
        .filter(|m| !m.trim().is_empty())
        .collect();
    if spec.supports_directories && !mimes.iter().any(|m| m.eq_ignore_ascii_case("inode/directory"))
    {
        mimes.push("inode/directory");
    }

    let mut out = String::new();
    out.push_str("[Desktop Entry]\n");
    out.push_str("Type=Application\n");
    out.push_str(&format!("Name={}\n", spec.display_name));
    if !spec.comment.is_empty() {
        out.push_str(&format!("Comment={}\n", spec.comment));
    }
    out.push_str(&format!("Exec=\"{escaped_exe}\" %F\n"));
    out.push_str(&format!("Icon={}\n", spec.app_id));
    out.push_str("Terminal=false\n");
    if !categories.is_empty() {
        out.push_str(&format!("Categories={categories}\n"));
    }
    if !mimes.is_empty() {
        out.push_str(&format!("MimeType={};\n", mimes.join(";")));
    }
    out.push_str("StartupNotify=true\n");
    out.push_str(&format!("StartupWMClass={}\n", spec.app_id));
    out
}

/// Liest den in einer Linux-`.desktop`-Datei hinterlegten Binary-Pfad aus der `Exec=`-Zeile.
pub fn parse_linux_desktop_exec(content: &str) -> Option<PathBuf> {
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Exec=") {
            return extract_exe_from_command(rest);
        }
    }
    None
}

/// Ermittelt den aktuellen Betriebssystem-Registrierungsstatus der App.
pub fn query_registration_status(spec: &DesktopRegistrationSpec<'_>) -> DesktopRegistrationStatus {
    #[cfg(target_os = "windows")]
    {
        windows_impl::query_status(spec)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::query_status(spec)
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
    {
        let _ = spec;
        DesktopRegistrationStatus::Unsupported
    }
}

/// Registriert die App im Betriebssystem für „Öffnen mit“ (und optional Kontextmenü / Desktop-Eintrag).
///
/// - `force_reregister == false`: Überschreibt keine bestehende Registrierung. Ist die App bereits
///   mit dem aktuellen Pfad registriert, wird [`RegistrationOutcome::AlreadyUpToDate`] geliefert;
///   bei veraltetem Pfad wird [`RegistrationOutcome::SkippedOutdatedPath`] geliefert.
/// - `force_reregister == true`: Schreibt alle Einträge mit dem aktuellen Programmpfad neu.
pub fn register_app(
    spec: &DesktopRegistrationSpec<'_>,
    force_reregister: bool,
) -> Result<RegistrationOutcome, String> {
    let status = query_registration_status(spec);
    match &status {
        DesktopRegistrationStatus::Unsupported => return Ok(RegistrationOutcome::Unsupported),
        DesktopRegistrationStatus::Registered { exe_path } if !force_reregister => {
            return Ok(RegistrationOutcome::AlreadyUpToDate {
                exe_path: exe_path.clone(),
            });
        }
        DesktopRegistrationStatus::OutdatedPath {
            registered_exe,
            current_exe,
        } if !force_reregister => {
            return Ok(RegistrationOutcome::SkippedOutdatedPath {
                registered_exe: registered_exe.clone(),
                current_exe: current_exe.clone(),
            });
        }
        _ => {}
    }

    let was_registered = status.is_registered();

    #[cfg(target_os = "windows")]
    let exe_path = windows_impl::register(spec)?;
    #[cfg(target_os = "linux")]
    let exe_path = linux_impl::register(spec)?;
    #[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
    let exe_path = {
        let _ = (spec, was_registered);
        return Ok(RegistrationOutcome::Unsupported);
    };

    if was_registered {
        Ok(RegistrationOutcome::Reregistered { exe_path })
    } else {
        Ok(RegistrationOutcome::Registered { exe_path })
    }
}

/// Entfernt die benutzerbezogene Betriebssystem-Registrierung der App wieder vollständig.
/// Gibt `Ok(true)` zurück, falls Einträge vorhanden waren und entfernt wurden.
pub fn unregister_app(spec: &DesktopRegistrationSpec<'_>) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::unregister(spec)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::unregister(spec)
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
    {
        let _ = spec;
        Ok(false)
    }
}

/// Führt die optionale Start-Registrierung anhand von [`DesktopRegistrationPrefs`] aus.
///
/// - Wenn `prefs.auto_register_on_startup == false` (Standard!), passiert **nichts** (`None`).
/// - Wenn `prefs.auto_register_on_startup == true`:
///   - Registriert die App, falls sie noch nicht registriert ist.
///   - Überschreibt einen veralteten Pfad nur dann, wenn `prefs.auto_reregister_on_path_change == true`.
pub fn apply_startup_registration(
    spec: &DesktopRegistrationSpec<'_>,
    prefs: DesktopRegistrationPrefs,
) -> Option<Result<RegistrationOutcome, String>> {
    if !prefs.auto_register_on_startup {
        return None;
    }
    Some(register_app(spec, prefs.auto_reregister_on_path_change))
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::*;
    use crate::no_window;
    use std::process::Command;

    fn prog_id_for(spec: &DesktopRegistrationSpec<'_>) -> String {
        let clean: String = spec
            .app_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
            .collect();
        format!("KitIced.{clean}")
    }

    fn reg_add_default(key: &str, data: &str) -> Result<(), String> {
        let mut cmd = Command::new("reg.exe");
        let output = no_window(&mut cmd)
            .args(["add", key, "/ve", "/t", "REG_SZ", "/d", data, "/f"])
            .output()
            .map_err(|e| format!("reg.exe konnte nicht gestartet werden: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Registry-Schreibfehler ({key}): {}", err.trim()));
        }
        Ok(())
    }

    fn reg_add_value(key: &str, name: &str, data: &str) -> Result<(), String> {
        let mut cmd = Command::new("reg.exe");
        let output = no_window(&mut cmd)
            .args(["add", key, "/v", name, "/t", "REG_SZ", "/d", data, "/f"])
            .output()
            .map_err(|e| format!("reg.exe konnte nicht gestartet werden: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "Registry-Schreibfehler ({key}\\{name}): {}",
                err.trim()
            ));
        }
        Ok(())
    }

    fn reg_delete_key(key: &str) -> bool {
        let mut cmd = Command::new("reg.exe");
        no_window(&mut cmd)
            .args(["delete", key, "/f"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn reg_delete_value(key: &str, name: &str) -> bool {
        let mut cmd = Command::new("reg.exe");
        no_window(&mut cmd)
            .args(["delete", key, "/v", name, "/f"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn reg_query_default(key: &str) -> Option<String> {
        let mut cmd = Command::new("reg.exe");
        let output = no_window(&mut cmd)
            .args(["query", key, "/ve"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if let Some(idx) = line.find("REG_SZ") {
                let val = line[idx + "REG_SZ".len()..].trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
        None
    }

    fn notify_shell_assoc_changed() {
        #[link(name = "shell32")]
        extern "system" {
            fn SHChangeNotify(
                w_event_id: i32,
                u_flags: u32,
                dw_item1: *const std::ffi::c_void,
                dw_item2: *const std::ffi::c_void,
            );
        }
        const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
        const SHCNF_IDLIST: u32 = 0x0000;
        // SAFETY: SHChangeNotify with SHCNE_ASSOCCHANGED + null pointers is the documented
        // Win32 call to invalidate Explorer's file-association icon/menu cache.
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }

    pub fn query_status(spec: &DesktopRegistrationSpec<'_>) -> DesktopRegistrationStatus {
        let prog_id = prog_id_for(spec);
        let cmd_key = format!(r"HKCU\Software\Classes\{prog_id}\shell\open\command");
        let Some(cmd_str) = reg_query_default(&cmd_key) else {
            return DesktopRegistrationStatus::NotRegistered;
        };
        let Some(registered_exe) = extract_exe_from_command(&cmd_str) else {
            return DesktopRegistrationStatus::NotRegistered;
        };
        let Ok(current_exe) = current_clean_exe() else {
            return DesktopRegistrationStatus::Registered {
                exe_path: registered_exe,
            };
        };
        if paths_match(&registered_exe, &current_exe) {
            DesktopRegistrationStatus::Registered {
                exe_path: registered_exe,
            }
        } else {
            DesktopRegistrationStatus::OutdatedPath {
                registered_exe,
                current_exe,
            }
        }
    }

    pub fn register(spec: &DesktopRegistrationSpec<'_>) -> Result<PathBuf, String> {
        let exe_path = current_clean_exe()?;
        let exe_str = exe_path.to_string_lossy().into_owned();
        let exe_name = exe_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{}.exe", spec.app_id));

        let prog_id = prog_id_for(spec);
        let open_cmd = format!("\"{exe_str}\" \"%1\"");
        let icon_ref = format!("\"{exe_str}\",0");

        // 1. ProgID für OpenWithProgids (überschreibt keine Standard-Apps)
        let prog_key = format!(r"HKCU\Software\Classes\{prog_id}");
        reg_add_default(&prog_key, spec.display_name)?;
        reg_add_value(&prog_key, "FriendlyTypeName", spec.display_name)?;
        reg_add_default(&format!(r"{prog_key}\DefaultIcon"), &icon_ref)?;
        reg_add_default(&format!(r"{prog_key}\shell\open\command"), &open_cmd)?;

        // 2. Applications\<exe_name> für Windows „Öffnen mit“
        let app_key = format!(r"HKCU\Software\Classes\Applications\{exe_name}");
        reg_add_value(&app_key, "FriendlyAppName", spec.display_name)?;
        reg_add_default(&format!(r"{app_key}\DefaultIcon"), &icon_ref)?;
        reg_add_value(
            &format!(r"{app_key}\shell\open"),
            "FriendlyAppName",
            spec.display_name,
        )?;
        reg_add_default(&format!(r"{app_key}\shell\open\command"), &open_cmd)?;

        // 3. Dateiendungen unter SupportedTypes & OpenWithProgids eintragen
        let supported_key = format!(r"{app_key}\SupportedTypes");
        for ext in spec.file_extensions {
            let trimmed = ext.trim().trim_start_matches('.');
            if trimmed.is_empty() {
                continue;
            }
            let dot_ext = format!(".{trimmed}");
            reg_add_value(&supported_key, &dot_ext, "")?;
            let owp_key = format!(r"HKCU\Software\Classes\{dot_ext}\OpenWithProgids");
            reg_add_value(&owp_key, &prog_id, "")?;
        }

        // 4. Optional: Windows Explorer Kontextmenü („Mit <App> öffnen“)
        if spec.windows_context_menu {
            let label = format!("Mit {} öffnen", spec.display_name);
            let file_ctx = format!(r"HKCU\Software\Classes\*\shell\{}", spec.app_id);
            reg_add_default(&file_ctx, &label)?;
            reg_add_value(&file_ctx, "Icon", &icon_ref)?;
            reg_add_default(&format!(r"{file_ctx}\command"), &open_cmd)?;

            if spec.supports_directories {
                let dir_ctx = format!(r"HKCU\Software\Classes\Directory\shell\{}", spec.app_id);
                reg_add_default(&dir_ctx, &label)?;
                reg_add_value(&dir_ctx, "Icon", &icon_ref)?;
                reg_add_default(&format!(r"{dir_ctx}\command"), &open_cmd)?;

                let bg_ctx = format!(
                    r"HKCU\Software\Classes\Directory\Background\shell\{}",
                    spec.app_id
                );
                let bg_cmd = format!("\"{exe_str}\" \"%V\"");
                reg_add_default(&bg_ctx, &label)?;
                reg_add_value(&bg_ctx, "Icon", &icon_ref)?;
                reg_add_default(&format!(r"{bg_ctx}\command"), &bg_cmd)?;
            }
        }

        notify_shell_assoc_changed();
        Ok(exe_path)
    }

    pub fn unregister(spec: &DesktopRegistrationSpec<'_>) -> Result<bool, String> {
        let prog_id = prog_id_for(spec);
        let mut removed_any = false;

        // Falls unter einem anderen Exe-Namen registriert, auch diesen aufräumen
        if let DesktopRegistrationStatus::Registered { exe_path }
        | DesktopRegistrationStatus::OutdatedPath {
            registered_exe: exe_path,
            ..
        } = query_status(spec)
        {
            if let Some(old_name) = exe_path.file_name().and_then(|n| n.to_str()) {
                removed_any |= reg_delete_key(&format!(
                    r"HKCU\Software\Classes\Applications\{old_name}"
                ));
            }
        }

        if let Ok(cur_exe) = current_clean_exe() {
            if let Some(cur_name) = cur_exe.file_name().and_then(|n| n.to_str()) {
                removed_any |= reg_delete_key(&format!(
                    r"HKCU\Software\Classes\Applications\{cur_name}"
                ));
            }
        }

        removed_any |= reg_delete_key(&format!(r"HKCU\Software\Classes\{prog_id}"));

        for ext in spec.file_extensions {
            let trimmed = ext.trim().trim_start_matches('.');
            if trimmed.is_empty() {
                continue;
            }
            let owp_key = format!(r"HKCU\Software\Classes\.{trimmed}\OpenWithProgids");
            removed_any |= reg_delete_value(&owp_key, &prog_id);
        }

        removed_any |= reg_delete_key(&format!(r"HKCU\Software\Classes\*\shell\{}", spec.app_id));
        removed_any |= reg_delete_key(&format!(
            r"HKCU\Software\Classes\Directory\shell\{}",
            spec.app_id
        ));
        removed_any |= reg_delete_key(&format!(
            r"HKCU\Software\Classes\Directory\Background\shell\{}",
            spec.app_id
        ));

        if removed_any {
            notify_shell_assoc_changed();
        }
        Ok(removed_any)
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::*;
    use crate::find_in_path;
    use std::process::Command;

    fn xdg_data_home() -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }

    fn desktop_file_path(data_home: &Path, app_id: &str) -> PathBuf {
        data_home
            .join("applications")
            .join(format!("{app_id}.desktop"))
    }

    fn svg_icon_path(data_home: &Path, app_id: &str) -> PathBuf {
        data_home
            .join("icons/hicolor/scalable/apps")
            .join(format!("{app_id}.svg"))
    }

    fn png_icon_path(data_home: &Path, app_id: &str) -> PathBuf {
        data_home
            .join("icons/hicolor/256x256/apps")
            .join(format!("{app_id}.png"))
    }

    fn refresh_xdg_caches(data_home: &Path) {
        let apps_dir = data_home.join("applications");
        if let Some(bin) = find_in_path("update-desktop-database") {
            let _ = Command::new(bin).arg(&apps_dir).output();
        }
        let hicolor_dir = data_home.join("icons/hicolor");
        if hicolor_dir.exists() {
            if let Some(bin) = find_in_path("gtk-update-icon-cache") {
                let _ = Command::new(bin)
                    .args(["-f", "-t"])
                    .arg(&hicolor_dir)
                    .output();
            }
        }
    }

    pub fn query_status(spec: &DesktopRegistrationSpec<'_>) -> DesktopRegistrationStatus {
        let Some(data_home) = xdg_data_home() else {
            return DesktopRegistrationStatus::NotRegistered;
        };
        let desktop_path = desktop_file_path(&data_home, spec.app_id);
        let Ok(content) = std::fs::read_to_string(&desktop_path) else {
            return DesktopRegistrationStatus::NotRegistered;
        };
        let Some(registered_exe) = parse_linux_desktop_exec(&content) else {
            return DesktopRegistrationStatus::NotRegistered;
        };
        let Ok(current_exe) = current_clean_exe() else {
            return DesktopRegistrationStatus::Registered {
                exe_path: registered_exe,
            };
        };
        if paths_match(&registered_exe, &current_exe) {
            DesktopRegistrationStatus::Registered {
                exe_path: registered_exe,
            }
        } else {
            DesktopRegistrationStatus::OutdatedPath {
                registered_exe,
                current_exe,
            }
        }
    }

    pub fn register(spec: &DesktopRegistrationSpec<'_>) -> Result<PathBuf, String> {
        let data_home = xdg_data_home()
            .ok_or_else(|| "Konnte XDG_DATA_HOME / HOME nicht ermitteln.".to_string())?;
        let exe_path = current_clean_exe()?;

        if let Some(svg) = spec.icon_svg {
            let p = svg_icon_path(&data_home, spec.app_id);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Icon-Ordner konnte nicht erstellt werden: {e}"))?;
            }
            std::fs::write(&p, svg)
                .map_err(|e| format!("SVG-Icon konnte nicht geschrieben werden: {e}"))?;
        }

        if let Some(png) = spec.icon_png_256 {
            let p = png_icon_path(&data_home, spec.app_id);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Icon-Ordner konnte nicht erstellt werden: {e}"))?;
            }
            std::fs::write(&p, png)
                .map_err(|e| format!("PNG-Icon konnte nicht geschrieben werden: {e}"))?;
        }

        let desktop_path = desktop_file_path(&data_home, spec.app_id);
        if let Some(parent) = desktop_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("applications-Ordner konnte nicht erstellt werden: {e}"))?;
        }
        let content = render_linux_desktop_entry(spec, &exe_path);
        std::fs::write(&desktop_path, content)
            .map_err(|e| format!(".desktop-Datei konnte nicht geschrieben werden: {e}"))?;

        refresh_xdg_caches(&data_home);
        Ok(exe_path)
    }

    pub fn unregister(spec: &DesktopRegistrationSpec<'_>) -> Result<bool, String> {
        let Some(data_home) = xdg_data_home() else {
            return Ok(false);
        };
        let mut removed_any = false;
        for p in [
            desktop_file_path(&data_home, spec.app_id),
            svg_icon_path(&data_home, spec.app_id),
            png_icon_path(&data_home, spec.app_id),
        ] {
            if p.exists() {
                std::fs::remove_file(&p)
                    .map_err(|e| format!("Konnte {} nicht entfernen: {e}", p.display()))?;
                removed_any = true;
            }
        }
        if removed_any {
            refresh_xdg_caches(&data_home);
        }
        Ok(removed_any)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> DesktopRegistrationSpec<'static> {
        DesktopRegistrationSpec {
            app_id: "editor-iced",
            display_name: "editor-iced",
            comment: "Leichtgewichtiger Editor",
            file_extensions: &["txt", "json", "toml"],
            mime_types: &["text/plain", "application/json"],
            categories: &["Utility", "TextEditor"],
            supports_directories: true,
            windows_context_menu: true,
            icon_svg: None,
            icon_png_256: None,
        }
    }

    #[test]
    fn test_default_prefs_disabled() {
        let prefs = DesktopRegistrationPrefs::default();
        assert!(!prefs.auto_register_on_startup);
        assert!(!prefs.auto_reregister_on_path_change);

        let spec = sample_spec();
        assert!(apply_startup_registration(&spec, prefs).is_none());
    }

    #[test]
    fn test_extract_exe_from_command() {
        let win = extract_exe_from_command(r#""C:\Program Files\Editor\editor-iced.exe" "%1""#);
        assert_eq!(
            win,
            Some(PathBuf::from(r"C:\Program Files\Editor\editor-iced.exe"))
        );

        let lin = extract_exe_from_command(r#""/home/user/my apps/editor-iced" %F"#);
        assert_eq!(lin, Some(PathBuf::from("/home/user/my apps/editor-iced")));

        let unquoted = extract_exe_from_command("/usr/local/bin/editor-iced %F");
        assert_eq!(unquoted, Some(PathBuf::from("/usr/local/bin/editor-iced")));
    }

    #[test]
    fn test_render_and_parse_linux_desktop_entry() {
        let spec = sample_spec();
        let exe = Path::new("/opt/apps/editor-iced");
        let rendered = render_linux_desktop_entry(&spec, exe);

        assert!(rendered.contains("Name=editor-iced\n"));
        assert!(rendered.contains("Exec=\"/opt/apps/editor-iced\" %F\n"));
        assert!(rendered.contains("Categories=Utility;TextEditor;\n"));
        assert!(rendered.contains("MimeType=text/plain;application/json;inode/directory;\n"));
        assert!(rendered.contains("StartupWMClass=editor-iced\n"));

        let parsed = parse_linux_desktop_exec(&rendered);
        assert_eq!(parsed, Some(PathBuf::from("/opt/apps/editor-iced")));
    }

    #[test]
    fn test_clean_exe_path() {
        assert_eq!(
            clean_exe_path(Path::new(r"\\?\R:\git\editor-iced\editor-iced.exe")),
            PathBuf::from(r"R:\git\editor-iced\editor-iced.exe")
        );
        assert_eq!(
            clean_exe_path(Path::new(r"\\?\UNC\server\share\app.exe")),
            PathBuf::from(r"\\server\share\app.exe")
        );
    }

    #[test]
    fn test_extensions_summary() {
        let spec = sample_spec();
        assert_eq!(spec.extensions_summary(5), ".txt, .json, .toml");
        assert_eq!(spec.extensions_summary(2), ".txt, .json, +1 weitere");
    }
}
