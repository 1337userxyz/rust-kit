//! `kit-dialog::config_prompter`: Fertige `rfd`-Implementierung von [`kit_fs::configs::ConfigPrompter`]
//! sowie `PickRequest`-Builder für non-blocking GUI-Apps (z. B. Iced).

use std::path::Path;

use kit_fs::configs::{
    ConfigPrompter, CreateOnRDecision, CreateOnRRequest, LocateConfigDecision, LocateConfigRequest,
};

use crate::{ensure_dialog_ready, PickRequest};

const BTN_CREATE_ON_R: &str = "Auf R: erstellen";
const BTN_LOCATE_EXISTING: &str = "Datei suchen…";
const BTN_CREATE_NEW: &str = "Neu erstellen…";
const BTN_USE_REMOTE_DIRECT: &str = "Direkt nutzen";
const BTN_COPY_REMOTE: &str = "Kopieren & nutzen…";
const BTN_SKIP: &str = "Überspringen";

/// Fügt basierend auf der Dateiendung (z. B. `.json`, `.xml`, `.csv`) einen passenden Dateifilter
/// sowie optional eine Default-Endung zum [`PickRequest`] hinzu.
fn apply_file_filter(mut req: PickRequest, file_name: &str, set_default_ext: bool) -> PickRequest {
    if let Some(ext) = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        let label = match ext.as_str() {
            "json" => "JSON-Konfiguration",
            "toml" => "TOML-Konfiguration",
            "yaml" | "yml" => "YAML-Konfiguration",
            "xml" => "XML-Konfiguration",
            "csv" => "CSV-Datei",
            "ini" | "cfg" => "Konfigurationsdatei",
            _ => "Konfigurationsdatei",
        };
        req = req.add_filter(label, &[ext.as_str()]);
        if set_default_ext {
            req = req.default_extension(ext);
        }
    }
    req.add_filter("Alle Dateien", &["*"])
}

/// Erstellt einen vorkonfigurierten [`PickRequest`] (Öffnen-Dialog) zum Suchen einer bestehenden
/// Konfigurationsdatei ohne Laufwerk `R:`. Startverzeichnis ist immer `req.start_dir` (`app_dir`).
pub fn pick_existing_config_request(req: &LocateConfigRequest) -> PickRequest {
    let base = PickRequest::file()
        .title(format!(
            "Konfigurationsdatei suchen: {}",
            req.file_display_name()
        ))
        .start_dir(&req.start_dir);
    apply_file_filter(base, &req.suggested_file_name, false)
}

/// Erstellt einen vorkonfigurierten [`PickRequest`] (Speichern-Dialog) zum Festlegen des Speicherorts
/// einer neuen Konfigurationsdatei ohne Laufwerk `R:`. Startverzeichnis ist immer `req.start_dir` (`app_dir`).
pub fn pick_create_config_request(req: &LocateConfigRequest) -> PickRequest {
    let base = PickRequest::save()
        .title(format!(
            "Neue Konfigurationsdatei erstellen: {}",
            req.file_display_name()
        ))
        .start_dir(&req.start_dir)
        .default_name(&req.suggested_file_name);
    apply_file_filter(base, &req.suggested_file_name, true)
}

/// Erstellt einen vorkonfigurierten [`PickRequest`] (Speichern-Dialog) zum Festlegen des Wunschorts,
/// an den eine auf `H:` gefundene Konfigurationsdatei kopiert werden soll.
/// Startverzeichnis ist immer `req.start_dir` (`app_dir`).
pub fn pick_copy_remote_config_request(req: &LocateConfigRequest) -> PickRequest {
    let base = PickRequest::save()
        .title(format!(
            "Kopie von H: speichern unter: {}",
            req.file_display_name()
        ))
        .start_dir(&req.start_dir)
        .default_name(&req.suggested_file_name);
    apply_file_filter(base, &req.suggested_file_name, true)
}

/// Erstellt einen vorkonfigurierten [`PickRequest`] zum Auswählen einer bestehenden Datei,
/// wenn `R:` zwar existiert, der Nutzer die fehlende Konfig aber manuell auswählen möchte.
pub fn pick_existing_for_r_request(req: &CreateOnRRequest) -> PickRequest {
    let file_name = req
        .rel_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| req.file_display_name());
    let base = PickRequest::file()
        .title(format!(
            "Bestehende Konfigurationsdatei wählen: {}",
            req.file_display_name()
        ))
        .start_dir(&req.app_dir);
    apply_file_filter(base, &file_name, false)
}

