//! `kit-fs::configs::resolution`: Ergebnis-Typen & UI-freier Prompter-Trait für die
//! pro-Datei-Auflösung über `R:` → `H:` → Nutzer-Rückfrage.

use std::path::{Path, PathBuf};

use super::{DomainBucket, DomainScope};

/// Kompaktes Ergebnis einer nicht-interaktiven Config-Auflösung ([`super::DomainWorkspace::ensure_file`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigResolution {
    /// Datei lag lokal (auf `R:` oder als gemerkter Nutzerpfad) vor (keine Netzlaufwerk-Anfrage).
    Local(PathBuf),
    /// Datei fehlte lokal auf `R:` und wurde soeben aus dem Netzlaufwerk (`H:`) nach `R:` kopiert.
    CopiedFromRemote(PathBuf),
    /// Datei ist aktuell nicht verfügbar (enthält den vorgeschlagenen lokalen Zielpfad).
    Missing(PathBuf),
}

impl ConfigResolution {
    /// Gibt den lokalen Zielpfad zurück (unabhängig davon, ob die Datei bereits existiert).
    pub fn path(&self) -> &Path {
        match self {
            Self::Local(p) | Self::CopiedFromRemote(p) | Self::Missing(p) => p,
        }
    }

    /// Wandelt die Auflösung in den lokalen `PathBuf` um.
    pub fn into_path(self) -> PathBuf {
        match self {
            Self::Local(p) | Self::CopiedFromRemote(p) | Self::Missing(p) => p,
        }
    }

    /// `true`, wenn die Datei lokal verfügbar ist (`Local` oder `CopiedFromRemote`).
    pub fn exists(&self) -> bool {
        matches!(self, Self::Local(_) | Self::CopiedFromRemote(_))
    }

    /// `true`, wenn die Datei in diesem Aufruf frisch aus dem Netzlaufwerk kopiert wurde.
    pub fn was_copied_from_remote(&self) -> bool {
        matches!(self, Self::CopiedFromRemote(_))
    }
}

/// Kontext für die einmalige Nutzer-Rückfrage, wenn Laufwerk `R:` existiert, aber eine benötigte
/// Konfigurationsdatei weder auf `R:` noch auf `H:` gefunden wurde.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateOnRRequest {
    pub bucket: DomainBucket,
    pub scope: DomainScope,
    /// Relativer Pfad innerhalb von `(bucket, scope)`, z. B. `"domain.json"` oder `"net-atlas.json"`.
    pub rel_path: PathBuf,
    /// Zielpfad auf `R:`, an dem die neue Standard-Konfiguration angelegt würde.
    pub target_path: PathBuf,
    /// App-Verzeichnis als Startpunkt, falls der Nutzer stattdessen eine bestehende Datei suchen möchte.
    pub app_dir: PathBuf,
    /// `true`, wenn das Netzlaufwerk (`H:`) erreichbar war und geprüft wurde.
    pub remote_checked: bool,
}

impl CreateOnRRequest {
    /// Anzeigename der angefragten Datei (Dateiname oder relativer Pfad).
    pub fn file_display_name(&self) -> String {
        self.rel_path.to_string_lossy().replace('\\', "/")
    }
}

/// Kontext für die Nutzer-Rückfrage, wenn kein Laufwerk `R:` existiert.
/// Die Dateinavigation startet dabei immer im App-Verzeichnis (`start_dir`).
///
/// Liegt die benötigte Datei auf dem Netzlaufwerk (`H:`), enthält `remote_source` deren Pfad,
/// sodass der Nutzer sie direkt auf `H:` verwenden oder an einen Wunschort kopieren kann.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocateConfigRequest {
    pub bucket: DomainBucket,
    pub scope: DomainScope,
    /// Relativer Pfad innerhalb von `(bucket, scope)`, z. B. `"domain.json"`.
    pub rel_path: PathBuf,
    /// Startverzeichnis für die Dateinavigation: immer das App-Verzeichnis (`app_dir`).
    pub start_dir: PathBuf,
    /// Vorgeschlagener Dateiname (z. B. `"domain.json"`).
    pub suggested_file_name: String,
    /// Vorgeschlagener Zielpfad unterhalb von `app_dir`, falls eine neue Konfig erstellt werden soll.
    pub suggested_target_path: PathBuf,
    /// Gefundene Datei auf dem Netzlaufwerk (`H:`), falls vorhanden.
    /// Wenn `Some(path)`, soll angeboten werden, sie direkt zu nutzen oder an einen Wunschort zu kopieren.
    pub remote_source: Option<PathBuf>,
}

