//! Post-transaction summary computation for file changes and service impacts.

use crate::logic::transaction_log::TransactionDelta;
use crate::state::PackageItem;

/// What: Input of the post-summary worker.
///
/// Inputs:
/// - Built when the progress window hands off to the summary.
///
/// Output:
/// - Consumed by [`compute_post_summary`].
///
/// Details:
/// - `delta` is the run's `pacman.log` change set; without it the summary falls back to the
///   requested `items` and marks its coverage as partial (A.16).
#[derive(Debug, Clone)]
pub struct PostSummaryRequest {
    /// Packages the user requested (fallback when `delta` is missing).
    pub items: Vec<PackageItem>,
    /// Execution result from the progress window.
    pub success: Option<bool>,
    /// What the run's log window says changed, when available.
    pub delta: Option<TransactionDelta>,
    /// Units the user chose to defer in the preflight Services tab.
    pub deferred_units: Vec<String>,
}

/// What: How complete the summary's view of the run is.
///
/// Inputs:
/// - Chosen by [`compute_post_summary`].
///
/// Output:
/// - Rendered as a note when partial.
///
/// Details:
/// - `Partial` means only the requested packages were inspected (no `pacman.log` delta), so
///   pulled dependencies and AUR helper transactions may be missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Based on the run's `pacman.log` delta.
    Full,
    /// Based on the requested packages only.
    Partial,
}

/// What: Minimal data required to populate the `PostSummary` modal.
///
/// Inputs:
/// - Populated by `compute_post_summary` after pacman inspections.
///
/// Output:
/// - Supplies boolean outcome, counts, and auxiliary labels for post-transaction display.
///
/// Details:
/// - Contains information about what changed during the package operation.
/// - Designed to be serializable/clonable so the UI can render snapshots outside the logic module.
#[derive(Debug, Clone)]
pub struct PostSummaryData {
    /// Whether the operation succeeded.
    pub success: bool,
    /// Number of files that were changed.
    pub changed_files: usize,
    /// Number of .pacnew files created.
    pub pacnew_count: usize,
    /// Number of .pacsave files created.
    pub pacsave_count: usize,
    /// List of service names that need to be restarted.
    pub services_pending: Vec<String>,
    /// Optional snapshot label if a snapshot was created.
    pub snapshot_label: Option<String>,
    /// Whether the data covers everything the run changed.
    pub coverage: Coverage,
}

/// What: Count changed files and collect shipped systemd services for installed packages.
///
/// Inputs:
/// - `names`: Package names installed after the run.
///
/// Output:
/// - Returns a tuple with the number of file entries and a sorted list of service unit filenames.
///
/// Details:
/// - Reads the **local** package database (`pacman -Ql`), which also covers AUR packages and
///   does not need a synced files database (A.16).
fn count_changed_files_and_services(names: &[String]) -> (usize, Vec<String>) {
    let mut total_files: usize = 0;
    let mut services: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let Some(body) = crate::logic::services::local_file_lists(names) else {
        return (0, Vec::new());
    };
    for line in body.lines() {
        // pacman -Ql format: "<pkg> <path>"
        if let Some((_pkg, path)) = line.split_once(' ') {
            if !path.ends_with('/') {
                total_files += 1;
            }
            if path.starts_with("/usr/lib/systemd/system/")
                && path.ends_with(".service")
                && let Some(stem) = std::path::Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
            {
                services.insert(stem.to_string());
            }
        }
    }
    (total_files, services.into_iter().collect())
}

/// What: Packages the summary inspects, and how complete that view is.
///
/// Inputs:
/// - `request`: Post-summary request.
///
/// Output:
/// - Package names and the [`Coverage`].
///
/// Details:
/// - With a delta: packages still installed after the run (removed ones are dropped).
/// - Without: the requested items, marked `Partial`.
#[must_use]
pub fn summary_packages(request: &PostSummaryRequest) -> (Vec<String>, Coverage) {
    request.delta.as_ref().map_or_else(
        || {
            (
                request.items.iter().map(|p| p.name.clone()).collect(),
                Coverage::Partial,
            )
        },
        |delta| (delta.present_packages(), Coverage::Full),
    )
}

