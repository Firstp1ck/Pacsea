//! Conflict outcome warnings shown before an install proceeds (B.14).

use crate::state::PackageItem;
use crate::state::modal::{DependencyInfo, DependencyStatus};

/// Reason arch-toolkit gives a row for a package that a target declares in `conflicts=`.
const DECLARED_CONFLICT_REASON_PREFIX: &str = "Conflicts with ";

/// What: Most likely pacman outcome for one conflict found in the preflight.
///
/// Inputs: None (built by [`conflict_outcomes`]).
///
/// Output: The packages involved and what pacman will most likely do.
///
/// Details:
/// - Conflicts never block the install; these outcomes only explain the consequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictOutcome {
    /// A target conflicts with an installed package; pacman asks to remove the installed one.
    ReplacesInstalled {
        /// Target package(s) declaring the conflict, comma separated.
        target: String,
        /// Installed package pacman will offer to remove.
        installed: String,
    },
    /// Two selected targets conflict with each other; pacman cannot install both.
    BetweenTargets {
        /// Target declaring the conflict.
        first: String,
        /// Other selected target named in the conflict.
        second: String,
    },
    /// Any other conflict, such as incompatible version requirements.
    Unresolvable {
        /// Package the conflict row names.
        package: String,
        /// Reason reported by the dependency resolver.
        reason: String,
    },
}

/// What: Classify each conflict row of an install preflight by its most likely outcome.
///
/// Inputs:
/// - `items`: Packages selected for install.
/// - `dependencies`: Dependency rows shown on the Deps tab.
///
/// Output:
/// - One outcome per conflict row, in row order; a conflict between two targets is
///   reported once.
///
/// Details:
/// - A row named after another selected target is a conflict between targets.
/// - A row with the declared-conflict reason names an installed package (arch-toolkit only
///   records declared conflicts against installed packages or other targets).
/// - Everything else is reported with the resolver's own reason.
#[must_use]
pub fn conflict_outcomes(
    items: &[PackageItem],
    dependencies: &[DependencyInfo],
) -> Vec<ConflictOutcome> {
    let mut outcomes = Vec::new();
    for dep in dependencies {
        let DependencyStatus::Conflict { reason } = &dep.status else {
            continue;
        };
        let target = dep.required_by.join(", ");
        let outcome = if items.iter().any(|item| item.name == dep.name) {
            ConflictOutcome::BetweenTargets {
                first: target,
                second: dep.name.clone(),
            }
        } else if reason.starts_with(DECLARED_CONFLICT_REASON_PREFIX) {
            ConflictOutcome::ReplacesInstalled {
                target,
                installed: dep.name.clone(),
            }
        } else {
            ConflictOutcome::Unresolvable {
                package: dep.name.clone(),
                reason: reason.clone(),
            }
        };
        if !outcomes
            .iter()
            .any(|known| same_target_pair(known, &outcome))
        {
            outcomes.push(outcome);
        }
    }
    outcomes
}

/// What: Whether two outcomes describe the same pair of conflicting targets.
///
/// Inputs:
/// - `a`, `b`: Outcomes to compare.
///
/// Output:
/// - `true` for equal outcomes and for `A↔B` reported again as `B↔A`.
///
/// Details:
/// - Each target of a mutual conflict gets its own row, but the user needs one warning.
fn same_target_pair(a: &ConflictOutcome, b: &ConflictOutcome) -> bool {
    match (a, b) {
        (
            ConflictOutcome::BetweenTargets {
                first: a1,
                second: a2,
            },
            ConflictOutcome::BetweenTargets {
                first: b1,
                second: b2,
            },
        ) => (a1 == b1 && a2 == b2) || (a1 == b2 && a2 == b1),
        _ => a == b,
    }
}

