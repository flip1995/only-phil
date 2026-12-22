//! The stream profile: a Chrome profile the streamer prepares once (proxy
//! extension, logins), copied into every browser stream's throwaway profile.
//!
//! Every stream needs its own `--user-data-dir` (its own process tree, so its
//! sound can be captured alone), and Chrome can't share one profile folder
//! between two running browsers. So streams get a copy, minus caches and
//! lock files. The template itself is only ever changed by the setup window.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Context as _;
use serde::Serialize;

/// Folder names that are never copied, wherever they appear: caches (big and
/// rebuilt by Chrome) and crash/metrics data.
const SKIPPED_NAMES: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GraphiteDawnCache",
    "GrShaderCache",
    "ShaderCache",
    "component_crx_cache",
    "Crashpad",
    // Chrome's lock file on Windows; a copy must never look "in use".
    "lockfile",
];

/// Name prefixes that are never copied (`SingletonLock`, `SingletonSocket`, …).
const SKIPPED_PREFIXES: &[&str] = &["optimization_guide", "BrowserMetrics", "Singleton"];

/// Caches inside `Service Worker/` (the registrations themselves are kept,
/// some sites need them).
const SKIPPED_SERVICE_WORKER: &[&str] = &["CacheStorage", "ScriptCache"];

/// The template's folder.
pub fn template_dir() -> PathBuf {
    super::data_dir().join("chrome-stream-profile")
}

