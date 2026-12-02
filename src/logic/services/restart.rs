//! Post-transaction service restart detection and classification (A.16 wave 1).
//!
//! Read-only: finds running units that a finished run touched, classifies them, and leaves
//! the restart itself to the executor.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::logic::summary::Coverage;

use super::binaries::extract_binaries_from_file_list;
use super::systemd::parse_show_blocks;
use super::units::extract_service_units_from_file_list;

/// What: Why a unit is offered only behind a second confirmation.
///
/// Inputs:
/// - Chosen by [`classify_block`].
///
/// Output:
/// - Rendered as the interruption the restart may cause.
///
/// Details:
/// - `Unknown` covers failed or incomplete classification (treated as critical on purpose).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CriticalReason {
    /// Display managers: restarting may end the graphical session.
    GraphicalSession,
    /// `sshd`: restarting may drop SSH connections.
    RemoteSession,
    /// Network managers and resolvers: restarting may drop the network.
    Network,
    /// D-Bus, logind, polkit, gettys: restarting may end login sessions.
    Session,
    /// Classification failed or was incomplete.
    Unknown,
}

/// What: Why a unit is never offered for restart.
///
/// Inputs:
/// - Chosen by [`classify_block`].
///
/// Output:
/// - Shown as a dimmed, non-selectable row.
///
/// Details:
/// - systemd itself refuses these, or restarting them breaks the running system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExcludedReason {
    /// `CanStart=no` or `CanStop=no`: a restart is a stop followed by a start.
    CannotRestart,
    /// `RefuseManualStart=yes` or `RefuseManualStop=yes`: systemd rejects a manual restart.
    RefusesManualRestart,
    /// `user@*`, `systemd-journald`, `systemd-udevd`.
    CoreSystem,
}

/// What: Restart class of a unit.
///
/// Inputs:
/// - Produced by [`classify_block`].
///
/// Output:
/// - Drives preselection, the second confirmation, and whether a row is selectable.
///
/// Details:
/// - Ordered so `Normal` rows sort before `Critical` and `Excluded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServiceClass {
    /// Safe to restart; preselected unless deferred in preflight.
    Normal,
    /// Offered, never preselected, needs a second confirmation.
    Critical(CriticalReason),
    /// Listed for transparency, never selectable.
    Excluded(ExcludedReason),
}

/// What: One unit offered in the restart dialog.
///
/// Inputs:
/// - Built by [`discover_restart_candidates`].
///
/// Output:
/// - Row of `Modal::ServiceRestart`.
///
/// Details:
/// - `package` is the changed package that caused the match, so heuristic matches are
///   explainable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceCandidate {
    /// Unit name (`foo.service`, or an expanded `foo@bar.service` instance).
    pub unit: String,
    /// Package that shipped the unit or the unit's binary.
    pub package: String,
    /// Restart class.
    pub class: ServiceClass,
    /// Whether the row starts selected.
    pub preselected: bool,
}

/// What: Successful service discovery.
///
/// Inputs:
/// - Built by [`discover_restart_candidates`].
///
/// Output:
/// - Candidates and how complete the package view was.
///
/// Details:
/// - An empty `candidates` list means "no services", unlike a [`DiscoveryError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDiscovery {
    /// Units offered for restart (including excluded rows).
    pub candidates: Vec<ServiceCandidate>,
    /// Whether the run's package set came from the `pacman.log` delta.
    pub coverage: Coverage,
}

impl ServiceDiscovery {
    /// What: Whether any unit can be selected for restart.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `true` when at least one candidate is not excluded.
    ///
    /// Details:
    /// - Drives the `s` footer hint and the "no services" toast.
    #[must_use]
    pub fn has_selectable(&self) -> bool {
        self.candidates
            .iter()
            .any(|c| !matches!(c.class, ServiceClass::Excluded(_)))
    }
}

/// What: Why service discovery could not run.
///
/// Inputs:
/// - Returned by [`discover_restart_candidates`].
///
/// Output:
/// - Rendered as "discovery failed" or the systemd-missing toast, never as "no services".
///
/// Details:
/// - `Failed` carries a short technical reason for the toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// No `systemctl` or no `/run/systemd/system` (Artix, containers).
    SystemdMissing,
    /// A read-only query failed.
    Failed(String),
}

/// What: Read-only system queries used by service discovery.
///
/// Inputs:
/// - Implemented by [`SystemProbe`] and by test fakes.
///
/// Output:
/// - Raw command output or parsed sets.
///
/// Details:
/// - Lets tests run discovery without calling real `systemctl` or `pacman`.
pub trait ServiceProbe {
    /// What: Whether systemd manages this system.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `true` when `systemctl` exists and `/run/systemd/system` is present.
    ///
    /// Details:
    /// - Read-only check.
    fn systemd_available(&self) -> bool;

    /// What: Local file lists for packages.
    ///
    /// Inputs:
    /// - `packages`: Installed package names.
    ///
    /// Output:
    /// - `pacman -Ql` style `<pkg> <path>` lines, or an error description.
    ///
    /// Details:
    /// - Reads the local package database. Lines for packages that are not installed may
    ///   be missing; any other failure is an error, never an empty list.
    ///
    /// # Errors
    /// - When the query fails.
    fn local_file_lists(&self, packages: &[String]) -> Result<String, String>;

    /// What: Units in the `running` sub-state.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Unit names, or an error description.
    ///
    /// Details:
    /// - `systemctl list-units --type=service --state=running`.
    ///
    /// # Errors
    /// - When the query fails.
    fn running_units(&self) -> Result<BTreeSet<String>, String>;

