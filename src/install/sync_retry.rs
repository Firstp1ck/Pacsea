//! Offer a `pacman -Sy` retry after a plain `pacman -S` install failed on a stale sync database (A.6).

use super::ExecutorRequest;

/// pacman's prefix for a package download that failed for any reason.
const FAILED_DOWNLOAD_MARKER: &str = "failed retrieving file";

/// libcurl's wording when the mirror answered HTTP 404, which pacman appends to the download line.
const HTTP_NOT_FOUND_MARKER: &str = "returned error: 404";

/// pacman's error when the local sync database does not list a requested package.
const TARGET_NOT_FOUND_MARKER: &str = "target not found";

/// What: Whether a failed executor request may be retried with a sync database refresh.
///
/// Inputs:
/// - `request`: Executor request about to be sent.
///
/// Output:
/// - `true` for a real (not dry-run) install of at least one official package that did not
///   already refresh the sync databases.
///
/// Details:
/// - A request that already ran `pacman -Sy` is never offered again, so a failing retry
///   cannot loop. AUR-only installs never run `pacman -S` themselves.
#[must_use]
pub fn is_sync_retry_candidate(request: &ExecutorRequest) -> bool {
    match request {
        ExecutorRequest::Install {
            items,
            dry_run,
            refresh_sync_db,
            ..
        } => {
            !dry_run
                && !refresh_sync_db
                && items
                    .iter()
                    .any(|item| matches!(item.source, crate::state::Source::Official { .. }))
        }
        _ => false,
    }
}

/// What: Find the pacman error line showing that the local sync database is out of date.
///
/// Inputs:
/// - `log_lines`: Output lines of the failed install, oldest first.
///
/// Output:
/// - The first line naming a failed download or a missing target, trimmed; `None` when the
///   failure has another cause.
///
/// Details:
/// - Only these failures can be fixed by refreshing the databases, so other failures (such as
///   a declined conflict removal) get no `-Sy` offer.
/// - A failed download counts only when the mirror answered 404: a stalled transfer or an
///   unreachable mirror prints the same "failed retrieving file" prefix, but a refresh cannot
///   fix a network outage (seen in the test VM with the network cut mid-download).
#[must_use]
pub fn stale_sync_db_failure_line(log_lines: &[String]) -> Option<String> {
    let missing_on_mirror = |line: &&String| {
        line.contains(FAILED_DOWNLOAD_MARKER) && line.contains(HTTP_NOT_FOUND_MARKER)
    };
    let missing_in_database = |line: &&String| line.contains(TARGET_NOT_FOUND_MARKER);
    log_lines
        .iter()
        .find(missing_on_mirror)
        .or_else(|| log_lines.iter().find(missing_in_database))
        .map(|line| line.trim().to_string())
}