/// Native `rfd`-Implementierung von [`ConfigPrompter`]:
/// - Bei vorhandenem `R:` (aber Datei fehlt auf `R:` und `H:`): fragt einmalig per Dialog, ob die
///   neue Standard-Konfig auf `R:` angelegt, eine bestehende Datei gesucht oder übersprungen werden soll.
/// - Ohne `R:`, aber Datei liegt auf `H:`: bietet an, die Datei direkt auf `H:` zu verwenden oder sie
///   an einen Wunschort (Startordner `app_dir`) zu kopieren und die Kopie zu verwenden.
/// - Ohne `R:` und ohne Fund auf `H:`: fragt pro Konfigurationsdatei, ob eine bestehende Datei gewählt
///   oder eine neue erstellt werden soll — Startverzeichnis ist immer `req.start_dir` (`app_dir`).
#[derive(Debug, Clone, Default)]
pub struct RfdConfigPrompter {
    app_title: Option<String>,
}

impl RfdConfigPrompter {
    pub fn new() -> Self {
        Self { app_title: None }
    }

    /// Setzt einen optionalen App-Namen als Präfix für die Dialogtitel.
    pub fn with_app_title(mut self, title: impl Into<String>) -> Self {
        let t = title.into();
        self.app_title = if t.trim().is_empty() { None } else { Some(t) };
        self
    }

    fn format_title(&self, base: &str) -> String {
        match &self.app_title {
            Some(app) => format!("{app} – {base}"),
            None => base.to_string(),
        }
    }
}

