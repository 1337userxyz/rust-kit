//! `kit-fs::configs::domain`: Einheitlicher Pfad-, Sync- & Auflösungsmanager (`DomainWorkspace`)
//! für domänenspezifische Dateien (`<Basis>/{configs,data,results}/{domain}[/{app}]`)
//! sowie rein app-spezifische Dateien im App-Verzeichnis (`<app_dir>/config/`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[cfg(feature = "serde")]
use serde::{de::DeserializeOwned, Serialize};

use crate::{read_to_string_clean, write_atomic, KitFsError};

use super::remote_cache;
use super::resolution::{
    ConfigPrompter, ConfigResolution, CreateOnRDecision, CreateOnRRequest, FileResolution,
    LocateConfigDecision, LocateConfigRequest, PromptedResolution,
};
use super::{
    detect_app_dir, detect_domain_name, is_drive_r, normalize_domain_name, normalize_remote_root,
    resolve_base_root, resolve_base_root_with_r, APP_CONFIG_DIR_NAME, CONFIGS_DIR_NAME,
    DATA_DIR_NAME, DEFAULT_REMOTE_ROOT_DIR, RESULTS_DIR_NAME,
};

/// Oberste Ordner-Ebene innerhalb von `<Basis>` (`R:\`, `H:\sbetge\`, `<app_dir>\`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DomainBucket {
    Configs,
    Data,
    Results,
}

impl DomainBucket {
    pub const fn dir_name(&self) -> &'static str {
        match self {
            Self::Configs => CONFIGS_DIR_NAME,
            Self::Data => DATA_DIR_NAME,
            Self::Results => RESULTS_DIR_NAME,
        }
    }
}

/// Geltungsbereich innerhalb von `<Basis>/<Bucket>/<Domain>/`:
/// - `Shared`: direkt unter `<Domain>/` (app-übergreifend, z. B. `domain.json`, `data/<Domain>/csv/`, `results/<Domain>/logodidact/`)
/// - `App`: unter `<Domain>/<app_name>/` (app- UND domänenspezifisch)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DomainScope {
    Shared,
    App,
}

/// Einheitlicher Pfad-, Auflösungs- & Sync-Manager für domänenspezifische Dateien
/// (`configs/`, `data/`, `results/`) und rein app-spezifische Dateien im App-Verzeichnis
/// (`<app_dir>/config/`).
///
/// ## Verhalten pro Konfigurationsdatei
/// - **Wenn Laufwerk `R:` existiert (`has_r_drive() == true`):**
///   1. Zuerst auf `R:` suchen → gefunden: `FoundLocal`.
///   2. Fehlt auf `R:` → gecacht auf `H:` (`remote_base`) suchen und bei Fund nach `R:` kopieren → `CopiedFromRemote`.
///   3. Fehlt auf `R:` und `H:` → einmalig beim Nutzer nachfragen (`NeedsCreateConfirmation`), bevor auf `R:` neu erstellt wird.
/// - **Wenn Laufwerk `R:` NICHT existiert (`has_r_drive() == false`):**
///   - Keine stille Suche im App-Verzeichnis und kein stilles Kopieren.
///   - Prüft gecacht, ob die Datei auf `H:` (`remote_base`) vorliegt und liefert `NeedsUserLocation`:
///     - `remote_source = Some(h_path)`: Nutzer kann die `H:`-Datei direkt verwenden (`UseRemoteDirect`)
///       oder sie an einen Wunschort (Startordner: `app_dir`) kopieren und die Kopie verwenden (`CopyRemoteTo`).
///     - `remote_source = None`: Nutzer wählt bestehende Datei (`UseExisting`) oder Speicherort zum
///       Neuerstellen (`CreateAt`), mit `app_dir` als Startverzeichnis.
///   - Getroffene Entscheidungen werden pro Datei für die laufende Session gemerkt.
#[derive(Debug, Clone)]
pub struct DomainWorkspace {
    app_name: String,
    domain: String,
    app_dir: PathBuf,
    local_base: PathBuf,
    remote_base: Option<PathBuf>,
    has_r_drive: bool,
    explicit_local_base: bool,
    selected_paths: HashMap<String, PathBuf>,
    declined_files: HashSet<String>,
}

impl DomainWorkspace {
    /// Erstellt einen `DomainWorkspace` für die genannte App mit automatisch erkannter AD-Domäne
    /// (`USERDNSDOMAIN`, Fallback `"default"`):
    /// - Existiert RAM-Laufwerk `R:\` → `local_base = R:\`, `remote_base = Some(H:\sbetge)`
    /// - Existiert `R:\` nicht → `local_base = app_dir`, `remote_base = Some(H:\sbetge)`
    ///   (Nutzer wird pro Konfig gefragt; liegt sie auf `H:`, wird direkte Nutzung oder Kopie an Wunschort angeboten)
    pub fn for_app(app_name: impl Into<String>) -> Self {
        let domain = detect_domain_name();
        Self::for_app_in_domain(app_name, domain)
    }

    /// Wie [`Self::for_app`], jedoch mit explizit gewählter Domäne.
    pub fn for_app_in_domain(app_name: impl Into<String>, domain: impl AsRef<str>) -> Self {
        let app_dir = detect_app_dir();
        let (local_base, has_r_drive) = resolve_base_root(&app_dir);
        Self {
            app_name: app_name.into(),
            domain: normalize_domain_name(Some(domain.as_ref())),
            app_dir,
            local_base,
            remote_base: Some(PathBuf::from(DEFAULT_REMOTE_ROOT_DIR)),
            has_r_drive,
            explicit_local_base: false,
            selected_paths: HashMap::new(),
            declined_files: HashSet::new(),
        }
    }

