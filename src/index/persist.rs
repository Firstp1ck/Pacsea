//! Official package index persistence through arch-toolkit.

use std::path::Path;

use super::idx;

/// What: Load the official index from disk through arch-toolkit.
///
/// Inputs:
/// - `path`: Existing Pacsea index JSON path.
///
/// Output:
/// - Replaces the process-wide index when loading and conversion succeed.
///
/// Details:
/// - Invalid or corrupt cache data is ignored so startup remains resilient; name lookup is rebuilt.
pub fn load_from_disk(path: &Path) {
    match crate::integrations::arch_toolkit::index::load(path) {
        Ok(index) => {
            if let Ok(mut guard) = idx().write() {
                *guard = index;
            }
        }
        Err(error) => {
            tracing::debug!(path = %path.display(), error = %error, "official index cache unavailable");
        }
    }
}

/// What: Persist the current official index through arch-toolkit.
///
/// Inputs:
/// - `path`: Destination JSON path.
///
/// Output:
/// - Writes a Pacsea-compatible index snapshot; failures are logged and remain nonfatal.
///
/// Details:
/// - arch-toolkit handles parent creation and serialization while Pacsea retains process-wide state.
/// - An empty index is not written, so a failed refresh keeps the previous cache file.
pub fn save_to_disk(path: &Path) {
    let Ok(guard) = idx().read() else {
        tracing::warn!(path = %path.display(), "official index lock is poisoned; cache not saved");
        return;
    };
    match crate::integrations::arch_toolkit::index::save(&guard, path) {
        Ok(true) => tracing::info!(
            path = %path.display(),
            package_count = guard.pkgs.len(),
            "saved official index"
        ),
        Ok(false) => tracing::warn!(
            path = %path.display(),
            "kept the previous official index: refresh produced no packages"
        ),
        Err(error) => {
            tracing::warn!(path = %path.display(), error = %error, "failed to save official index");
        }
    }
}

#[cfg(test)]
mod tests {
    /// What: Saving an empty index keeps the previously saved file.
    ///
    /// Inputs:
    /// - A one-package index saved to a temp path, then an empty index saved to the same path.
    ///
    /// Output:
    /// - The file content is unchanged after the second save.
    ///
    /// Details:
    /// - A failed refresh must not replace the cached index with `{"pkgs":[]}` (wave 5 SON-04).
    #[test]
    fn save_keeps_previous_index_when_empty() {
        let _guard = crate::global_test_mutex_lock();
        if let Ok(mut index) = super::idx().write() {
            index.pkgs = vec![crate::index::OfficialPkg {
                name: "pacsea-fixture".to_string(),
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
                version: "1-1".to_string(),
                description: "fixture".to_string(),
            }];
            index.rebuild_name_index();
        }
        let path = std::env::temp_dir().join(format!(
            "pacsea-toolkit-index-empty-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should follow epoch")
                .as_nanos()
        ));
        super::save_to_disk(&path);
        let saved = std::fs::read_to_string(&path).expect("first save writes the file");
        assert!(saved.contains("pacsea-fixture"));
        if let Ok(mut index) = super::idx().write() {
            *index = crate::index::OfficialIndex::default();
        }
        super::save_to_disk(&path);
        let after = std::fs::read_to_string(&path).expect("file still present");
        let _ = std::fs::remove_file(&path);
        assert_eq!(after, saved);
    }

    /// What: Verify Pacsea index snapshots persist through the toolkit boundary.
    ///
    /// Inputs:
    /// - One in-memory package and a temporary destination.
    ///
    /// Output:
    /// - Reloaded process state contains the package and rebuilt lookup.
    ///
    /// Details:
    /// - Uses a deterministic local file and removes it afterward.
    #[test]
    fn index_persistence_round_trip_uses_toolkit() {
        let _guard = crate::global_test_mutex_lock();
        if let Ok(mut index) = super::idx().write() {
            index.pkgs = vec![crate::index::OfficialPkg {
                name: "pacsea-fixture".to_string(),
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
                version: "1".to_string(),
                description: "fixture".to_string(),
            }];
            index.rebuild_name_index();
        }
        let path = std::env::temp_dir().join(format!(
            "pacsea-toolkit-index-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should follow epoch")
                .as_nanos()
        ));
        super::save_to_disk(&path);
        if let Ok(mut index) = super::idx().write() {
            *index = crate::index::OfficialIndex::default();
        }
        super::load_from_disk(&path);
        assert!(crate::index::find_package_by_name("pacsea-fixture").is_some());
        let _ = std::fs::remove_file(path);
    }
}