    /// What: `ExecStart*` binaries of units.
    ///
    /// Inputs:
    /// - `units`: Units to inspect.
    ///
    /// Output:
    /// - Unit → binary paths (best effort; may be empty).
    ///
    /// Details:
    /// - Shared with preflight via `fetch_active_service_binaries`.
    fn unit_exec_binaries(&self, units: &BTreeSet<String>) -> BTreeMap<String, Vec<String>>;

    /// What: Classification properties of units.
    ///
    /// Inputs:
    /// - `units`: Units to classify.
    ///
    /// Output:
    /// - Raw `systemctl show -p` output for [`SHOW_PROPERTIES`], or an error.
    ///
    /// Details:
    /// - Units are passed as separate arguments after `--`.
    ///
    /// # Errors
    /// - When the query fails.
    fn show_classification(&self, units: &[String]) -> Result<String, String>;
}

/// Properties read by `systemctl show -p` to classify units.
///
/// systemd has no `CanRestart` property (it silently omits unknown names); a restart is
/// allowed when the unit can start and stop and refuses neither manually.
const SHOW_PROPERTIES: &str = "Id,Names,CanStart,CanStop,RefuseManualStart,RefuseManualStop";

/// What: [`ServiceProbe`] backed by the real `pacman` and `systemctl`.
///
/// Inputs: None.
///
/// Output:
/// - Read-only queries against the running system.
///
/// Details:
/// - Never used in unit tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProbe;

impl ServiceProbe for SystemProbe {
    fn systemd_available(&self) -> bool {
        crate::util::command::binary_available("systemctl")
            && Path::new("/run/systemd/system").is_dir()
    }

    fn local_file_lists(&self, packages: &[String]) -> Result<String, String> {
        super::local_file_lists(packages)
    }

    fn running_units(&self) -> Result<BTreeSet<String>, String> {
        super::systemd::fetch_running_units()
    }

    fn unit_exec_binaries(&self, units: &BTreeSet<String>) -> BTreeMap<String, Vec<String>> {
        super::systemd::fetch_active_service_binaries(units)
    }

    fn show_classification(&self, units: &[String]) -> Result<String, String> {
        let mut args = vec!["show", "-p", SHOW_PROPERTIES, "--"];
        args.extend(units.iter().map(String::as_str));
        super::command::run_command("systemctl", &args, "systemctl show -p <classification>")
    }
}

/// What: Whether a unit name is safe to pass to `systemctl` in a shell command.
///
/// Inputs:
/// - `unit`: Candidate unit name.
///
/// Output:
/// - `true` when it matches `^[A-Za-z0-9:_.\\@-]+\.service$`.
///
/// Details:
/// - Checked again by the restart command builder before quoting.
#[must_use]
pub fn is_valid_service_unit_name(unit: &str) -> bool {
    unit.strip_suffix(".service").is_some_and(|stem| {
        !stem.is_empty()
            && stem.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '\\' | '@' | '-')
            })
    })
}

/// What: Whether a unit's binary and a package's binary are the same program.
///
/// Inputs:
/// - `service_binary`: Path from the unit's `ExecStart`.
/// - `package_binary`: Path or bare name from the package file list.
///
/// Output:
/// - `true` when the file names are equal.
///
/// Details:
/// - Shared by preflight and post-transaction detection. Replaces the old suffix match,
///   which matched a package's `sh` against a unit running `/usr/bin/bash`.
#[must_use]
pub(super) fn binary_matches(service_binary: &str, package_binary: &str) -> bool {
    let service_name = Path::new(service_binary).file_name();
    service_name.is_some() && service_name == Path::new(package_binary).file_name()
}

/// What: Units whose `ExecStart` binaries come from a package.
///
/// Inputs:
/// - `unit_binaries`: Unit → `ExecStart` binaries.
/// - `package_binaries`: Binaries shipped by one package.
///
/// Output:
/// - `(unit, matched package binary)` pairs in unit order.
///
/// Details:
/// - Pure; preflight and post-transaction detection both call it.
#[must_use]
pub(super) fn units_using_binaries<'a>(
    unit_binaries: &'a BTreeMap<String, Vec<String>>,
    package_binaries: &'a [String],
) -> Vec<(&'a str, &'a str)> {
    unit_binaries
        .iter()
        .filter_map(|(unit, service_binaries)| {
            package_binaries
                .iter()
                .find(|pb| service_binaries.iter().any(|sb| binary_matches(sb, pb)))
                .map(|pb| (unit.as_str(), pb.as_str()))
        })
        .collect()
}

/// What: Running instances of a unit file name.
///
/// Inputs:
/// - `unit_file`: `foo.service` or a template `foo@.service`.
/// - `running`: Running unit names.
///
/// Output:
/// - The unit itself when running, or every running `foo@*.service` for a template.
///
/// Details:
/// - Template files are never running themselves; only their instances are.
#[must_use]
pub(super) fn expand_running_instances(unit_file: &str, running: &BTreeSet<String>) -> Vec<String> {
    if let Some(prefix) = unit_file.strip_suffix("@.service") {
        let instance_prefix = format!("{prefix}@");
        return running
            .iter()
            .filter(|u| u.starts_with(&instance_prefix) && u.ends_with(".service"))
            .cloned()
            .collect();
    }
    if running.contains(unit_file) {
        vec![unit_file.to_string()]
    } else {
        Vec::new()
    }
}

