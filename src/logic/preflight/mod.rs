//! Preflight summary computation helpers.
//!
//! The routines in this module gather package metadata, estimate download and
//! install deltas, and derive risk heuristics used to populate the preflight
//! modal. All command execution is abstracted behind [`CommandRunner`] so the
//! logic can be exercised in isolation.

mod batch;
mod command;
pub mod conflicts;
pub mod guardrails;
mod metadata;
mod version;

use crate::state::modal::{
    PreflightAction, PreflightHeaderChips, PreflightPackageSummary, PreflightSummaryData, RiskLevel,
};
use crate::state::types::{PackageItem, Source};
use std::cmp::Ordering;

pub use command::{CommandError, CommandRunner, SystemCommandRunner};

use batch::{batch_fetch_installed_sizes, batch_fetch_installed_versions};
use version::{compare_versions, is_major_version_bump};

/// Packages that contribute additional risk when present in a transaction.
const CORE_CRITICAL_PACKAGES: &[&str] = &[
    "linux",
    "linux-lts",
    "linux-zen",
    "systemd",
    "glibc",
    "openssl",
    "pacman",
    "bash",
    "util-linux",
    "filesystem",
];

/// What: Outcome of preflight summary computation.
///
/// Inputs: Produced by the summary computation helpers from package items and dependencies.
///
/// Output:
/// - `summary`: Structured data powering the Summary tab.
/// - `header`: Condensed metrics displayed in the modal header and execution sidebar.
/// - `reverse_deps_report`: Optional reverse dependency report for Remove actions,
///   cached to avoid redundant resolution when switching to the Deps tab.
///
/// Details:
/// - Bundled together so downstream code can reuse the derived chip data without recomputation.
/// - Contains the preflight summary data along with header metrics and optional reverse dependency information.
/// - For Remove actions, the reverse dependency report is computed during summary
///   computation and cached here to avoid recomputation when the user switches tabs.
#[derive(Debug, Clone)]
pub struct PreflightSummaryOutcome {
    /// Preflight summary data.
    pub summary: PreflightSummaryData,
    /// Header chip metrics.
    pub header: PreflightHeaderChips,
    /// Cached reverse dependency report for Remove actions (None for Install actions).
    pub reverse_deps_report: Option<crate::logic::deps::ReverseDependencyReport>,
    /// Names of the packages this summary was computed for, so the receiver can ignore a
    /// report that belongs to a different modal (W11-I-R1-2).
    pub targets: Vec<String>,
    /// Action this summary was computed for; together with `targets` it identifies the
    /// request, so a late summary for another action is ignored (W11-I-R2-1).
    pub action: PreflightAction,
}

/// What: Compute preflight summary data using the system command runner.
///
/// Inputs:
/// - `items`: Packages scheduled for install/update/remove.
/// - `action`: Active operation (install vs. remove) shaping the analysis.
///
/// Output:
/// - [`PreflightSummaryOutcome`] combining Summary tab data and header chips.
///
/// Details:
/// - Delegates to [`compute_preflight_summary_with_runner`] with
///   [`SystemCommandRunner`].
/// - Metadata lookups that fail are logged and treated as best-effort.
#[must_use]
pub fn compute_preflight_summary(
    items: &[PackageItem],
    action: PreflightAction,
) -> PreflightSummaryOutcome {
    let runner = SystemCommandRunner;
    compute_preflight_summary_with_runner(items, action, &runner)
}

/// What: Intermediate state accumulated during package processing.
///
/// Inputs: Built incrementally while iterating packages.
///
/// Output: Used to construct the final summary and risk calculations.
///
/// Details: Groups related mutable state to reduce parameter passing.
struct ProcessingState {
    /// Packages being processed for preflight.
    packages: Vec<PreflightPackageSummary>,
    /// Count of AUR packages.
    aur_count: usize,
    /// Total download size in bytes.
    total_download_bytes: u64,
    /// Total install size delta in bytes (can be negative).
    total_install_delta_bytes: i64,
    /// Packages with major version bumps.
    major_bump_packages: Vec<String>,
    /// Core system packages being updated.
    core_system_updates: Vec<String>,
    /// Whether any package has a major version bump.
    any_major_bump: bool,
    /// Whether any core system package is being updated.
    any_core_update: bool,
    /// Whether any AUR package is included.
    any_aur: bool,
}