impl LocateConfigRequest {
    /// Anzeigename der angefragten Datei (Dateiname oder relativer Pfad).
    pub fn file_display_name(&self) -> String {
        self.rel_path.to_string_lossy().replace('\\', "/")
    }

    /// `true`, wenn die benötigte Datei auf dem Netzlaufwerk (`H:`) gefunden wurde.
    pub fn has_remote_source(&self) -> bool {
        self.remote_source.is_some()
    }
}

/// Vollständiges, UI-unabhängiges Ergebnis einer einzelnen Konfig-Auflösung
/// ([`super::DomainWorkspace::resolve_file`]).
///
/// Ideal für non-blocking GUI-Apps (z. B. Iced) oder als Grundlage für synchrone [`ConfigPrompter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileResolution {
    /// Datei lag bereits auf Laufwerk `R:` (oder dem explizit gesetzten lokalen Basisordner) vor.
    FoundLocal(PathBuf),
    /// Nutzer hat diese Datei in dieser Session bereits explizit gewählt/angelegt/kopiert.
    UserSelected(PathBuf),
    /// Datei fehlte auf `R:` und wurde erfolgreich vom Netzlaufwerk (`H:`) nach `R:` kopiert.
    CopiedFromRemote { path: PathBuf, source: PathBuf },
    /// Kopieren von `H:` nach `R:` ist fehlgeschlagen (I/O-Fehler explizit sichtbar).
    CopyFailed {
        target_path: PathBuf,
        source: PathBuf,
        error: String,
    },
    /// `R:` existiert, aber die Datei fehlt auf `R:` und auf `H:`.
    /// Der Nutzer muss einmal gefragt werden, bevor eine neue Konfig auf `R:` erstellt wird.
    NeedsCreateConfirmation(CreateOnRRequest),
    /// `R:` existiert NICHT — der Nutzer muss gefragt werden:
    /// - Wenn `req.remote_source` vorhanden (`H:`): direkt auf `H:` nutzen oder an Wunschort kopieren.
    /// - Sonst: bestehende Datei suchen oder neu erstellen (Startpunkt: `app_dir`).
    NeedsUserLocation(LocateConfigRequest),
}

impl FileResolution {
    /// Gibt den direkt nutzbaren Dateipfad zurück, falls die Datei bereits vorliegt
    /// (`FoundLocal`, `UserSelected` oder `CopiedFromRemote`).
    pub fn ready_path(&self) -> Option<&Path> {
        match self {
            Self::FoundLocal(p) | Self::UserSelected(p) | Self::CopiedFromRemote { path: p, .. } => {
                Some(p.as_path())
            }
            Self::CopyFailed { .. }
            | Self::NeedsCreateConfirmation(_)
            | Self::NeedsUserLocation(_) => None,
        }
    }

    /// `true`, wenn eine Nutzer-Interaktion erforderlich ist (`NeedsCreateConfirmation` oder `NeedsUserLocation`).
    pub fn needs_user_action(&self) -> bool {
        matches!(
            self,
            Self::NeedsCreateConfirmation(_) | Self::NeedsUserLocation(_)
        )
    }

    /// `true`, wenn die Datei in diesem Aufruf frisch von `H:` nach `R:` kopiert wurde.
    pub fn was_copied_from_remote(&self) -> bool {
        matches!(self, Self::CopiedFromRemote { .. })
    }
}

/// Entscheidung des Nutzers, wenn `R:` existiert, die Datei aber weder auf `R:` noch auf `H:` liegt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOnRDecision {
    /// Neue Standard-Konfiguration am Zielpfad auf `R:` erstellen.
    CreateOnR,
    /// Stattdessen eine bestehende Datei an einem anderen Pfad verwenden.
    UseExisting(PathBuf),
    /// Erstellung ablehnen / überspringen (nichts anlegen).
    Skip,
}

