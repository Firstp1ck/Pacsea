use super::{OfficialPkg, idx, save_to_disk};

/// What: Decide whether an official index row may still gain metadata from `pacman -Si`.
///
/// Inputs:
/// - `p`: Official package row (typically seeded from `pacman -Sl`, which omits description and
///   architecture).
///
/// Output:
/// - `true` when a `-Si` round-trip could still change persisted fields.
///
/// Details:
/// - Used to skip redundant enrichment work and to avoid the index-notify → search → enrich loop
///   that was re-saving the full index every second when visible rows were already filled.
const fn official_entry_needs_si_fill(p: &OfficialPkg) -> bool {
    p.description.is_empty() || p.arch.is_empty()
}

/// What: Request enrichment (`pacman -Si`) for a set of package `names` in the background,
/// merge fields into the index, persist, and notify.
///
/// Inputs:
/// - `persist_path`: Path to write the updated index JSON
/// - `notify_tx`: Channel to notify the UI after enrichment/persist
/// - `names`: Package names to enrich
///
/// Output:
/// - Spawns a task that enriches and persists the index; sends a unit notification on completion.
///
/// Details:
/// - Only non-empty results are applied; fields prefer non-empty values from `-Si` output and leave
///   existing values untouched when omitted.
/// - Skips `-Si` entirely when every requested package already has description and architecture, and
///   skips disk writes / notifications when no row actually changes (prevents feedback loops with
///   `handle_index_notification`).
pub fn request_enrich_for(
    persist_path: std::path::PathBuf,
    notify_tx: tokio::sync::mpsc::UnboundedSender<()>,
    names: Vec<String>,
) {
    tokio::spawn(async move {
        // Deduplicate names
        use std::collections::HashSet;
        const BATCH: usize = 100;
        let set: HashSet<String> = names.into_iter().collect();
        if set.is_empty() {
            return;
        }
        let names_to_fetch: Vec<String> = {
            let Ok(guard) = idx().read() else {
                return;
            };
            set.into_iter()
                .filter(|n| {
                    guard
                        .name_to_idx
                        .get(&n.to_lowercase())
                        .is_some_and(|i| official_entry_needs_si_fill(&guard.pkgs[*i]))
                })
                .collect()
        };
        if names_to_fetch.is_empty() {
            return;
        }
        // Batch -Si queries
        let mut blocks = SiBlocks::default();
        for chunk in names_to_fetch.chunks(BATCH) {
            let args_owned: Vec<String> = std::iter::once("-Si".to_string())
                .chain(chunk.iter().cloned())
                .collect();
            let block = tokio::task::spawn_blocking(move || {
                let args_ref: Vec<&str> = args_owned.iter().map(String::as_str).collect();
                crate::util::pacman::run_pacman(&args_ref)
            })
            .await;
            let Ok(Ok(out)) = block else { continue };
            for info in parse_si_output(&out) {
                blocks.insert(info);
            }
        }
        if blocks.is_empty() {
            return;
        }
        let index_dirty = idx()
            .write()
            .is_ok_and(|mut g| apply_si_blocks(&mut g.pkgs, &blocks));
        if index_dirty {
            save_to_disk(&persist_path);
            let _ = notify_tx.send(());
        }
    });
}

/// One package block from `pacman -Si` output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SiInfo {
    /// Package name (`Name`).
    name: String,
    /// Repository the block came from (`Repository`).
    repo: String,
    /// Package description (`Description`).
    description: String,
    /// Package architecture (`Architecture`).
    arch: String,
    /// Full package version (`Version`).
    version: String,
}

/// `pacman -Si` blocks indexed by repository and name.
#[derive(Debug, Default)]
struct SiBlocks {
    /// Block for each `(repo, name)` pair.
    by_repo_and_name: std::collections::HashMap<(String, String), SiInfo>,
    /// First block printed for each name, i.e. the repository pacman resolves the name to.
    first_by_name: std::collections::HashMap<String, SiInfo>,
}