impl ProcessingState {
    /// What: Create a new processing state with specified capacity.
    ///
    /// Inputs:
    /// - `capacity`: Initial capacity for the packages vector.
    ///
    /// Output: New `ProcessingState` with empty collections.
    ///
    /// Details: Initializes all fields to default/empty values with the specified capacity.
    fn new(capacity: usize) -> Self {
        Self {
            packages: Vec::with_capacity(capacity),
            aur_count: 0,
            total_download_bytes: 0,
            total_install_delta_bytes: 0,
            major_bump_packages: Vec::new(),
            core_system_updates: Vec::new(),
            any_major_bump: false,
            any_core_update: false,
            any_aur: false,
        }
    }
}

/// What: Process a single package item and update processing state.
///
/// Inputs:
/// - `item`: Package to process.
/// - `action`: Install vs. remove context.
/// - `runner`: Command execution abstraction.
/// - `installed_version`: Previously fetched installed version (if any).
/// - `installed_size`: Previously fetched installed size (if any).
/// - `state`: Mutable state accumulator.
///
/// Output: Updates `state` in place.
///
/// Details:
/// - Fetches metadata for official packages.
/// - Computes version comparisons and notes.
/// - Detects core packages and major version bumps.
fn process_package_item<R: CommandRunner>(
    item: &PackageItem,
    action: PreflightAction,
    runner: &R,
    installed_version: Option<String>,
    installed_size: Option<u64>,
    state: &mut ProcessingState,
) {
    if matches!(item.source, Source::Aur) {
        state.aur_count += 1;
        state.any_aur = true;
    }

    if installed_version.is_none() {
        tracing::debug!(
            "Preflight summary: failed to fetch installed version for {}",
            item.name
        );
    }
    if installed_size.is_none() {
        tracing::debug!(
            "Preflight summary: failed to fetch installed size for {}",
            item.name
        );
    }

    let (download_bytes, install_size_target) = fetch_package_metadata(runner, item);

    let install_delta_bytes = calculate_install_delta(action, install_size_target, installed_size);

    if let Some(bytes) = download_bytes {
        state.total_download_bytes = state.total_download_bytes.saturating_add(bytes);
    }
    if let Some(delta) = install_delta_bytes {
        state.total_install_delta_bytes = state.total_install_delta_bytes.saturating_add(delta);
    }

    let (notes, is_major_bump, is_downgrade) = analyze_version_changes(
        installed_version.as_ref(),
        &item.version,
        action,
        item.name.clone(),
        &mut state.major_bump_packages,
        &mut state.any_major_bump,
    );

    let core_note = check_core_package(
        item,
        action,
        &mut state.core_system_updates,
        &mut state.any_core_update,
    );
    let mut all_notes = notes;
    if let Some(note) = core_note {
        all_notes.push(note);
    }

    // For Install actions, add note about installed packages that depend on this package
    if matches!(action, PreflightAction::Install) && installed_version.is_some() {
        let dependents = crate::logic::deps::get_installed_required_by(&item.name);
        if !dependents.is_empty() {
            let dependents_list = if dependents.len() <= 3 {
                dependents.join(", ")
            } else {
                format!(
                    "{} (and {} more)",
                    dependents[..3].join(", "),
                    dependents.len() - 3
                )
            };
            all_notes.push(format!("Required by installed packages: {dependents_list}"));
        }
    }

    state.packages.push(PreflightPackageSummary {
        name: item.name.clone(),
        source: item.source.clone(),
        installed_version,
        target_version: item.version.clone(),
        is_downgrade,
        is_major_bump,
        download_bytes,
        install_delta_bytes,
        notes: all_notes,
    });
}

