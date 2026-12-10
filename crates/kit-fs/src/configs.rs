//! `kit-fs::configs`: Einheitliches Config-Ladeschema für alle Rust-/Iced-Apps.
//!
//! ## Schema
//! 1. **Laufwerk `R:` (priorisiert, app-übergreifend):**
//!    Liegt der App-/Projektordner auf Laufwerk `R:`, wird der gemeinsame Ordner `R:\configs`
//!    verwendet und gegenüber dem lokalen App-Ordner priorisiert.
//! 2. **Alle anderen Laufwerke / portable Releases:**
//!    Jede App nutzt ein lokales Verzeichnis `<app_dir>/configs` (nicht im Git-Repo).
//! 3. **On-Demand-Abruf aus dem Netzlaufwerk (`H:\sbetge\configs`):**
//!    - Existiert eine angefragte Datei lokal bereits, wird sie sofort zurückgegeben —
//!      **ohne** jegliche Netzlaufwerk-Anfrage.
//!    - Fehlt sie lokal, prüft der Helfer gecacht, ob das Netzlaufwerk erreichbar ist,
//!      kopiert die Datei lokal hinein und merkt sich sowohl Unreachable-Zustände als auch
//!      nicht vorhandene Remote-Pfade, um unnötige SMB-/Netzlaufwerk-Anfragen zu vermeiden.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[cfg(feature = "serde")]
use serde::{de::DeserializeOwned, Serialize};

use crate::{load_json_or_default, read_to_string_clean, save_json_atomic, KitFsError};

/// Standard-Netzlaufwerkspfad, aus dem fehlende Konfigurationen bei Bedarf kopiert werden.
pub const DEFAULT_REMOTE_CONFIG_DIR: &str = r"H:\sbetge\configs";

/// Standard-Netzlaufwerk-Basisordner (oberste Ebene mit `configs/`, `data/`, `results/`).
pub const DEFAULT_REMOTE_ROOT_DIR: &str = r"H:\sbetge";

/// App-übergreifender Konfigurationsordner bei Ausführung auf Laufwerk `R:`.
pub const SHARED_R_CONFIG_DIR: &str = r"R:\configs";

/// Gemeinsame Basis auf Laufwerk `R:` (oberste Ebene mit `configs/`, `data/`, `results/`).
pub const SHARED_R_ROOT_DIR: &str = r"R:\";

/// Name des lokalen Konfigurationsordners innerhalb des App-/Projektverzeichnisses.
pub const LOCAL_CONFIG_DIR_NAME: &str = "configs";

/// Einheitliche Ordnernamen auf oberster Ebene (`<Basis>/configs`, `<Basis>/data`, `<Basis>/results`).
pub const CONFIGS_DIR_NAME: &str = "configs";
pub const DATA_DIR_NAME: &str = "data";
pub const RESULTS_DIR_NAME: &str = "results";

/// Ordnername für rein app-spezifische, domänenunabhängige Dateien im App-Verzeichnis (`<app_dir>/config`).
pub const APP_CONFIG_DIR_NAME: &str = "config";

/// Standard-Domänenname, falls keine AD-Domäne erkannt wird.
pub const DEFAULT_DOMAIN_NAME: &str = "default";

/// Ergebnis einer Config-Auflösung über [`ConfigStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigResolution {
    /// Datei/Ordner lag bereits lokal vor (keine Netzlaufwerk-Anfrage ausgeführt).
    Local(PathBuf),
    /// Datei/Ordner fehlte lokal und wurde soeben aus dem Netzlaufwerk lokal kopiert.
    CopiedFromRemote(PathBuf),
    /// Weder lokal noch im Netzlaufwerk vorhanden (enthält den lokalen Zielpfad zum Anlegen).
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

    /// `true`, wenn die Datei/der Ordner lokal verfügbar ist (`Local` oder `CopiedFromRemote`).
    pub fn exists(&self) -> bool {
        matches!(self, Self::Local(_) | Self::CopiedFromRemote(_))
    }

    /// `true`, wenn die Datei/der Ordner in diesem Aufruf frisch aus dem Netzlaufwerk kopiert wurde.
    pub fn was_copied_from_remote(&self) -> bool {
        matches!(self, Self::CopiedFromRemote(_))
    }
}

#[derive(Default)]
struct RemoteDirCache {
    reachable: Option<bool>,
    missing_rel_paths: HashSet<String>,
}

fn global_remote_cache() -> &'static Mutex<HashMap<String, RemoteDirCache>> {
    static CACHE: OnceLock<Mutex<HashMap<String, RemoteDirCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_key(path: &Path) -> String {
    crate::norm(&path.to_string_lossy())
}

fn rel_cache_key(rel: &Path) -> String {
    crate::norm(&rel.to_string_lossy())
}

/// Leert den prozessweiten Erreichbarkeits- & Negativ-Cache für einen Remote-Config-Ordner
/// (z. B. nach explizitem Klick auf „Aus Backup laden“ oder Änderung des Remote-Pfads).
pub fn invalidate_remote_cache(remote_dir: &Path) {
    if let Ok(mut map) = global_remote_cache().lock() {
        map.remove(&cache_key(remote_dir));
    }
}

