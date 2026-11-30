#[cfg(not(target_os = "windows"))]
use super::fetch::fetch_official_pkg_names;
#[cfg(not(target_os = "windows"))]
use super::{OfficialPkg, idx, save_to_disk};

/// What: Classify how a fetched package list differs from the current index.
#[cfg(not(target_os = "windows"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshChange {
    /// Same `(repo, name)` rows in the same order; nothing to apply or persist.
    Unchanged,
    /// Same `(repo, name)` rows in a different order (for example a `pacman.conf` reorder).
    OrderOnly,
    /// The set of `(repo, name)` rows changed.
    Names,
}

/// What: Merge a fetched package list into the current index rows.
///
/// Inputs:
/// - `current`: Rows of the in-memory index, or `None` when its lock is poisoned.
/// - `new_pkgs`: Freshly fetched rows in repository priority order.
///
/// Output:
/// - The change classification and the merged rows in `new_pkgs` order.
///
/// Details:
/// - Rows whose `(repo, name)` key already exists keep their enriched repo, arch, version and
///   description. Keys compare case-insensitively.
/// - A poisoned lock is treated as a name change so the fresh rows are applied.
#[cfg(not(target_os = "windows"))]
fn merge_refresh(
    current: Option<&[OfficialPkg]>,
    new_pkgs: Vec<OfficialPkg>,
) -> (RefreshChange, Vec<OfficialPkg>) {
    use std::collections::{HashMap, HashSet};

    let Some(current) = current else {
        return (RefreshChange::Names, new_pkgs);
    };
    let pkg_key = |p: &OfficialPkg| (p.repo.to_lowercase(), p.name.to_lowercase());
    let old_sequence: Vec<(String, String)> = current.iter().map(pkg_key).collect();
    let new_sequence: Vec<(String, String)> = new_pkgs.iter().map(pkg_key).collect();
    let old_keys: HashSet<&(String, String)> = old_sequence.iter().collect();
    let new_keys: HashSet<&(String, String)> = new_sequence.iter().collect();
    let change = if old_keys != new_keys {
        RefreshChange::Names
    } else if old_sequence != new_sequence {
        RefreshChange::OrderOnly
    } else {
        RefreshChange::Unchanged
    };
    let old_map: HashMap<(String, String), &OfficialPkg> =
        current.iter().map(|p| (pkg_key(p), p)).collect();
    let merged = new_pkgs
        .into_iter()
        .map(|mut p| {
            if let Some(old) = old_map.get(&pkg_key(&p)) {
                p.repo.clone_from(&old.repo);
                p.arch.clone_from(&old.arch);
                p.version.clone_from(&old.version);
                p.description.clone_from(&old.description);
            }
            p
        })
        .collect();
    (change, merged)
}

/// What: Apply a fetched package list to the process-wide index.
///
/// Inputs:
/// - `new_pkgs`: Freshly fetched rows in repository priority order.
/// - `persist_path`: File path to persist the updated index JSON.
/// - `notify_tx`: Channel to notify the UI when the set of names changes.
///
/// Output:
/// - The change that was detected; the index and file are updated unless it is `Unchanged`.
///
/// Details:
/// - Name changes and order-only changes both replace the rows, rebuild the first-wins name
///   map and persist the file, so a `pacman.conf` reorder takes effect. Only name changes
///   notify the UI, because the set of package names stays the same on a reorder.
#[cfg(not(target_os = "windows"))]
fn apply_refresh(
    new_pkgs: Vec<OfficialPkg>,
    persist_path: &std::path::Path,
    notify_tx: &tokio::sync::mpsc::UnboundedSender<()>,
) -> RefreshChange {
    let new_count = new_pkgs.len();
    let (change, merged) = {
        let guard = idx().read().ok();
        merge_refresh(guard.as_deref().map(|g| g.pkgs.as_slice()), new_pkgs)
    };
    if change == RefreshChange::Unchanged {
        tracing::info!(count = new_count, "official index up-to-date (no changes)");
        return change;
    }
    if let Ok(mut g) = idx().write() {
        g.pkgs = merged;
        g.rebuild_name_index();
    }
    save_to_disk(persist_path);
    if change == RefreshChange::Names {
        let _ = notify_tx.send(());
        tracing::info!(count = new_count, "official index updated (names changed)");
    } else {
        tracing::info!(
            count = new_count,
            "official index updated (repository order changed)"
        );
    }
    change
}