/// What: Fetch metadata for official and AUR packages.
///
/// Inputs:
/// - `runner`: Command execution abstraction.
/// - `item`: Package item to fetch metadata for.
///
/// Output: Tuple of (`download_bytes`, `install_size_target`), both `Option`.
///
/// Details:
/// - For official packages: uses `pacman -Si`.
/// - For AUR packages: checks local caches (pacman cache, AUR helper caches) for built package files.
fn fetch_package_metadata<R: CommandRunner>(
    runner: &R,
    item: &PackageItem,
) -> (Option<u64>, Option<u64>) {
    match &item.source {
        Source::Official { repo, .. } => {
            match metadata::fetch_official_metadata(runner, repo, &item.name, item.version.as_str())
            {
                Ok(meta) => (meta.download_size, meta.install_size),
                Err(err) => {
                    tracing::debug!(
                        "Preflight summary: failed to fetch metadata for {repo}/{pkg}: {err}",
                        pkg = item.name
                    );
                    (None, None)
                }
            }
        }
        Source::Aur => {
            let meta =
                metadata::fetch_aur_metadata(runner, &item.name, Some(item.version.as_str()));
            if meta.download_size.is_some() || meta.install_size.is_some() {
                tracing::debug!(
                    "Preflight summary: found AUR package sizes for {}: DL={:?}, Install={:?}",
                    item.name,
                    meta.download_size,
                    meta.install_size
                );
            }
            (meta.download_size, meta.install_size)
        }
    }
}

/// What: Calculate install size delta based on action type.
///
/// Inputs:
/// - `action`: Install vs. remove context.
/// - `install_size_target`: Target install size (for installs).
/// - `installed_size`: Current installed size.
///
/// Output: Delta in bytes (positive for installs, negative for removes).
///
/// Details: Returns None if metadata is unavailable.
fn calculate_install_delta(
    action: PreflightAction,
    install_size_target: Option<u64>,
    installed_size: Option<u64>,
) -> Option<i64> {
    match action {
        PreflightAction::Install => install_size_target.and_then(|target| {
            let current = installed_size.unwrap_or(0);
            let target_i64 = i64::try_from(target).ok()?;
            let current_i64 = i64::try_from(current).ok()?;
            Some(target_i64 - current_i64)
        }),
        PreflightAction::Remove => {
            installed_size.and_then(|size| i64::try_from(size).ok().map(|s| -s))
        }
        PreflightAction::Downgrade => install_size_target.and_then(|target| {
            // For downgrade, calculate delta similar to install (replacing with older version)
            let current = installed_size.unwrap_or(0);
            let target_i64 = i64::try_from(target).ok()?;
            let current_i64 = i64::try_from(current).ok()?;
            Some(target_i64 - current_i64)
        }),
        PreflightAction::RestartServices => None,
    }
}

/// What: Analyze version changes and generate notes.
///
/// Inputs:
/// - `installed_version`: Current installed version (if any).
/// - `target_version`: Target version.
/// - `action`: Install vs. remove context.
/// - `package_name`: Name of the package.
/// - `major_bump_packages`: Mutable list to append to if major bump detected.
/// - `any_major_bump`: Mutable flag to set if major bump detected.
///
/// Output: Tuple of (`notes`, `is_major_bump`, `is_downgrade`).
///
/// Details: Detects downgrades, major version bumps, and new installations.
fn analyze_version_changes(
    installed_version: Option<&String>,
    target_version: &str,
    action: PreflightAction,
    package_name: String,
    major_bump_packages: &mut Vec<String>,
    any_major_bump: &mut bool,
) -> (Vec<String>, bool, bool) {
    let mut notes = Vec::new();
    let mut is_major_bump = false;
    let mut is_downgrade = false;

    if let Some(current) = installed_version {
        match compare_versions(current, target_version) {
            Ordering::Greater => {
                if matches!(action, PreflightAction::Install) {
                    is_downgrade = true;
                    notes.push(format!("Downgrade detected: {current} → {target_version}"));
                }
            }
            Ordering::Less => {
                if is_major_version_bump(current, target_version) {
                    is_major_bump = true;
                    *any_major_bump = true;
                    major_bump_packages.push(package_name);
                    notes.push(format!("Major version bump: {current} → {target_version}"));
                }
            }
            Ordering::Equal => {}
        }
    } else if matches!(action, PreflightAction::Install) {
        notes.push("New installation".to_string());
    }

    (notes, is_major_bump, is_downgrade)
}