/// What: Critical reason for one unit name, if any.
///
/// Inputs:
/// - `name`: A unit name (`Id` or an alias from `Names`).
///
/// Output:
/// - The reason when the name is on the critical list.
///
/// Details:
/// - Table from the plan (A.16 wave 1, Detection step 3).
fn critical_reason_for_name(name: &str) -> Option<CriticalReason> {
    const GRAPHICAL: [&str; 7] = [
        "display-manager.service",
        "gdm.service",
        "sddm.service",
        "lightdm.service",
        "lxdm.service",
        "ly.service",
        "greetd.service",
    ];
    const NETWORK: [&str; 6] = [
        "NetworkManager.service",
        "systemd-networkd.service",
        "systemd-resolved.service",
        "iwd.service",
        "dhcpcd.service",
        "connman.service",
    ];
    const SESSION: [&str; 4] = [
        "dbus.service",
        "dbus-broker.service",
        "systemd-logind.service",
        "polkit.service",
    ];
    if GRAPHICAL.contains(&name) {
        return Some(CriticalReason::GraphicalSession);
    }
    if name == "sshd.service" || name.starts_with("sshd@") {
        return Some(CriticalReason::RemoteSession);
    }
    if NETWORK.contains(&name) || name.starts_with("wpa_supplicant") || name.starts_with("dhcpcd@")
    {
        return Some(CriticalReason::Network);
    }
    if SESSION.contains(&name) || name.starts_with("getty@") {
        return Some(CriticalReason::Session);
    }
    None
}

/// What: Whether a unit name is on the never-restart list.
///
/// Inputs:
/// - `name`: A unit name (`Id` or alias).
///
/// Output:
/// - `true` for `user@*`, `systemd-journald` and `systemd-udevd`.
///
/// Details:
/// - Matches the plan's Excluded list.
fn is_core_system_name(name: &str) -> bool {
    name.starts_with("user@")
        || name == "systemd-journald.service"
        || name == "systemd-udevd.service"
}

/// What: Classify one unit from its `systemctl show` properties.
///
/// Inputs:
/// - `block`: the [`SHOW_PROPERTIES`] of one unit, or `None` when the unit was missing
///   from the output.
///
/// Output:
/// - [`ServiceClass`]; missing data (any of the six properties) is `Critical(Unknown)`.
///
/// Details:
/// - Explicit `CanStart=no` / `CanStop=no` / `RefuseManualStart=yes` /
///   `RefuseManualStop=yes` exclude the unit even when other properties are missing; then
///   all six properties are required before the core-system names and the critical table
///   over `Id` and every alias are applied.
#[must_use]
pub fn classify_block(block: Option<&BTreeMap<String, String>>) -> ServiceClass {
    let Some(block) = block else {
        return ServiceClass::Critical(CriticalReason::Unknown);
    };
    let prop = |key: &str| block.get(key).map(|v| v.trim());
    let (can_start, can_stop) = (prop("CanStart"), prop("CanStop"));
    let (refuse_start, refuse_stop) = (prop("RefuseManualStart"), prop("RefuseManualStop"));
    // An explicit refusal from systemd excludes the unit even when other properties are
    // missing; incomplete data may only make a unit less selectable, never more.
    if can_start == Some("no") || can_stop == Some("no") {
        return ServiceClass::Excluded(ExcludedReason::CannotRestart);
    }
    if refuse_start == Some("yes") || refuse_stop == Some("yes") {
        return ServiceClass::Excluded(ExcludedReason::RefusesManualRestart);
    }
    // `Names` is required too: without the aliases the critical table cannot see that a
    // unit is, for example, `display-manager.service`, so it must not become Normal.
    let (Some(id), Some(aliases)) = (block.get("Id"), block.get("Names")) else {
        return ServiceClass::Critical(CriticalReason::Unknown);
    };
    let allowed =
        [can_start, can_stop] == [Some("yes"); 2] && [refuse_start, refuse_stop] == [Some("no"); 2];
    if !allowed {
        return ServiceClass::Critical(CriticalReason::Unknown);
    }
    let names: Vec<&str> = std::iter::once(id.as_str())
        .chain(aliases.split_whitespace())
        .collect();
    if names.iter().any(|n| is_core_system_name(n)) {
        return ServiceClass::Excluded(ExcludedReason::CoreSystem);
    }
    names
        .iter()
        .filter_map(|n| critical_reason_for_name(n))
        .min()
        .map_or(ServiceClass::Normal, ServiceClass::Critical)
}

/// What: Apply the name-based safety rules to a unit's own name.
///
/// Inputs:
/// - `unit`: The queried unit name.
/// - `queried`: Class from `systemctl show`, or `None` when the query failed or had no
///   block for the unit.
///
/// Output:
/// - The final [`ServiceClass`].
///
/// Details:
/// - The Excluded names (`user@*`, journald, udevd) win over any query result, and a
///   critical name is never Normal or `Unknown`. These rules need no query, so a failed
///   `systemctl show` cannot make an excluded unit selectable.
/// - Without query data and without a name rule the unit is `Critical(Unknown)`.
#[must_use]
pub fn finalize_class(unit: &str, queried: Option<ServiceClass>) -> ServiceClass {
    if is_core_system_name(unit) {
        return ServiceClass::Excluded(ExcludedReason::CoreSystem);
    }
    match (queried, critical_reason_for_name(unit)) {
        (Some(ServiceClass::Excluded(reason)), _) => ServiceClass::Excluded(reason),
        (Some(ServiceClass::Critical(reason)), _) if reason != CriticalReason::Unknown => {
            ServiceClass::Critical(reason)
        }
        (_, Some(reason)) => ServiceClass::Critical(reason),
        (Some(class), None) => class,
        (None, None) => ServiceClass::Critical(CriticalReason::Unknown),
    }
}