/// What: Scan `/etc` for outstanding `.pacnew` and `.pacsave` files.
///
/// Inputs:
/// - (none): Walks the filesystem directly with a depth guard.
///
/// Output:
/// - Returns counts of `.pacnew` and `.pacsave` files found beneath `/etc`.
///
/// Details:
/// - Ignores very deep directory structures to avoid pathological traversal scenarios.
fn count_pac_conflicts_in_etc() -> (usize, usize) {
    fn walk(dir: &std::path::Path, pacnew: &mut usize, pacsave: &mut usize) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    // Limit to reasonable depth to avoid cycles (symlinks ignored)
                    if p.strip_prefix("/etc")
                        .is_ok_and(|stripped| stripped.components().count() > 12)
                    {
                        continue;
                    }
                    walk(&p, pacnew, pacsave);
                } else if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with(".pacnew") {
                        *pacnew += 1;
                    }
                    if name.ends_with(".pacsave") {
                        *pacsave += 1;
                    }
                }
            }
        }
    }
    let mut pn = 0usize;
    let mut ps = 0usize;
    walk(std::path::Path::new("/etc"), &mut pn, &mut ps);
    (pn, ps)
}

/// What: Produce a best-effort summary of potential post-transaction tasks.
///
/// Inputs:
/// - `request`: Requested items, run result, and the run's `pacman.log` delta if any.
///
/// Output:
/// - Returns a `PostSummaryData` structure with file counts, service hints, and conflict tallies.
///
/// Details:
/// - Uses the delta's installed packages when available, else the requested items
///   (`Coverage::Partial`). Read-only: local database lookups and an `/etc` scan.
/// - `success` defaults to `false` if unknown.
#[must_use]
pub fn compute_post_summary(request: &PostSummaryRequest) -> PostSummaryData {
    let (names, coverage) = summary_packages(request);
    let (changed_files, services_pending) = count_changed_files_and_services(&names);
    let (pacnew_count, pacsave_count) = count_pac_conflicts_in_etc();
    PostSummaryData {
        success: request.success.unwrap_or(false),
        changed_files,
        pacnew_count,
        pacsave_count,
        services_pending,
        snapshot_label: None,
        coverage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::transaction_log::{PackageChange, TransactionDelta};

    /// What: A request with the given delta and one requested official item.
    ///
    /// Inputs: `delta`.
    ///
    /// Output: [`PostSummaryRequest`].
    ///
    /// Details: The requested item differs from the delta so the source is visible.
    fn request(delta: Option<TransactionDelta>) -> PostSummaryRequest {
        PostSummaryRequest {
            items: vec![PackageItem {
                name: "requested".into(),
                version: "1-1".into(),
                description: String::new(),
                source: crate::state::Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            }],
            success: Some(true),
            delta,
            deferred_units: Vec::new(),
        }
    }

    #[test]
    /// What: The summary uses the delta's installed packages, else the requested items.
    ///
    /// Inputs: Request with a delta (one upgrade, one removal), then without a delta.
    ///
    /// Output: Delta → upgraded package only, `Full`; no delta → requested item, `Partial`.
    ///
    /// Details: Removed packages are dropped; pulled dependencies come from the delta.
    fn summary_packages_prefers_delta() {
        let delta = TransactionDelta {
            changes: vec![
                PackageChange {
                    name: "dep".into(),
                    before: Some("1-1".into()),
                    after: Some("2-1".into()),
                },
                PackageChange {
                    name: "gone".into(),
                    before: Some("1-1".into()),
                    after: None,
                },
            ],
            ..TransactionDelta::default()
        };
        assert_eq!(
            summary_packages(&request(Some(delta))),
            (vec!["dep".to_string()], Coverage::Full)
        );
        assert_eq!(
            summary_packages(&request(None)),
            (vec!["requested".to_string()], Coverage::Partial)
        );
    }
}