/// Prüft, ob ein Pfad auf dem Windows-Laufwerk `R:` liegt (inkl. `\\?\R:\...`).
pub fn is_drive_r(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let trimmed = s
        .strip_prefix(r"\\?\")
        .or_else(|| s.strip_prefix(r"\\.\"))
        .unwrap_or(&s);
    let mut chars = trimmed.chars();
    matches!((chars.next(), chars.next()), (Some('R' | 'r'), Some(':')))
}

/// Erkennt, ob ein Verzeichnis ein Cargo-Build-Output-Verzeichnis (`target/debug`,
/// `.cargo-target/release`, `.../deps`, usw.) ist.
fn is_cargo_target_dir(dir: &Path) -> bool {
    let comps: Vec<String> = dir
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let len = comps.len();
    if len < 2 {
        return false;
    }

    let is_profile = |s: &str| s == "debug" || s == "release";
    let is_target_root = |s: &str| s == "target" || s == ".cargo-target" || s == "cargo-target";

    // ...\target\release  oder  ...\.cargo-target\debug
    if is_profile(&comps[len - 1]) && is_target_root(&comps[len - 2]) {
        return true;
    }
    // ...\target\x86_64-pc-windows-msvc\release
    if len >= 3 && is_profile(&comps[len - 1]) && is_target_root(&comps[len - 3]) {
        return true;
    }
    // ...\target\debug\deps (z. B. während `cargo test`)
    if comps[len - 1] == "deps" && len >= 3 && is_profile(&comps[len - 2]) {
        return true;
    }
    if comps[len - 1] == "examples" && len >= 3 && is_profile(&comps[len - 2]) {
        return true;
    }
    false
}

/// Sucht ab `start` aufwärts die oberste `Cargo.toml` (Workspace-Root) im Projekt.
fn find_cargo_workspace_root(start: &Path) -> Option<PathBuf> {
    let mut found: Option<PathBuf> = None;
    for anc in start.ancestors().take(6) {
        if anc.join("Cargo.toml").is_file() {
            found = Some(anc.to_path_buf());
        }
    }
    found
}

/// Ermittelt das maßgebliche App-/Projektverzeichnis:
/// - Bei portablen Release-Binaries: Ordner der Executable (`exe.parent()`).
/// - Bei Cargo-Entwicklungs-/Test-Builds (`target/` oder `.cargo-target/`): Projekt-/Workspace-Ordner.
pub fn detect_app_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            if !is_cargo_target_dir(exe_dir) {
                return exe_dir.to_path_buf();
            }
            if let Ok(cwd) = std::env::current_dir() {
                if let Some(ws) = find_cargo_workspace_root(&cwd) {
                    return ws;
                }
                return cwd;
            }
            return exe_dir.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Löst den effektiven lokalen Config-Wurzelordner für ein gegebenes App-Verzeichnis auf:
/// - Liegt `app_dir` auf Laufwerk `R:`, wird `shared_r_dir/<app_name>` (`R:\configs\<app_name>`)
///   priorisiert (bei leerem `app_name`: `R:\configs`).
/// - Auf allen anderen Laufwerken wird direkt `<app_dir>/configs` ohne App-Unterordner verwendet.
pub fn resolve_config_root_for_app(
    app_name: &str,
    app_dir: &Path,
    shared_r_dir: &Path,
) -> (PathBuf, bool) {
    if is_drive_r(app_dir) {
        let clean = app_name.trim();
        let root = if clean.is_empty() {
            shared_r_dir.to_path_buf()
        } else {
            shared_r_dir.join(clean)
        };
        (root, true)
    } else {
        (app_dir.join(LOCAL_CONFIG_DIR_NAME), false)
    }
}

/// Löst den effektiven lokalen Config-Wurzelordner ohne App-Unterordner auf.
pub fn resolve_config_root_for(app_dir: &Path, shared_r_dir: &Path) -> (PathBuf, bool) {
    resolve_config_root_for_app("", app_dir, shared_r_dir)
}

/// Zentraler Konfigurations-Helfer für alle Rust-/Iced-Anwendungen.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    app_name: String,
    app_dir: PathBuf,
    config_root: PathBuf,
    remote_dir: Option<PathBuf>,
    is_shared_r_drive: bool,
}

impl ConfigStore {
    /// Erstellt einen `ConfigStore` für eine benannte App mit Standard-Schema:
    /// - App-Ordner automatisch ermittelt (`detect_app_dir`)
    /// - Bei Laufwerk `R:` → `R:\configs` (app-übergreifend, priorisiert)
    /// - Sonst → `<app_dir>/configs`
    /// - Remote-Fallback → `H:\sbetge\configs`
    pub fn for_app(app_name: impl Into<String>) -> Self {
        let app_dir = detect_app_dir();
        Self::with_paths(
            app_name,
            app_dir,
            PathBuf::from(SHARED_R_CONFIG_DIR),
            Some(PathBuf::from(DEFAULT_REMOTE_CONFIG_DIR)),
        )
    }

    /// Erstellt einen `ConfigStore` ohne App-Unterordner-Präfix (für gemeinsame Root-Configs).
    pub fn shared() -> Self {
        Self::for_app("")
    }

    /// Vollständig parametrisierbarer Konstruktor (ideal für Tests und benutzerdefinierte Pfade).
    pub fn with_paths(
        app_name: impl Into<String>,
        app_dir: impl Into<PathBuf>,
        shared_r_dir: impl Into<PathBuf>,
        remote_dir: Option<PathBuf>,
    ) -> Self {
        let app_name = app_name.into();
        let app_dir = app_dir.into();
        let shared_r_dir = shared_r_dir.into();
        let (config_root, is_shared_r_drive) =
            resolve_config_root_for_app(&app_name, &app_dir, &shared_r_dir);
        let remote_dir = remote_dir.filter(|p| !p.as_os_str().is_empty());
        Self {
            app_name,
            app_dir,
            config_root,
            remote_dir,
            is_shared_r_drive,
        }
    }

    /// Überschreibt das Remote-Suchziel (Standard: `H:\sbetge\configs`).
    /// Ein leerer Pfad deaktiviert das Netzlaufwerk-Fallback.
    pub fn with_remote_dir(mut self, remote_dir: impl Into<PathBuf>) -> Self {
        let p = remote_dir.into();
        self.remote_dir = if p.as_os_str().is_empty() {
            None
        } else {
            Some(p)
        };
        self
    }

    /// Setzt den lokalen Config-Wurzelordner explizit (z. B. wenn Settings bereits aus einem
    /// bestimmten Ordner geladen wurden).
    pub fn with_config_root(mut self, config_root: impl Into<PathBuf>) -> Self {
        let root = config_root.into();
        self.is_shared_r_drive = is_drive_r(&root);
        self.config_root = root;
        self
    }

    pub fn app_name(&self) -> &str {
        &self.app_name
    }

    /// Ermittelter App-/Projektordner.
    pub fn app_dir(&self) -> &Path {
        &self.app_dir
    }

    /// Aktiver lokaler App-Config-Ordner (`R:\configs\<app_name>` auf Laufwerk `R:`, sonst `<app_dir>/configs`).
    pub fn config_root(&self) -> &Path {
        &self.config_root
    }

    /// Gemeinsamer Haupt-Config-Ordner ohne App-Unterordner für projektübergreifende Dateien
    /// (z. B. `domain.json`, `net-atlas.json`):
    /// - Auf Laufwerk `R:`: `R:\configs` (Elternordner von `R:\configs\<app_name>`)
    /// - Auf allen anderen Laufwerken: `<app_dir>/configs` (identisch zu `config_root`)
    pub fn shared_config_root(&self) -> PathBuf {
        let clean = self.app_name.trim();
        if self.is_shared_r_drive && !clean.is_empty() {
            if let Some(parent) = self.config_root.parent() {
                if !parent.as_os_str().is_empty() {
                    return parent.to_path_buf();
                }
            }
        }
        self.config_root.clone()
    }

    /// Lokaler Pfad für eine geteilte Datei direkt im Haupt-Config-Ordner (ohne App-Unterordner).
    pub fn shared_local_path(&self, rel_path: impl AsRef<Path>) -> PathBuf {
        self.shared_config_root().join(rel_path.as_ref())
    }

    /// Gibt eine `ConfigStore`-Ansicht auf den gemeinsamen Haupt-Config-Ordner (ohne App-Unterordner)
    /// zurück — lokal `R:\configs` (auf `R:`) bzw. `<app_dir>/configs` (sonst) und Remote `H:\sbetge\configs`.
    pub fn shared_view(&self) -> Self {
        Self {
            app_name: String::new(),
            app_dir: self.app_dir.clone(),
            config_root: self.shared_config_root(),
            remote_dir: self.remote_dir.clone(),
            is_shared_r_drive: self.is_shared_r_drive,
        }
    }

    /// Löst eine geteilte Datei direkt aus dem Haupt-Config-Ordner (`R:\configs\<rel>` bzw.
    /// `<app_dir>\configs\<rel>`) auf; fehlt sie lokal, wird sie einmalig aus `H:\sbetge\configs\<rel>` geholt.
    pub fn ensure_shared_file(&self, rel_path: impl AsRef<Path>) -> ConfigResolution {
        self.shared_view().ensure_file(rel_path)
    }

    /// Liest eine geteilte Text-Config aus dem Haupt-Config-Ordner (bei lokalem Fehlen einmalig vom Netzlaufwerk).
    pub fn read_shared_text_or_fetch(
        &self,
        rel_path: impl AsRef<Path>,
    ) -> Option<(String, ConfigResolution)> {
        self.shared_view().read_text_or_fetch(rel_path)
    }

    /// Spiegelt eine geteilte Datei aus dem Haupt-Config-Ordner direkt nach `H:\sbetge\configs\<rel>`.
    pub fn mirror_shared_file_to_remote(&self, rel_path: impl AsRef<Path>) -> bool {
        self.shared_view().mirror_file_to_remote(rel_path)
    }

    /// Konfigurierter Remote-Basisordner (Standard: `H:\sbetge\configs`).
    pub fn remote_dir(&self) -> Option<&Path> {
        self.remote_dir.as_deref()
    }

    /// Effektiver Remote-Ordner für diese App (`<remote_dir>\<app_name>`, z. B. `H:\sbetge\configs\admin-workbench`).
    pub fn effective_remote_dir(&self) -> Option<PathBuf> {
        let base = self.remote_dir.as_deref()?;
        let clean = self.app_name.trim();
        if clean.is_empty() {
            return Some(base.to_path_buf());
        }
        let already_scoped = base
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(clean));
        if already_scoped {
            Some(base.to_path_buf())
        } else {
            Some(base.join(clean))
        }
    }

    /// `true`, wenn der app-übergreifende Ordner auf Laufwerk `R:` (`R:\configs`) genutzt wird.
    pub fn is_shared_r_drive(&self) -> bool {
        self.is_shared_r_drive
    }

    /// Stellt sicher, dass der lokale Config-Wurzelordner existiert.
    pub fn ensure_root_exists(&self) -> std::io::Result<&Path> {
        std::fs::create_dir_all(&self.config_root)?;
        Ok(&self.config_root)
    }

    /// Lokaler Pfad für eine relative Config-Datei unter `config_root` (ohne I/O).
    pub fn local_path(&self, rel_path: impl AsRef<Path>) -> PathBuf {
        self.config_root.join(rel_path.as_ref())
    }

    /// Lokaler Pfad für eine App-spezifische Config-Datei (identisch zu [`Self::local_path`],
    /// da `config_root` auf `R:` und im Netzlaufwerk bereits pro Projekt unterteilt ist).
    pub fn app_local_path(&self, file_name: impl AsRef<Path>) -> PathBuf {
        self.local_path(file_name)
    }

    /// Gibt den gecachten Remote-Erreichbarkeitsstatus zurück, **ohne** das Netzlaufwerk zu fragen.
    /// `None` bedeutet: In dieser Session wurde das Netzlaufwerk noch nicht angefragt.
    pub fn cached_remote_reachable(&self) -> Option<bool> {
        let remote = self.remote_dir.as_deref()?;
        let guard = global_remote_cache().lock().ok()?;
        guard.get(&cache_key(remote)).and_then(|c| c.reachable)
    }

    /// Prüft die Erreichbarkeit des Remote-Ordners (gecacht — fragt das Netzlaufwerk höchstens
    /// einmal pro Session, solange [`Self::refresh_remote_reachable`] nicht aufgerufen wird).
    pub fn is_remote_reachable_cached(&self) -> bool {
        let Some(remote) = self.remote_dir.as_deref() else {
            return false;
        };
        let rkey = cache_key(remote);
        if let Ok(guard) = global_remote_cache().lock() {
            if let Some(cached) = guard.get(&rkey).and_then(|c| c.reachable) {
                return cached;
            }
        }
        let reachable = remote.is_dir();
        if let Ok(mut guard) = global_remote_cache().lock() {
            guard.entry(rkey).or_default().reachable = Some(reachable);
        }
        reachable
    }

    /// Erzwingt eine frische Prüfung des Remote-Ordners und leert dessen Negativ-Cache.
    pub fn refresh_remote_reachable(&self) -> bool {
        let Some(remote) = self.remote_dir.as_deref() else {
            return false;
        };
        invalidate_remote_cache(remote);
        self.is_remote_reachable_cached()
    }

    /// Löst eine relative Config-Datei (`rel_path`) nach dem einheitlichen Schema auf:
    /// 1. Prüft `config_root/<rel_path>` lokal → sofortige Rückgabe (`ConfigResolution::Local`),
    ///    **keine Netzlaufwerk-Anfrage**.
    /// 2. Falls lokal nicht vorhanden → prüft gecacht `effective_remote_dir/<rel_path>`
    ///    (`H:\sbetge\configs\<app_name>\<rel_path>`). Bei Fund wird die Datei lokal kopiert (`CopiedFromRemote`).
    /// 3. Falls nicht vorhanden oder Netzlaufwerk nicht erreichbar → `Missing(local_path)`
    ///    (und der fehlende Pfad wird negativ gecacht).
    pub fn ensure_file(&self, rel_path: impl AsRef<Path>) -> ConfigResolution {
        let rel = rel_path.as_ref();
        let local = self.config_root.join(rel);

        // 1. Lokal zuerst — keinerlei Netzwerk-I/O, wenn bereits vorhanden!
        if local.is_file() {
            return ConfigResolution::Local(local);
        }

        // 2. Kein Remote konfiguriert?
        let Some(remote_base) = self.remote_dir.as_deref() else {
            return ConfigResolution::Missing(local);
        };
        let Some(remote_root) = self.effective_remote_dir() else {
            return ConfigResolution::Missing(local);
        };

        // 3. Prozessweiten Cache prüfen (unreachable oder Pfad bereits als fehlend bekannt)
        let rkey = cache_key(remote_base);
        let pkey = rel_cache_key(&if self.app_name.trim().is_empty() {
            rel.to_path_buf()
        } else {
            Path::new(&self.app_name).join(rel)
        });
        {
            if let Ok(guard) = global_remote_cache().lock() {
                if let Some(entry) = guard.get(&rkey) {
                    if entry.reachable == Some(false) {
                        return ConfigResolution::Missing(local);
                    }
                    if entry.missing_rel_paths.contains(&pkey) {
                        return ConfigResolution::Missing(local);
                    }
                }
            }
        }

        // 4. Einmalige Erreichbarkeitsprüfung (falls noch nicht gecacht)
        if !self.is_remote_reachable_cached() {
            return ConfigResolution::Missing(local);
        }

        // 5. Datei im Netzlaufwerk suchen und bei Fund lokal kopieren
        let remote_file = remote_root.join(rel);
        if remote_file.is_file() {
            if let Some(parent) = local.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&remote_file, &local).is_ok() {
                return ConfigResolution::CopiedFromRemote(local);
            }
        } else if let Ok(mut guard) = global_remote_cache().lock() {
            guard
                .entry(rkey)
                .or_default()
                .missing_rel_paths
                .insert(pkey);
        }

        ConfigResolution::Missing(local)
    }

    /// Alias für [`Self::ensure_file`].
    pub fn ensure_app_file(&self, file_name: impl AsRef<Path>) -> ConfigResolution {
        self.ensure_file(file_name)
    }

    /// Liest eine Text-Config (BOM-bereinigt), holt sie bei lokalem Fehlen einmalig vom Netzlaufwerk.
    pub fn read_text_or_fetch(
        &self,
        rel_path: impl AsRef<Path>,
    ) -> Option<(String, ConfigResolution)> {
        let res = self.ensure_file(rel_path);
        if !res.exists() {
            return None;
        }
        let text = read_to_string_clean(res.path()).ok()?;
        Some((text, res))
    }

    /// Lädt eine JSON-Config (mit On-Demand-Kopie aus dem Netzlaufwerk bei lokalem Fehlen)
    /// oder gibt `T::default()` zurück.
    #[cfg(feature = "serde")]
    pub fn load_json_or_fetch<T: DeserializeOwned + Default>(
        &self,
        rel_path: impl AsRef<Path>,
    ) -> (T, ConfigResolution) {
        let res = self.ensure_file(rel_path);
        let value = if res.exists() {
            load_json_or_default(res.path())
        } else {
            T::default()
        };
        (value, res)
    }

    /// Wie [`Self::load_json_or_fetch`], jedoch im App-Unterordner `<app_name>/<file_name>`.
    #[cfg(feature = "serde")]
    pub fn load_app_json_or_fetch<T: DeserializeOwned + Default>(
        &self,
        file_name: impl AsRef<Path>,
    ) -> (T, ConfigResolution) {
        let res = self.ensure_app_file(file_name);
        let value = if res.exists() {
            load_json_or_default(res.path())
        } else {
            T::default()
        };
        (value, res)
    }

    /// Speichert eine JSON-Config atomar unter `config_root/<rel_path>`.
    #[cfg(feature = "serde")]
    pub fn save_json<T: Serialize>(
        &self,
        rel_path: impl AsRef<Path>,
        value: &T,
        create_bak: bool,
    ) -> Result<PathBuf, KitFsError> {
        let dst = self.local_path(rel_path);
        save_json_atomic(&dst, value, create_bak)?;
        Ok(dst)
    }

    /// Speichert eine App-spezifische JSON-Config atomar unter `<config_root>/<app_name>/<file_name>`.
    #[cfg(feature = "serde")]
    pub fn save_app_json<T: Serialize>(
        &self,
        file_name: impl AsRef<Path>,
        value: &T,
        create_bak: bool,
    ) -> Result<PathBuf, KitFsError> {
        let dst = self.app_local_path(file_name);
        save_json_atomic(&dst, value, create_bak)?;
        Ok(dst)
    }

    /// Kopiert beim Erststart alle passenden Dateien aus `effective_remote_dir/<rel_dir>` nach
    /// `config_root/<rel_dir>`, sofern sie lokal noch nicht existieren.
    ///
    /// Gibt die Liste der kopierten relativen Pfade zurück. Wenn das Netzlaufwerk nicht
    /// erreichbar ist (gecacht), erfolgt keine weitere Netzlaufwerk-Anfrage.
    pub fn copy_missing_files_from_remote_dir<F>(
        &self,
        rel_dir: impl AsRef<Path>,
        mut allow_file: F,
    ) -> Vec<String>
    where
        F: FnMut(&str) -> bool,
    {
        let Some(remote_root) = self.effective_remote_dir() else {
            return Vec::new();
        };
        if !self.is_remote_reachable_cached() {
            return Vec::new();
        }
        let rel = rel_dir.as_ref();
        let src_dir = if rel.as_os_str().is_empty() {
            remote_root.to_path_buf()
        } else {
            remote_root.join(rel)
        };
        let dst_dir = if rel.as_os_str().is_empty() {
            self.config_root.clone()
        } else {
            self.config_root.join(rel)
        };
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

    /// Spiegelt eine einzelne lokale Datei ins Netzlaufwerk (`effective_remote_dir/<rel_path>`) —
    /// **nur**, wenn das Netzlaufwerk erreichbar ist (nutzt den Erreichbarkeits-Cache).
    pub fn mirror_file_to_remote(&self, rel_path: impl AsRef<Path>) -> bool {
        let rel = rel_path.as_ref();
        let src = self.config_root.join(rel);
        if !src.is_file() {
            return false;
        }
        let Some(remote_base) = self.remote_dir.as_deref() else {
            return false;
        };
        let Some(remote_root) = self.effective_remote_dir() else {
            return false;
        };
        if !self.is_remote_reachable_cached() {
            return false;
        }
        let dst = remote_root.join(rel);
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let ok = std::fs::copy(&src, &dst).is_ok();
        if ok {
            let rkey = cache_key(remote_base);
            let pkey = rel_cache_key(&if self.app_name.trim().is_empty() {
                rel.to_path_buf()
            } else {
                Path::new(&self.app_name).join(rel)
            });
            if let Ok(mut guard) = global_remote_cache().lock() {
                if let Some(entry) = guard.get_mut(&rkey) {
                    entry.missing_rel_paths.remove(&pkey);
                }
            }
        }
        ok
    }
}

// ============================================================================
// Einheitliches Domänen-Schema (`<Basis>/{configs,data,results}/{domain}[/{app}]`)
// + rein App-spezifische Dateien im App-Verzeichnis (`<app_dir>/config/`)
// ============================================================================

/// Bereinigt einen Domänennamen für die sichere Verwendung als Ordnername; leer → `"default"`.
pub fn normalize_domain_name(raw: Option<&str>) -> String {
    let cleaned = raw
        .unwrap_or("")
        .trim()
        .replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        DEFAULT_DOMAIN_NAME.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Ermittelt die aktive AD-Domäne aus `USERDNSDOMAIN` (Fallback: `"default"`).
pub fn detect_domain_name() -> String {
    let env_val = std::env::var("USERDNSDOMAIN").ok();
    normalize_domain_name(env_val.as_deref())
}

/// Normalisiert einen Remote-Basisordner: endet der Pfad auf `configs`, `data` oder `results`,
/// wird der gemeinsame Elternordner (z. B. `H:\sbetge` statt `H:\sbetge\configs`) zurückgegeben.
pub fn normalize_remote_root(raw: &Path) -> PathBuf {
    let is_bucket = raw.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.eq_ignore_ascii_case(CONFIGS_DIR_NAME)
            || n.eq_ignore_ascii_case(DATA_DIR_NAME)
            || n.eq_ignore_ascii_case(RESULTS_DIR_NAME)
    });
    if is_bucket {
        if let Some(parent) = raw.parent() {
            if !parent.as_os_str().is_empty() {
                return parent.to_path_buf();
            }
        }
    }
    raw.to_path_buf()
}