    /// Deterministischer Konstruktor mit injizierbarem `r_root` (ideal für Tests beider Fälle:
    /// „R: existiert“ und „R: existiert nicht“, unabhängig vom Host-System).
    pub fn for_app_with_r_root(
        app_name: impl Into<String>,
        domain: impl AsRef<str>,
        app_dir: impl Into<PathBuf>,
        r_root: impl AsRef<Path>,
        remote_base: Option<PathBuf>,
    ) -> Self {
        let app_dir = app_dir.into();
        let (local_base, has_r_drive) = resolve_base_root_with_r(&app_dir, r_root.as_ref());
        let remote_base = remote_base
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| normalize_remote_root(&p));
        Self {
            app_name: app_name.into(),
            domain: normalize_domain_name(Some(domain.as_ref())),
            app_dir,
            local_base,
            remote_base,
            has_r_drive,
            explicit_local_base: false,
            selected_paths: HashMap::new(),
            declined_files: HashSet::new(),
        }
    }

    /// Vollständig parametrisierbarer Konstruktor für explizite lokale & Remote-Pfade
    /// (z. B. benutzerdefinierte Verzeichnisse oder bestehende Integrations-Tests).
    pub fn with_paths(
        app_name: impl Into<String>,
        domain: impl AsRef<str>,
        app_dir: impl Into<PathBuf>,
        local_base: impl Into<PathBuf>,
        remote_base: Option<PathBuf>,
    ) -> Self {
        let local_base = local_base.into();
        let has_r_drive = is_drive_r(&local_base);
        let remote_base = remote_base
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| normalize_remote_root(&p));
        Self {
            app_name: app_name.into(),
            domain: normalize_domain_name(Some(domain.as_ref())),
            app_dir: app_dir.into(),
            local_base,
            remote_base,
            has_r_drive,
            explicit_local_base: true,
            selected_paths: HashMap::new(),
            declined_files: HashSet::new(),
        }
    }

    pub fn with_domain(mut self, domain: impl AsRef<str>) -> Self {
        self.domain = normalize_domain_name(Some(domain.as_ref()));
        self
    }

    /// Setzt den lokalen Basisordner explizit (z. B. per Umgebungsvariable).
    pub fn with_local_base(mut self, base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        self.has_r_drive = is_drive_r(&base);
        self.explicit_local_base = true;
        self.local_base = base;
        self
    }

    /// Setzt den `R:`-Modus explizit (z. B. in Tests oder bei erzwungenem portablen Prompt-Modus).
    /// Bei `has_r_drive == false` wird der automatische `R:`-Lookup deaktiviert, sodass
    /// [`Self::resolve_file`] den Nutzer pro Datei fragt (inkl. optionalem `H:`-Angebot, Startordner `app_dir`).
    pub fn with_r_drive(mut self, has_r_drive: bool) -> Self {
        self.has_r_drive = has_r_drive;
        if !has_r_drive {
            self.explicit_local_base = false;
        }
        self
    }

    /// Setzt die Remote-Basis (normalisiert `H:\sbetge\configs` automatisch auf `H:\sbetge`).
    /// Ein leerer Pfad deaktiviert das Netzlaufwerk-Fallback.
    pub fn with_remote_base(mut self, base: impl Into<PathBuf>) -> Self {
        let p = base.into();
        self.remote_base = if p.as_os_str().is_empty() {
            None
        } else {
            Some(normalize_remote_root(&p))
        };
        self
    }

    /// `true`, wenn der automatische `R:` → `H:`-Kopie-Pfad aktiv ist.
    /// Bei `false` (kein Laufwerk `R:` vorhanden) wird nichts still geladen/kopiert, sondern der Nutzer
    /// direkt pro Datei gefragt (mit optionalem `H:`-Angebot und Startpunkt `app_dir`).
    fn uses_r_and_remote_pipeline(&self) -> bool {
        self.has_r_drive || self.explicit_local_base
    }

    pub fn app_name(&self) -> &str {
        &self.app_name
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    pub fn app_dir(&self) -> &Path {
        &self.app_dir
    }

    pub fn local_base(&self) -> &Path {
        &self.local_base
    }

    pub fn remote_base(&self) -> Option<&Path> {
        self.remote_base.as_deref()
    }

    /// `true`, wenn das RAM-Laufwerk `R:` verfügbar ist.
    pub fn has_r_drive(&self) -> bool {
        self.has_r_drive
    }

    /// Alias für [`Self::has_r_drive`] (Rückwärtskompatibilität für bestehende Apps).
    pub fn is_shared_r_drive(&self) -> bool {
        self.has_r_drive
    }

    /// Rein app-spezifischer, domänenunabhängiger Ordner direkt im App-Verzeichnis (`<app_dir>/config`).
    /// Dateien hier kommen vom Compiler/Release und werden **nie** von `H:` geladen oder dorthin kopiert.
    pub fn app_local_config_dir(&self) -> PathBuf {
        self.app_dir.join(APP_CONFIG_DIR_NAME)
    }

    /// Pfad zu einer rein app-spezifischen Datei unter `<app_dir>/config/<rel>`.
    pub fn app_local_config_file(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.app_local_config_dir().join(rel.as_ref())
    }

    /// Oberster Bucket-Ordner lokal (`<local_base>/configs`, `<local_base>/data`, `<local_base>/results`).
    pub fn bucket_base(&self, bucket: DomainBucket) -> PathBuf {
        self.local_base.join(bucket.dir_name())
    }

    /// Relativer Pfad eines Buckets + Domäne (+ optional App) ab `<Basis>`.
    fn relative_dir(&self, bucket: DomainBucket, scope: DomainScope) -> PathBuf {
        let mut p = PathBuf::from(bucket.dir_name()).join(&self.domain);
        if scope == DomainScope::App {
            let clean = self.app_name.trim();
            if !clean.is_empty() {
                p = p.join(clean);
            }
        }
        p
    }

    /// Einheitlicher Session-Schlüssel für eine einzelne Konfigurationsdatei.
    fn file_key(&self, bucket: DomainBucket, scope: DomainScope, rel: &Path) -> String {
        let full_rel = self.relative_dir(bucket, scope).join(rel);
        remote_cache::rel_cache_key(&full_rel)
    }

    /// Prüft gecacht, ob eine Datei auf dem Netzlaufwerk (`remote_base`) existiert.
    /// Gibt `(Option<remote_file_path>, remote_checked)` zurück.
    fn find_remote_file_cached(&self, full_rel: &Path) -> (Option<PathBuf>, bool) {
        let Some(remote_base) = self.remote_base.as_deref() else {
            return (None, false);
        };
        if remote_cache::is_known_unreachable_or_missing(remote_base, full_rel) {
            let checked = remote_cache::cached_reachable(remote_base) == Some(true);
            return (None, checked);
        }
        if !self.is_remote_reachable_cached() {
            return (None, false);
        }
        let remote_file = remote_base.join(full_rel);
        if remote_file.is_file() {
            (Some(remote_file), true)
        } else {
            remote_cache::mark_missing(remote_base, full_rel);
            (None, true)
        }
    }

    /// Lokales Verzeichnis für `(bucket, scope)`, z. B. `R:\configs\<domain>\net-atlas`.
    pub fn local_dir(&self, bucket: DomainBucket, scope: DomainScope) -> PathBuf {
        self.local_base.join(self.relative_dir(bucket, scope))
    }

    /// Lokaler Standard-Dateipfad unter `(bucket, scope, rel)` (ohne Session-Override).
    pub fn local_path(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel: impl AsRef<Path>,
    ) -> PathBuf {
        self.local_dir(bucket, scope).join(rel.as_ref())
    }

    /// Effektiver Dateipfad unter Berücksichtigung einer ggf. vom Nutzer gewählten Datei.
    pub fn resolved_path(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel: impl AsRef<Path>,
    ) -> PathBuf {
        let rel_ref = rel.as_ref();
        let key = self.file_key(bucket, scope, rel_ref);
        if let Some(custom) = self.selected_paths.get(&key) {
            return custom.clone();
        }
        self.local_path(bucket, scope, rel_ref)
    }

    /// Remote-Verzeichnis für `(bucket, scope)`, z. B. `H:\sbetge\configs\<domain>\net-atlas`.
    pub fn remote_dir(&self, bucket: DomainBucket, scope: DomainScope) -> Option<PathBuf> {
        self.remote_base
            .as_deref()
            .map(|base| base.join(self.relative_dir(bucket, scope)))
    }

    /// Remote-Dateipfad unter `(bucket, scope, rel)`.
    pub fn remote_path(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel: impl AsRef<Path>,
    ) -> Option<PathBuf> {
        self.remote_dir(bucket, scope)
            .map(|d| d.join(rel.as_ref()))
    }

    pub fn shared_configs_dir(&self) -> PathBuf {
        self.local_dir(DomainBucket::Configs, DomainScope::Shared)
    }

    pub fn app_configs_dir(&self) -> PathBuf {
        self.local_dir(DomainBucket::Configs, DomainScope::App)
    }

    pub fn shared_data_dir(&self) -> PathBuf {
        self.local_dir(DomainBucket::Data, DomainScope::Shared)
    }

    pub fn app_data_dir(&self) -> PathBuf {
        self.local_dir(DomainBucket::Data, DomainScope::App)
    }

    pub fn shared_results_dir(&self) -> PathBuf {
        self.local_dir(DomainBucket::Results, DomainScope::Shared)
    }

    pub fn app_results_dir(&self) -> PathBuf {
        self.local_dir(DomainBucket::Results, DomainScope::App)
    }

    pub fn remote_shared_configs_dir(&self) -> Option<PathBuf> {
        self.remote_dir(DomainBucket::Configs, DomainScope::Shared)
    }

    pub fn remote_app_configs_dir(&self) -> Option<PathBuf> {
        self.remote_dir(DomainBucket::Configs, DomainScope::App)
    }

    pub fn remote_shared_data_dir(&self) -> Option<PathBuf> {
        self.remote_dir(DomainBucket::Data, DomainScope::Shared)
    }

    pub fn remote_app_data_dir(&self) -> Option<PathBuf> {
        self.remote_dir(DomainBucket::Data, DomainScope::App)
    }

    pub fn remote_shared_results_dir(&self) -> Option<PathBuf> {
        self.remote_dir(DomainBucket::Results, DomainScope::Shared)
    }

    pub fn remote_app_results_dir(&self) -> Option<PathBuf> {
        self.remote_dir(DomainBucket::Results, DomainScope::App)
    }

    // ------------------------------------------------------------------------
    // Session-Entscheidungen pro Konfigurationsdatei
    // ------------------------------------------------------------------------

    /// Merkt einen vom Nutzer gewählten Dateipfad für genau diese Konfigurationsdatei
    /// (z. B. nach einem asynchronen Iced-/Dateidialog oder direkter `H:`-Wahl).
    pub fn register_user_file(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
        chosen_path: impl Into<PathBuf>,
    ) {
        let key = self.file_key(bucket, scope, rel_path.as_ref());
        self.declined_files.remove(&key);
        self.selected_paths.insert(key, chosen_path.into());
    }

    /// Kopiert eine auf `H:` gefundene Konfigurationsdatei an einen vom Nutzer gewählten Wunschort
    /// und merkt die Kopie als aktiven Pfad für diese Datei.
    pub fn copy_remote_to_user_file(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
        remote_source: &Path,
        target_path: impl Into<PathBuf>,
    ) -> Result<PathBuf, KitFsError> {
        let target = target_path.into();
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::copy(remote_source, &target)?;
        self.register_user_file(bucket, scope, rel_path, target.clone());
        Ok(target)
    }

    /// Erstellt eine Konfigurationsdatei atomar am Zielpfad (z. B. nach Bestätigung in der UI)
    /// und merkt den Pfad für diese Datei, falls er vom Standardpfad abweicht.
    pub fn create_file_at(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
        target_path: impl Into<PathBuf>,
        content: &[u8],
    ) -> Result<PathBuf, KitFsError> {
        let rel = rel_path.as_ref();
        let target = target_path.into();
        write_atomic(&target, content)?;
        let key = self.file_key(bucket, scope, rel);
        self.declined_files.remove(&key);
        if !self.uses_r_and_remote_pipeline() || target != self.local_path(bucket, scope, rel) {
            self.selected_paths.insert(key, target.clone());
        }
        Ok(target)
    }

    /// Merkt für genau diese Konfigurationsdatei, dass der Nutzer die Erstellung/Auswahl
    /// in dieser Session abgelehnt hat (verhindert wiederholte Rückfragen).
    pub fn mark_file_declined(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) {
        let key = self.file_key(bucket, scope, rel_path.as_ref());
        self.declined_files.insert(key);
    }

    /// `true`, wenn der Nutzer für genau diese Konfigurationsdatei bereits `Skip` gewählt hat.
    pub fn is_file_declined(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> bool {
        let key = self.file_key(bucket, scope, rel_path.as_ref());
        self.declined_files.contains(&key)
    }

    /// Löscht die gemerkte Nutzerentscheidung (Auswahl oder Ablehnung) für eine einzelne Datei.
    pub fn reset_file_decision(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) {
        let key = self.file_key(bucket, scope, rel_path.as_ref());
        self.selected_paths.remove(&key);
        self.declined_files.remove(&key);
    }

    /// Löscht alle gemerkten Nutzerentscheidungen dieser Workspace-Instanz.
    pub fn reset_all_file_decisions(&mut self) {
        self.selected_paths.clear();
        self.declined_files.clear();
    }

    // ------------------------------------------------------------------------
    // Remote-Erreichbarkeits-Cache
    // ------------------------------------------------------------------------

    /// Gecachter Erreichbarkeitsstatus der Remote-Basis (`H:\sbetge`), ohne Netzlaufwerk-I/O.
    pub fn cached_remote_reachable(&self) -> Option<bool> {
        let remote = self.remote_base.as_deref()?;
        remote_cache::cached_reachable(remote)
    }

    /// Prüft gecacht, ob die Remote-Basis (`H:\sbetge`) erreichbar ist.
    pub fn is_remote_reachable_cached(&self) -> bool {
        let Some(remote) = self.remote_base.as_deref() else {
            return false;
        };
        remote_cache::is_reachable_cached(remote)
    }

    /// Erzwingt eine frische Prüfung der Remote-Basis und leert deren Negativ-Cache.
    pub fn refresh_remote_reachable(&self) -> bool {
        let Some(remote) = self.remote_base.as_deref() else {
            return false;
        };
        remote_cache::invalidate_remote_cache(remote);
        self.is_remote_reachable_cached()
    }

    // ------------------------------------------------------------------------
    // Einzeldatei-Auflösung (non-blocking & synchron mit ConfigPrompter)
    // ------------------------------------------------------------------------

    /// Löst eine einzelne Konfigurationsdatei nach dem finalen Schema auf (UI-frei / non-blocking):
    ///
    /// 1. Wurde für genau diese Datei bereits ein Nutzerpfad registriert und existiert er → [`FileResolution::UserSelected`].
    /// 2. **Wenn kein Laufwerk `R:` vorhanden ist:**
    ///    - Keine stille Suche im App-Verzeichnis und kein stilles Kopieren.
    ///    - Prüft gecacht, ob die Datei auf `H:` (`remote_base`) liegt → falls ja, steht ihr Pfad in
    ///      `LocateConfigRequest::remote_source`, damit der Nutzer sie direkt nutzen oder an einen
    ///      Wunschort kopieren kann.
    ///    - Gibt [`FileResolution::NeedsUserLocation`] mit `start_dir = app_dir` zurück.
    /// 3. **Wenn Laufwerk `R:` existiert:**
    ///    - Zuerst auf `R:` suchen → bei Fund [`FileResolution::FoundLocal`] (kein `H:`-Zugriff).
    ///    - Fehlt auf `R:` → gecacht auf `H:` suchen und bei Fund nach `R:` kopieren → [`FileResolution::CopiedFromRemote`]
    ///      (oder [`FileResolution::CopyFailed`] bei I/O-Fehler).
    ///    - Weder auf `R:` noch auf `H:` gefunden → [`FileResolution::NeedsCreateConfirmation`] (Nutzer einmal fragen).
    pub fn resolve_file(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> FileResolution {
        let rel = rel_path.as_ref();
        let key = self.file_key(bucket, scope, rel);

        // 1. Bereits vom Nutzer für diese Datei gewählter Pfad in dieser Session?
        if let Some(custom) = self.selected_paths.get(&key) {
            if custom.is_file() {
                return FileResolution::UserSelected(custom.clone());
            }
        }

        let full_rel = self.relative_dir(bucket, scope).join(rel);

        // 2. Kein RAM-Laufwerk R: vorhanden -> nicht automatisch aus app_dir laden,
        //    aber gecacht prüfen, ob die Datei auf H: liegt, um direkte Nutzung oder Kopie an
        //    den Wunschort anzubieten (Startpunkt der Navigation: app_dir).
        if !self.uses_r_and_remote_pipeline() {
            let (remote_source, _) = self.find_remote_file_cached(&full_rel);
            let suggested_file_name = rel
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| rel.to_string_lossy().to_string());
            let suggested_target_path = self.app_dir.join(&full_rel);
            return FileResolution::NeedsUserLocation(LocateConfigRequest {
                bucket,
                scope,
                rel_path: rel.to_path_buf(),
                start_dir: self.app_dir.clone(),
                suggested_file_name,
                suggested_target_path,
                remote_source,
            });
        }

        // 3. Laufwerk R: existiert -> zuerst auf R: schauen (keinerlei H:-I/O bei Fund)
        let local = self.local_base.join(&full_rel);
        if local.is_file() {
            return FileResolution::FoundLocal(local);
        }

        // 4. Fehlt auf R: -> gecacht auf H: (remote_base) schauen und bei Fund nach R: kopieren
        let (remote_found, remote_checked) = self.find_remote_file_cached(&full_rel);
        if let Some(remote_file) = remote_found {
            if let Some(parent) = local.parent() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    return FileResolution::CopyFailed {
                        target_path: local,
                        source: remote_file,
                        error: err.to_string(),
                    };
                }
            }
            return match std::fs::copy(&remote_file, &local) {
                Ok(_) => FileResolution::CopiedFromRemote {
                    path: local,
                    source: remote_file,
                },
                Err(err) => FileResolution::CopyFailed {
                    target_path: local,
                    source: remote_file,
                    error: err.to_string(),
                },
            };
        }

        // 5. Weder auf R: noch auf H: gefunden -> Nutzer einmal vor Erstellung auf R: fragen
        FileResolution::NeedsCreateConfirmation(CreateOnRRequest {
            bucket,
            scope,
            rel_path: rel.to_path_buf(),
            target_path: local,
            app_dir: self.app_dir.clone(),
            remote_checked,
        })
    }

    /// Löst eine einzelne Konfigurationsdatei inkl. synchroner Nutzer-Rückfrage über [`ConfigPrompter`] auf.
    ///
    /// - `default_content` wird nur dann ausgewertet, wenn die Datei nach Nutzer-Bestätigung tatsächlich
    ///   neu erstellt werden soll.
    /// - Lehnt der Nutzer die Erstellung/Auswahl ab (`Skip`), wird dies pro Datei gemerkt, sodass er in
    ///   derselben Session nicht erneut für diese Datei gefragt wird (bis [`Self::reset_file_decision`] aufgerufen wird).
    pub fn resolve_file_with_prompt<F, P>(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
        default_content: F,
        prompter: &mut P,
    ) -> PromptedResolution
    where
        F: FnOnce() -> Vec<u8>,
        P: ConfigPrompter,
    {
        let rel = rel_path.as_ref();
        match self.resolve_file(bucket, scope, rel) {
            FileResolution::FoundLocal(p) => PromptedResolution::FoundLocal(p),
            FileResolution::UserSelected(p) => PromptedResolution::UserSelected(p),
            FileResolution::CopiedFromRemote { path, source } => {
                PromptedResolution::CopiedFromRemote { path, source }
            }
            FileResolution::CopyFailed {
                target_path, error, ..
            } => PromptedResolution::Error {
                path: target_path,
                error,
            },
            FileResolution::NeedsCreateConfirmation(req) => {
                if self.is_file_declined(bucket, scope, rel) {
                    return PromptedResolution::Skipped {
                        suggested_path: req.target_path,
                    };
                }
                match prompter.confirm_create_on_r(&req) {
                    CreateOnRDecision::CreateOnR => {
                        let bytes = default_content();
                        match self.create_file_at(bucket, scope, rel, &req.target_path, &bytes) {
                            Ok(path) => PromptedResolution::Created(path),
                            Err(err) => PromptedResolution::Error {
                                path: req.target_path,
                                error: err.to_string(),
                            },
                        }
                    }
                    CreateOnRDecision::UseExisting(chosen) => {
                        self.register_user_file(bucket, scope, rel, chosen.clone());
                        PromptedResolution::UserSelected(chosen)
                    }
                    CreateOnRDecision::Skip => {
                        self.mark_file_declined(bucket, scope, rel);
                        PromptedResolution::Skipped {
                            suggested_path: req.target_path,
                        }
                    }
                }
            }
            FileResolution::NeedsUserLocation(req) => {
                if self.is_file_declined(bucket, scope, rel) {
                    return PromptedResolution::Skipped {
                        suggested_path: req.suggested_target_path,
                    };
                }
                match prompter.locate_or_create_without_r(&req) {
                    LocateConfigDecision::UseExisting(chosen) => {
                        self.register_user_file(bucket, scope, rel, chosen.clone());
                        PromptedResolution::UserSelected(chosen)
                    }
                    LocateConfigDecision::CreateAt(target) => {
                        let bytes = default_content();
                        match self.create_file_at(bucket, scope, rel, &target, &bytes) {
                            Ok(path) => PromptedResolution::Created(path),
                            Err(err) => PromptedResolution::Error {
                                path: target,
                                error: err.to_string(),
                            },
                        }
                    }
                    LocateConfigDecision::UseRemoteDirect => match req.remote_source {
                        Some(remote_path) => {
                            self.register_user_file(bucket, scope, rel, remote_path.clone());
                            PromptedResolution::UsedRemoteDirect(remote_path)
                        }
                        None => PromptedResolution::Error {
                            path: req.suggested_target_path,
                            error: "Keine Quelldatei auf dem Netzlaufwerk verfügbar.".into(),
                        },
                    },
                    LocateConfigDecision::CopyRemoteTo(target) => match req.remote_source {
                        Some(remote_path) => {
                            match self.copy_remote_to_user_file(
                                bucket,
                                scope,
                                rel,
                                &remote_path,
                                &target,
                            ) {
                                Ok(path) => PromptedResolution::CopiedFromRemote {
                                    path,
                                    source: remote_path,
                                },
                                Err(err) => PromptedResolution::Error {
                                    path: target,
                                    error: err.to_string(),
                                },
                            }
                        }
                        None => PromptedResolution::Error {
                            path: target,
                            error: "Keine Quelldatei auf dem Netzlaufwerk zum Kopieren verfügbar."
                                .into(),
                        },
                    },
                    LocateConfigDecision::Skip => {
                        self.mark_file_declined(bucket, scope, rel);
                        PromptedResolution::Skipped {
                            suggested_path: req.suggested_target_path,
                        }
                    }
                }
            }
        }
    }

    /// Lädt eine typisierte JSON-Konfigurationsdatei mit dem vollständigen `R:` → `H:` → Prompt-Schema.
    /// Wird die Datei nach Bestätigung neu erstellt, wird `default_value()` als formatiertes JSON geschrieben.
    #[cfg(feature = "serde")]
    pub fn load_json_with_prompt<T, F, P>(
        &mut self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
        default_value: F,
        prompter: &mut P,
    ) -> (T, PromptedResolution)
    where
        T: Serialize + DeserializeOwned + Default,
        F: FnOnce() -> T,
        P: ConfigPrompter,
    {
        let mut seeded: Option<T> = None;
        let res = self.resolve_file_with_prompt(
            bucket,
            scope,
            rel_path,
            || {
                let val = default_value();
                let bytes = serde_json::to_vec_pretty(&val).unwrap_or_else(|_| b"{}\n".to_vec());
                seeded = Some(val);
                bytes
            },
            prompter,
        );
        if let Some(val) = seeded {
            if matches!(res, PromptedResolution::Created(_)) {
                return (val, res);
            }
        }
        let value = match res.path() {
            Some(path) => crate::load_json_or_default(path),
            None => T::default(),
        };
        (value, res)
    }

    /// Kompakte, nicht-interaktive Variante von [`Self::resolve_file`] für bestehende Aufrufer:
    /// - Wenn `R:` existiert: prüft `R:` → kopiert bei Bedarf von `H:` → sonst `Missing(r_path)`
    /// - Wenn `R:` fehlt: prüft gemerkten Nutzerpfad → sonst `Missing(suggested_path)` (kein stilles Kopieren)
    pub fn ensure_file(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> ConfigResolution {
        match self.resolve_file(bucket, scope, rel_path) {
            FileResolution::FoundLocal(p) | FileResolution::UserSelected(p) => {
                ConfigResolution::Local(p)
            }
            FileResolution::CopiedFromRemote { path, .. } => {
                ConfigResolution::CopiedFromRemote(path)
            }
            FileResolution::CopyFailed { target_path, .. } => {
                ConfigResolution::Missing(target_path)
            }
            FileResolution::NeedsCreateConfirmation(req) => {
                ConfigResolution::Missing(req.target_path)
            }
            FileResolution::NeedsUserLocation(req) => {
                ConfigResolution::Missing(req.suggested_target_path)
            }
        }
    }

    /// Liest eine Textdatei (BOM-bereinigt) aus `(bucket, scope, rel)` mit On-Demand-Fetch von `H:`
    /// (nur wenn `R:` existiert bzw. explizit konfiguriert wurde).
    pub fn read_text_or_fetch(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> Option<(String, ConfigResolution)> {
        let res = self.ensure_file(bucket, scope, rel_path);
        if !res.exists() {
            return None;
        }
        let text = read_to_string_clean(res.path()).ok()?;
        Some((text, res))
    }

    /// Kopiert fehlende Dateien aus `<remote_base>/<bucket>/<domain>[/<app>]/<rel_dir>` nach lokal.
    /// Wird ohne Laufwerk `R:` (sofern nicht explizit per `with_paths` konfiguriert) nicht ausgeführt.
    pub fn copy_missing_files_from_remote_dir<F>(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_dir: impl AsRef<Path>,
        mut allow_file: F,
    ) -> Vec<String>
    where
        F: FnMut(&str) -> bool,
    {
        if !self.uses_r_and_remote_pipeline() {
            return Vec::new();
        }
        let Some(remote_base) = self.remote_base.as_deref() else {
            return Vec::new();
        };
        if !self.is_remote_reachable_cached() {
            return Vec::new();
        }
        let rel = rel_dir.as_ref();
        let dir_rel = if rel.as_os_str().is_empty() {
            self.relative_dir(bucket, scope)
        } else {
            self.relative_dir(bucket, scope).join(rel)
        };
        let src_dir = remote_base.join(&dir_rel);
        let dst_dir = self.local_base.join(&dir_rel);

        let Ok(rd) = std::fs::read_dir(&src_dir) else {
            return Vec::new();
        };
        let mut copied = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !allow_file(name) {
                continue;
            }
            let target = dst_dir.join(name);
            if target.exists() {
                continue;
            }
            if std::fs::create_dir_all(&dst_dir).is_ok() && std::fs::copy(&p, &target).is_ok() {
                let rel_label = if rel.as_os_str().is_empty() {
                    name.to_string()
                } else {
                    format!("{}/{name}", rel.to_string_lossy().replace('\\', "/"))
                };
                copied.push(rel_label);
            }
        }
        copied.sort();
        copied
    }

    /// Spiegelt eine einzelne lokale Datei nach `<remote_base>/<bucket>/<domain>[/<app>]/<rel>`
    /// (nur wenn `R:`/Remote-Pipeline aktiv und Remote gecacht erreichbar ist).
    pub fn mirror_file_to_remote(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> bool {
        if !self.uses_r_and_remote_pipeline() {
            return false;
        }
        let rel = rel_path.as_ref();
        let full_rel = self.relative_dir(bucket, scope).join(rel);
        let src = self.resolved_path(bucket, scope, rel);
        if !src.is_file() {
            return false;
        }
        let Some(remote_base) = self.remote_base.as_deref() else {
            return false;
        };
        if !self.is_remote_reachable_cached() {
            return false;
        }
        let dst = remote_base.join(&full_rel);
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let ok = std::fs::copy(&src, &dst).is_ok();
        if ok {
            remote_cache::unmark_missing(remote_base, &full_rel);
        }
        ok
    }

    /// Listet vorhandene Domänen-Ordner unter `<local_base>/configs/`.
    /// Ignoriert reine App- oder Backup-Ordner (`_*`, `domains`, bekannte App-Namen sowie `self.app_name`).
    pub fn discover_local_domains(&self) -> Vec<String> {
        let cfg_base = self.bucket_base(DomainBucket::Configs);
        let Ok(rd) = std::fs::read_dir(&cfg_base) else {
            return Vec::new();
        };
        let self_app = self.app_name.trim();
        let mut names = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let is_ignored_app = name.starts_with('_')
                || name.eq_ignore_ascii_case("domains")
                || name.eq_ignore_ascii_case("net-atlas")
                || name.eq_ignore_ascii_case("admin-workbench")
                || name.eq_ignore_ascii_case("ccsva")
                || name.eq_ignore_ascii_case("repoorganizer")
                || name.eq_ignore_ascii_case("editor-iced")
                || name.eq_ignore_ascii_case("taskmgr-iced")
                || (!self_app.is_empty() && name.eq_ignore_ascii_case(self_app));
            if is_ignored_app {
                continue;
            }
            let has_known_marker = p.join("domain.json").is_file()
                || (!self_app.is_empty() && p.join(self_app).is_dir())
                || p.join("admin-workbench").is_dir()
                || p.join("net-atlas").is_dir()
                || p.join("ccsva").is_dir()
                || p.join("repoorganizer").is_dir();
            if has_known_marker {
                names.push(name.to_string());
            }
        }
        names.sort();
        names
    }

    /// Liest optionale `BackupUncPaths` aus der aktiven `domain.json`.
    pub fn read_backup_unc_paths(&self) -> Vec<String> {
        #[cfg(feature = "serde")]
        {
            let path = self.resolved_path(DomainBucket::Configs, DomainScope::Shared, "domain.json");
            let Ok(raw) = read_to_string_clean(&path) else {
                return Vec::new();
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return Vec::new();
            };
            val.get("BackupUncPaths")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        }
        #[cfg(not(feature = "serde"))]
        {
            Vec::new()
        }
    }

    /// Falls `R:`/Remote-Pipeline aktiv ist und `remote_base` (z. B. `H:\sbetge` im Admin-Kontext)
    /// nicht erreichbar ist, werden die `BackupUncPaths` aus der lokalen `domain.json` gecacht
    /// geprüft und der erste erreichbare UNC-Pfad als `remote_base` übernommen.
    pub fn with_domain_unc_fallback(mut self) -> Self {
        if !self.uses_r_and_remote_pipeline() {
            return self;
        }
        let primary_ok = self.is_remote_reachable_cached();
        if !primary_ok {
            for raw in self.read_backup_unc_paths() {
                let candidate = normalize_remote_root(Path::new(&raw));
                if remote_cache::is_reachable_cached(&candidate) {
                    self.remote_base = Some(candidate);
                    break;
                }
            }
        }
        self
    }

    /// Erzeugt den Standard-JSON-Inhalt für eine neue `domain.json` der aktuellen Domäne.
    pub fn default_domain_json_content(&self) -> String {
        let display = self.domain.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            "{{\n  \"BackupUncPaths\": [],\n  \"DisplayName\": \"{display}\",\n  \"District\": \"\",\n  \"Network\": {{\n    \"ServerIP\": \"\",\n    \"ValidSubnets\": []\n  }},\n  \"SchoolType\": \"\",\n  \"SiteID\": \"\"\n}}\n"
        )
    }

    /// Löst `domain.json` mit dem vollständigen `R:` → `H:` → Nutzer-Rückfrage-Schema auf
    /// und legt die Standard-`domain.json` erst nach Nutzer-Bestätigung an.
    pub fn resolve_domain_json_with_prompt<P: ConfigPrompter>(
        &mut self,
        prompter: &mut P,
    ) -> PromptedResolution {
        let content = self.default_domain_json_content();
        self.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::Shared,
            "domain.json",
            move || content.into_bytes(),
            prompter,
        )
    }

    /// Explizites, nicht-interaktives Seeding von `domain.json` (z. B. für CLI/Tests oder
    /// nach expliziter Nutzer-Freigabe in der App).
    /// Für den interaktiven App-Start sollte [`Self::resolve_domain_json_with_prompt`] oder
    /// [`Self::resolve_file`] verwendet werden.
    pub fn ensure_domain_json_default(&self) -> PathBuf {
        let res = self.ensure_file(DomainBucket::Configs, DomainScope::Shared, "domain.json");
        let path = res.into_path();
        if !path.is_file() {
            let default_json = self.default_domain_json_content();
            let _ = write_atomic(&path, default_json.as_bytes());
        }
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configs::{
        is_cargo_target_dir, normalize_domain_name, normalize_remote_root, DEFAULT_DOMAIN_NAME,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "kit_fs_configs_{name}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockPrompter {
        create_on_r_calls: Vec<CreateOnRRequest>,
        locate_calls: Vec<LocateConfigRequest>,
        on_create: Box<dyn FnMut(&CreateOnRRequest) -> CreateOnRDecision>,
        on_locate: Box<dyn FnMut(&LocateConfigRequest) -> LocateConfigDecision>,
    }

    impl MockPrompter {
        fn new(
            on_create: impl FnMut(&CreateOnRRequest) -> CreateOnRDecision + 'static,
            on_locate: impl FnMut(&LocateConfigRequest) -> LocateConfigDecision + 'static,
        ) -> Self {
            Self {
                create_on_r_calls: Vec::new(),
                locate_calls: Vec::new(),
                on_create: Box::new(on_create),
                on_locate: Box::new(on_locate),
            }
        }
    }

    impl ConfigPrompter for MockPrompter {
        fn confirm_create_on_r(&mut self, req: &CreateOnRRequest) -> CreateOnRDecision {
            self.create_on_r_calls.push(req.clone());
            (self.on_create)(req)
        }

        fn locate_or_create_without_r(&mut self, req: &LocateConfigRequest) -> LocateConfigDecision {
            self.locate_calls.push(req.clone());
            (self.on_locate)(req)
        }
    }

    #[test]
    fn drive_r_path_detection_and_cargo_target_detection() {
        assert!(is_drive_r(Path::new(r"R:\git\admin-workbench")));
        assert!(is_drive_r(Path::new(r"r:\Tools\MyApp")));
        assert!(is_drive_r(Path::new(r"\\?\R:\git\ccsva-iced")));
        assert!(!is_drive_r(Path::new(r"C:\Tools\MyApp")));
        assert!(!is_drive_r(Path::new("/mnt/c/git/app")));

        assert!(is_cargo_target_dir(Path::new(r"R:\git\.cargo-target\release")));
        assert!(is_cargo_target_dir(Path::new(r"C:\git\app\target\debug")));
        assert!(is_cargo_target_dir(Path::new(r"C:\git\app\target\debug\deps")));
        assert!(!is_cargo_target_dir(Path::new(r"C:\Tools\AdminWorkbench")));
        assert!(!is_cargo_target_dir(Path::new(r"R:\Tools\AdminWorkbench")));
    }

    #[test]
    fn r_exists_uses_r_first_without_touching_h() {
        let app_dir = unique_temp_dir("r_first_app");
        let r_root = unique_temp_dir("r_first_r");
        let h_root = unique_temp_dir("r_first_h");
        let dom = "SCHOOL.LOCAL";

        let r_file = r_root.join("configs").join(dom).join("domain.json");
        std::fs::create_dir_all(r_file.parent().unwrap()).unwrap();
        std::fs::write(&r_file, r#"{"SiteID":"FROM_R"}"#).unwrap();

        let h_file = h_root.join("configs").join(dom).join("domain.json");
        std::fs::create_dir_all(h_file.parent().unwrap()).unwrap();
        std::fs::write(&h_file, r#"{"SiteID":"FROM_H"}"#).unwrap();

        let ws = DomainWorkspace::for_app_with_r_root(
            "net-atlas",
            dom,
            &app_dir,
            &r_root,
            Some(h_root.clone()),
        );
        assert!(ws.has_r_drive());
        assert_eq!(ws.cached_remote_reachable(), None);

        let res = ws.resolve_file(DomainBucket::Configs, DomainScope::Shared, "domain.json");
        assert_eq!(res, FileResolution::FoundLocal(r_file.clone()));
        assert_eq!(ws.cached_remote_reachable(), None);
        assert_eq!(read_to_string_clean(&r_file).unwrap(), r#"{"SiteID":"FROM_R"}"#);

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&r_root);
        let _ = std::fs::remove_dir_all(&h_root);
    }

    #[test]
    fn r_exists_missing_on_r_fetches_from_h_and_caches_on_r() {
        let app_dir = unique_temp_dir("r_fetch_app");
        let r_root = unique_temp_dir("r_fetch_r");
        let h_root = unique_temp_dir("r_fetch_h");
        let dom = "SCHOOL.LOCAL";

        let h_file = h_root
            .join("configs")
            .join(dom)
            .join("net-atlas")
            .join("net-atlas.json");
        std::fs::create_dir_all(h_file.parent().unwrap()).unwrap();
        std::fs::write(&h_file, r#"{"scan_mode":"combined"}"#).unwrap();

        let ws = DomainWorkspace::for_app_with_r_root(
            "net-atlas",
            dom,
            &app_dir,
            &r_root,
            Some(h_root.clone()),
        );

        let expected_r = r_root
            .join("configs")
            .join(dom)
            .join("net-atlas")
            .join("net-atlas.json");

        let first = ws.resolve_file(DomainBucket::Configs, DomainScope::App, "net-atlas.json");
        assert_eq!(
            first,
            FileResolution::CopiedFromRemote {
                path: expected_r.clone(),
                source: h_file,
            }
        );
        assert_eq!(ws.cached_remote_reachable(), Some(true));
        assert!(expected_r.is_file());

        std::fs::remove_dir_all(&h_root).unwrap();
        let second = ws.resolve_file(DomainBucket::Configs, DomainScope::App, "net-atlas.json");
        assert_eq!(second, FileResolution::FoundLocal(expected_r));

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&r_root);
    }

    #[test]
    fn r_exists_missing_on_r_and_h_prompts_once_per_file_before_creating() {
        let app_dir = unique_temp_dir("r_prompt_app");
        let r_root = unique_temp_dir("r_prompt_r");
        let h_root = unique_temp_dir("r_prompt_h");
        let dom = "SCHOOL.LOCAL";

        let mut ws = DomainWorkspace::for_app_with_r_root(
            "admin-workbench",
            dom,
            &app_dir,
            &r_root,
            Some(h_root.clone()),
        );

        let mut prompter = MockPrompter::new(
            |req| {
                if req.rel_path == Path::new("domain.json") {
                    CreateOnRDecision::CreateOnR
                } else {
                    CreateOnRDecision::Skip
                }
            },
            |_| panic!("locate_or_create_without_r darf bei vorhandenem R: nicht aufgerufen werden"),
        );

        let r1 = ws.resolve_domain_json_with_prompt(&mut prompter);
        let expected_domain = r_root.join("configs").join(dom).join("domain.json");
        assert_eq!(r1, PromptedResolution::Created(expected_domain.clone()));
        assert!(expected_domain.is_file());
        assert_eq!(prompter.create_on_r_calls.len(), 1);
        assert!(prompter.create_on_r_calls[0].remote_checked);

        let r1_again = ws.resolve_domain_json_with_prompt(&mut prompter);
        assert_eq!(r1_again, PromptedResolution::FoundLocal(expected_domain));
        assert_eq!(prompter.create_on_r_calls.len(), 1);

        let r2 = ws.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "tweaks.json",
            || b"{}".to_vec(),
            &mut prompter,
        );
        let expected_tweaks = r_root
            .join("configs")
            .join(dom)
            .join("admin-workbench")
            .join("tweaks.json");
        assert_eq!(
            r2,
            PromptedResolution::Skipped {
                suggested_path: expected_tweaks.clone(),
            }
        );
        assert!(!expected_tweaks.exists());
        assert_eq!(prompter.create_on_r_calls.len(), 2);

        let r2_again = ws.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "tweaks.json",
            || b"{}".to_vec(),
            &mut prompter,
        );
        assert!(matches!(r2_again, PromptedResolution::Skipped { .. }));
        assert_eq!(prompter.create_on_r_calls.len(), 2);

        ws.reset_file_decision(DomainBucket::Configs, DomainScope::App, "tweaks.json");
        let _ = ws.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "tweaks.json",
            || b"{}".to_vec(),
            &mut prompter,
        );
        assert_eq!(prompter.create_on_r_calls.len(), 3);

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&r_root);
        let _ = std::fs::remove_dir_all(&h_root);
    }

    #[test]
    fn without_r_when_h_has_files_offers_direct_use_or_copy_to_custom_location() {
        let app_dir = unique_temp_dir("no_r_h_offer_app");
        let missing_r = app_dir.join("non_existent_drive_r");
        let h_root = unique_temp_dir("no_r_h_offer_h");
        let dom = "SCHOOL.LOCAL";

        // Auch wenn eine Datei im app_dir liegt, darf sie ohne R: nicht still geladen werden!
        let app_cfg = app_dir.join("configs").join(dom).join("domain.json");
        std::fs::create_dir_all(app_cfg.parent().unwrap()).unwrap();
        std::fs::write(&app_cfg, r#"{"SiteID":"APP"}"#).unwrap();

        // Auf H: liegen zwei Konfig-Dateien
        let h_domain = h_root.join("configs").join(dom).join("domain.json");
        std::fs::create_dir_all(h_domain.parent().unwrap()).unwrap();
        std::fs::write(&h_domain, r#"{"SiteID":"FROM_H_DIRECT"}"#).unwrap();

        let h_app_cfg = h_root
            .join("configs")
            .join(dom)
            .join("net-atlas")
            .join("net-atlas.json");
        std::fs::create_dir_all(h_app_cfg.parent().unwrap()).unwrap();
        std::fs::write(&h_app_cfg, r#"{"scan_mode":"from_h_copy"}"#).unwrap();

        let mut ws = DomainWorkspace::for_app_with_r_root(
            "net-atlas",
            dom,
            &app_dir,
            &missing_r,
            Some(h_root.clone()),
        );
        assert!(!ws.has_r_drive());

        // Non-blocking resolve_file meldet NeedsUserLocation mit remote_source = Some(h_domain)
        let raw = ws.resolve_file(DomainBucket::Configs, DomainScope::Shared, "domain.json");
        match raw {
            FileResolution::NeedsUserLocation(req) => {
                assert_eq!(req.start_dir, app_dir);
                assert_eq!(req.remote_source, Some(h_domain.clone()));
                assert!(req.has_remote_source());
            }
            other => panic!("Erwartet NeedsUserLocation mit remote_source, erhalten: {other:?}"),
        }

        // Datei 1 (domain.json): User wählt direkte Nutzung auf H:
        // Datei 2 (net-atlas.json): User wählt Kopie an Wunschort & Nutzung der Kopie
        let custom_copy = app_dir.join("wunschort").join("net-atlas.json");
        let copy_clone = custom_copy.clone();
        let app_dir_expected = app_dir.clone();

        let mut prompter = MockPrompter::new(
            |_| panic!("confirm_create_on_r darf ohne R: nicht aufgerufen werden"),
            move |req| {
                assert_eq!(req.start_dir, app_dir_expected);
                assert!(req.has_remote_source());
                if req.rel_path == Path::new("domain.json") {
                    LocateConfigDecision::UseRemoteDirect
                } else {
                    LocateConfigDecision::CopyRemoteTo(copy_clone.clone())
                }
            },
        );

        let res1 = ws.resolve_domain_json_with_prompt(&mut prompter);
        assert_eq!(res1, PromptedResolution::UsedRemoteDirect(h_domain.clone()));
        assert_eq!(prompter.locate_calls.len(), 1);

        // Zweiter Zugriff auf domain.json nutzt den gemerkten H:-Pfad ohne erneute Rückfrage
        let res1_again = ws.resolve_domain_json_with_prompt(&mut prompter);
        assert_eq!(res1_again, PromptedResolution::UserSelected(h_domain.clone()));
        assert_eq!(prompter.locate_calls.len(), 1);

        // Datei 2 wird von H: an den Wunschort kopiert und als Kopie verwendet
        let res2 = ws.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "net-atlas.json",
            || b"{}".to_vec(),
            &mut prompter,
        );
        assert_eq!(
            res2,
            PromptedResolution::CopiedFromRemote {
                path: custom_copy.clone(),
                source: h_app_cfg,
            }
        );
        assert_eq!(prompter.locate_calls.len(), 2);
        assert_eq!(
            read_to_string_clean(&custom_copy).unwrap(),
            r#"{"scan_mode":"from_h_copy"}"#
        );

        // Selbst nach Entfernen von H: bleibt die lokale Kopie am Wunschort aktiv
        std::fs::remove_dir_all(&h_root).unwrap();
        let res2_again = ws.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "net-atlas.json",
            || b"{}".to_vec(),
            &mut prompter,
        );
        assert_eq!(res2_again, PromptedResolution::UserSelected(custom_copy));
        assert_eq!(prompter.locate_calls.len(), 2);

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn without_r_and_without_h_starts_navigation_in_app_dir_per_file() {
        let app_dir = unique_temp_dir("no_r_no_h_app");
        let missing_r = app_dir.join("non_existent_drive_r");
        let missing_h = app_dir.join("non_existent_drive_h");
        let dom = "SCHOOL.LOCAL";

        let app_cfg = app_dir.join("configs").join(dom).join("domain.json");
        std::fs::create_dir_all(app_cfg.parent().unwrap()).unwrap();
        std::fs::write(&app_cfg, r#"{"SiteID":"APP"}"#).unwrap();

        let mut ws = DomainWorkspace::for_app_with_r_root(
            "net-atlas",
            dom,
            &app_dir,
            &missing_r,
            Some(missing_h),
        );
        assert!(!ws.has_r_drive());

        let raw = ws.resolve_file(DomainBucket::Configs, DomainScope::Shared, "domain.json");
        match raw {
            FileResolution::NeedsUserLocation(req) => {
                assert_eq!(req.start_dir, app_dir);
                assert_eq!(req.remote_source, None);
                assert!(!req.has_remote_source());
                assert_eq!(req.suggested_file_name, "domain.json");
            }
            other => panic!("Erwartet NeedsUserLocation ohne remote_source, erhalten: {other:?}"),
        }
        assert_eq!(ws.cached_remote_reachable(), Some(false));

        let custom_existing = app_dir.join("existing_domain.json");
        std::fs::write(&custom_existing, r#"{"SiteID":"USER_PICKED"}"#).unwrap();
        let custom_new = app_dir.join("custom_sub").join("net-atlas.json");

        let existing_clone = custom_existing.clone();
        let new_clone = custom_new.clone();
        let app_dir_expected = app_dir.clone();

        let mut prompter = MockPrompter::new(
            |_| panic!("confirm_create_on_r darf ohne R: nicht aufgerufen werden"),
            move |req| {
                assert_eq!(req.start_dir, app_dir_expected);
                assert_eq!(req.remote_source, None);
                if req.rel_path == Path::new("domain.json") {
                    LocateConfigDecision::UseExisting(existing_clone.clone())
                } else {
                    LocateConfigDecision::CreateAt(new_clone.clone())
                }
            },
        );

        let res1 = ws.resolve_domain_json_with_prompt(&mut prompter);
        assert_eq!(res1, PromptedResolution::UserSelected(custom_existing.clone()));
        assert_eq!(prompter.locate_calls.len(), 1);

        let res1_cached = ws.resolve_domain_json_with_prompt(&mut prompter);
        assert_eq!(res1_cached, PromptedResolution::UserSelected(custom_existing));
        assert_eq!(prompter.locate_calls.len(), 1);

        let res2 = ws.resolve_file_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "net-atlas.json",
            || br#"{"scan_mode":"fast"}"#.to_vec(),
            &mut prompter,
        );
        assert_eq!(res2, PromptedResolution::Created(custom_new.clone()));
        assert_eq!(prompter.locate_calls.len(), 2);
        assert_eq!(
            read_to_string_clean(&custom_new).unwrap(),
            r#"{"scan_mode":"fast"}"#
        );

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn domain_workspace_unified_paths_and_remote_fetch() {
        assert_eq!(
            normalize_remote_root(Path::new(r"H:\sbetge\configs")),
            PathBuf::from(r"H:\sbetge")
        );
        assert_eq!(
            normalize_remote_root(Path::new(r"H:\sbetge")),
            PathBuf::from(r"H:\sbetge")
        );
        assert_eq!(normalize_domain_name(None), "default");
        assert_eq!(normalize_domain_name(Some("  ")), "default");
        assert_eq!(
            normalize_domain_name(Some("AD.B-TK-GDKV.LOGODIDACT.NET")),
            "AD.B-TK-GDKV.LOGODIDACT.NET"
        );

        let app_dir = unique_temp_dir("dw_app");
        let local_base = unique_temp_dir("dw_local");
        let remote_base = unique_temp_dir("dw_remote");
        let dom = "AD.B-TK-GDKV.LOGODIDACT.NET";

        std::fs::create_dir_all(remote_base.join("configs").join(dom).join("net-atlas")).unwrap();
        std::fs::create_dir_all(remote_base.join("data").join(dom).join("csv")).unwrap();
        std::fs::create_dir_all(remote_base.join("results").join(dom).join("net-atlas")).unwrap();
        std::fs::write(
            remote_base.join("configs").join(dom).join("domain.json"),
            r#"{"SiteID":"09G18"}"#,
        )
        .unwrap();
        std::fs::write(
            remote_base
                .join("configs")
                .join(dom)
                .join("net-atlas")
                .join("net-atlas.json"),
            r#"{"scan_mode":"combined"}"#,
        )
        .unwrap();
        std::fs::write(
            remote_base
                .join("data")
                .join(dom)
                .join("csv")
                .join("switch_inventory.csv"),
            "SwitchName;IP\n",
        )
        .unwrap();
        std::fs::write(
            remote_base
                .join("results")
                .join(dom)
                .join("net-atlas")
                .join("devices.csv"),
            "mac\n",
        )
        .unwrap();

        let ws = DomainWorkspace::with_paths(
            "net-atlas",
            dom,
            &app_dir,
            &local_base,
            Some(remote_base.join("configs")),
        );
        assert_eq!(ws.remote_base(), Some(remote_base.as_path()));
        assert_eq!(ws.app_local_config_dir(), app_dir.join("config"));
        assert_eq!(
            ws.shared_configs_dir(),
            local_base.join("configs").join(dom)
        );
        assert_eq!(
            ws.app_configs_dir(),
            local_base.join("configs").join(dom).join("net-atlas")
        );
        assert_eq!(ws.shared_data_dir(), local_base.join("data").join(dom));
        assert_eq!(
            ws.app_data_dir(),
            local_base.join("data").join(dom).join("net-atlas")
        );
        assert_eq!(
            ws.shared_results_dir(),
            local_base.join("results").join(dom)
        );
        assert_eq!(
            ws.app_results_dir(),
            local_base.join("results").join(dom).join("net-atlas")
        );

        let r1 = ws.ensure_file(DomainBucket::Configs, DomainScope::Shared, "domain.json");
        assert!(r1.was_copied_from_remote());
        let r2 = ws.ensure_file(DomainBucket::Configs, DomainScope::App, "net-atlas.json");
        assert!(r2.was_copied_from_remote());
        let r3 = ws.ensure_file(
            DomainBucket::Data,
            DomainScope::Shared,
            "csv/switch_inventory.csv",
        );
        assert!(r3.was_copied_from_remote());
        let r4 = ws.ensure_file(DomainBucket::Results, DomainScope::App, "devices.csv");
        assert!(r4.was_copied_from_remote());

        std::fs::remove_dir_all(&remote_base).unwrap();
        assert!(matches!(
            ws.ensure_file(DomainBucket::Configs, DomainScope::Shared, "domain.json"),
            ConfigResolution::Local(_)
        ));
        assert_eq!(ws.discover_local_domains(), vec![dom.to_string()]);

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&local_base);
    }

    #[test]
    fn domain_workspace_seeds_default_domain_json_offline() {
        let app_dir = unique_temp_dir("dw_offline");
        let missing_remote = app_dir.join("missing_remote");
        let ws = DomainWorkspace::with_paths(
            "ccsva",
            DEFAULT_DOMAIN_NAME,
            &app_dir,
            &app_dir,
            Some(missing_remote),
        );

        let domain_json = ws.ensure_domain_json_default();
        assert_eq!(
            domain_json,
            app_dir.join("configs").join("default").join("domain.json")
        );
        assert!(domain_json.is_file());
        let text = read_to_string_clean(&domain_json).unwrap();
        assert!(text.contains("\"BackupUncPaths\""));
        assert!(text.contains("\"DisplayName\": \"default\""));

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn discover_local_domains_recognizes_custom_app_name_dynamically() {
        let app_dir = unique_temp_dir("dw_discover_app");
        let local_base = unique_temp_dir("dw_discover_base");
        std::fs::create_dir_all(local_base.join("configs").join("CUSTOM.DOM").join("my-new-app"))
            .unwrap();
        std::fs::create_dir_all(local_base.join("configs").join("my-new-app")).unwrap();

        let ws = DomainWorkspace::with_paths("my-new-app", "default", &app_dir, &local_base, None);
        assert_eq!(ws.discover_local_domains(), vec!["CUSTOM.DOM".to_string()]);

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&local_base);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn load_json_with_prompt_seeds_and_reloads_typed_config() {
        #[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        struct AppCfg {
            mode: String,
            retries: u32,
        }

        let app_dir = unique_temp_dir("json_prompt_app");
        let r_root = unique_temp_dir("json_prompt_r");
        let h_root = unique_temp_dir("json_prompt_h");
        let dom = "SCHOOL.LOCAL";

        let mut ws = DomainWorkspace::for_app_with_r_root(
            "my-tool",
            dom,
            &app_dir,
            &r_root,
            Some(h_root.clone()),
        );
        let mut prompter = MockPrompter::new(
            |_| CreateOnRDecision::CreateOnR,
            |_| LocateConfigDecision::Skip,
        );

        let (cfg1, res1) = ws.load_json_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "my-tool.json",
            || AppCfg {
                mode: "auto".into(),
                retries: 3,
            },
            &mut prompter,
        );
        assert_eq!(
            cfg1,
            AppCfg {
                mode: "auto".into(),
                retries: 3
            }
        );
        assert!(matches!(res1, PromptedResolution::Created(_)));
        assert_eq!(prompter.create_on_r_calls.len(), 1);

        let (cfg2, res2) = ws.load_json_with_prompt(
            DomainBucket::Configs,
            DomainScope::App,
            "my-tool.json",
            AppCfg::default,
            &mut prompter,
        );
        assert_eq!(cfg2, cfg1);
        assert!(matches!(res2, PromptedResolution::FoundLocal(_)));
        assert_eq!(prompter.create_on_r_calls.len(), 1);

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&r_root);
        let _ = std::fs::remove_dir_all(&h_root);
    }
}
