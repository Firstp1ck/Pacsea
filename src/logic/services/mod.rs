//! Service impact resolution for the preflight "Services" tab.

mod binaries;
mod command;
pub mod restart;
mod systemd;
mod units;

use std::collections::BTreeMap;

use crate::state::modal::{ServiceImpact, ServiceRestartDecision};
use crate::state::{PackageItem, PreflightAction};

use binaries::collect_binaries_for_package;
use restart::units_using_binaries;
use systemd::{fetch_active_service_binaries, fetch_active_units};
use units::collect_service_units_for_package;

/// What: Interpret the result of `pacman -Ql`.
///
/// Inputs:
/// - `exit_ok`: Whether `pacman` exited with status 0.
/// - `stdout`: Its standard output (`<pkg> <path>` lines).
/// - `stderr`: Its standard error.
/// - `queried`: Package names that were passed to `pacman`.
///
/// Output:
/// - `Ok(stdout)` when the output can be trusted, otherwise `Err(reason)`.
///
/// Details:
/// - Pure, so the decision is tested without running `pacman`.
/// - `pacman -Ql` exits non-zero when a name is not installed (for example a package the
///   run removed) but still lists the others. That case is partial but valid output, and
///   is accepted only when every `error:` line on stderr is the expected
///   `error: package '<name>' was not found` for a queried name.
/// - Any other failure (database lock, broken config, no error text) is an error, so the
///   caller reports "discovery failed" instead of "no services".
///
/// # Errors
/// - When `pacman` failed for a reason other than missing queried packages.
pub fn interpret_file_list_output(
    exit_ok: bool,
    stdout: &str,
    stderr: &str,
    queried: &[&str],
) -> Result<String, String> {
    if exit_ok {
        return Ok(stdout.to_string());
    }
    let error_lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("error:"))
        .collect();
    let is_missing_queried = |line: &str| {
        line.strip_prefix("error: package '")
            .and_then(|rest| rest.strip_suffix("' was not found"))
            .is_some_and(|name| queried.contains(&name))
    };
    if let Some(unexpected) = error_lines.iter().find(|l| !is_missing_queried(l)) {
        return Err(format!("pacman -Ql failed: {unexpected}"));
    }
    if error_lines.is_empty() {
        return Err("pacman -Ql exited with an error and gave no reason".to_string());
    }
    Ok(stdout.to_string())
}

/// What: File lists of installed packages from the local package database.
///
/// Inputs:
/// - `packages`: Package names (validated against the package-name character class).
///
/// Output:
/// - `pacman -Ql` output (`<pkg> <path>` lines), or an error description.
///
/// Details:
/// - Names are passed as separate arguments after `--`, never through a shell.
/// - The exit status is interpreted by [`interpret_file_list_output`].
///
/// # Errors
/// - When no name is valid, `pacman` cannot be run, or `pacman` failed.
pub fn local_file_lists(packages: &[String]) -> Result<String, String> {
    let names: Vec<&str> = packages
        .iter()
        .map(String::as_str)
        .filter(|n| crate::logic::transaction_log::is_valid_package_name(n))
        .collect();
    if names.is_empty() {
        return Err("no valid package names to query".to_string());
    }
    let output = std::process::Command::new("pacman")
        .arg("-Ql")
        .arg("--")
        .args(&names)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .output()
        .map_err(|e| {
            tracing::warn!(error = %e, "pacman -Ql could not be run");
            format!("pacman -Ql could not be run: {e}")
        })?;
    let result = interpret_file_list_output(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
        &names,
    );
    if let Err(reason) = &result {
        tracing::warn!(%reason, "pacman -Ql failed");
    }
    result
}

/// What: Resolve systemd service impacts for the selected transaction items.
///
/// Inputs:
/// - `items`: Packages being installed or removed.
/// - `action`: Preflight action (install/update vs. remove).
///
/// Output:
/// - Vector of `ServiceImpact` entries representing impacted systemd units.
///
/// Details:
/// - Inspects `pacman -Fl` output for each package to find shipped unit files.
/// - Determines which units are currently active via `systemctl list-units`.
/// - Heuristically detects binaries that impact active units, even without unit files.
/// - Computes a recommended restart decision; defaults to defer when the unit
///   is inactive or the action is a removal.
pub fn resolve_service_impacts(
    items: &[PackageItem],
    action: PreflightAction,
) -> Vec<ServiceImpact> {
    let _span = tracing::info_span!(
        "resolve_service_impacts",
        stage = "services",
        item_count = items.len()
    )
    .entered();
    let start_time = std::time::Instant::now();
    let mut unit_to_providers: BTreeMap<String, Vec<String>> = BTreeMap::new();

    // First pass: collect units shipped by packages
    for item in items {
        match collect_service_units_for_package(&item.name, &item.source) {
            Ok(units) => {
                for unit in units {
                    let providers = unit_to_providers.entry(unit).or_default();
                    if !providers.iter().any(|name| name == &item.name) {
                        providers.push(item.name.clone());
                    }
                }
            }
            Err(err) => {
                // Only warn for official packages - AUR packages are expected to fail with pacman -Fl
                if matches!(item.source, crate::state::types::Source::Official { .. }) {
                    tracing::warn!(
                        "Failed to resolve service units for package {}: {}",
                        item.name,
                        err
                    );
                } else {
                    tracing::debug!(
                        "Could not resolve service units for AUR package {} (expected): {}",
                        item.name,
                        err
                    );
                }
            }
        }
    }

    let active_units = fetch_active_units().unwrap_or_else(|err| {
        tracing::warn!("Unable to query active services: {}", err);
        std::collections::BTreeSet::new()
    });

    // Second pass: detect binaries that impact active units (heuristic enhancement)
    // For both Install and Remove: detect which active services use binaries from packages
    if !active_units.is_empty() {
        // Get ExecStart paths for all active services
        let active_service_binaries = fetch_active_service_binaries(&active_units);

        // For each package, check if any of its binaries match active service binaries
        for item in items {
            match collect_binaries_for_package(&item.name, &item.source) {
                Ok(binaries) => {
                    for (unit_name, binary) in
                        units_using_binaries(&active_service_binaries, &binaries)
                    {
                        let providers = unit_to_providers.entry(unit_name.to_string()).or_default();
                        if !providers.iter().any(|name| name == &item.name) {
                            providers.push(item.name.clone());
                            tracing::debug!(
                                ?action,
                                package = %item.name,
                                binary,
                                unit = unit_name,
                                "Detected binary impact on active service"
                            );
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        "Failed to collect binaries for package {}: {}",
                        item.name,
                        err
                    );
                }
            }
        }
    }

    let results: Vec<ServiceImpact> = unit_to_providers
        .into_iter()
        .map(|(unit_name, providers)| {
            let is_active = active_units.contains(&unit_name);
            service_impact(unit_name, providers, is_active, action)
        })
        .collect();

    let elapsed = start_time.elapsed();
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        stage = "services",
        item_count = items.len(),
        result_count = results.len(),
        duration_ms = duration_ms,
        "Service resolution complete"
    );
    results
}

