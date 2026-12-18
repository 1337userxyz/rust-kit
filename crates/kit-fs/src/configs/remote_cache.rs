//! `kit-fs::configs::remote_cache`: Prozessweiter Erreichbarkeits- & Negativ-Cache für Netzlaufwerke.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct RemoteDirCache {
    reachable: Option<bool>,
    missing_rel_paths: HashSet<String>,
}

fn global_remote_cache() -> &'static Mutex<HashMap<String, RemoteDirCache>> {
    static CACHE: OnceLock<Mutex<HashMap<String, RemoteDirCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn cache_key(path: &Path) -> String {
    crate::norm(&path.to_string_lossy())
}

pub(crate) fn rel_cache_key(rel: &Path) -> String {
    crate::norm(&rel.to_string_lossy())
}

/// Leert den prozessweiten Erreichbarkeits- & Negativ-Cache für einen Remote-Basisordner
/// (z. B. nach explizitem Klick auf „Aus Backup laden“ oder Änderung des Remote-Pfads).
pub fn invalidate_remote_cache(remote_dir: &Path) {
    if let Ok(mut map) = global_remote_cache().lock() {
        map.remove(&cache_key(remote_dir));
    }
}

/// Gibt den gecachten Erreichbarkeitsstatus zurück, **ohne** das Netzlaufwerk anzufragen.
/// `None` bedeutet: In dieser Session wurde dieses Ziel noch nicht geprüft.
pub(crate) fn cached_reachable(remote_base: &Path) -> Option<bool> {
    let guard = global_remote_cache().lock().ok()?;
    guard.get(&cache_key(remote_base)).and_then(|c| c.reachable)
}

/// Prüft die Erreichbarkeit eines Remote-Ordners (gecacht — fragt das Netzlaufwerk höchstens
/// einmal pro Session, solange [`invalidate_remote_cache`] nicht aufgerufen wird).
pub(crate) fn is_reachable_cached(remote_base: &Path) -> bool {
    let rkey = cache_key(remote_base);
    if let Ok(guard) = global_remote_cache().lock() {
        if let Some(cached) = guard.get(&rkey).and_then(|c| c.reachable) {
            return cached;
        }
    }
    let reachable = remote_base.is_dir();
    if let Ok(mut guard) = global_remote_cache().lock() {
        guard.entry(rkey).or_default().reachable = Some(reachable);
    }
    reachable
}

/// Prüft, ob ein relativer Pfad bereits als fehlend (oder der Host als nicht erreichbar)
/// negativ gecacht ist.
pub(crate) fn is_known_unreachable_or_missing(remote_base: &Path, full_rel: &Path) -> bool {
    let rkey = cache_key(remote_base);
    let pkey = rel_cache_key(full_rel);
    if let Ok(guard) = global_remote_cache().lock() {
        if let Some(entry) = guard.get(&rkey) {
            if entry.reachable == Some(false) || entry.missing_rel_paths.contains(&pkey) {
                return true;
            }
        }
    }
    false
}

/// Markiert einen relativen Pfad im Negativ-Cache als auf dem Netzlaufwerk nicht vorhanden.
pub(crate) fn mark_missing(remote_base: &Path, full_rel: &Path) {
    let rkey = cache_key(remote_base);
    let pkey = rel_cache_key(full_rel);
    if let Ok(mut guard) = global_remote_cache().lock() {
        guard
            .entry(rkey)
            .or_default()
            .missing_rel_paths
            .insert(pkey);
    }
}

/// Entfernt einen relativen Pfad aus dem Negativ-Cache (z. B. nach erfolgreichem Mirror/Upload).
pub(crate) fn unmark_missing(remote_base: &Path, full_rel: &Path) {
    let rkey = cache_key(remote_base);
    let pkey = rel_cache_key(full_rel);
    if let Ok(mut guard) = global_remote_cache().lock() {
        if let Some(entry) = guard.get_mut(&rkey) {
            entry.missing_rel_paths.remove(&pkey);
        }
    }
}