/// What: Check if package is a core/system package and generate note.
///
/// Inputs:
/// - `item`: Package item to check.
/// - `action`: Install vs. remove context.
/// - `core_system_updates`: Mutable list to append to if core package.
/// - `any_core_update`: Mutable flag to set if core package.
///
/// Output: Optional note string if core package detected.
///
/// Details: Normalizes package name for comparison against critical packages list.
fn check_core_package(
    item: &PackageItem,
    action: PreflightAction,
    core_system_updates: &mut Vec<String>,
    any_core_update: &mut bool,
) -> Option<String> {
    let normalized_name = item.name.to_ascii_lowercase();
    if CORE_CRITICAL_PACKAGES
        .iter()
        .any(|candidate| normalized_name == *candidate)
    {
        *any_core_update = true;
        core_system_updates.push(item.name.clone());
        Some(if matches!(action, PreflightAction::Remove) {
            "Removing core/system package".to_string()
        } else {
            "Core/system package update".to_string()
        })
    } else {
        None
    }
}

/// What: Compute the removal risk reason for reverse dependents.
///
/// Inputs:
/// - `dependent_count`: Number of installed packages that depend on the removal targets.
/// - `reverse_deps_unknown`: Whether the reverse-dependency analysis failed.
///
/// Output:
/// - `Some((reason, points))` when the removal adds risk, otherwise `None`.
///
/// Details:
/// - An unknown answer scores +3, the highest dependents tier, so a failed analysis is never
///   rated lower than "many dependents" (D3).
fn remove_dependents_risk(
    dependent_count: usize,
    reverse_deps_unknown: bool,
) -> Option<(String, u8)> {
    if reverse_deps_unknown {
        return Some((
            "Reverse dependencies could not be determined (+3)".to_string(),
            3,
        ));
    }
    if dependent_count == 0 {
        return None;
    }
    let risk_points = if dependent_count >= 5 {
        3 // High risk for many dependencies
    } else if dependent_count >= 2 {
        2 // Medium risk for multiple dependencies
    } else {
        1 // Low risk for single dependency
    };
    Some((
        format!(
            "{REMOVE_DEPENDENTS_PREFIX}{dependent_count} dependent package(s) (+{risk_points})"
        ),
        risk_points,
    ))
}

/// Leading words of the known-dependents removal risk reason.
const REMOVE_DEPENDENTS_PREFIX: &str = "Removing packages with ";

/// What: Recognise a removal dependents risk reason and return its points.
///
/// Inputs:
/// - `reason`: One stored risk reason.
///
/// Output:
/// - `Some(points)` when `remove_dependents_risk` produces exactly this reason, else `None`.
///
/// Details:
/// - Regenerates the candidate reason and compares the full text, so reasons from other rules
///   never match.
fn remove_dependents_reason_points(reason: &str) -> Option<u8> {
    let (expected, points) = if let Some(rest) = reason.strip_prefix(REMOVE_DEPENDENTS_PREFIX) {
        let count = rest.split_once(' ')?.0.parse::<usize>().ok()?;
        remove_dependents_risk(count, false)?
    } else {
        remove_dependents_risk(0, true)?
    };
    (expected == reason).then_some(points)
}