impl ConfigPrompter for RfdConfigPrompter {
    fn confirm_create_on_r(&mut self, req: &CreateOnRRequest) -> CreateOnRDecision {
        ensure_dialog_ready();

        let remote_hint = if req.remote_checked {
            "weder auf Laufwerk R: noch auf dem Netzlaufwerk H:"
        } else {
            "nicht auf Laufwerk R: (Netzlaufwerk H: war nicht erreichbar)"
        };

        let description = format!(
            "Die benötigte Konfigurationsdatei „{}“ wurde {remote_hint} gefunden.\n\n\
             Soll eine neue Standard-Konfiguration auf R: erstellt werden?\n\
             Zielpfad: {}",
            req.file_display_name(),
            req.target_path.display()
        );

        let choice = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Info)
            .set_title(self.format_title("Konfiguration nicht gefunden"))
            .set_description(description)
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                BTN_CREATE_ON_R.to_string(),
                BTN_LOCATE_EXISTING.to_string(),
                BTN_SKIP.to_string(),
            ))
            .show();

        match choice {
            rfd::MessageDialogResult::Yes => CreateOnRDecision::CreateOnR,
            rfd::MessageDialogResult::Custom(ref s) if s == BTN_CREATE_ON_R => {
                CreateOnRDecision::CreateOnR
            }
            rfd::MessageDialogResult::No => pick_existing_for_r_request(req)
                .pick_sync()
                .map(CreateOnRDecision::UseExisting)
                .unwrap_or(CreateOnRDecision::Skip),
            rfd::MessageDialogResult::Custom(ref s) if s == BTN_LOCATE_EXISTING => {
                pick_existing_for_r_request(req)
                    .pick_sync()
                    .map(CreateOnRDecision::UseExisting)
                    .unwrap_or(CreateOnRDecision::Skip)
            }
            _ => CreateOnRDecision::Skip,
        }
    }

    fn locate_or_create_without_r(&mut self, req: &LocateConfigRequest) -> LocateConfigDecision {
        ensure_dialog_ready();

        // Fall A: R: fehlt, aber die Datei liegt auf dem Netzlaufwerk (H:) vor ->
        // anbieten, sie direkt zu verwenden oder an einen Wunschort (Startordner: app_dir) zu kopieren.
        if let Some(ref remote_path) = req.remote_source {
            let description = format!(
                "Das RAM-Laufwerk R: ist auf diesem System nicht vorhanden.\n\n\
                 Die Konfigurationsdatei „{}“ wurde jedoch auf dem Netzlaufwerk gefunden:\n\
                 {}\n\n\
                 Möchten Sie diese Datei direkt verwenden oder an einen Wunschort kopieren und die Kopie nutzen?\n\
                 Startverzeichnis für die Kopie: {}",
                req.file_display_name(),
                remote_path.display(),
                req.start_dir.display()
            );

            let choice = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Info)
                .set_title(self.format_title("Konfiguration auf Netzlaufwerk gefunden"))
                .set_description(description)
                .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                    BTN_USE_REMOTE_DIRECT.to_string(),
                    BTN_COPY_REMOTE.to_string(),
                    BTN_SKIP.to_string(),
                ))
                .show();

            return match choice {
                rfd::MessageDialogResult::Yes => LocateConfigDecision::UseRemoteDirect,
                rfd::MessageDialogResult::Custom(ref s) if s == BTN_USE_REMOTE_DIRECT => {
                    LocateConfigDecision::UseRemoteDirect
                }
                rfd::MessageDialogResult::No => pick_copy_remote_config_request(req)
                    .pick_sync()
                    .map(LocateConfigDecision::CopyRemoteTo)
                    .unwrap_or(LocateConfigDecision::Skip),
                rfd::MessageDialogResult::Custom(ref s) if s == BTN_COPY_REMOTE => {
                    pick_copy_remote_config_request(req)
                        .pick_sync()
                        .map(LocateConfigDecision::CopyRemoteTo)
                        .unwrap_or(LocateConfigDecision::Skip)
                }
                _ => LocateConfigDecision::Skip,
            };
        }

        // Fall B: Weder R: noch Datei auf H: vorhanden -> Nutzer wählt bestehende Datei oder erstellt neu.
        let description = format!(
            "Das RAM-Laufwerk R: ist auf diesem System nicht vorhanden.\n\n\
             Wo liegt die Konfigurationsdatei „{}“ bzw. wo soll sie neu erstellt werden?\n\
             Startverzeichnis: {}",
            req.file_display_name(),
            req.start_dir.display()
        );

        let choice = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Info)
            .set_title(self.format_title("Konfigurationsort auswählen"))
            .set_description(description)
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                BTN_LOCATE_EXISTING.to_string(),
                BTN_CREATE_NEW.to_string(),
                BTN_SKIP.to_string(),
            ))
            .show();

        match choice {
            rfd::MessageDialogResult::Yes => pick_existing_config_request(req)
                .pick_sync()
                .map(LocateConfigDecision::UseExisting)
                .unwrap_or(LocateConfigDecision::Skip),
            rfd::MessageDialogResult::Custom(ref s) if s == BTN_LOCATE_EXISTING => {
                pick_existing_config_request(req)
                    .pick_sync()
                    .map(LocateConfigDecision::UseExisting)
                    .unwrap_or(LocateConfigDecision::Skip)
            }
            rfd::MessageDialogResult::No => pick_create_config_request(req)
                .pick_sync()
                .map(LocateConfigDecision::CreateAt)
                .unwrap_or(LocateConfigDecision::Skip),
            rfd::MessageDialogResult::Custom(ref s) if s == BTN_CREATE_NEW => {
                pick_create_config_request(req)
                    .pick_sync()
                    .map(LocateConfigDecision::CreateAt)
                    .unwrap_or(LocateConfigDecision::Skip)
            }
            _ => LocateConfigDecision::Skip,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kit_fs::configs::{DomainBucket, DomainScope};

    use super::*;

    #[test]
    fn locate_and_copy_pick_requests_start_at_app_dir_with_json_filter() {
        let app_dir = PathBuf::from(r"C:\Tools\NetAtlas");
        let req = LocateConfigRequest {
            bucket: DomainBucket::Configs,
            scope: DomainScope::Shared,
            rel_path: PathBuf::from("domain.json"),
            start_dir: app_dir.clone(),
            suggested_file_name: "domain.json".into(),
            suggested_target_path: app_dir.join("configs").join("default").join("domain.json"),
            remote_source: Some(PathBuf::from(r"H:\sbetge\configs\default\domain.json")),
        };

        let open_pick = pick_existing_config_request(&req);
        assert_eq!(open_pick.kind, crate::PickKind::SingleFile);
        assert_eq!(open_pick.start_hint, Some(app_dir.clone()));
        assert_eq!(open_pick.filters[0].extensions, vec!["json".to_string()]);

        let save_pick = pick_create_config_request(&req);
        assert_eq!(save_pick.kind, crate::PickKind::SaveFile);
        assert_eq!(save_pick.start_hint, Some(app_dir.clone()));
        assert_eq!(save_pick.default_file_name, Some("domain.json".to_string()));
        assert_eq!(save_pick.default_extension, Some("json".to_string()));

        let copy_pick = pick_copy_remote_config_request(&req);
        assert_eq!(copy_pick.kind, crate::PickKind::SaveFile);
        assert_eq!(copy_pick.start_hint, Some(app_dir));
        assert_eq!(copy_pick.default_file_name, Some("domain.json".to_string()));
        assert_eq!(copy_pick.default_extension, Some("json".to_string()));
    }

    #[test]
    fn rfd_config_prompter_formats_titles() {
        let plain = RfdConfigPrompter::new();
        assert_eq!(plain.format_title("Titel"), "Titel");

        let named = RfdConfigPrompter::new().with_app_title("AdminWorkbench");
        assert_eq!(named.format_title("Titel"), "AdminWorkbench – Titel");
    }
}