/// What: Explanation shown in the `-Sy` retry dialog.
///
/// Inputs:
/// - `app`: Application state for translations.
/// - `failure_line`: pacman error line found by [`stale_sync_db_failure_line`].
///
/// Output:
/// - Multi-line text: what failed, why `-Sy` could help, and the partial-upgrade warning.
///
/// Details:
/// - The dialog renders the keys (`app.modals.sync_retry.keys`) as a fixed footer row, so
///   they stay visible however far this text wraps.
#[must_use]
pub fn sync_retry_message(app: &crate::state::AppState, failure_line: &str) -> String {
    [
        crate::i18n::t(app, "app.modals.sync_retry.heading"),
        crate::i18n::t_fmt1(app, "app.modals.sync_retry.pacman_error", failure_line),
        String::new(),
        crate::i18n::t(app, "app.modals.sync_retry.why_failed"),
        crate::i18n::t(app, "app.modals.sync_retry.why_sy"),
        String::new(),
        crate::i18n::t(app, "app.modals.sync_retry.partial_upgrade_warning"),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{PackageItem, Source};

    /// What: Build a package item from the given source.
    ///
    /// Inputs:
    /// - `name`: Package name.
    /// - `source`: Official or AUR source.
    ///
    /// Output:
    /// - `PackageItem` with empty metadata.
    ///
    /// Details:
    /// - Only the source matters for retry eligibility.
    fn item(name: &str, source: Source) -> PackageItem {
        PackageItem {
            name: name.to_string(),
            version: String::new(),
            description: String::new(),
            source,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }
    }

    /// What: Build an install request.
    ///
    /// Inputs:
    /// - `items`: Packages.
    /// - `dry_run`, `refresh_sync_db`: Request flags.
    ///
    /// Output:
    /// - `ExecutorRequest::Install` without a password.
    ///
    /// Details:
    /// - Keeps the eligibility cases short.
    fn install(items: Vec<PackageItem>, dry_run: bool, refresh_sync_db: bool) -> ExecutorRequest {
        ExecutorRequest::Install {
            items,
            password: None,
            dry_run,
            refresh_sync_db,
        }
    }

    /// What: Only a real, unrefreshed install with an official package may be retried.
    ///
    /// Inputs:
    /// - Official install; dry run; already refreshed; AUR-only; a removal.
    ///
    /// Output:
    /// - `true` only for the first case.
    ///
    /// Details:
    /// - Dry runs execute nothing, so there is no failure to retry.
    #[test]
    fn sync_retry_candidate_only_for_real_official_installs() {
        let official = || {
            item(
                "jq",
                Source::Official {
                    repo: "extra".to_string(),
                    arch: "x86_64".to_string(),
                },
            )
        };
        assert!(is_sync_retry_candidate(&install(
            vec![official()],
            false,
            false
        )));
        assert!(!is_sync_retry_candidate(&install(
            vec![official()],
            true,
            false
        )));
        assert!(!is_sync_retry_candidate(&install(
            vec![official()],
            false,
            true
        )));
        assert!(!is_sync_retry_candidate(&install(
            vec![item("yay-bin", Source::Aur)],
            false,
            false
        )));
        assert!(!is_sync_retry_candidate(&ExecutorRequest::Remove {
            names: vec!["jq".to_string()],
            password: None,
            cascade: crate::state::modal::CascadeMode::Basic,
            dry_run: false,
        }));
    }

    /// What: Stale database errors are found; other failures are not.
    ///
    /// Inputs:
    /// - pacman output with a 404 download failure; with "target not found"; with a declined
    ///   conflict removal.
    ///
    /// Output:
    /// - The download line, the target line, and `None`.
    ///
    /// Details:
    /// - Lines mirror pacman 7 output captured in the test VM.
    #[test]
    fn stale_sync_db_failure_line_matches_download_and_target_errors() {
        let download = vec![
            "resolving dependencies...".to_string(),
            "error: failed retrieving file 'bat-0.26.1-3-x86_64.pkg.tar.zst' from \
             geo.mirror.pkgbuild.com : The requested URL returned error: 404"
                .to_string(),
            "error: failed to commit transaction (failed to retrieve some files)".to_string(),
        ];
        assert_eq!(
            stale_sync_db_failure_line(&download).as_deref(),
            Some(download[1].as_str())
        );

        let missing = vec!["  error: target not found: newpkg  ".to_string()];
        assert_eq!(
            stale_sync_db_failure_line(&missing).as_deref(),
            Some("error: target not found: newpkg")
        );

        let conflict = vec![
            ":: jq-1.8.1-1 and jq-git-1.8.r1-1 are in conflict. Remove jq-git? [y/N]".to_string(),
            "error: unresolvable package conflicts detected".to_string(),
        ];
        assert_eq!(stale_sync_db_failure_line(&conflict), None);
    }

    /// What: Network failures while downloading get no `-Sy` offer.
    ///
    /// Inputs:
    /// - pacman output from a download that stalled or could not reach the mirror.
    ///
    /// Output:
    /// - `None`, because refreshing the database cannot fix a network outage.
    ///
    /// Details:
    /// - The stall line was captured in the test VM with the guest network cut mid-download.
    #[test]
    fn stale_sync_db_failure_line_ignores_network_failures() {
        let stalled = vec![
            "error: failed retrieving file 'ghostscript-10.08.0-1-x86_64.pkg.tar.zst' from \
             ch.mirrors.cicku.me : Operation too slow. Less than 1 bytes/sec transferred the \
             last 10 seconds"
                .to_string(),
            "error: failed to commit transaction (failed to retrieve some files)".to_string(),
        ];
        assert_eq!(stale_sync_db_failure_line(&stalled), None);

        let unresolved = vec![
            "error: failed retrieving file 'core.db' from geo.mirror.pkgbuild.com : \
             Could not resolve host: geo.mirror.pkgbuild.com"
                .to_string(),
        ];
        assert_eq!(stale_sync_db_failure_line(&unresolved), None);

        let mixed = vec![
            "error: failed retrieving file 'fd-10.5.0-3-x86_64.pkg.tar.zst' from a.example : \
             Operation too slow. Less than 1 bytes/sec transferred the last 10 seconds"
                .to_string(),
            "error: failed retrieving file 'fd-10.5.0-3-x86_64.pkg.tar.zst' from b.example : \
             The requested URL returned error: 404"
                .to_string(),
        ];
        assert_eq!(
            stale_sync_db_failure_line(&mixed).as_deref(),
            Some(mixed[1].as_str())
        );
    }

    /// What: The retry text explains the failure, the fix and the partial-upgrade risk.
    ///
    /// Inputs:
    /// - Shipped en-US locale and a 404 error line.
    ///
    /// Output:
    /// - Text containing the error line, the refresh reason and the warning.
    ///
    /// Details:
    /// - Expected fragments are written out, not read from the locale file.
    #[test]
    fn sync_retry_message_explains_partial_upgrade() {
        let mut app = crate::state::AppState::default();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file("en-US", &dir).expect("en-US loads");
        app.translations = translations.clone();
        app.translations_fallback = translations;

        let message = sync_retry_message(&app, "error: failed retrieving file 'x' : 404");
        for expected in [
            "pacman reported: error: failed retrieving file 'x' : 404",
            "local package database is out of date",
            "-Sy refreshes the package database first",
            "partial upgrade",
            "Arch Linux does not support",
            "full system update (-Syu)",
        ] {
            assert!(
                message.contains(expected),
                "missing {expected:?} in {message}"
            );
        }
    }
}