/// What: Spawn a background task to refresh the official index and notify on changes.
///
/// Inputs:
/// - `persist_path`: File path to persist the updated index JSON
/// - `net_err_tx`: Channel to send human-readable errors on failure
/// - `notify_tx`: Channel to notify the UI when the set of names changes
///
/// Output:
/// - Launches a task that updates the in-memory index and persists it to disk when the set of
///   names or the repository order changes; sends notifications/errors via the provided channels.
///
/// Details:
/// - Merges new names while preserving previously enriched fields (repo, arch, version, description)
///   for still-existing packages. See [`apply_refresh`].
#[cfg(not(target_os = "windows"))]
pub async fn update_in_background(
    persist_path: std::path::PathBuf,
    net_err_tx: tokio::sync::mpsc::UnboundedSender<String>,
    notify_tx: tokio::sync::mpsc::UnboundedSender<()>,
) {
    tokio::spawn(async move {
        tracing::info!("refreshing official index in background");
        match fetch_official_pkg_names().await {
            Ok(new_pkgs) => {
                apply_refresh(new_pkgs, &persist_path, &notify_tx);
            }
            Err(e) => {
                let _ = net_err_tx.send(format!("Failed to refresh official index: {e}"));
                tracing::warn!(error = %e, "failed to refresh official index");
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
#[cfg(test)]
mod tests {
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    /// What: Merge fetched names while preserving enriched fields and notify on change.
    ///
    /// Inputs:
    /// - Seed index with enriched entry and stub `pacman -Sl` to add new packages.
    ///
    /// Output:
    /// - Notification sent, no error emitted, and enriched data retained.
    ///
    /// Details:
    /// - Simulates pacman output via PATH override to exercise merge path.
    async fn update_merges_preserving_enriched_fields_and_notifies_on_name_changes() {
        let _guard = crate::global_test_mutex_lock();

        // Seed current index with enriched fields
        seed_enriched_index();

        // Create a fake pacman on PATH that returns -Sl results for fetch
        let (old_path, root, tmp) = setup_fake_pacman_for_update();

        // Setup channels and run update
        let (err_tx, mut err_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        super::update_in_background(tmp.clone(), err_tx, notify_tx).await;

        // Verify notification and no error
        verify_update_notification(&mut notify_rx, &mut err_rx).await;

        // Check merge kept enriched fields for existing name "foo"
        verify_enriched_fields_preserved();

        // Teardown
        teardown_test_env(&old_path, &tmp, &root);
    }

    /// What: Build one official row for refresh tests.
    ///
    /// Inputs:
    /// - `repo`: Repository name.
    /// - `description`: Description (empty for freshly fetched rows).
    ///
    /// Output:
    /// - An `OfficialPkg` named `foo`.
    ///
    /// Details:
    /// - Fetched rows carry no description; enriched cached rows do.
    fn foo_row(repo: &str, description: &str) -> super::OfficialPkg {
        super::OfficialPkg {
            name: "foo".to_string(),
            repo: repo.to_string(),
            arch: "x86_64".to_string(),
            version: "1.0-1".to_string(),
            description: description.to_string(),
        }
    }

    /// What: Seed the process-wide index and persist it to a unique temp file.
    ///
    /// Inputs:
    /// - `pkgs`: Rows to install as the current index.
    /// - `tag`: Distinguishes temp files between tests.
    ///
    /// Output:
    /// - Path of the persisted index file.
    ///
    /// Details:
    /// - The caller removes the file.
    fn seed_and_persist(pkgs: Vec<super::OfficialPkg>, tag: &str) -> std::path::PathBuf {
        if let Ok(mut g) = super::idx().write() {
            g.pkgs = pkgs;
            g.rebuild_name_index();
        }
        let path = std::env::temp_dir().join(format!(
            "pacsea_refresh_{tag}_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        super::save_to_disk(&path);
        path
    }

    /// What: Return the `(repo, description)` sequence of the process-wide index.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - One pair per row, in index order.
    ///
    /// Details:
    /// - Reads under the index lock.
    fn current_rows() -> Vec<(String, String)> {
        super::idx()
            .read()
            .expect("index lock poisoned")
            .pkgs
            .iter()
            .map(|p| (p.repo.clone(), p.description.clone()))
            .collect()
    }

    #[test]
    /// What: A refresh that only reorders repositories is applied and persisted.
    ///
    /// Inputs:
    /// - Cached `[foo@extra, foo@zzz-first]` with enriched descriptions, persisted.
    /// - Fetched `[foo@zzz-first, foo@extra]` (same keys, new pacman.conf order).
    ///
    /// Output:
    /// - Index order follows the fetch, `foo` resolves to `zzz-first`, descriptions are kept,
    ///   the file reloads in the new order, and no name-change notification is sent.
    ///
    /// Details:
    /// - pacman priority is configuration order, so the first row must win (wave 11 W11-R1-2).
    fn refresh_applies_repository_order_change() {
        let _guard = crate::global_test_mutex_lock();
        let path = seed_and_persist(
            vec![
                foo_row("extra", "from extra"),
                foo_row("zzz-first", "from zzz"),
            ],
            "order",
        );
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel::<()>();

        let change = super::apply_refresh(
            vec![foo_row("zzz-first", ""), foo_row("extra", "")],
            &path,
            &notify_tx,
        );

        let expected = vec![
            ("zzz-first".to_string(), "from zzz".to_string()),
            ("extra".to_string(), "from extra".to_string()),
        ];
        assert_eq!(change, super::RefreshChange::OrderOnly);
        assert_eq!(current_rows(), expected);
        let found = crate::index::find_package_by_name("foo").expect("foo in index");
        assert!(matches!(
            found.source,
            crate::state::Source::Official { ref repo, .. } if repo == "zzz-first"
        ));
        assert!(notify_rx.try_recv().is_err());
        if let Ok(mut g) = super::idx().write() {
            *g = crate::index::OfficialIndex::default();
        }
        crate::index::load_from_disk(&path);
        assert_eq!(current_rows(), expected);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    /// What: A refresh with the identical row sequence writes nothing.
    ///
    /// Inputs:
    /// - Cached and fetched `[foo@extra, foo@zzz-first]`.
    ///
    /// Output:
    /// - `Unchanged`, the index file keeps its content and modification time.
    ///
    /// Details:
    /// - Regression pin for the skip path next to the order-change fix.
    fn refresh_with_identical_sequence_skips_write() {
        let _guard = crate::global_test_mutex_lock();
        let path = seed_and_persist(
            vec![
                foo_row("extra", "from extra"),
                foo_row("zzz-first", "from zzz"),
            ],
            "same",
        );
        let before_content = std::fs::read(&path).expect("persisted index");
        let before_mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .expect("index mtime");
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel::<()>();

        let change = super::apply_refresh(
            vec![foo_row("extra", ""), foo_row("zzz-first", "")],
            &path,
            &notify_tx,
        );

        assert_eq!(change, super::RefreshChange::Unchanged);
        assert_eq!(
            std::fs::read(&path).expect("index still present"),
            before_content
        );
        assert_eq!(
            std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .expect("index mtime"),
            before_mtime
        );
        assert!(notify_rx.try_recv().is_err());
        let _ = std::fs::remove_file(&path);
    }

    /// What: Seed the index with enriched test data.
    ///
    /// Inputs: None.
    ///
    /// Output: None (modifies global index state).
    ///
    /// Details:
    /// - Creates a test package "foo" with enriched fields.
    fn seed_enriched_index() {
        if let Ok(mut g) = super::idx().write() {
            g.pkgs = vec![super::OfficialPkg {
                name: "foo".to_string(),
                repo: "core".to_string(),
                arch: "x86_64".to_string(),
                version: "0.9".to_string(),
                description: "old".to_string(),
            }];
        }
    }

    /// What: Setup fake pacman script for update test.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Returns (`old_path`, `root_dir`, `tmp_file`) for teardown.
    ///
    /// Details:
    /// - Creates a temporary pacman script that returns test data.
    fn setup_fake_pacman_for_update() -> (String, std::path::PathBuf, std::path::PathBuf) {
        let old_path = std::env::var("PATH").unwrap_or_default();
        let mut root = std::env::temp_dir();
        root.push(format!(
            "pacsea_fake_pacman_update_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("failed to create test root directory");
        let mut bin = root.clone();
        bin.push("bin");
        std::fs::create_dir_all(&bin).expect("failed to create test bin directory");
        let mut script = bin.clone();
        script.push("pacman");
        let body = r#"#!/usr/bin/env bash
set -e
if [[ "$1" == "-Sl" ]]; then
  repo="${@: -1}"
  case "$repo" in
    core)
      echo "core foo 1.0"
      ;;
    extra)
      echo "extra bar 2.0"
      ;;
  esac
  exit 0
fi
exit 0
"#;
        std::fs::write(&script, body).expect("failed to write test pacman script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&script)
                .expect("failed to read test pacman script metadata")
                .permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&script, perm)
                .expect("failed to set test pacman script permissions");
        }
        let new_path = format!("{}:{old_path}", bin.to_string_lossy());
        unsafe { std::env::set_var("PATH", &new_path) };
        let mut tmp = std::env::temp_dir();
        tmp.push("pacsea_update_merge.json");
        (old_path, root, tmp)
    }

    /// What: Verify update notification and no error.
    ///
    /// Inputs:
    /// - `notify_rx`: Receiver for notification channel
    /// - `err_rx`: Receiver for error channel
    ///
    /// Output: None (panics on assertion failure).
    ///
    /// Details:
    /// - Asserts notification received and no error sent.
    async fn verify_update_notification(
        notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<()>,
        err_rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    ) {
        let notified =
            tokio::time::timeout(std::time::Duration::from_millis(500), notify_rx.recv())
                .await
                .ok()
                .flatten()
                .is_some();
        assert!(notified);
        let none = tokio::time::timeout(std::time::Duration::from_millis(200), err_rx.recv())
            .await
            .ok()
            .flatten();
        assert!(none.is_none());
    }

    /// What: Verify enriched fields were preserved during merge.
    ///
    /// Inputs: None.
    ///
    /// Output: None (panics on assertion failure).
    ///
    /// Details:
    /// - Checks that "foo" package retained its enriched fields.
    fn verify_enriched_fields_preserved() {
        let items = crate::index::all_official();
        let foo = items
            .iter()
            .find(|p| p.name == "foo")
            .expect("package 'foo' should exist in test data");
        match &foo.source {
            crate::state::Source::Official { repo, arch } => {
                assert_eq!(repo, "core");
                assert_eq!(arch, "x86_64");
            }
            crate::state::Source::Aur => panic!("expected official"),
        }
        assert_eq!(foo.version, "0.9"); // preserved from enriched
    }

    /// What: Cleanup test environment.
    ///
    /// Inputs:
    /// - `old_path`: Original PATH value to restore
    /// - `tmp`: Temporary file path to remove
    /// - `root`: Root directory to remove
    ///
    /// Output: None.
    ///
    /// Details:
    /// - Restores PATH and removes temporary files.
    fn teardown_test_env(old_path: &str, tmp: &std::path::PathBuf, root: &std::path::PathBuf) {
        unsafe { std::env::set_var("PATH", old_path) };
        let _ = std::fs::remove_file(tmp);
        let _ = std::fs::remove_dir_all(root);
    }
}