/// Whether `relative` (a path inside a profile folder) is left out of copies.
pub fn is_skipped(relative: &Path) -> bool {
    let mut parent: Option<&str> = None;
    for part in relative.components() {
        let name = part.as_os_str().to_string_lossy();
        if SKIPPED_NAMES.contains(&name.as_ref())
            || SKIPPED_PREFIXES.iter().any(|p| name.starts_with(p))
            || (parent == Some("Service Worker") && SKIPPED_SERVICE_WORKER.contains(&name.as_ref()))
        {
            return true;
        }
        parent = part.as_os_str().to_str();
    }
    false
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Copies profile folder `from` into `to` (which may exist), skipping caches
/// and locks. Symlinks are skipped too: Chrome doesn't need them on Windows.
pub fn copy_profile(from: &Path, to: &Path) -> anyhow::Result<u64> {
    let mut copied = 0;
    copy_dir(from, to, Path::new(""), &mut copied)?;
    Ok(copied)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn copy_dir(root: &Path, to: &Path, relative: &Path, copied: &mut u64) -> anyhow::Result<()> {
    let dir = root.join(relative);
    let target = to.join(relative);
    std::fs::create_dir_all(&target)
        .with_context(|| format!("failed to create {}", target.display()))?;
    let entries =
        std::fs::read_dir(&dir).with_context(|| format!("failed to read {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("failed to read {}", dir.display()))?;
        let rel = relative.join(entry.file_name());
        if is_skipped(&rel) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(root, to, &rel, copied)?;
        } else if kind.is_file() {
            *copied += std::fs::copy(entry.path(), to.join(&rel))
                .with_context(|| format!("failed to copy {}", rel.display()))?;
        }
    }
    Ok(())
}

/// What the control panel shows about the stream profile.
#[derive(Debug, Clone, Serialize)]
pub struct StreamProfileStatus {
    /// Whether this platform has browser streams at all.
    pub supported: bool,
    /// Whether the streamer has set up a template.
    pub exists: bool,
    /// Bytes copied into each stream (the template without caches).
    pub size_bytes: u64,
    /// Newest modification in the template (Unix seconds).
    pub modified: Option<u64>,
    /// The setup window (or another Chrome) has the template open.
    pub in_use: bool,
}

/// Size (without skipped parts) and newest modification time of a profile.
pub fn measure(dir: &Path) -> (u64, Option<u64>) {
    fn walk(root: &Path, relative: &Path, size: &mut u64, newest: &mut Option<u64>) {
        let Ok(entries) = std::fs::read_dir(root.join(relative)) else {
            return;
        };
        for entry in entries.flatten() {
            let rel = relative.join(entry.file_name());
            if is_skipped(&rel) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if let Some(t) = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            {
                *newest = Some(newest.unwrap_or(0).max(t.as_secs()));
            }
            if meta.is_dir() {
                walk(root, &rel, size, newest);
            } else {
                *size += meta.len();
            }
        }
    }
    let (mut size, mut newest) = (0, None);
    walk(dir, Path::new(""), &mut size, &mut newest);
    (size, newest)
}

/// Whether a Chrome has `dir` open, judged by its lock files.
///
/// On Windows Chrome keeps `lockfile` open without delete sharing while it
/// runs, so a `lockfile` that can be deleted is a leftover from a crash.
pub fn locked_by_chrome(dir: &Path) -> bool {
    let lockfile = dir.join("lockfile");
    if lockfile.exists() && std::fs::remove_file(&lockfile).is_err() {
        return true;
    }
    // Linux/macOS Chrome uses SingletonLock (a symlink); only relevant for
    // development, where there are no browser streams anyway.
    std::fs::symlink_metadata(dir.join("SingletonLock")).is_ok()
}

/// Deletes the template.
pub fn reset() -> anyhow::Result<()> {
    let dir = template_dir();
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("failed to delete {}", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_and_locks_are_skipped_anywhere() {
        for skipped in [
            "Default/Cache",
            "Default/Cache/Cache_Data/data_0",
            "Default/Code Cache/js/index",
            "Profile 1/GPUCache",
            "GrShaderCache",
            "ShaderCache",
            "Default/DawnGraphiteCache",
            "Default/Service Worker/CacheStorage/abc",
            "Default/Service Worker/ScriptCache",
            "component_crx_cache",
            "optimization_guide_model_store",
            "Default/optimization_guide_hint_cache_store",
            "Crashpad/reports",
            "BrowserMetrics-spare.pma",
            "SingletonLock",
            "SingletonCookie",
            "lockfile",
        ] {
            assert!(
                is_skipped(Path::new(skipped)),
                "{skipped} should be skipped"
            );
        }
    }

    #[test]
    fn profile_data_is_kept() {
        for kept in [
            "Local State",
            "Default/Preferences",
            "Default/Network/Cookies",
            "Default/Extensions/abcdef/1.0_0/manifest.json",
            "Default/Local Extension Settings/abcdef/000003.log",
            "Default/Service Worker/Database/CURRENT",
            "Default/Login Data",
            "Profile 1/Preferences",
            // Only the exact cache folder names are caches.
            "Default/Cache Settings",
        ] {
            assert!(!is_skipped(Path::new(kept)), "{kept} should be kept");
        }
    }

    #[test]
    fn copies_without_caches() {
        let base =
            std::env::temp_dir().join(format!("only-phil-profile-test-{}", std::process::id()));
        let from = base.join("template");
        let to = base.join("stream");
        let _ = std::fs::remove_dir_all(&base);
        let write = |rel: &str, content: &str| {
            let path = from.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("Local State", "key");
        write("Default/Preferences", "prefs");
        write("Default/Extensions/proxy/1.0/manifest.json", "{}");
        write("Default/Cache/Cache_Data/data_0", "big");
        write("Default/Service Worker/CacheStorage/x", "big");
        write("Default/Service Worker/Database/CURRENT", "db");
        write("lockfile", "");

        let copied = copy_profile(&from, &to).unwrap();
        assert_eq!(copied, "key".len() as u64 + 5 + 2 + 2);
        assert!(to.join("Local State").is_file());
        assert!(
            to.join("Default/Extensions/proxy/1.0/manifest.json")
                .is_file()
        );
        assert!(to.join("Default/Service Worker/Database/CURRENT").is_file());
        assert!(!to.join("Default/Cache").exists());
        assert!(!to.join("Default/Service Worker/CacheStorage").exists());
        assert!(!to.join("lockfile").exists());

        let (size, newest) = measure(&from);
        assert_eq!(size, copied);
        assert!(newest.is_some());
        let _ = std::fs::remove_dir_all(&base);
    }
}