/// What: Replace the reverse-dependency part of a removal summary's risk after a new analysis.
///
/// Inputs:
/// - `summary`: Summary data shown on the Summary tab.
/// - `header`: Header chips shown above the tabs.
/// - `dependent_count`: Number of dependents the new analysis reported.
/// - `reverse_deps_unknown`: Whether the new analysis failed.
///
/// Output:
/// - Updates `risk_reasons`, `summary_warnings`, `risk_score` and `risk_level` of `summary` and
///   the risk fields of `header` in place.
///
/// Details:
/// - Removes the previous dependents reason and its points, then applies
///   `remove_dependents_risk` for the new result, so repeated retries never accumulate points.
/// - Other risk reasons and their points are kept; the summary score is the source of truth.
pub fn replace_remove_dependents_risk(
    summary: &mut PreflightSummaryData,
    header: &mut PreflightHeaderChips,
    dependent_count: usize,
    reverse_deps_unknown: bool,
) {
    let previous_points = summary
        .risk_reasons
        .iter()
        .filter_map(|reason| remove_dependents_reason_points(reason))
        .fold(0_u8, u8::saturating_add);
    let mut risk_score = summary.risk_score.saturating_sub(previous_points);
    summary
        .risk_reasons
        .retain(|reason| remove_dependents_reason_points(reason).is_none());
    summary
        .summary_warnings
        .retain(|reason| remove_dependents_reason_points(reason).is_none());
    if let Some((reason, points)) = remove_dependents_risk(dependent_count, reverse_deps_unknown) {
        summary.summary_warnings.push(reason.clone());
        summary.risk_reasons.push(reason);
        risk_score = risk_score.saturating_add(points);
    }
    let risk_level = risk_level_for_score(risk_score);
    summary.risk_score = risk_score;
    summary.risk_level = risk_level;
    header.risk_score = risk_score;
    header.risk_level = risk_level;
}

/// Start of the risk reason added for dependency conflicts.
const CONFLICT_REASON_PREFIX: &str = "Package conflicts detected: ";

/// Risk points for any conflict: pacman refuses the transaction, so it always rates High.
const CONFLICT_RISK_POINTS: u8 = 5;

/// What: Count dependency rows that conflict with the operation.
///
/// Inputs:
/// - `dependencies`: Rows shown on the Deps tab.
///
/// Output:
/// - Number of rows with `DependencyStatus::Conflict`.
///
/// Details:
/// - The same rows feed the Summary tab's "conflict(s)" issue line.
#[must_use]
pub fn conflict_count(dependencies: &[crate::state::modal::DependencyInfo]) -> usize {
    dependencies
        .iter()
        .filter(|dep| {
            matches!(
                dep.status,
                crate::state::modal::DependencyStatus::Conflict { .. }
            )
        })
        .count()
}

/// What: Replace the conflict part of an install summary's risk.
///
/// Inputs:
/// - `summary`: Summary data shown on the Summary tab.
/// - `header`: Header chips shown above the tabs.
/// - `conflicts`: Number of conflicting dependency rows now known.
///
/// Output:
/// - Updates `risk_reasons`, `risk_score` and `risk_level` of `summary` and the risk fields
///   of `header` in place.
///
/// Details:
/// - The summary worker does not resolve dependencies, so conflicts arrive separately and
///   used to leave the risk at `Low (0)` (A.25).
/// - Removes a previous conflict reason and its points first, so repeated results never
///   accumulate points.
pub fn replace_conflict_risk(
    summary: &mut PreflightSummaryData,
    header: &mut PreflightHeaderChips,
    conflicts: usize,
) {
    let is_conflict_reason = |reason: &String| reason.starts_with(CONFLICT_REASON_PREFIX);
    let previous_points = summary
        .risk_reasons
        .iter()
        .filter(|reason| is_conflict_reason(reason))
        .fold(0_u8, |points, _| {
            points.saturating_add(CONFLICT_RISK_POINTS)
        });
    let mut risk_score = summary.risk_score.saturating_sub(previous_points);
    summary
        .risk_reasons
        .retain(|reason| !is_conflict_reason(reason));
    if conflicts > 0 {
        summary.risk_reasons.push(format!(
            "{CONFLICT_REASON_PREFIX}{conflicts} conflict(s) (+{CONFLICT_RISK_POINTS})"
        ));
        risk_score = risk_score.saturating_add(CONFLICT_RISK_POINTS);
    }
    let risk_level = risk_level_for_score(risk_score);
    summary.risk_score = risk_score;
    summary.risk_level = risk_level;
    header.risk_score = risk_score;
    header.risk_level = risk_level;
}