/// What: Localized warning lines explaining what each conflict will most likely cause.
///
/// Inputs:
/// - `app`: Application state for translations.
/// - `items`: Packages selected for install.
/// - `dependencies`: Dependency rows shown on the Deps tab.
///
/// Output:
/// - One sentence per conflict outcome; empty when there is no conflict.
///
/// Details:
/// - Example: "jq conflicts with installed jq-git: Pacsea runs pacman without prompts, so
///   the install will most likely fail. Remove jq-git first, then install again."
#[must_use]
pub fn conflict_warnings(
    app: &crate::state::AppState,
    items: &[PackageItem],
    dependencies: &[DependencyInfo],
) -> Vec<String> {
    conflict_outcomes(items, dependencies)
        .iter()
        .map(|outcome| match outcome {
            ConflictOutcome::ReplacesInstalled { target, installed } => crate::i18n::t_fmt(
                app,
                "app.modals.preflight.summary.conflict_replaces_installed",
                &[target, installed, installed],
            ),
            ConflictOutcome::BetweenTargets { first, second } => crate::i18n::t_fmt2(
                app,
                "app.modals.preflight.summary.conflict_between_targets",
                first,
                second,
            ),
            ConflictOutcome::Unresolvable { package, reason } => crate::i18n::t_fmt2(
                app,
                "app.modals.preflight.summary.conflict_unresolvable",
                package,
                reason,
            ),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What: Build an official package item with the given name.
    ///
    /// Inputs:
    /// - `name`: Package name.
    ///
    /// Output:
    /// - `PackageItem` from `extra`.
    ///
    /// Details:
    /// - Only the name matters for conflict classification.
    fn item(name: &str) -> PackageItem {
        PackageItem {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }
    }

    /// What: Build a conflict row.
    ///
    /// Inputs:
    /// - `name`: Package the row names.
    /// - `required_by`: Target declaring the conflict.
    /// - `reason`: Resolver reason.
    ///
    /// Output:
    /// - `DependencyInfo` with `DependencyStatus::Conflict`.
    ///
    /// Details:
    /// - Mirrors arch-toolkit's rows.
    fn conflict(name: &str, required_by: &str, reason: &str) -> DependencyInfo {
        DependencyInfo {
            name: name.to_string(),
            version: String::new(),
            status: DependencyStatus::Conflict {
                reason: reason.to_string(),
            },
            source: crate::state::modal::DependencySource::Local,
            required_by: vec![required_by.to_string()],
            depends_on: Vec::new(),
            is_core: false,
            is_system: false,
        }
    }

    /// What: English warnings name the conflict and what pacman will most likely do.
    ///
    /// Inputs:
    /// - `jq` conflicting with installed `jq-git`; targets `a` and `b` conflicting both ways;
    ///   an incompatible version requirement on `libfoo`; a non-conflict row.
    ///
    /// Output:
    /// - Three warnings with the shipped en-US wording; the mutual conflict appears once.
    ///
    /// Details:
    /// - Expected strings are written out, not computed from the locale keys.
    #[test]
    fn conflict_warnings_explain_likely_pacman_outcome() {
        let mut app = crate::state::AppState::default();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file("en-US", &dir).expect("en-US loads");
        app.translations = translations.clone();
        app.translations_fallback = translations;

        let items = [item("jq"), item("a"), item("b")];
        let mut plain = conflict("oniguruma", "jq", "");
        plain.status = DependencyStatus::ToInstall;
        let deps = [
            conflict("jq-git", "jq", "Conflicts with jq"),
            conflict("b", "a", "Conflicts with a"),
            conflict("a", "b", "Conflicts with b"),
            conflict(
                "libfoo",
                "b",
                "Incompatible version requirements: >=2 (a), <2 (b)",
            ),
            plain,
        ];
        assert_eq!(
            conflict_warnings(&app, &items, &deps),
            vec![
                "jq conflicts with installed jq-git: Pacsea runs pacman without prompts, \
                 so the install will most likely fail. Remove jq-git first, then install again."
                    .to_string(),
                "a and b conflict with each other: pacman cannot install both, so the install \
                 will most likely fail. Remove one of them from the list."
                    .to_string(),
                "libfoo: Incompatible version requirements: >=2 (a), <2 (b). pacman will most \
                 likely refuse the install."
                    .to_string(),
            ]
        );
    }
}