impl SiBlocks {
    /// What: Record one `-Si` block.
    ///
    /// Inputs:
    /// - `info`: Parsed block.
    ///
    /// Output:
    /// - None; the block is stored under its repository and, if first for its name, by name.
    ///
    /// Details:
    /// - pacman prints repositories in `pacman.conf` order, so the first block per name is the
    ///   one a plain `pacman -S name` installs.
    fn insert(&mut self, info: SiInfo) {
        self.first_by_name
            .entry(info.name.clone())
            .or_insert_with(|| info.clone());
        self.by_repo_and_name
            .insert((info.repo.clone(), info.name.clone()), info);
    }

    /// What: Report whether no block was recorded.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `true` when nothing was parsed.
    ///
    /// Details:
    /// - Lets the caller skip taking the index write lock.
    fn is_empty(&self) -> bool {
        self.first_by_name.is_empty()
    }

    /// What: Find the block that describes an index row.
    ///
    /// Inputs:
    /// - `pkg`: Index row.
    ///
    /// Output:
    /// - The block from the row's own repository, or the first block for rows without one.
    ///
    /// Details:
    /// - A row never takes data from another repository's package of the same name.
    fn for_row(&self, pkg: &OfficialPkg) -> Option<&SiInfo> {
        if pkg.repo.is_empty() {
            self.first_by_name.get(&pkg.name)
        } else {
            self.by_repo_and_name
                .get(&(pkg.repo.clone(), pkg.name.clone()))
        }
    }
}