/// Löst den gemeinsamen lokalen Basisordner für `configs/`, `data/`, `results/` auf:
/// - Auf Laufwerk `R:` → `R:\` (`is_shared_r_drive = true`)
/// - Auf allen anderen Laufwerken (portabel) → `<app_dir>` (`is_shared_r_drive = false`)
pub fn resolve_base_root(app_dir: &Path) -> (PathBuf, bool) {
    if is_drive_r(app_dir) {
        (PathBuf::from(SHARED_R_ROOT_DIR), true)
    } else {
        (app_dir.to_path_buf(), false)
    }
}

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

/// Einheitlicher Pfad- & Sync-Manager für domänenspezifische Dateien (`configs/`, `data/`, `results/`)
/// und rein app-spezifische Dateien im App-Verzeichnis (`<app_dir>/config/`).
#[derive(Debug, Clone)]
pub struct DomainWorkspace {
    app_name: String,
    domain: String,
    app_dir: PathBuf,
    local_base: PathBuf,
    remote_base: Option<PathBuf>,
    is_shared_r_drive: bool,
}

impl DomainWorkspace {
    /// Erstellt einen `DomainWorkspace` für die genannte App mit automatisch erkannter AD-Domäne
    /// (`USERDNSDOMAIN`, Fallback `"default"`), lokaler Basis (`R:\` auf `R:`, sonst `<app_dir>`)
    /// und Standard-Remote-Basis `H:\sbetge`.
    pub fn for_app(app_name: impl Into<String>) -> Self {
        let domain = detect_domain_name();
        Self::for_app_in_domain(app_name, domain)
    }

