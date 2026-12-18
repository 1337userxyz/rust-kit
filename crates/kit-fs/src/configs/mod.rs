//! `kit-fs::configs`: Einheitliches Config- & Domänen-Ladeschema für alle Rust-/Iced-Apps.
//!
//! ## Auflösungs-Schema (einzeln pro Konfigurationsdatei)
//! 1. **RAM-Laufwerk `R:` existiert (`drive_r_exists()`):**
//!    - Zuerst auf `R:` schauen (`R:\<bucket>\<domain>[/<app>]/<rel>`). Liegt die Datei dort → fertig (`FoundLocal`).
//!    - Fehlt sie auf `R:` → gecacht auf dem Netzlaufwerk `H:\sbetge` schauen und bei Fund nach `R:` kopieren
//!      (`CopiedFromRemote`).
//!    - Fehlt sie sowohl auf `R:` als auch auf `H:` → **nicht still anlegen**, sondern den Nutzer einmal fragen,
//!      ob eine neue Konfig auf `R:` erstellt werden soll (`NeedsCreateConfirmation`).
//! 2. **Kein Laufwerk `R:` vorhanden:**
//!    - Kein stilles Suchen/Laden aus dem App-Verzeichnis und kein stilles Kopieren.
//!    - Prüft gecacht, ob die Datei auf `H:\sbetge` vorhanden ist:
//!      - **Auf `H:` vorhanden:** bietet dem Nutzer an, die Datei direkt auf `H:` zu verwenden
//!        (`UseRemoteDirect`) oder an einen Wunschort (Startpunkt `app_dir`) zu kopieren und die Kopie
//!        zu nutzen (`CopyRemoteTo`).
//!      - **Nicht auf `H:` vorhanden:** fragt pro Datei, wo die Konfig liegt (`UseExisting`) oder
//!        erstellt werden soll (`CreateAt`) – Startpunkt der Navigation ist immer `app_dir`.
//!    - Getroffene Entscheidungen werden pro Datei für die laufende Session gemerkt.

pub mod domain;
pub mod remote_cache;
pub mod resolution;

use std::path::{Path, PathBuf};

pub use domain::{DomainBucket, DomainScope, DomainWorkspace};
pub use remote_cache::invalidate_remote_cache;
pub use resolution::{
    ConfigPrompter, ConfigResolution, CreateOnRDecision, CreateOnRRequest, FileResolution,
    LocateConfigDecision, LocateConfigRequest, PromptedResolution,
};

/// Standard-Netzlaufwerk-Basisordner (oberste Ebene mit `configs/`, `data/`, `results/`).
pub const DEFAULT_REMOTE_ROOT_DIR: &str = r"H:\sbetge";

/// Gemeinsame Basis auf dem RAM-Laufwerk `R:` (oberste Ebene mit `configs/`, `data/`, `results/`).
pub const SHARED_R_ROOT_DIR: &str = r"R:\";

/// Einheitliche Ordnernamen auf oberster Ebene (`<Basis>/configs`, `<Basis>/data`, `<Basis>/results`).
pub const CONFIGS_DIR_NAME: &str = "configs";
pub const DATA_DIR_NAME: &str = "data";
pub const RESULTS_DIR_NAME: &str = "results";

/// Ordnername für rein app-spezifische, domänenunabhängige Dateien im App-Verzeichnis (`<app_dir>/config`).
pub const APP_CONFIG_DIR_NAME: &str = "config";

/// Standard-Domänenname, falls keine AD-Domäne erkannt wird.
pub const DEFAULT_DOMAIN_NAME: &str = "default";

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

/// Prüft zur Laufzeit, ob das RAM-Laufwerk `R:\` auf dem System tatsächlich existiert.
pub fn drive_r_exists() -> bool {
    Path::new(SHARED_R_ROOT_DIR).is_dir()
}

/// Löst den lokalen Basisordner anhand der tatsächlichen Existenz eines R:-Wurzelordners auf:
/// - Existiert `r_root` (`r_root.is_dir()`) → `(r_root, true)`
/// - Sonst → `(app_dir, false)`
pub fn resolve_base_root_with_r(app_dir: &Path, r_root: &Path) -> (PathBuf, bool) {
    if r_root.is_dir() {
        (r_root.to_path_buf(), true)
    } else {
        (app_dir.to_path_buf(), false)
    }
}

/// Löst den gemeinsamen lokalen Basisordner für `configs/`, `data/`, `results/` auf:
/// - Existiert Laufwerk `R:\` auf dem System → `R:\` (`has_r_drive = true`)
/// - Existiert `R:\` nicht → `<app_dir>` (`has_r_drive = false`)
pub fn resolve_base_root(app_dir: &Path) -> (PathBuf, bool) {
    resolve_base_root_with_r(app_dir, Path::new(SHARED_R_ROOT_DIR))
}

/// Erkennt, ob ein Verzeichnis ein Cargo-Build-Output-Verzeichnis (`target/debug`,
/// `.cargo-target/release`, `.../deps`, usw.) ist.
pub(crate) fn is_cargo_target_dir(dir: &Path) -> bool {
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

    if is_profile(&comps[len - 1]) && is_target_root(&comps[len - 2]) {
        return true;
    }
    if len >= 3 && is_profile(&comps[len - 1]) && is_target_root(&comps[len - 3]) {
        return true;
    }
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