/// What: Parse `pacman -Si` output into package blocks.
///
/// Inputs:
/// - `out`: Raw stdout of `pacman -Si name...`.
///
/// Output:
/// - One `SiInfo` per block that has a `Name`, in output order.
///
/// Details:
/// - Blocks are separated by blank lines; unknown keys are ignored.
fn parse_si_output(out: &str) -> Vec<SiInfo> {
    let mut blocks = Vec::new();
    let mut cur = SiInfo::default();
    for line in out.lines().chain(std::iter::once("")) {
        let line = line.trim_end();
        if line.is_empty() {
            let info = std::mem::take(&mut cur);
            if !info.name.is_empty() {
                blocks.push(info);
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_string();
        match key.trim() {
            "Name" => cur.name = value,
            "Description" => cur.description = value,
            "Architecture" => cur.arch = value,
            "Repository" => cur.repo = value,
            "Version" => cur.version = value,
            _ => {}
        }
    }
    blocks
}

/// What: Merge `-Si` blocks into index rows.
///
/// Inputs:
/// - `pkgs`: Index rows to update in place.
/// - `blocks`: Parsed `-Si` blocks.
///
/// Output:
/// - `true` when any row changed.
///
/// Details:
/// - Fills an empty description; replaces architecture, repository and version with non-empty
///   values from the matching block.
fn apply_si_blocks(pkgs: &mut [OfficialPkg], blocks: &SiBlocks) -> bool {
    let mut changed = false;
    for pkg in pkgs {
        let Some(info) = blocks.for_row(pkg) else {
            continue;
        };
        if pkg.description.is_empty() && !info.description.is_empty() {
            pkg.description.clone_from(&info.description);
            changed = true;
        }
        for (field, value) in [
            (&mut pkg.arch, &info.arch),
            (&mut pkg.repo, &info.repo),
            (&mut pkg.version, &info.version),
        ] {
            if !value.is_empty() && *field != *value {
                field.clone_from(value);
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_os = "windows"))]
    /// What: Put a fake `pacman` script first on `PATH`.
    ///
    /// Inputs:
    /// - `body`: Bash script body for the fake `pacman`.
    ///
    /// Output:
    /// - `(root, old_path)`: the temp directory to remove and the `PATH` to restore.
    ///
    /// Details:
    /// - Callers hold `global_test_mutex_lock` because `PATH` is process-wide.
    fn install_fake_pacman(body: &str) -> (std::path::PathBuf, String) {
        // Fake pacman -Si output via PATH shim
        let old_path = std::env::var("PATH").unwrap_or_default();
        let mut root = std::env::temp_dir();
        root.push(format!(
            "pacsea_fake_pacman_si_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("Failed to create test root directory");
        let mut bin = root.clone();
        bin.push("bin");
        std::fs::create_dir_all(&bin).expect("Failed to create test bin directory");
        let mut script = bin.clone();
        script.push("pacman");
        std::fs::write(&script, body).expect("Failed to write test pacman script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&script)
                .expect("Failed to read test pacman script metadata")
                .permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&script, perm)
                .expect("Failed to set test pacman script permissions");
        }
        let new_path = format!("{}:{old_path}", bin.to_string_lossy());
        unsafe { std::env::set_var("PATH", &new_path) };
        (root, old_path)
    }

    #[tokio::test]
    /// What: Skip enrichment when no package names are provided.
    ///
    /// Inputs:
    /// - Invoke `request_enrich_for` with an empty names vector.
    ///
    /// Output:
    /// - No notification received on the channel within the timeout.
    ///
    /// Details:
    /// - Guards against spawning unnecessary work for empty requests.
    async fn index_enrich_noop_on_empty_names() {
        use std::path::PathBuf;
        let mut path: PathBuf = std::env::temp_dir();
        path.push(format!(
            "pacsea_idx_empty_enrich_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let idx_json = serde_json::json!({ "pkgs": [] });
        std::fs::write(
            &path,
            serde_json::to_string(&idx_json).expect("Failed to serialize test index JSON"),
        )
        .expect("Failed to write test index file");
        crate::index::load_from_disk(&path);

        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        super::request_enrich_for(path.clone(), notify_tx, Vec::new());
        let none = tokio::time::timeout(std::time::Duration::from_millis(200), notify_rx.recv())
            .await
            .ok()
            .flatten();
        assert!(none.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    /// What: Skip enrichment work when requested rows already carry `-Si`-backed fields.
    ///
    /// Inputs:
    /// - Seed the global index with a package that already has non-empty description and arch.
    ///
    /// Output:
    /// - No notification is sent within the wait window (no `pacman -Si`, no persist loop).
    ///
    /// Details:
    /// - Regression guard for the index-notify → search → enrich feedback loop.
    async fn enrich_skips_when_rows_already_filled() {
        let _guard = crate::global_test_mutex_lock();
        if let Ok(mut g) = crate::index::idx().write() {
            g.pkgs = vec![crate::index::OfficialPkg {
                name: "foo".to_string(),
                repo: "core".to_string(),
                arch: "x86_64".to_string(),
                version: "1.0.0".to_string(),
                description: "already filled".to_string(),
            }];
            g.rebuild_name_index();
        }
        let mut path = std::env::temp_dir();
        path.push(format!(
            "pacsea_enrich_skip_{}_{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("System time is before UNIX epoch")
                .as_nanos()
        ));
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        super::request_enrich_for(path.clone(), notify_tx, vec!["foo".into()]);
        let none = tokio::time::timeout(std::time::Duration::from_millis(400), notify_rx.recv())
            .await
            .ok()
            .flatten();
        assert!(none.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    /// What: Update fields from `pacman -Si` output and notify observers.
    ///
    /// Inputs:
    /// - Seed the index with minimal entries and script a fake `pacman -Si` response.
    ///
    /// Output:
    /// - Index entries updated with description, repo, arch, version, and a notification emitted.
    ///
    /// Details:
    /// - Demonstrates deduplication of requested names and background task execution.
    async fn enrich_updates_fields_and_notifies() {
        let _guard = crate::global_test_mutex_lock();
        // Seed index with minimal entries
        if let Ok(mut g) = crate::index::idx().write() {
            g.pkgs = vec![crate::index::OfficialPkg {
                name: "foo".to_string(),
                repo: String::new(),
                arch: String::new(),
                version: String::new(),
                description: String::new(),
            }];
            g.rebuild_name_index();
        }
        let body = r#"#!/usr/bin/env bash
set -e
if [[ "$1" == "-Si" ]]; then
  # Print two blocks, one for foo, one unrelated
  cat <<EOF
Name            : foo
Version         : 1.2.3
Architecture    : x86_64
Repository      : core
Description     : hello

Name            : other
Version         : 9.9.9
Architecture    : any
Repository      : extra
Description     : nope
EOF
  exit 0
fi
exit 0
"#;
        let (root, old_path) = install_fake_pacman(body);

        // Temp file for persistence
        let mut path: std::path::PathBuf = std::env::temp_dir();
        path.push("pacsea_enrich_test.json");
        crate::index::save_to_disk(&path);

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        super::request_enrich_for(path.clone(), tx, vec!["foo".into(), "foo".into()]);
        // Wait for notify
        let notified = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
            .await
            .ok()
            .flatten()
            .is_some();
        assert!(notified);

        // Check that fields got updated for foo
        let all = crate::index::all_official();
        let pkg = all
            .iter()
            .find(|p| p.name == "foo")
            .expect("package 'foo' should exist in test data");
        assert_eq!(pkg.version, "1.2.3");
        assert_eq!(pkg.description, "hello");
        match &pkg.source {
            crate::state::Source::Official { repo, arch } => {
                assert_eq!(repo, "core");
                assert_eq!(arch, "x86_64");
            }
            crate::state::Source::Aur => panic!("expected official"),
        }

        // Cleanup
        unsafe { std::env::set_var("PATH", &old_path) };
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(target_os = "windows"))]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    /// What: A package name in two repositories keeps each row's own repository and version.
    ///
    /// Inputs:
    /// - Index rows `aalocal/nano` and `core/nano` without descriptions; a fake `pacman -Si`
    ///   printing the `aalocal` block (99.0-1) before the `core` block (9.3-1).
    ///
    /// Output:
    /// - The `aalocal` row keeps repo `aalocal`, version 99.0-1 and its description; the `core`
    ///   row gets the `core` values.
    ///
    /// Details:
    /// - Regression: the `-Si` map was keyed by name, so the last block overwrote every row with
    ///   that name and the `aalocal` row turned into `core` 9.3-1.
    async fn enrich_keeps_repository_of_duplicate_names() {
        let _guard = crate::global_test_mutex_lock();
        if let Ok(mut g) = crate::index::idx().write() {
            g.pkgs = ["aalocal", "core"]
                .into_iter()
                .map(|repo| crate::index::OfficialPkg {
                    name: "nano".to_string(),
                    repo: repo.to_string(),
                    arch: String::new(),
                    version: String::new(),
                    description: String::new(),
                })
                .collect();
            g.rebuild_name_index();
        }
        let (root, old_path) = install_fake_pacman(
            r#"#!/usr/bin/env bash
if [[ "$1" == "-Si" ]]; then
  cat <<EOF
Repository      : aalocal
Name            : nano
Version         : 99.0-1
Description     : local nano
Architecture    : any

Repository      : core
Name            : nano
Version         : 9.3-1
Description     : Pico editor clone with enhancements
Architecture    : x86_64
EOF
fi
exit 0
"#,
        );
        let mut path = std::env::temp_dir();
        path.push(format!("pacsea_enrich_dup_{}.json", std::process::id()));

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        super::request_enrich_for(path.clone(), tx, vec!["nano".into()]);
        let notified = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
            .await
            .ok()
            .flatten()
            .is_some();
        unsafe { std::env::set_var("PATH", &old_path) };
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&root);
        assert!(notified);

        let rows: Vec<(String, String, String)> = crate::index::idx()
            .read()
            .expect("index lock")
            .pkgs
            .iter()
            .map(|p| (p.repo.clone(), p.version.clone(), p.description.clone()))
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    "aalocal".to_string(),
                    "99.0-1".to_string(),
                    "local nano".to_string()
                ),
                (
                    "core".to_string(),
                    "9.3-1".to_string(),
                    "Pico editor clone with enhancements".to_string()
                ),
            ]
        );
    }
}