/// What: Build a service impact and its default restart decision.
///
/// Inputs:
/// - `unit_name`: Systemd unit name.
/// - `providers`: Packages providing the unit.
/// - `is_active`: Whether the unit is active.
/// - `action`: Requested package action.
///
/// Output:
/// - The service impact with sorted providers.
///
/// Details:
/// - Active services require a restart only for installs.
fn service_impact(
    unit_name: String,
    mut providers: Vec<String>,
    is_active: bool,
    action: PreflightAction,
) -> ServiceImpact {
    providers.sort();
    let needs_restart = matches!(action, PreflightAction::Install) && is_active;
    let recommended_decision = if needs_restart {
        ServiceRestartDecision::Restart
    } else {
        ServiceRestartDecision::Defer
    };
    ServiceImpact {
        unit_name,
        providers,
        is_active,
        needs_restart,
        recommended_decision,
        restart_decision: recommended_decision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::modal::ServiceRestartDecision;

    #[test]
    /// What: `pacman -Ql` output is trusted only on success or expected missing packages.
    ///
    /// Inputs:
    /// - Success; exit 1 with only `package 'gone' was not found`; exit 1 with a database
    ///   error; exit 1 with no stderr; exit 1 naming a package that was not queried.
    ///
    /// Output:
    /// - `Ok` for the first two (partial output kept), `Err` for the rest.
    ///
    /// Details:
    /// - Regression: the exit status was ignored, so a failed query looked like a package
    ///   set without services.
    fn file_list_exit_status_is_interpreted() {
        let queried = ["nginx", "gone"];
        let stdout = "nginx /usr/lib/systemd/system/nginx.service\n";
        assert_eq!(
            interpret_file_list_output(true, stdout, "", &queried),
            Ok(stdout.to_string())
        );
        assert_eq!(
            interpret_file_list_output(
                false,
                stdout,
                "error: package 'gone' was not found\n",
                &queried
            ),
            Ok(stdout.to_string())
        );
        let db_error = interpret_file_list_output(
            false,
            "",
            "error: could not open database: /var/lib/pacman/local\n",
            &queried,
        );
        assert!(
            db_error
                .as_ref()
                .is_err_and(|e| e.contains("could not open database")),
            "{db_error:?}"
        );
        assert!(interpret_file_list_output(false, "", "", &queried).is_err());
        assert!(
            interpret_file_list_output(
                false,
                stdout,
                "error: package 'other' was not found\n",
                &queried
            )
            .is_err()
        );
    }

    #[test]
    /// What: Check defaults for active and inactive service impacts.
    ///
    /// Inputs:
    /// - Install and remove actions with active and inactive units.
    ///
    /// Output:
    /// - Expected decisions, activity, name, and sorted providers.
    ///
    /// Details:
    /// - Exercises the production mapping without invoking system commands.
    fn recommended_decision_default_is_defer_when_inactive() {
        for (active, action, decision, restart) in [
            (
                false,
                PreflightAction::Install,
                ServiceRestartDecision::Defer,
                false,
            ),
            (
                true,
                PreflightAction::Install,
                ServiceRestartDecision::Restart,
                true,
            ),
            (
                true,
                PreflightAction::Remove,
                ServiceRestartDecision::Defer,
                false,
            ),
        ] {
            let impact = service_impact(
                "example.service".into(),
                vec!["z".into(), "a".into()],
                active,
                action,
            );
            assert_eq!(impact.unit_name, "example.service");
            assert_eq!(impact.providers, ["a", "z"]);
            assert_eq!(impact.is_active, active);
            assert_eq!(impact.needs_restart, restart);
            assert_eq!(impact.recommended_decision, decision);
            assert_eq!(impact.restart_decision, decision);
        }
    }
}