    /// Wie [`Self::for_app`], jedoch mit explizit gewählter Domäne.
    pub fn for_app_in_domain(app_name: impl Into<String>, domain: impl AsRef<str>) -> Self {
        let app_dir = detect_app_dir();
        let (local_base, is_shared_r_drive) = resolve_base_root(&app_dir);
        Self {
            app_name: app_name.into(),
            domain: normalize_domain_name(Some(domain.as_ref())),
            app_dir,
            local_base,
            remote_base: Some(PathBuf::from(DEFAULT_REMOTE_ROOT_DIR)),
            is_shared_r_drive,
        }
    }

    /// Vollständig parametrisierbarer Konstruktor (ideal für Tests und benutzerdefinierte Pfade).
    pub fn with_paths(
        app_name: impl Into<String>,
        domain: impl AsRef<str>,
        app_dir: impl Into<PathBuf>,
        local_base: impl Into<PathBuf>,
        remote_base: Option<PathBuf>,
    ) -> Self {
        let local_base = local_base.into();
        let is_shared_r_drive = is_drive_r(&local_base);
        let remote_base = remote_base
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| normalize_remote_root(&p));
        Self {
            app_name: app_name.into(),
            domain: normalize_domain_name(Some(domain.as_ref())),
            app_dir: app_dir.into(),
            local_base,
            remote_base,
            is_shared_r_drive,
        }
    }

    pub fn with_domain(mut self, domain: impl AsRef<str>) -> Self {
        self.domain = normalize_domain_name(Some(domain.as_ref()));
        self
    }

    pub fn with_local_base(mut self, base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        self.is_shared_r_drive = is_drive_r(&base);
        self.local_base = base;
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

    pub fn is_shared_r_drive(&self) -> bool {
        self.is_shared_r_drive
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

    /// Lokales Verzeichnis für `(bucket, scope)`, z. B. `R:\configs\<domain>\net-atlas`.
    pub fn local_dir(&self, bucket: DomainBucket, scope: DomainScope) -> PathBuf {
        self.local_base.join(self.relative_dir(bucket, scope))
    }

    /// Lokaler Dateipfad unter `(bucket, scope, rel)`.
    pub fn local_path(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel: impl AsRef<Path>,
    ) -> PathBuf {
        self.local_dir(bucket, scope).join(rel.as_ref())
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

    /// Gecachter Erreichbarkeitsstatus der Remote-Basis (`H:\sbetge`), ohne Netzlaufwerk-I/O.
    pub fn cached_remote_reachable(&self) -> Option<bool> {
        let remote = self.remote_base.as_deref()?;
        let guard = global_remote_cache().lock().ok()?;
        guard.get(&cache_key(remote)).and_then(|c| c.reachable)
    }

    /// Prüft gecacht, ob die Remote-Basis (`H:\sbetge`) erreichbar ist.
    pub fn is_remote_reachable_cached(&self) -> bool {
        let Some(remote) = self.remote_base.as_deref() else {
            return false;
        };
        let rkey = cache_key(remote);
        if let Ok(guard) = global_remote_cache().lock() {
            if let Some(cached) = guard.get(&rkey).and_then(|c| c.reachable) {
                return cached;
            }
        }
        let reachable = remote.is_dir();
        if let Ok(mut guard) = global_remote_cache().lock() {
            guard.entry(rkey).or_default().reachable = Some(reachable);
        }
        reachable
    }

    /// Erzwingt eine frische Prüfung der Remote-Basis und leert deren Negativ-Cache.
    pub fn refresh_remote_reachable(&self) -> bool {
        let Some(remote) = self.remote_base.as_deref() else {
            return false;
        };
        invalidate_remote_cache(remote);
        self.is_remote_reachable_cached()
    }

    /// Stellt eine Datei unter `(bucket, scope, rel)` sicher:
    /// 1. Liegt sie lokal vor → `Local` (ohne Netzlaufwerk-Anfrage)
    /// 2. Fehlt sie lokal → einmalig aus `<remote_base>/<bucket>/<domain>[/<app>]/<rel>` kopieren
    /// 3. Sonst → `Missing(local_path)` (negativ gecacht)
    pub fn ensure_file(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> ConfigResolution {
        let rel = rel_path.as_ref();
        let full_rel = self.relative_dir(bucket, scope).join(rel);
        let local = self.local_base.join(&full_rel);

        if local.is_file() {
            return ConfigResolution::Local(local);
        }

        let Some(remote_base) = self.remote_base.as_deref() else {
            return ConfigResolution::Missing(local);
        };

        let rkey = cache_key(remote_base);
        let pkey = rel_cache_key(&full_rel);
        if let Ok(guard) = global_remote_cache().lock() {
            if let Some(entry) = guard.get(&rkey) {
                if entry.reachable == Some(false) || entry.missing_rel_paths.contains(&pkey) {
                    return ConfigResolution::Missing(local);
                }
            }
        }

        if !self.is_remote_reachable_cached() {
            return ConfigResolution::Missing(local);
        }

        let remote_file = remote_base.join(&full_rel);
        if remote_file.is_file() {
            if let Some(parent) = local.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&remote_file, &local).is_ok() {
                return ConfigResolution::CopiedFromRemote(local);
            }
        } else if let Ok(mut guard) = global_remote_cache().lock() {
            guard
                .entry(rkey)
                .or_default()
                .missing_rel_paths
                .insert(pkey);
        }

        ConfigResolution::Missing(local)
    }

    /// Liest eine Textdatei (BOM-bereinigt) aus `(bucket, scope, rel)` mit On-Demand-Fetch von Remote.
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
    /// (nur wenn Remote gecacht erreichbar ist).
    pub fn mirror_file_to_remote(
        &self,
        bucket: DomainBucket,
        scope: DomainScope,
        rel_path: impl AsRef<Path>,
    ) -> bool {
        let rel = rel_path.as_ref();
        let full_rel = self.relative_dir(bucket, scope).join(rel);
        let src = self.local_base.join(&full_rel);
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
            let rkey = cache_key(remote_base);
            let pkey = rel_cache_key(&full_rel);
            if let Ok(mut guard) = global_remote_cache().lock() {
                if let Some(entry) = guard.get_mut(&rkey) {
                    entry.missing_rel_paths.remove(&pkey);
                }
            }
        }
        ok
    }

    /// Listet vorhandene Domänen-Ordner unter `<local_base>/configs/` (und optional `<remote_base>/configs/`).
    /// Ignoriert reine App- oder Backup-Ordner (`_legacy_backup`, `net-atlas`, `admin-workbench`, `domains`).
    pub fn discover_local_domains(&self) -> Vec<String> {
        let cfg_base = self.bucket_base(DomainBucket::Configs);
        let Ok(rd) = std::fs::read_dir(&cfg_base) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('_')
                || name.eq_ignore_ascii_case("domains")
                || name.eq_ignore_ascii_case("net-atlas")
                || name.eq_ignore_ascii_case("admin-workbench")
                || name.eq_ignore_ascii_case("ccsva")
                || name.eq_ignore_ascii_case("repoorganizer")
            {
                continue;
            }
            // Ein gültiger Domänen-Ordner enthält `domain.json` oder einen App-Unterordner
            if p.join("domain.json").is_file()
                || p.join("admin-workbench").is_dir()
                || p.join("net-atlas").is_dir()
                || p.join("ccsva").is_dir()
                || p.join("repoorganizer").is_dir()
            {
                names.push(name.to_string());
            }
        }
        names.sort();
        names
    }

    /// Liest optionale `BackupUncPaths` aus `<local_base>/configs/<domain>/domain.json`.
    pub fn read_backup_unc_paths(&self) -> Vec<String> {
        #[cfg(feature = "serde")]
        {
            let path = self.shared_configs_dir().join("domain.json");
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

    /// Falls `remote_base` (z. B. `H:\sbetge` im Admin-Kontext) nicht existiert, werden
    /// die `BackupUncPaths` aus der lokalen `domain.json` geprüft und der erste erreichbare
    /// UNC-Pfad als `remote_base` übernommen.
    pub fn with_domain_unc_fallback(mut self) -> Self {
        let primary_ok = self.remote_base.as_deref().is_some_and(Path::is_dir);
        if !primary_ok {
            for raw in self.read_backup_unc_paths() {
                let candidate = normalize_remote_root(Path::new(&raw));
                if candidate.is_dir() {
                    self.remote_base = Some(candidate);
                    break;
                }
            }
        }
        self
    }

    /// Stellt `<local_base>/configs/<domain>/domain.json` sicher:
    /// 1. Lokal vorhanden → direkt zurückgeben.
    /// 2. Remote vorhanden → kopieren.
    /// 3. Weder lokal noch Remote vorhanden → saubere Default-`domain.json` lokal anlegen.
    pub fn ensure_domain_json_default(&self) -> PathBuf {
        let res = self.ensure_file(DomainBucket::Configs, DomainScope::Shared, "domain.json");
        let path = res.into_path();
        if !path.is_file() {
            let display = self.domain.replace('\\', "\\\\").replace('"', "\\\"");
            let default_json = format!(
                "{{\n  \"BackupUncPaths\": [],\n  \"DisplayName\": \"{display}\",\n  \"District\": \"\",\n  \"Network\": {{\n    \"ServerIP\": \"\",\n    \"ValidSubnets\": []\n  }},\n  \"SchoolType\": \"\",\n  \"SiteID\": \"\"\n}}\n"
            );
            let _ = crate::write_atomic(&path, default_json.as_bytes());
        }
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn drive_r_prioritizes_shared_r_configs() {
        assert!(is_drive_r(Path::new(r"R:\git\admin-workbench")));
        assert!(is_drive_r(Path::new(r"r:\Tools\MyApp")));
        assert!(is_drive_r(Path::new(r"\\?\R:\git\ccsva-iced")));
        assert!(!is_drive_r(Path::new(r"C:\Tools\MyApp")));
        assert!(!is_drive_r(Path::new("/mnt/c/git/app")));

        let (root_r, is_r) = resolve_config_root_for_app(
            "admin-workbench",
            Path::new(r"R:\git\admin-workbench"),
            Path::new(r"R:\configs"),
        );
        assert!(is_r);
        assert_eq!(root_r, PathBuf::from(r"R:\configs\admin-workbench"));

        let (root_c, is_c_r) = resolve_config_root_for_app(
            "admin-workbench",
            Path::new(r"C:\Tools\AdminWorkbench"),
            Path::new(r"R:\configs"),
        );
        assert!(!is_c_r);
        assert_eq!(root_c, PathBuf::from(r"C:\Tools\AdminWorkbench\configs"));

        let store_r = ConfigStore::with_paths(
            "admin-workbench",
            r"R:\git\admin-workbench",
            r"R:\configs",
            Some(PathBuf::from(r"H:\sbetge\configs")),
        );
        assert_eq!(store_r.config_root(), Path::new(r"R:\configs\admin-workbench"));
        assert_eq!(store_r.shared_config_root(), PathBuf::from(r"R:\configs"));
        assert_eq!(
            store_r.effective_remote_dir(),
            Some(PathBuf::from(r"H:\sbetge\configs\admin-workbench"))
        );
        assert_eq!(
            store_r.shared_view().effective_remote_dir(),
            Some(PathBuf::from(r"H:\sbetge\configs"))
        );
    }

    #[test]
    fn fetches_from_remote_once_then_uses_local_without_touching_remote() {
        let app_dir = unique_temp_dir("app_local");
        let remote_dir = unique_temp_dir("remote_share");
        let shared_r = unique_temp_dir("unused_r");

        std::fs::create_dir_all(remote_dir.join("my-app")).unwrap();
        std::fs::write(
            remote_dir.join("my-app").join("DefaultAppAssociations.xml"),
            "<DefaultAssociations/>",
        )
        .unwrap();

        let store = ConfigStore::with_paths("my-app", &app_dir, &shared_r, Some(remote_dir.clone()));
        assert!(!store.is_shared_r_drive());
        assert_eq!(store.config_root(), app_dir.join("configs"));
        assert_eq!(
            store.effective_remote_dir(),
            Some(remote_dir.join("my-app"))
        );
        assert_eq!(store.cached_remote_reachable(), None);

        // 1. Erstzugriff: lokal fehlt → Kopie aus Remote (<remote>/my-app/...) nach <app_dir>/configs/...
        let first = store.ensure_file("DefaultAppAssociations.xml");
        assert!(first.was_copied_from_remote());
        assert_eq!(
            first.path(),
            app_dir.join("configs").join("DefaultAppAssociations.xml")
        );
        assert_eq!(store.cached_remote_reachable(), Some(true));

        // 2. Remote löschen → Zweitzugriff kommt rein lokal, ohne Remote-Anfrage!
        std::fs::remove_dir_all(&remote_dir).unwrap();
        let second = store.ensure_file("DefaultAppAssociations.xml");
        assert_eq!(
            second,
            ConfigResolution::Local(app_dir.join("configs").join("DefaultAppAssociations.xml"))
        );

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&shared_r);
    }

    #[test]
    fn negative_cache_and_app_scoped_files_work() {
        let app_dir = unique_temp_dir("app_neg");
        let remote_dir = unique_temp_dir("remote_neg");
        let shared_r = unique_temp_dir("unused_r_neg");

        std::fs::create_dir_all(remote_dir.join("ccsva")).unwrap();
        std::fs::write(remote_dir.join("ccsva").join("config.json"), r#"{"ok":true}"#).unwrap();

        let store = ConfigStore::with_paths("ccsva", &app_dir, &shared_r, Some(remote_dir.clone()));

        // Auf Nicht-R:-Laufwerken liegt die Datei direkt unter <app_dir>/configs/config.json
        // (ohne App-Unterordner), wird aber aus <remote>/ccsva/config.json geholt.
        let res = store.ensure_file("config.json");
        assert!(res.was_copied_from_remote());
        assert_eq!(res.path(), app_dir.join("configs").join("config.json"));

        // Fehlende Datei wird negativ gecacht
        let missing1 = store.ensure_file("does_not_exist.xml");
        assert!(matches!(missing1, ConfigResolution::Missing(_)));

        // Selbst wenn Remote die Datei später bekommt, blockiert der Negativ-Cache unnötige
        // Netzwerk-Anfragen, bis `invalidate_remote_cache` aufgerufen wird:
        std::fs::write(remote_dir.join("ccsva").join("does_not_exist.xml"), "<x/>").unwrap();
        let missing2 = store.ensure_file("does_not_exist.xml");
        assert!(matches!(missing2, ConfigResolution::Missing(_)));

        invalidate_remote_cache(&remote_dir);
        let found = store.ensure_file("does_not_exist.xml");
        assert!(found.was_copied_from_remote());

        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&remote_dir);
        let _ = std::fs::remove_dir_all(&shared_r);
    }

    #[test]
    fn cargo_target_dir_detection() {
        assert!(is_cargo_target_dir(Path::new(r"R:\git\.cargo-target\release")));
        assert!(is_cargo_target_dir(Path::new(r"C:\git\app\target\debug")));
        assert!(is_cargo_target_dir(Path::new(r"C:\git\app\target\debug\deps")));
        assert!(!is_cargo_target_dir(Path::new(r"C:\Tools\AdminWorkbench")));
        assert!(!is_cargo_target_dir(Path::new(r"R:\Tools\AdminWorkbench")));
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

        // Seed remote structure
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
            Some(remote_base.join("configs")), // auto-normalized to remote_base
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

        // Remove remote -> subsequent reads are purely local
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
}