/// What: Classify units from batched `systemctl show` output.
///
/// Inputs:
/// - `show_output`: Output of `systemctl show -p <SHOW_PROPERTIES> -- …`.
/// - `units`: Units that were queried.
///
/// Output:
/// - Unit → [`ServiceClass`] for every queried unit.
///
/// Details:
/// - Blocks are matched by `Id`, or by an alias in `Names`; a unit with no block is
///   `Critical(Unknown)`.
#[must_use]
pub fn classify(show_output: &str, units: &[String]) -> BTreeMap<String, ServiceClass> {
    let blocks = parse_show_blocks(show_output);
    units
        .iter()
        .map(|unit| {
            let block = blocks.iter().find(|b| {
                b.get("Id").is_some_and(|id| id == unit)
                    || b.get("Names")
                        .is_some_and(|names| names.split_whitespace().any(|n| n == unit))
            });
            (unit.clone(), classify_block(block))
        })
        .collect()
}

/// What: Map running units to the changed package that caused them.
///
/// Inputs:
/// - `probe`: System queries.
/// - `packages`: Packages present after the run.
/// - `file_lists`: Their local file lists.
/// - `running`: Running units.
///
/// Output:
/// - Unit → package, first match wins (shipped unit files before binary matches).
///
/// Details:
/// - Shipped `.service` files are expanded to running template instances.
fn match_units_to_packages(
    probe: &dyn ServiceProbe,
    packages: &[String],
    file_lists: &str,
    running: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut unit_to_package: BTreeMap<String, String> = BTreeMap::new();
    for package in packages {
        for unit_file in extract_service_units_from_file_list(file_lists, package) {
            for unit in expand_running_instances(&unit_file, running) {
                unit_to_package
                    .entry(unit)
                    .or_insert_with(|| package.clone());
            }
        }
    }
    let unit_binaries = probe.unit_exec_binaries(running);
    for package in packages {
        let package_binaries = extract_binaries_from_file_list(file_lists, package);
        for (unit, binary) in units_using_binaries(&unit_binaries, &package_binaries) {
            if !unit_to_package.contains_key(unit) {
                tracing::debug!(
                    unit,
                    package,
                    binary,
                    "Unit binary belongs to changed package"
                );
                unit_to_package.insert(unit.to_string(), package.clone());
            }
        }
    }
    unit_to_package
}

/// What: Find running units a finished run touched, and classify them.
///
/// Inputs:
/// - `probe`: Read-only system queries.
/// - `packages`: Packages present after the run (removed packages already dropped).
/// - `coverage`: Whether `packages` came from the run's `pacman.log` delta.
/// - `deferred_units`: Units the user deferred in the preflight Services tab.
///
/// Output:
/// - [`ServiceDiscovery`] sorted by class then unit, or a [`DiscoveryError`].
///
/// Details:
/// - Candidates: running units shipped by the packages (templates expanded) plus running
///   units whose `ExecStart` binary the packages ship.
/// - Normal units are preselected unless deferred; Critical and Excluded never are.
/// - Failed classification marks units `Critical(Unknown)` instead of failing; the
///   name-based Excluded and critical rules still apply ([`finalize_class`]).
/// - Invalid unit names are dropped so they never reach a shell command.
///
/// # Errors
/// - [`DiscoveryError::SystemdMissing`] without systemd.
/// - [`DiscoveryError::Failed`] when the file lists or running units cannot be read.
pub fn discover_restart_candidates(
    probe: &dyn ServiceProbe,
    packages: &[String],
    coverage: Coverage,
    deferred_units: &[String],
) -> Result<ServiceDiscovery, DiscoveryError> {
    if !probe.systemd_available() {
        return Err(DiscoveryError::SystemdMissing);
    }
    if packages.is_empty() {
        return Ok(ServiceDiscovery {
            candidates: Vec::new(),
            coverage,
        });
    }
    let file_lists = probe
        .local_file_lists(packages)
        .map_err(DiscoveryError::Failed)?;
    let running = probe.running_units().map_err(DiscoveryError::Failed)?;
    let unit_to_package = match_units_to_packages(probe, packages, &file_lists, &running);
    let units: Vec<String> = unit_to_package
        .keys()
        .filter(|u| is_valid_service_unit_name(u))
        .cloned()
        .collect();
    let classes = if units.is_empty() {
        BTreeMap::new()
    } else {
        match probe.show_classification(&units) {
            Ok(output) => classify(&output, &units),
            Err(err) => {
                tracing::warn!(error = %err, "Service classification failed; treating units as critical");
                BTreeMap::new()
            }
        }
    };
    let mut candidates: Vec<ServiceCandidate> = units
        .into_iter()
        .map(|unit| {
            let class = finalize_class(&unit, classes.get(&unit).copied());
            let preselected = class == ServiceClass::Normal && !deferred_units.contains(&unit);
            let package = unit_to_package.get(&unit).cloned().unwrap_or_default();
            ServiceCandidate {
                unit,
                package,
                class,
                preselected,
            }
        })
        .collect();
    candidates.sort_by(|a, b| a.class.cmp(&b.class).then_with(|| a.unit.cmp(&b.unit)));
    Ok(ServiceDiscovery {
        candidates,
        coverage,
    })
}