/// What: Calculate risk reasons and score from processing state.
///
/// Inputs:
/// - `state`: Processing state with accumulated flags.
/// - `pacnew_candidates`: Count of packages that may produce .pacnew files.
/// - `service_restart_units`: List of services that need restart.
/// - `action`: Preflight action (Install vs Remove).
/// - `dependent_count`: Number of packages that depend on packages being removed (for Remove actions).
/// - `reverse_deps_unknown`: Whether the reverse-dependency analysis failed (Remove actions).
///
/// Output: Tuple of (`risk_reasons`, `risk_score`, `risk_level`).
///
/// Details: Applies the risk heuristic scoring system.
fn calculate_risk_metrics(
    state: &ProcessingState,
    pacnew_candidates: usize,
    service_restart_units: &[String],
    action: PreflightAction,
    dependent_count: usize,
    reverse_deps_unknown: bool,
) -> (Vec<String>, u8, RiskLevel) {
    let mut risk_reasons = Vec::new();
    let mut risk_score: u8 = 0;

    if state.any_core_update {
        risk_reasons.push("Core/system packages involved (+3)".to_string());
        risk_score = risk_score.saturating_add(3);
    }
    if state.any_major_bump {
        risk_reasons.push("Major version bump detected (+2)".to_string());
        risk_score = risk_score.saturating_add(2);
    }
    if state.any_aur {
        risk_reasons.push("AUR packages included (+2)".to_string());
        risk_score = risk_score.saturating_add(2);
    }
    if pacnew_candidates > 0 {
        risk_reasons.push("Configuration files may produce .pacnew (+1)".to_string());
        risk_score = risk_score.saturating_add(1);
    }
    if !service_restart_units.is_empty() {
        risk_reasons.push("Services likely require restart (+1)".to_string());
        risk_score = risk_score.saturating_add(1);
    }
    if matches!(action, PreflightAction::Remove)
        && let Some((reason, points)) =
            remove_dependents_risk(dependent_count, reverse_deps_unknown)
    {
        risk_reasons.push(reason);
        risk_score = risk_score.saturating_add(points);
    }
    // For Install actions, add risk when updating packages with installed dependents
    // Add +2 risk points for each installed package that depends on packages being updated
    if matches!(action, PreflightAction::Install) && dependent_count > 0 {
        let risk_points = dependent_count.saturating_mul(2).min(255); // +2 per dependent package, cap at u8::MAX
        let risk_points_u8 = u8::try_from(risk_points).unwrap_or(255);
        risk_reasons.push(format!(
            "{dependent_count} installed package(s) depend on packages being updated (+{risk_points_u8})"
        ));
        risk_score = risk_score.saturating_add(risk_points_u8);
    }

    let risk_level = risk_level_for_score(risk_score);

    (risk_reasons, risk_score, risk_level)
}