/// Entscheidung des Nutzers, wenn Laufwerk `R:` nicht existiert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocateConfigDecision {
    /// Bestehende lokale Konfigurationsdatei am gewählten Pfad verwenden.
    UseExisting(PathBuf),
    /// Neue Standard-Konfiguration am gewählten Pfad erstellen.
    CreateAt(PathBuf),
    /// Die auf dem Netzlaufwerk (`H:`) gefundene Datei direkt verwenden (ohne Kopie).
    UseRemoteDirect,
    /// Die auf dem Netzlaufwerk (`H:`) gefundene Datei an den gewählten Wunschort kopieren
    /// und anschließend die Kopie verwenden.
    CopyRemoteTo(PathBuf),
    /// Auswahl abbrechen / überspringen.
    Skip,
}

/// Endergebnis nach Durchlauf von [`super::DomainWorkspace::resolve_file_with_prompt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptedResolution {
    /// Datei lag bereits auf `R:` vor.
    FoundLocal(PathBuf),
    /// Datei lag auf `H:` und wurde lokal kopiert (nach `R:` oder an den gewählten Wunschort).
    CopiedFromRemote { path: PathBuf, source: PathBuf },
    /// Nutzer hat gewählt, die Datei ohne `R:` direkt auf dem Netzlaufwerk (`H:`) zu verwenden.
    UsedRemoteDirect(PathBuf),
    /// Nutzer hat eine bestehende Datei gewählt (oder sie war in dieser Session bereits gemerkt).
    UserSelected(PathBuf),
    /// Nach Nutzer-Bestätigung neu erstellt (auf `R:` oder am gewählten Pfad).
    Created(PathBuf),
    /// Nutzer hat Erstellung/Auswahl abgelehnt bzw. abgebrochen.
    Skipped { suggested_path: PathBuf },
    /// I/O-Fehler beim Kopieren von `H:` oder beim Erstellen der Datei.
    Error { path: PathBuf, error: String },
}

impl PromptedResolution {
    /// Gibt den einsatzbereiten Dateipfad zurück, falls die Datei jetzt existiert.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::FoundLocal(p)
            | Self::CopiedFromRemote { path: p, .. }
            | Self::UsedRemoteDirect(p)
            | Self::UserSelected(p)
            | Self::Created(p) => Some(p.as_path()),
            Self::Skipped { .. } | Self::Error { .. } => None,
        }
    }

    /// Wandelt ein erfolgreiches Ergebnis in den `PathBuf` um.
    pub fn into_path(self) -> Option<PathBuf> {
        match self {
            Self::FoundLocal(p)
            | Self::CopiedFromRemote { path: p, .. }
            | Self::UsedRemoteDirect(p)
            | Self::UserSelected(p)
            | Self::Created(p) => Some(p),
            Self::Skipped { .. } | Self::Error { .. } => None,
        }
    }

    /// `true`, wenn die Datei nach der Auflösung verfügbar ist.
    pub fn is_ready(&self) -> bool {
        self.path().is_some()
    }
}

/// UI-unabhängiger Trait für synchrone Nutzer-Rückfragen pro Konfigurationsdatei.
///
/// Implementierungen:
/// - `kit_dialog::RfdConfigPrompter` für native Desktop-Dialoge (`rfd`)
/// - eigene CLI-Prompts oder Mock-Implementierungen in Unit-Tests
pub trait ConfigPrompter {
    /// `R:` existiert, aber die Konfig fehlt auf `R:` und `H:`.
    /// Fragt den Nutzer einmal vor dem Erstellen einer neuen Konfig auf `R:`.
    fn confirm_create_on_r(&mut self, req: &CreateOnRRequest) -> CreateOnRDecision;

    /// `R:` existiert nicht.
    /// - Wenn `req.remote_source` (`H:`) vorhanden ist: bietet an, diese direkt zu nutzen
    ///   (`UseRemoteDirect`) oder an einen Wunschort zu kopieren (`CopyRemoteTo`).
    /// - Sonst: fragt, wo die Konfig liegt (`UseExisting`) oder erstellt werden soll (`CreateAt`).
    ///
    /// Startpunkt der Navigation ist immer `req.start_dir` (das App-Verzeichnis).
    fn locate_or_create_without_r(&mut self, req: &LocateConfigRequest) -> LocateConfigDecision;
}