/// What: Split units by the output of `systemctl is-active -- <units>`.
///
/// Inputs:
/// - `units`: Units in the order they were queried.
/// - `is_active_output`: One state per line, in the same order.
///
/// Output:
/// - `(still running, no longer running)`.
///
/// Details:
/// - `active` and `reloading` count as running. A unit without an output line is kept:
///   `try-restart` never starts a stopped unit, so keeping it is safe.
#[must_use]
pub fn split_still_active(units: &[String], is_active_output: &str) -> (Vec<String>, Vec<String>) {
    let states: Vec<&str> = is_active_output.lines().map(str::trim).collect();
    units.iter().enumerate().fold(
        (Vec::new(), Vec::new()),
        |(mut kept, mut gone), (i, unit)| {
            match states.get(i) {
                Some(&("active" | "reloading")) | None => kept.push(unit.clone()),
                Some(_) => gone.push(unit.clone()),
            }
            (kept, gone)
        },
    )
}

/// What: Revalidate selected units right before the restart.
///
/// Inputs:
/// - `units`: Units the user selected.
///
/// Output:
/// - `(still running, no longer running)`, or an error when `systemctl` cannot be run.
///
/// Details:
/// - Read-only. `systemctl is-active` exits non-zero when any unit is inactive, so stdout
///   is parsed regardless of the exit status.
///
/// # Errors
/// - When `systemctl` cannot be started.
pub fn revalidate_running(units: &[String]) -> Result<(Vec<String>, Vec<String>), String> {
    if units.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let output = std::process::Command::new("systemctl")
        .arg("is-active")
        .arg("--")
        .args(units)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .output()
        .map_err(|e| {
            format!("systemd not detected ({e}): restart the services manually with systemctl.")
        })?;
    Ok(split_still_active(
        units,
        &String::from_utf8_lossy(&output.stdout),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What: In-memory [`ServiceProbe`] for discovery tests.
    ///
    /// Inputs:
    /// - Canned outputs per query.
    ///
    /// Output:
    /// - Returns them without running commands.
    ///
    /// Details:
    /// - `show` of `None` simulates a failed classification query.
    struct FakeProbe {
        /// Whether systemd is "present".
        systemd: bool,
        /// Canned `pacman -Ql` output.
        file_lists: Option<String>,
        /// Canned running units.
        running: Result<BTreeSet<String>, String>,
        /// Canned `ExecStart` binaries.
        exec: BTreeMap<String, Vec<String>>,
        /// Canned classification output.
        show: Option<String>,
    }

    impl ServiceProbe for FakeProbe {
        fn systemd_available(&self) -> bool {
            self.systemd
        }
        fn local_file_lists(&self, _packages: &[String]) -> Result<String, String> {
            self.file_lists
                .clone()
                .ok_or_else(|| "pacman -Ql failed".to_string())
        }
        fn running_units(&self) -> Result<BTreeSet<String>, String> {
            self.running.clone()
        }
        fn unit_exec_binaries(&self, _units: &BTreeSet<String>) -> BTreeMap<String, Vec<String>> {
            self.exec.clone()
        }
        fn show_classification(&self, _units: &[String]) -> Result<String, String> {
            self.show.clone().ok_or_else(|| "show failed".to_string())
        }
    }

    /// What: Build a `systemctl show` block for one unit.
    ///
    /// Inputs:
    /// - `id`, `names`: Property values; `can_restart` fills `CanStart` and `CanStop`,
    ///   `refuse` fills `RefuseManualStop` (`RefuseManualStart` is `no`).
    ///
    /// Output:
    /// - Block text ending in a blank line.
    ///
    /// Details:
    /// - Mirrors systemd's `Key=Value` output.
    fn show_block(id: &str, names: &str, can_restart: &str, refuse: &str) -> String {
        format!(
            "Id={id}\nNames={names}\nCanStart={can_restart}\nCanStop={can_restart}\n\
             RefuseManualStart=no\nRefuseManualStop={refuse}\n\n"
        )
    }

    /// What: Convert string slices to owned strings.
    ///
    /// Inputs:
    /// - `items`: Slices.
    ///
    /// Output:
    /// - Owned vector.
    ///
    /// Details:
    /// - Test helper.
    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    /// What: The classifier table covers aliases, instances, refusals and unknowns.
    ///
    /// Inputs:
    /// - Show blocks for gdm (alias `display-manager.service`), an `sshd@` instance, a
    ///   `CanStart=no`/`CanStop=no` unit, a normal unit, `user@1000`, and a unit missing from output.
    ///
    /// Output:
    /// - Critical/Excluded/Normal as in the plan; the missing unit is `Critical(Unknown)`.
    ///
    /// Details:
    /// - Pure; no `systemctl`.
    fn classify_table() {
        let output = [
            show_block(
                "gdm.service",
                "gdm.service display-manager.service",
                "yes",
                "no",
            ),
            show_block(
                "sshd@1-10.0.0.1:22.service",
                "sshd@1-10.0.0.1:22.service",
                "yes",
                "no",
            ),
            show_block("oneshot.service", "oneshot.service", "no", "no"),
            show_block("nginx.service", "nginx.service", "yes", "no"),
            show_block("user@1000.service", "user@1000.service", "yes", "no"),
            show_block(
                "dbus-broker.service",
                "dbus-broker.service dbus.service",
                "yes",
                "no",
            ),
            show_block("weird.service", "weird.service", "", "no"),
        ]
        .concat();
        let units = owned(&[
            "gdm.service",
            "sshd@1-10.0.0.1:22.service",
            "oneshot.service",
            "nginx.service",
            "user@1000.service",
            "dbus-broker.service",
            "weird.service",
            "missing.service",
        ]);
        let classes = classify(&output, &units);
        assert_eq!(
            classes["gdm.service"],
            ServiceClass::Critical(CriticalReason::GraphicalSession)
        );
        assert_eq!(
            classes["sshd@1-10.0.0.1:22.service"],
            ServiceClass::Critical(CriticalReason::RemoteSession)
        );
        assert_eq!(
            classes["oneshot.service"],
            ServiceClass::Excluded(ExcludedReason::CannotRestart)
        );
        assert_eq!(classes["nginx.service"], ServiceClass::Normal);
        assert_eq!(
            classes["user@1000.service"],
            ServiceClass::Excluded(ExcludedReason::CoreSystem)
        );
        assert_eq!(
            classes["dbus-broker.service"],
            ServiceClass::Critical(CriticalReason::Session)
        );
        assert_eq!(
            classes["weird.service"],
            ServiceClass::Critical(CriticalReason::Unknown)
        );
        assert_eq!(
            classes["missing.service"],
            ServiceClass::Critical(CriticalReason::Unknown)
        );
    }

    #[test]
    /// What: Unit-name validator accepts systemd names and rejects shell metacharacters.
    ///
    /// Inputs:
    /// - Plain, instance and escaped names; hostile and non-service names.
    ///
    /// Output:
    /// - Only well-formed `.service` names pass.
    ///
    /// Details:
    /// - Pattern `^[A-Za-z0-9:_.\\@-]+\.service$`.
    fn unit_name_validator() {
        for ok in [
            "sshd.service",
            "getty@tty1.service",
            "systemd-fsck@dev-disk-by\\x2duuid-1.service",
            "sshd@1-10.0.0.1:22.service",
        ] {
            assert!(is_valid_service_unit_name(ok), "{ok}");
        }
        for bad in [
            "a.service; rm -rf /",
            "$(id).service",
            "a b.service",
            "foo.socket",
            ".service",
            "x'.service",
        ] {
            assert!(!is_valid_service_unit_name(bad), "{bad}");
        }
    }

    #[test]
    /// What: Template unit files expand to their running instances only.
    ///
    /// Inputs:
    /// - `getty@.service` and `foo.service` against a running set.
    ///
    /// Output:
    /// - Two getty instances; `foo.service` only when running.
    ///
    /// Details:
    /// - `getty-other@` must not match the `getty@` prefix.
    fn template_expansion() {
        let running: BTreeSet<String> = owned(&[
            "getty@tty1.service",
            "getty@tty2.service",
            "getty-other@x.service",
            "foo.service",
        ])
        .into_iter()
        .collect();
        assert_eq!(
            expand_running_instances("getty@.service", &running),
            owned(&["getty@tty1.service", "getty@tty2.service"])
        );
        assert_eq!(
            expand_running_instances("foo.service", &running),
            owned(&["foo.service"])
        );
        assert_eq!(
            expand_running_instances("bar.service", &running),
            Vec::<String>::new()
        );
    }

    #[test]
    /// What: Binary matching compares file names, not suffixes.
    ///
    /// Inputs:
    /// - Service binaries vs. package binaries.
    ///
    /// Output:
    /// - `/usr/bin/sshd` matches `sshd` and `/usr/bin/sshd`; `/usr/bin/bash` does not match `sh`.
    ///
    /// Details:
    /// - Regression for the old `ends_with` rule.
    fn binary_matching() {
        assert!(binary_matches("/usr/bin/sshd", "/usr/bin/sshd"));
        assert!(binary_matches("/usr/bin/sshd", "sshd"));
        assert!(!binary_matches("/usr/bin/bash", "sh"));
        assert!(!binary_matches("/usr/bin/bash", "/usr/bin/sh"));
    }

    #[test]
    /// What: An active custom unit whose binary belongs to a changed package is found.
    ///
    /// Inputs:
    /// - Package `customd` ships `/usr/bin/customd` but no unit; the running unit
    ///   `my-custom.service` runs it. Package `getty-pkg` ships `getty@.service`.
    ///
    /// Output:
    /// - `my-custom.service` (Normal, preselected) caused by `customd`; getty instances are
    ///   Critical and not preselected; a deferred Normal unit is not preselected.
    ///
    /// Details:
    /// - Uses the fake probe; no commands run.
    fn discovers_custom_unit_by_binary() {
        let probe = FakeProbe {
            systemd: true,
            file_lists: Some(
                "customd /usr/bin/customd\nget /usr/lib/systemd/system/getty@.service\nweb /usr/lib/systemd/system/web.service\n"
                    .to_string(),
            ),
            running: Ok(owned(&[
                "my-custom.service",
                "getty@tty1.service",
                "web.service",
                "unrelated.service",
            ])
            .into_iter()
            .collect()),
            exec: [
                ("my-custom.service".to_string(), owned(&["/usr/bin/customd"])),
                ("unrelated.service".to_string(), owned(&["/usr/bin/other"])),
            ]
            .into_iter()
            .collect(),
            show: Some(
                [
                    show_block("my-custom.service", "my-custom.service", "yes", "no"),
                    show_block("getty@tty1.service", "getty@tty1.service", "yes", "no"),
                    show_block("web.service", "web.service", "yes", "no"),
                ]
                .concat(),
            ),
        };
        let discovery = discover_restart_candidates(
            &probe,
            &owned(&["customd", "get", "web"]),
            Coverage::Full,
            &owned(&["web.service"]),
        )
        .expect("discovery");
        let summary: Vec<(&str, &str, ServiceClass, bool)> = discovery
            .candidates
            .iter()
            .map(|c| (c.unit.as_str(), c.package.as_str(), c.class, c.preselected))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("my-custom.service", "customd", ServiceClass::Normal, true),
                ("web.service", "web", ServiceClass::Normal, false),
                (
                    "getty@tty1.service",
                    "get",
                    ServiceClass::Critical(CriticalReason::Session),
                    false
                ),
            ]
        );
        assert_eq!(discovery.coverage, Coverage::Full);
    }

    #[test]
    /// What: Discovery errors are distinct from "no services".
    ///
    /// Inputs:
    /// - No systemd; failing `pacman -Ql`; failing `list-units`; failing classification.
    ///
    /// Output:
    /// - `SystemdMissing`, `Failed` (twice), and all units `Critical(Unknown)` respectively.
    ///
    /// Details:
    /// - A failed classification must never make a unit look safe.
    fn discovery_failures() {
        let mut probe = FakeProbe {
            systemd: false,
            file_lists: Some("pkg /usr/lib/systemd/system/a.service\n".to_string()),
            running: Err("boom".to_string()),
            exec: BTreeMap::new(),
            show: None,
        };
        let pkgs = owned(&["pkg"]);
        assert_eq!(
            discover_restart_candidates(&probe, &pkgs, Coverage::Full, &[]),
            Err(DiscoveryError::SystemdMissing)
        );
        probe.systemd = true;
        let file_lists = probe.file_lists.take();
        assert_eq!(
            discover_restart_candidates(&probe, &pkgs, Coverage::Full, &[]),
            Err(DiscoveryError::Failed("pacman -Ql failed".to_string()))
        );
        probe.file_lists = file_lists;
        assert_eq!(
            discover_restart_candidates(&probe, &pkgs, Coverage::Full, &[]),
            Err(DiscoveryError::Failed("boom".to_string()))
        );
        probe.running = Ok(owned(&["a.service"]).into_iter().collect());
        let discovery =
            discover_restart_candidates(&probe, &pkgs, Coverage::Partial, &[]).expect("discovery");
        assert_eq!(
            discovery.candidates[0].class,
            ServiceClass::Critical(CriticalReason::Unknown)
        );
        assert!(!discovery.candidates[0].preselected);
    }

    #[test]
    /// What: Name-based safety rules apply even when classification data is missing.
    ///
    /// Inputs:
    /// - Running `user@1000.service`, `sshd.service` and `nginx.service`, with the
    ///   `systemctl show` query failing.
    ///
    /// Output:
    /// - `user@1000` is Excluded (not selectable), `sshd` is Critical(RemoteSession),
    ///   `nginx` falls back to Critical(Unknown); none is preselected.
    ///
    /// Details:
    /// - Regression: a failed query used to make every unit `Critical(Unknown)`, so the
    ///   unconditionally excluded `user@*` became selectable.
    fn name_rules_apply_when_query_fails() {
        let probe = FakeProbe {
            systemd: true,
            file_lists: Some(
                "systemd /usr/lib/systemd/system/user@.service\nopenssh /usr/lib/systemd/system/sshd.service\nnginx /usr/lib/systemd/system/nginx.service\n"
                    .to_string(),
            ),
            running: Ok(owned(&["user@1000.service", "sshd.service", "nginx.service"])
                .into_iter()
                .collect()),
            exec: BTreeMap::new(),
            show: None,
        };
        let discovery = discover_restart_candidates(
            &probe,
            &owned(&["systemd", "openssh", "nginx"]),
            Coverage::Full,
            &[],
        )
        .expect("discovery");
        let class_of = |unit: &str| {
            discovery
                .candidates
                .iter()
                .find(|c| c.unit == unit)
                .map(|c| (c.class, c.preselected))
        };
        assert_eq!(
            class_of("user@1000.service"),
            Some((ServiceClass::Excluded(ExcludedReason::CoreSystem), false))
        );
        assert_eq!(
            class_of("sshd.service"),
            Some((ServiceClass::Critical(CriticalReason::RemoteSession), false))
        );
        assert_eq!(
            class_of("nginx.service"),
            Some((ServiceClass::Critical(CriticalReason::Unknown), false))
        );
        assert!(discovery.has_selectable());
    }

    #[test]
    /// What: A block without `Names` is never classified as Normal.
    ///
    /// Inputs:
    /// - `Id=custom-dm.service`, start/stop allowed and not refused, no `Names` line
    ///   (the unit could really be `display-manager.service`).
    ///
    /// Output:
    /// - `Critical(Unknown)`, so it is not preselected by discovery.
    ///
    /// Details:
    /// - Regression: missing aliases skipped the critical table and made the unit Normal.
    fn missing_names_is_critical() {
        let output = "Id=custom-dm.service\nCanStart=yes\nCanStop=yes\nRefuseManualStart=no\n\
                      RefuseManualStop=no\n\n";
        let classes = classify(output, &owned(&["custom-dm.service"]));
        assert_eq!(
            classes["custom-dm.service"],
            ServiceClass::Critical(CriticalReason::Unknown)
        );
    }

    #[test]
    /// What: Explicit exclusion properties still apply when `Names` is missing.
    ///
    /// Inputs:
    /// - `Id=custom.service` without `Names`, once with `CanStart=no` and once with
    ///   `RefuseManualStop=yes`.
    ///
    /// Output:
    /// - `Excluded(CannotRestart)` and `Excluded(RefusesManualRestart)`, never a selectable
    ///   Critical row.
    ///
    /// Details:
    /// - Regression: the completeness check ran before the exclusion checks, so a unit
    ///   systemd refuses to restart or stop became selectable `Critical(Unknown)`.
    fn missing_names_keeps_exclusions() {
        let units = owned(&["custom.service"]);
        let cannot = classify(
            "Id=custom.service\nCanStart=no\nCanStop=yes\nRefuseManualStop=no\n\n",
            &units,
        );
        assert_eq!(
            cannot["custom.service"],
            ServiceClass::Excluded(ExcludedReason::CannotRestart)
        );
        let refuses = classify(
            "Id=custom.service\nCanStart=yes\nCanStop=yes\nRefuseManualStop=yes\n\n",
            &units,
        );
        assert_eq!(
            refuses["custom.service"],
            ServiceClass::Excluded(ExcludedReason::RefusesManualRestart)
        );
        let refuses_only = classify("Id=custom.service\nRefuseManualStop=yes\n\n", &units);
        assert_eq!(
            refuses_only["custom.service"],
            ServiceClass::Excluded(ExcludedReason::RefusesManualRestart)
        );
    }

    #[test]
    /// What: Real `systemctl show` output from systemd 262 classifies as expected.
    ///
    /// Inputs:
    /// - Output captured verbatim in the Arch test VM (systemd 262.2-1-arch) for
    ///   `nginx.service`, `dbus.service` (resolves to `dbus-broker.service`) and
    ///   `user@1000.service`, queried with the probe's property list.
    ///
    /// Output:
    /// - nginx Normal, dbus Critical (via the `dbus.service` alias), `user@1000` Excluded.
    ///
    /// Details:
    /// - Regression: the probe asked for `CanRestart`, which systemd does not have and
    ///   silently omits, so every unit fell back to `Critical(Unknown)` (seen in the VM:
    ///   `nginx.service [critical]`).
    fn real_systemd_output_classifies() {
        let output = "Id=nginx.service\nNames=nginx.service\nCanStart=yes\nCanStop=yes\n\
                      RefuseManualStart=no\nRefuseManualStop=no\n\n\
                      Id=user@1000.service\nNames=user@1000.service\nCanStart=yes\n\
                      CanStop=yes\nRefuseManualStart=no\nRefuseManualStop=no\n\n\
                      Id=dbus-broker.service\nNames=dbus-broker.service dbus.service\n\
                      CanStart=yes\nCanStop=yes\nRefuseManualStart=no\nRefuseManualStop=no\n";
        let units = owned(&["nginx.service", "user@1000.service", "dbus.service"]);
        let classes = classify(output, &units);
        assert_eq!(classes["nginx.service"], ServiceClass::Normal);
        assert!(matches!(classes["dbus.service"], ServiceClass::Critical(_)));
        assert_ne!(
            classes["dbus.service"],
            ServiceClass::Critical(CriticalReason::Unknown)
        );
        assert_eq!(
            classes["user@1000.service"],
            ServiceClass::Excluded(ExcludedReason::CoreSystem)
        );
        for property in SHOW_PROPERTIES.split(',') {
            assert!(
                output.contains(&format!("{property}=")),
                "probe asks for `{property}`, which the real output does not contain"
            );
        }
    }

    #[test]
    /// What: Refusing a manual start, or being unable to start or stop, excludes a unit.
    ///
    /// Inputs:
    /// - Complete blocks with `RefuseManualStart=yes`, `CanStart=no`, `CanStop=no`.
    ///
    /// Output:
    /// - Each is `Excluded`; a restart needs both a stop and a start.
    ///
    /// Details:
    /// - systemd rejects `try-restart` for a unit that refuses manual start or stop.
    fn start_and_stop_refusals_exclude() {
        let units = owned(&["custom.service"]);
        let block = |cs: &str, cp: &str, rs: &str, rp: &str| {
            format!(
                "Id=custom.service\nNames=custom.service\nCanStart={cs}\nCanStop={cp}\n\
                 RefuseManualStart={rs}\nRefuseManualStop={rp}\n"
            )
        };
        assert_eq!(
            classify(&block("yes", "yes", "yes", "no"), &units)["custom.service"],
            ServiceClass::Excluded(ExcludedReason::RefusesManualRestart)
        );
        assert_eq!(
            classify(&block("no", "yes", "no", "no"), &units)["custom.service"],
            ServiceClass::Excluded(ExcludedReason::CannotRestart)
        );
        assert_eq!(
            classify(&block("yes", "no", "no", "no"), &units)["custom.service"],
            ServiceClass::Excluded(ExcludedReason::CannotRestart)
        );
    }

    #[test]
    /// What: Revalidation keeps running units and drops stopped ones.
    ///
    /// Inputs:
    /// - Three units with `active`, `inactive` and no output line.
    ///
    /// Output:
    /// - The first and third are kept; the second is reported as gone.
    ///
    /// Details:
    /// - Missing lines are kept because `try-restart` is safe for stopped units.
    fn split_still_active_by_state() {
        let units = owned(&["a.service", "b.service", "c.service"]);
        assert_eq!(
            split_still_active(&units, "active\ninactive\n"),
            (owned(&["a.service", "c.service"]), owned(&["b.service"]))
        );
    }
}