/// What: Map a preflight risk score to its risk level.
///
/// Inputs:
/// - `risk_score`: Summed risk points.
///
/// Output:
/// - `Low` for 0, `Medium` for 1 to 4, `High` for 5 and above.
///
/// Details:
/// - Shared by the summary computation and the removal retry risk update.
#[must_use]
pub const fn risk_level_for_score(risk_score: u8) -> RiskLevel {
    match risk_score {
        0 => RiskLevel::Low,
        1..=4 => RiskLevel::Medium,
        _ => RiskLevel::High,
    }
}

/// What: Build summary notes from processing state.
///
/// Inputs:
/// - `state`: Processing state with accumulated flags.
///
/// Output: Vector of summary note strings.
///
/// Details: Generates informational notes for the summary tab.
fn build_summary_notes(state: &ProcessingState) -> Vec<String> {
    let mut notes = Vec::new();
    if state.any_core_update {
        notes.push("Core/system packages will be modified.".to_string());
    }
    if state.any_major_bump {
        notes.push("Major version changes detected; review changelogs.".to_string());
    }
    if state.any_aur {
        notes.push("AUR packages present; build steps may vary.".to_string());
    }
    notes
}

/// What: Process all package items and populate processing state.
///
/// Inputs:
/// - `items`: Packages to process.
/// - `action`: Install vs. remove context.
/// - `runner`: Command execution abstraction.
/// - `state`: Mutable state accumulator.
///
/// Output: Updates `state` in place.
///
/// Details: Batch fetches installed versions/sizes and processes each package.
fn process_all_packages<R: CommandRunner>(
    items: &[PackageItem],
    action: PreflightAction,
    runner: &R,
    state: &mut ProcessingState,
) {
    let installed_versions = batch_fetch_installed_versions(runner, items);
    let installed_sizes = batch_fetch_installed_sizes(runner, items);

    for (idx, item) in items.iter().enumerate() {
        let installed_version = installed_versions
            .get(idx)
            .and_then(|v| v.as_ref().ok())
            .cloned();
        let installed_size = installed_sizes
            .get(idx)
            .and_then(|s| s.as_ref().ok())
            .copied();

        process_package_item(
            item,
            action,
            runner,
            installed_version,
            installed_size,
            state,
        );
    }
}

/// What: Resolve reverse dependencies for Remove actions and count installed dependents for Install actions.
///
/// Inputs:
/// - `items`: Packages being removed or installed/updated.
/// - `action`: Preflight action (Install vs Remove).
///
/// Output: Tuple of (`dependent_count`, `reverse_deps_report`).
///
/// Details:
/// - For Remove actions: resolves and counts all dependent packages.
/// - For Install actions: counts the total number of installed packages that depend on packages being updated.
fn resolve_reverse_deps(
    items: &[PackageItem],
    action: PreflightAction,
) -> (usize, Option<crate::logic::deps::ReverseDependencyReport>) {
    if matches!(action, PreflightAction::Remove) {
        let report = crate::logic::deps::resolve_reverse_dependencies(items);
        let count = report.dependencies.len();
        (count, Some(report))
    } else {
        // For Install actions, count the total number of installed dependent packages
        // across all packages being updated
        let mut total_dependents = 0;
        for item in items {
            // Only check installed packages (updates/reinstalls)
            if crate::index::is_installed(&item.name) {
                let dependents = crate::logic::deps::get_installed_required_by(&item.name);
                total_dependents += dependents.len();
            }
        }
        (total_dependents, None)
    }
}

