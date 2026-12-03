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

/// App-übergreifender Konfigurationsordner bei Ausführung auf Laufwerk `R:`.
pub const SHARED_R_CONFIG_DIR: &str = r"R:\configs";

/// Name des lokalen Konfigurationsordners innerhalb des App-/Projektverzeichnisses.
pub const LOCAL_CONFIG_DIR_NAME: &str = "configs";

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
}