/// What: Build summary data structure from processing state and risk metrics.
///
/// Inputs:
/// - `state`: Processing state with accumulated data.
/// - `items`: Original package items (for count).
/// - `risk_reasons`: Risk reason strings.
/// - `risk_score`: Calculated risk score.
/// - `risk_level`: Calculated risk level.
///
/// Output: [`PreflightSummaryData`] structure.
///
/// Details: Constructs the complete summary data structure.
fn build_summary_data(
    state: ProcessingState,
    items: &[PackageItem],
    risk_reasons: &[String],
    risk_score: u8,
    risk_level: RiskLevel,
) -> PreflightSummaryData {
    let summary_notes = build_summary_notes(&state);
    let mut summary_warnings = Vec::new();
    if summary_warnings.is_empty() {
        summary_warnings.extend(risk_reasons.iter().cloned());
    }

    PreflightSummaryData {
        packages: state.packages,
        package_count: items.len(),
        aur_count: state.aur_count,
        download_bytes: state.total_download_bytes,
        install_delta_bytes: state.total_install_delta_bytes,
        risk_score,
        risk_level,
        risk_reasons: risk_reasons.to_vec(),
        major_bump_packages: state.major_bump_packages,
        core_system_updates: state.core_system_updates,
        pacnew_candidates: 0,
        pacsave_candidates: 0,
        config_warning_packages: Vec::new(),
        service_restart_units: Vec::new(),
        summary_warnings,
        summary_notes,
    }
}

/// What: Build header chips from extracted state values and risk metrics.
///
/// Inputs:
/// - `package_count`: Number of packages.
/// - `download_bytes`: Total download size in bytes.
/// - `install_delta_bytes`: Total install size delta in bytes.
/// - `aur_count`: Number of AUR packages.
/// - `risk_score`: Calculated risk score.
/// - `risk_level`: Calculated risk level.
///
/// Output: [`PreflightHeaderChips`] structure.
///
/// Details: Constructs the header chip metrics.
const fn build_header_chips(
    package_count: usize,
    download_bytes: u64,
    install_delta_bytes: i64,
    aur_count: usize,
    risk_score: u8,
    risk_level: RiskLevel,
) -> PreflightHeaderChips {
    PreflightHeaderChips {
        package_count,
        download_bytes,
        install_delta_bytes,
        aur_count,
        risk_score,
        risk_level,
    }
}

/// What: Compute preflight summary data using a custom command runner.
///
/// Inputs:
/// - `items`: Packages to analyse.
/// - `action`: Install vs. remove context.
/// - `runner`: Command execution abstraction (mockable).
///
/// Output:
/// - [`PreflightSummaryOutcome`] with fully materialised Summary data and
///   header chip metrics.
///
/// Details:
/// - Fetches installed versions/sizes via `pacman` when possible.
/// - Applies the initial risk heuristic outlined in the specification.
/// - Gracefully degrades metrics when metadata is unavailable.
pub fn compute_preflight_summary_with_runner<R: CommandRunner>(
    items: &[PackageItem],
    action: PreflightAction,
    runner: &R,
) -> PreflightSummaryOutcome {
    let _span = tracing::info_span!(
        "compute_preflight_summary",
        stage = "summary",
        item_count = items.len()
    )
    .entered();
    let start_time = std::time::Instant::now();

    let mut state = ProcessingState::new(items.len());
    process_all_packages(items, action, runner, &mut state);

    let (dependent_count, reverse_deps_report) = resolve_reverse_deps(items, action);

    let reverse_deps_unknown = reverse_deps_report
        .as_ref()
        .is_some_and(|report| report.error.is_some());
    let (risk_reasons, risk_score, risk_level) = calculate_risk_metrics(
        &state,
        0,
        &[],
        action,
        dependent_count,
        reverse_deps_unknown,
    );

    let header = build_header_chips(
        items.len(),
        state.total_download_bytes,
        state.total_install_delta_bytes,
        state.aur_count,
        risk_score,
        risk_level,
    );

    let summary = build_summary_data(state, items, &risk_reasons, risk_score, risk_level);

    let elapsed = start_time.elapsed();
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        stage = "summary",
        item_count = items.len(),
        duration_ms = duration_ms,
        "Preflight summary computation complete"
    );

    PreflightSummaryOutcome {
        summary,
        header,
        reverse_deps_report,
        targets: items.iter().map(|item| item.name.clone()).collect(),
        action,
    }
}

#[cfg(all(test, unix))]
mod tests;
