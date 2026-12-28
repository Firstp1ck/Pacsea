//! Production adapter and runtime bridge for the optional Pi-backed AUR scanner.
//!
//! Construction is inert. Network, Git, `GnuPG`, and Pi are reached only after the explicit
//! scanner/setup gates permit an observation or execution operation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(test)]
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::app::runtime::workers::pi_scan::{
    PiScanBackgroundExecutionAcknowledgement, PiScanBudgetAdjustmentAcknowledgement,
    PiScanCancelMessage, PiScanNoticeProvenance, PiScanNoticeSource, PiScanPolicyAcknowledgement,
    PiScanProgressMessage, PiScanRequestMessage, PiScanResultMessage, PiScanRuntimeAction,
    PiScanRuntimeChannels, PiScanRuntimeNotice, PiScanRuntimeOptions, PiScanSessionRegistration,
    PiScanShutdownAck, PiScanShutdownMessage, PiScanUserPauseMessage,
};
use crate::install::resolve_command_on_path;
use crate::logic::pi_scan::acquisition::{
    AcquisitionError, AcquisitionLimits, AcquisitionOutcome, AcquisitionRequest, AddressResolver,
    AurRpcData, HttpFetcher, HttpRequest, HttpResponse, SignatureRequest, SignatureVerifier,
    acquire_package, acquire_package_with_https_proxy, fetch_commit_invocation,
    init_repository_invocation, mutable_source_identity_changed, resolve_package_base,
};
use crate::logic::pi_scan::identity::{AurRepoUrl, CommitOid, PackageName};
use crate::logic::pi_scan::network::{
    SystemNetworkAdapter, fetch_aur_rpc_package_base, fetch_aur_rpc_package_bases_with_timeout,
};
use crate::logic::pi_scan::observer::{
    ExplicitHttpsProxyGitRunner, GitCommandRunner, GitInvocation, GitOutput, ObservationCycle,
    ObserverError, SystemGitRunner, head_query_invocation, observe_package_base, parse_head_oid,
};
#[cfg(test)]
use crate::logic::pi_scan::pricing::{pricing_from_pi_model_cost, reserve_worst_case_microusd};
use crate::logic::pi_scan::result::Coverage;
#[cfg(test)]
use crate::logic::pi_scan::result::UsageAccounting;
use crate::logic::pi_scan::result_store::{
    StoredResultBatch, StoredResultSummary, cleanup_expired_results, load_all_results, load_result,
    plan_retention,
};
use crate::logic::pi_scan::signature::IsolatedSignatureVerifier;
use crate::logic::pi_scan::source::{AcquisitionStatus, SignatureStatus};
use crate::pi_agent::scan_engine::{
    ExecutionError, ProductionScanRequest, ScanExecutionInput, execute_scan,
};
use crate::pi_agent::session::ModelChoice;
use crate::pi_agent::setup_probe::{
    PiSetupProbeRequest, PiSetupProbeSnapshot, SETUP_PROBE_MAXIMUM_PRICING_AGE,
    SETUP_PROBE_RESERVATION_TOKENS, probe_pi_setup,
};
use crate::pi_scan_orchestrator::{
    DiscoveredPackage, DryRunAcquisitionReceipt, ExecutionFailure, ExecutionReceipt,
    FrozenScanIdentity, ObservationCommit, ObservationPackage, OrchestrationAdapter,
    OrchestrationConfig, OrchestrationError, PiScanExecutionPhaseReporter, PiScanOrchestrator,
    PiScanSequentialRunner, PiScanSetupConsentState, PiScanUnattendedAuthorization, SetupSnapshot,
    UpdateCandidate,
};
use crate::state::PiScanExecutionPhase;
use crate::state::pi_scan::{
    PiScanActualUsage, PiScanBudgetLimits, PiScanPriority, PiScanReservation, PiScanTerminalRecord,
    PiScanTerminalStatus,
};

/// Monotonic suffix preventing same-process observation workspace collisions.
static OBSERVATION_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// What: Immutable production seams and user-confirmed route policy.
///
/// Inputs:
/// - Resolved executable paths, private workspace, exact model order, deadlines, and reservation.
///
/// Output:
/// - Construction data for [`ProductionOrchestrationAdapter`].
///
/// Details:
/// - All paths must be absolute. The primary route must be first in `models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductionAdapterConfig {
    /// Resolved absolute Pi executable.
    pub pi_executable: PathBuf,
    /// Resolved absolute Git executable.
    pub git_executable: PathBuf,
    /// Private parent for ephemeral observation/acquisition/Pi workspaces.
    pub workspace_parent: PathBuf,
    /// Exact confirmed primary and fallback model order.
    pub models: Vec<ModelChoice>,
    /// Explicit Pi thinking level applied to every model attempt.
    pub thinking: String,
    /// Per-model-attempt deadline.
    pub model_attempt_timeout: Duration,
    /// Whole logical-scan deadline.
    pub logical_timeout: Duration,
    /// Per-observation Git query deadline.
    pub head_query_timeout: Duration,
    /// Whole observation-cycle deadline.
    pub observation_deadline: Duration,
    /// Conservative reservation supplied by the setup disclosure. Its per-scan token limit
    /// is the user setting and survives every setup re-probe.
    pub reservation: PiScanReservation,
    /// Explicit credential-free HTTPS proxy, or direct-only when absent.
    pub https_proxy: Option<String>,
}

/// What: Validated runtime settings needed to construct the production service lazily.
///
/// Inputs:
/// - Parsed scanner settings after bounds validation.
///
/// Output:
/// - Optional production payload carried by the default-off runtime options.
///
/// Details:
/// - Executables are resolved only when the enabled service is spawned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductionRuntimeSettings {
    /// Configured Pi executable name or absolute path.
    pub binary: String,
    /// Exact confirmed primary and fallback route order.
    pub models: Vec<ModelChoice>,
    /// Explicit unattended paid-execution gate.
    pub background_execution: bool,
    /// Explicit Pi thinking level applied to every model attempt.
    pub thinking: String,
    /// Observation interval in seconds.
    pub observation_interval_seconds: u64,
    /// Per-model-attempt deadline.
    pub model_attempt_timeout: Duration,
    /// Whole logical-scan deadline.
    pub logical_timeout: Duration,
    /// Per-head-query deadline.
    pub head_query_timeout: Duration,
    /// Whole observation-cycle deadline.
    pub observation_deadline: Duration,
    /// Retention window for superseded validated results.
    pub result_retention_days: u32,
    /// Conservative worst-case reservation.
    pub reservation: PiScanReservation,
    /// Authoritative rolling unattended limits.
    pub budget_limits: PiScanBudgetLimits,
    /// Explicit credential-free HTTPS proxy text, empty for direct-only.
    pub https_proxy: String,
}

/// What: Resolve production executables without invoking them.
///
/// Inputs:
/// - `binary`: Configured Pi executable name or absolute path.
/// - `workspace_parent`: Private config-relative scanner root.
/// - `models`: Exact primary/fallback route order.
/// - Deadlines and reservation from validated settings.
///
/// Output:
/// - Validated production adapter configuration.
///
/// Details:
/// - Missing Pi is an optional-feature error; Pacsea itself remains usable.
///
/// # Errors
/// - Returns actionable missing-tool or invalid-path guidance.
#[allow(clippy::too_many_arguments)]
pub fn resolve_production_adapter_config(
    binary: &str,
    workspace_parent: PathBuf,
    models: Vec<ModelChoice>,
    thinking: &str,
    model_attempt_timeout: Duration,
    logical_timeout: Duration,
    head_query_timeout: Duration,
    observation_deadline: Duration,
    reservation: PiScanReservation,
    https_proxy: &str,
    dry_run: bool,
) -> Result<ProductionAdapterConfig, String> {
    let pi_executable = if dry_run {
        workspace_parent.join("pi-not-launched-in-dry-run")
    } else {
        resolve_configured_executable(binary).ok_or_else(|| {
            format!("Pi executable {binary:?} was not found; install Pi or disable pi_scan_enabled")
        })?
    };
    let git_executable = resolve_command_on_path("git").ok_or_else(|| {
        "Git was not found; install git before enabling the optional Pi scanner".to_string()
    })?;
    if models.is_empty() {
        return Err("select an exact Pi provider/model before enabling the scanner".to_string());
    }
    let https_proxy = if https_proxy.trim().is_empty() {
        None
    } else {
        SystemNetworkAdapter::with_https_proxy(https_proxy)
            .map_err(|error| format!("invalid explicit Pi scan HTTPS proxy: {error}"))?;
        Some(https_proxy.trim().to_string())
    };
    Ok(ProductionAdapterConfig {
        pi_executable,
        git_executable,
        workspace_parent,
        models,
        thinking: thinking.to_string(),
        model_attempt_timeout,
        logical_timeout,
        head_query_timeout,
        observation_deadline,
        reservation,
        https_proxy,
    })
}

/// Resolve a configured absolute path or executable name through the existing PATH policy.
fn resolve_configured_executable(binary: &str) -> Option<PathBuf> {
    let candidate = PathBuf::from(binary.trim());
    if candidate.is_absolute() && candidate.is_file() {
        Some(candidate)
    } else if candidate.components().count() == 1 {
        resolve_command_on_path(binary.trim())
    } else {
        None
    }
}

/// What: Concrete official-AUR/acquisition/Pi adapter used by the central orchestrator.
///
/// Inputs:
/// - Constructed from [`ProductionAdapterConfig`].
///
/// Output:
/// - [`OrchestrationAdapter`] implementation with no shell or ambient credential use.
///
/// Details:
/// - A fresh bounded observation cycle starts whenever installed packages are enumerated.
#[derive(Debug)]
pub struct ProductionOrchestrationAdapter {
    /// Immutable production configuration.
    config: ProductionAdapterConfig,
    /// Direct-argv bounded Git runner.
    git: SystemGitRunner,
    /// AUR RPC facts cached only for the active process.
    rpc_by_base: BTreeMap<String, AurRpcData>,
    /// Typed current/candidate versions keyed by installed package name.
    update_candidates: BTreeMap<String, UpdateCandidate>,
    /// Shared cap and whole-cycle deadline across sequential package observation.
    observation_cycle: ObservationCycle,
    /// Verified Pi version cached after the no-model setup probe.
    pi_version: Option<String>,
    /// Exact configured-route pricing cached after the setup probe, used to charge actual
    /// cost for scans without a per-scan limit.
    route_pricing: Vec<(String, String, crate::logic::pi_scan::pricing::RoutePricing)>,
}

impl ProductionOrchestrationAdapter {
    /// What: Construct an inert production adapter.
    ///
    /// Inputs:
    /// - `config`: Resolved executable/model/deadline policy.
    ///
    /// Output:
    /// - Adapter that performs no external operation until a trait method is invoked.
    ///
    /// Details:
    /// - Setup, observation, acquisition, and model execution remain separate calls.
    #[must_use]
    pub fn new(config: ProductionAdapterConfig) -> Self {
        let observation_cycle = ObservationCycle::new(config.head_query_timeout);
        Self {
            config,
            git: SystemGitRunner::new(),
            rpc_by_base: BTreeMap::new(),
            update_candidates: BTreeMap::new(),
            observation_cycle,
            pi_version: None,
            route_pricing: Vec::new(),
        }
    }

    /// Build the direct-only or explicitly proxied adapter from validated network policy.
    fn network(&self) -> Result<SystemNetworkAdapter, String> {
        let adapter = self.config.https_proxy.as_deref().map_or_else(
            || Ok(SystemNetworkAdapter::new()),
            |proxy| {
                SystemNetworkAdapter::with_https_proxy(proxy).map_err(|error| error.to_string())
            },
        )?;
        Ok(adapter.with_ip_preference(crate::util::network::configured_ip_preference()))
    }

    /// Run one production Git invocation through direct-only or explicit proxy policy.
    fn run_git(
        &mut self,
        invocation: &GitInvocation,
    ) -> Result<
        crate::logic::pi_scan::observer::GitOutput,
        crate::logic::pi_scan::observer::ObserverError,
    > {
        if let Some(proxy) = self.config.https_proxy.as_deref() {
            ExplicitHttpsProxyGitRunner::new(&mut self.git, proxy).run(invocation)
        } else {
            self.git.run(invocation)
        }
    }

    /// Require one production Git invocation to exit successfully.
    fn run_git_success(
        &mut self,
        invocation: &GitInvocation,
        operation: &str,
    ) -> Result<(), String> {
        if let Some(proxy) = self.config.https_proxy.as_deref() {
            let mut runner = ExplicitHttpsProxyGitRunner::new(&mut self.git, proxy);
            run_git_success(&mut runner, invocation, operation)
        } else {
            run_git_success(&mut self.git, invocation, operation)
        }
    }
}

/// Exact no-model record retained from Pi's available-model response.
#[cfg(test)]
#[derive(Debug, Clone)]
struct ProbedModel {
    /// Exact provider identifier.
    provider: String,
    /// Exact model identifier.
    model: String,
    /// Exact Pi-reported cost object, when present.
    cost: Option<Value>,
}

/// Derive an exact worst-case reservation from Pi-reported route prices and user caps.
#[cfg(test)]
fn reservation_from_probed_models(
    available: &[ProbedModel],
    choices: &[ModelChoice],
    cap: PiScanReservation,
) -> Result<PiScanReservation, String> {
    if cap.tokens == 0 {
        return Err(
            "Pi scan token cap is zero; set a positive cap before enabling model execution"
                .to_string(),
        );
    }
    let usage = UsageAccounting {
        rpc_bytes: 0,
        reported_tokens: Some(cap.tokens),
    };
    let mut worst_cost = 0u64;
    for choice in choices {
        let model = available
            .iter()
            .find(|model| model.provider == choice.provider && model.model == choice.model)
            .ok_or_else(|| {
                format!(
                    "configured Pi route {}/{} is not advertised",
                    choice.provider, choice.model
                )
            })?;
        let cost = model.cost.as_ref().ok_or_else(|| {
            format!(
                "Pi route {}/{} reported no exact pricing; choose a priced route",
                choice.provider, choice.model
            )
        })?;
        let pricing = pricing_from_pi_model_cost(&choice.provider, &choice.model, cost, &[])
            .map_err(|error| error.to_string())?;
        worst_cost = worst_cost.max(reserve_worst_case_microusd(&pricing, usage));
    }
    if worst_cost > cap.cost_microusd {
        return Err(format!(
            "worst-case Pi scan reservation is {worst_cost} micro-USD, above the configured {} micro-USD cap",
            cap.cost_microusd
        ));
    }
    Ok(PiScanReservation {
        tokens: cap.tokens,
        cost_microusd: worst_cost,
        per_scan_unlimited: false,
    })
}

/// Create one private observation root and bare repository path.
fn create_observation_workspace(parent: &Path) -> Result<(PathBuf, PathBuf), String> {
    fs::create_dir_all(parent)
        .map_err(|error| format!("could not create observation parent: {error}"))?;
    let suffix = OBSERVATION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let root = parent.join(format!("observe-{}-{suffix}", std::process::id()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|error| format!("could not create private observation workspace: {error}"))?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&root)
        .map_err(|error| format!("could not create private observation workspace: {error}"))?;
    let repository = root.join("repo");
    fs::create_dir(&repository)
        .map_err(|error| format!("could not create private observation repository: {error}"))?;
    Ok((root, repository))
}

/// Require one direct-argv Git invocation to exit successfully.
fn run_git_success(
    runner: &mut dyn GitCommandRunner,
    invocation: &GitInvocation,
    operation: &str,
) -> Result<(), String> {
    let output = runner.run(invocation).map_err(|error| error.to_string())?;
    if output.success {
        Ok(())
    } else {
        Err(format!(
            "isolated Git {operation} exited unsuccessfully; retry observation"
        ))
    }
}

/// What: Find selected package names absent from the installed foreign-package inventory.
///
/// Inputs:
/// - `selected`: Exact package names selected in the Targets view.
/// - `foreign`: Read-only `pacman -Qm` rows.
///
/// Output:
/// - Sorted selected names that are outside the scanner's installed-package scope.
///
/// Details:
/// - This prevents an uninstalled search result from silently becoming a broad system scan.
fn missing_selected_foreign_packages(
    selected: &BTreeSet<String>,
    foreign: &[(String, String)],
) -> Vec<String> {
    selected
        .iter()
        .filter(|name| {
            !foreign
                .iter()
                .any(|(foreign_name, _)| foreign_name == *name)
        })
        .cloned()
        .collect()
}

/// What: Resolve all or selected foreign packages into exact official AUR package bases.
///
/// Inputs:
/// - `adapter`: Production adapter owning bounded network/cache state.
/// - `selected`: Optional exact installed package-name filter.
///
/// Output:
/// - Deduplication-ready AUR package records; non-AUR foreign packages are omitted.
///
/// Details:
/// - Filtering happens before network access so a selected foreground scan cannot be blocked by
///   an unrelated foreign package. Actual transport/schema failures remain fatal.
fn enumerate_foreign_filtered(
    adapter: &mut ProductionOrchestrationAdapter,
    selected: Option<&BTreeSet<String>>,
) -> Result<Vec<DiscoveredPackage>, String> {
    adapter.observation_cycle = ObservationCycle::with_deadline(
        adapter.config.head_query_timeout,
        adapter.config.observation_deadline,
    );
    adapter.rpc_by_base.clear();
    let foreign = crate::logic::repos::list_foreign_packages()?;
    if let Some(package_names) = selected {
        let missing = missing_selected_foreign_packages(package_names, &foreign);
        if !missing.is_empty() {
            return Err(format!(
                "selected Pi Scan target(s) are not installed foreign packages: {}. Pi Scan currently supports installed AUR packages and update candidates; install the package or choose an installed AUR target",
                missing.join(", ")
            ));
        }
    }
    let packages: Vec<(PackageName, String)> = foreign
        .into_iter()
        .filter(|(name, _)| selected.is_none_or(|package_names| package_names.contains(name)))
        .map(|(name, version)| {
            PackageName::new(name)
                .map(|package_name| (package_name, version))
                .map_err(|error| error.to_string())
        })
        .collect::<Result<_, _>>()?;
    let package_names: Vec<&str> = packages
        .iter()
        .map(|(package_name, _)| package_name.as_str())
        .collect();
    let timeout = adapter
        .observation_cycle
        .remaining_deadline()
        .map_err(|error| error.to_string())?;
    let rpc = if package_names.is_empty() {
        AurRpcData::default()
    } else {
        let mut network = adapter.network()?;
        fetch_aur_rpc_package_bases_with_timeout(&mut network, &package_names, timeout)
            .map_err(|error| error.to_string())?
    };
    let mut grouped: BTreeMap<String, DiscoveredPackage> = BTreeMap::new();
    for (package_name, version) in packages {
        let name = package_name.as_str().to_string();
        if !rpc.package_bases.contains_key(&name) {
            continue;
        }
        let package_base =
            resolve_package_base(&package_name, &rpc).map_err(|error| error.to_string())?;
        let package_base_name = package_base.as_str().to_string();
        adapter
            .rpc_by_base
            .entry(package_base_name.clone())
            .or_default()
            .package_bases
            .insert(name.clone(), package_base_name.clone());
        let entry = grouped.entry(package_base_name).or_insert_with(|| {
            let candidate = adapter.update_candidates.get(&name);
            DiscoveredPackage {
                package_base: package_base.clone(),
                installed_names: Vec::new(),
                installed_version: candidate
                    .map_or_else(|| version.clone(), |item| item.current_version.clone()),
                candidate_version: candidate.map(|item| item.candidate_version.clone()),
            }
        });
        if !entry.installed_names.contains(&name) {
            if entry.candidate_version.is_none() {
                entry.candidate_version = adapter
                    .update_candidates
                    .get(&name)
                    .map(|candidate| candidate.candidate_version.clone());
            }
            entry.installed_names.push(name);
            entry.installed_names.sort();
        }
    }
    Ok(grouped.into_values().collect())
}

/// What: Charge the conservative cost of every model attempt in one logical scan.
///
/// Inputs:
/// - `route_pricing`: Exact pricing for every advertised route from the setup probe.
/// - `attempts`: Attempt records with per-attempt usage.
///
/// Output:
/// - Saturating sum of worst-rate cost per attempt in micro-USD.
///
/// Details:
/// - Used only for scans without a per-scan limit, whose reservation has no cost to charge.
/// - An attempt on a route with no recorded pricing charges `u64::MAX`. Setup refuses unpriced
///   routes, so that path means state drift, and over-charging pauses the rolling cost budget
///   instead of silently under-charging it.
fn attempts_cost_microusd(
    route_pricing: &[(String, String, crate::logic::pi_scan::pricing::RoutePricing)],
    attempts: &[crate::logic::pi_scan::result::ModelAttemptRecord],
) -> u64 {
    attempts.iter().fold(0u64, |total, attempt| {
        let cost = route_pricing
            .iter()
            .find(|(provider, model, _)| *provider == attempt.provider && *model == attempt.model)
            .map_or(u64::MAX, |(_, _, pricing)| {
                crate::logic::pi_scan::pricing::reserve_worst_case_microusd(pricing, attempt.usage)
            });
        total.saturating_add(cost)
    })
}

/// What: Project one fresh setup probe onto the configured ordered routes.
///
/// Inputs:
/// - `probe`: Fresh no-model Pi setup probe.
/// - `models`: Configured primary route followed by its ordered fallbacks.
/// - `max_tokens_per_scan`: User per-scan token limit; zero means Unlimited.
///
/// Output:
/// - The verified setup identity that startup compares against persisted consent.
///
/// Details:
/// - Every configured route must be advertised; the first one is the primary.
/// - The reservation follows the per-scan token limit; see
///   [`PiSetupProbeSnapshot::scan_reservation`].
/// - The pricing binding covers only the configured routes, matching what setup persisted, so
///   a Pi price refresh on an unused route does not reset consent.
fn production_setup_snapshot(
    probe: &PiSetupProbeSnapshot,
    models: &[ModelChoice],
    max_tokens_per_scan: u64,
) -> Result<SetupSnapshot, String> {
    let primary = models
        .first()
        .ok_or_else(|| "no primary Pi model was configured".to_string())?;
    let reservation = probe
        .scan_reservation(models, max_tokens_per_scan)
        .map_err(|error| error.to_string())?;
    Ok(SetupSnapshot {
        pi_version: probe.pi_version.to_string(),
        available_models: probe
            .routes
            .iter()
            .map(|route| (route.provider.clone(), route.model.clone()))
            .collect(),
        selected_provider: primary.provider.clone(),
        selected_model: primary.model.clone(),
        reservation,
        route_reservations: probe
            .routes
            .iter()
            .map(|route| {
                (
                    route.provider.clone(),
                    route.model.clone(),
                    route.reservation,
                )
            })
            .collect(),
        pricing_binding: probe
            .configured_pricing_binding(models)
            .map_err(|error| error.to_string())?,
        legacy_pricing_bindings: probe
            .legacy_configured_pricing_bindings(models)
            .map_err(|error| error.to_string())?,
        pricing_observed_at_unix_seconds: probe.pricing_observed_at_unix_seconds,
        maximum_pricing_age_seconds: probe.maximum_pricing_age.as_secs(),
        pricing_summary: probe
            .routes
            .iter()
            .map(|route| {
                format!(
                    "{}/{} · input={} output={} micro-USD/million · {}",
                    route.provider,
                    route.model,
                    route.pricing.rates.input_microusd_per_million,
                    route.pricing.rates.output_microusd_per_million,
                    route.pricing_provenance
                )
            })
            .collect(),
    })
}

impl OrchestrationAdapter for ProductionOrchestrationAdapter {
    fn probe_setup(&mut self) -> Result<SetupSnapshot, String> {
        let probe = probe_pi_setup(&PiSetupProbeRequest {
            binary: self.config.pi_executable.to_string_lossy().into_owned(),
            workspace_parent: self.config.workspace_parent.join("setup-probe"),
            reservation_tokens: SETUP_PROBE_RESERVATION_TOKENS,
            now_unix_seconds: unix_now(),
            maximum_pricing_age: SETUP_PROBE_MAXIMUM_PRICING_AGE,
        })
        .map_err(|error| error.to_string())?;
        let max_tokens_per_scan = self.config.reservation.per_scan_token_limit().unwrap_or(0);
        let snapshot = production_setup_snapshot(&probe, &self.config.models, max_tokens_per_scan)?;
        self.config.reservation = snapshot.reservation;
        self.pi_version = Some(snapshot.pi_version.clone());
        self.route_pricing = probe
            .routes
            .iter()
            .map(|route| {
                (
                    route.provider.clone(),
                    route.model.clone(),
                    route.pricing.clone(),
                )
            })
            .collect();
        Ok(snapshot)
    }

    fn dry_run_setup(&mut self) -> Result<SetupSnapshot, String> {
        let primary = self.config.models.first().ok_or_else(|| {
            "select an exact provider/model before running acquisition preview".to_string()
        })?;
        Ok(SetupSnapshot {
            pi_version: "dry-run-pi-not-launched".to_string(),
            available_models: self
                .config
                .models
                .iter()
                .map(|model| (model.provider.clone(), model.model.clone()))
                .collect(),
            selected_provider: primary.provider.clone(),
            selected_model: primary.model.clone(),
            reservation: self.config.reservation,
            route_reservations: self
                .config
                .models
                .iter()
                .map(|model| {
                    (
                        model.provider.clone(),
                        model.model.clone(),
                        self.config.reservation,
                    )
                })
                .collect(),
            pricing_binding: "dry-run-no-pricing".to_string(),
            legacy_pricing_bindings: Vec::new(),
            pricing_observed_at_unix_seconds: 0,
            maximum_pricing_age_seconds: 0,
            pricing_summary: vec!["dry-run: pricing was not probed".to_string()],
        })
    }

    fn set_update_candidates(&mut self, candidates: Vec<UpdateCandidate>) {
        self.update_candidates = candidates
            .into_iter()
            .map(|candidate| (candidate.package_name.clone(), candidate))
            .collect();
    }

    fn enumerate_foreign(&mut self) -> Result<Vec<DiscoveredPackage>, String> {
        enumerate_foreign_filtered(self, None)
    }

    fn enumerate_selected(
        &mut self,
        package_names: &BTreeSet<String>,
    ) -> Result<Vec<DiscoveredPackage>, String> {
        enumerate_foreign_filtered(self, Some(package_names))
    }

    fn observe_package(
        &mut self,
        package: &DiscoveredPackage,
        cursor: Option<&CommitOid>,
    ) -> Result<ObservationPackage, String> {
        let (root, repository) = create_observation_workspace(&self.config.workspace_parent)?;
        let observed = self.observe_in_workspace(package, cursor, &repository);
        if let Err(error) = fs::remove_dir_all(&root)
            && observed.is_ok()
        {
            return Err(format!(
                "could not remove private observation workspace: {error}"
            ));
        }
        observed
    }

    fn execute(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
    ) -> Result<ExecutionReceipt, ExecutionFailure> {
        let discard = |_: crate::state::PiScanExecutionProgress| {};
        let progress = PiScanExecutionPhaseReporter::new(0, &discard);
        self.execute_with_progress(target, cancelled, &progress)
    }

    fn execute_with_progress(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
        progress: &PiScanExecutionPhaseReporter<'_>,
    ) -> Result<ExecutionReceipt, ExecutionFailure> {
        if cancelled.load(Ordering::SeqCst) {
            return Err(ExecutionFailure::Cancelled);
        }
        self.execute_frozen(target, cancelled, progress)
    }

    fn revalidate_service(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        self.probe_setup()?;
        // The caller reports a set flag as cancellation, so this error never pauses anything.
        if cancelled.load(Ordering::SeqCst) {
            return Err(CANCELLED_SEAM_REASON.to_string());
        }
        let receipt = self.dry_run_acquisition(target, cancelled)?;
        if receipt.status == "failed" {
            Err(
                "service revalidation repeated a failed immutable acquisition; the scanner remains paused"
                    .to_string(),
            )
        } else {
            Ok(())
        }
    }

    fn dry_run_acquisition(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
    ) -> Result<DryRunAcquisitionReceipt, String> {
        let package_name =
            PackageName::new(target.package_name.clone()).map_err(|error| error.to_string())?;
        let rpc = if let Some(rpc) = self.rpc_by_base.get(target.package_base.as_str()) {
            rpc.clone()
        } else {
            // The RPC helper needs the concrete adapter, so the flag is checked around this one
            // bounded request instead of wrapping it.
            if cancelled.load(Ordering::SeqCst) {
                return Err(CANCELLED_SEAM_REASON.to_string());
            }
            let mut network = self.network()?;
            fetch_aur_rpc_package_base(&mut network, package_name.as_str())
                .map_err(|error| error.to_string())?
        };
        let mut http = self.network()?;
        let mut resolver = http.clone();
        let mut verifier = IsolatedSignatureVerifier::production_with_network(
            self.config.workspace_parent.clone(),
            http.clone(),
        );
        dry_run_acquire(
            target,
            package_name,
            rpc,
            &self.config,
            AcquisitionSeams {
                http: &mut http,
                resolver: &mut resolver,
                git: &mut self.git,
                verifier: &mut verifier,
            },
            cancelled,
        )
    }

    fn recheck_mutable_sources(
        &mut self,
        sources: &[crate::logic::pi_scan::acquisition::MutableSourceIdentity],
    ) -> Result<bool, String> {
        for identity in sources {
            let mut resolver = self.network()?;
            if mutable_source_identity_changed(
                identity,
                &self.config.git_executable,
                &mut resolver,
                &mut self.git,
                self.config.https_proxy.as_deref(),
                self.config.head_query_timeout,
            )
            .map_err(|error| error.to_string())?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn recheck_continuation(
        &mut self,
        package_base: &crate::logic::pi_scan::identity::PackageBase,
        observed_head_oid: &CommitOid,
    ) -> Result<bool, String> {
        let repo_url = AurRepoUrl::for_package_base(package_base);
        let invocation = head_query_invocation(
            self.config.git_executable.as_os_str(),
            &repo_url,
            self.config.head_query_timeout,
        );
        let output = self
            .run_git(&invocation)
            .map_err(|error| error.to_string())?;
        let current = parse_head_oid(&output).map_err(|error| error.to_string())?;
        Ok(&current != observed_head_oid)
    }
}

impl ProductionOrchestrationAdapter {
    /// Observe one package after preparing an ephemeral bare repository with exact HEAD history.
    fn observe_in_workspace(
        &mut self,
        package: &DiscoveredPackage,
        cursor: Option<&CommitOid>,
        repository: &Path,
    ) -> Result<ObservationPackage, String> {
        let executable = self.config.git_executable.as_os_str().to_os_string();
        let repo_url = AurRepoUrl::for_package_base(&package.package_base);
        let head_invocation = self
            .observation_cycle
            .bounded_invocation(head_query_invocation(
                executable.as_os_str(),
                &repo_url,
                self.config.head_query_timeout,
            ))
            .map_err(|error| error.to_string())?;
        let head_output = self
            .run_git(&head_invocation)
            .map_err(|error| error.to_string())?;
        let head = parse_head_oid(&head_output).map_err(|error| error.to_string())?;
        let init_invocation = self
            .observation_cycle
            .bounded_invocation(init_repository_invocation(
                executable.as_os_str(),
                repository.as_os_str(),
                self.config.head_query_timeout,
            ))
            .map_err(|error| error.to_string())?;
        self.run_git_success(&init_invocation, "init")?;
        let fetch_invocation = self
            .observation_cycle
            .bounded_invocation(fetch_commit_invocation(
                executable.as_os_str(),
                repository.as_os_str(),
                &repo_url,
                &head,
                self.config.head_query_timeout,
            ))
            .map_err(|error| error.to_string())?;
        self.run_git_success(&fetch_invocation, "fetch")?;
        let observation = if let Some(proxy) = self.config.https_proxy.as_deref() {
            let mut runner = ExplicitHttpsProxyGitRunner::new(&mut self.git, proxy);
            observe_package_base(
                &mut runner,
                executable.as_os_str(),
                repository.as_os_str(),
                &package.package_base,
                cursor,
                &mut self.observation_cycle,
            )
        } else {
            observe_package_base(
                &mut self.git,
                executable.as_os_str(),
                repository.as_os_str(),
                &package.package_base,
                cursor,
                &mut self.observation_cycle,
            )
        }
        .map_err(|error| error.to_string())?;
        Ok(ObservationPackage {
            package_base: observation.package_base,
            head_oid: observation.head_oid,
            commits: observation
                .commits
                .into_iter()
                .map(|commit| ObservationCommit {
                    oid: commit.oid,
                    relevance: commit.relevance,
                })
                .collect(),
            truncated: observation.truncated,
            paused_for_rebaseline: observation.paused_for_rebaseline,
        })
    }

    /// What: Perform one bounded immutable acquisition attempt before any model can run.
    ///
    /// Inputs:
    /// - `request`: Frozen acquisition request.
    /// - `cancelled`: Sticky scan cancellation flag.
    ///
    /// Output:
    /// - The acquisition outcome or its bounded error.
    ///
    /// Details:
    /// - Git, HTTP, DNS, and signing-key seams refuse new work once `cancelled` is set, so a cancelled
    ///   scan stops after the call in flight instead of walking every remaining source.
    fn acquire_once(
        &mut self,
        request: &AcquisitionRequest,
        cancelled: &AtomicBool,
    ) -> Result<AcquisitionOutcome, AcquisitionError> {
        let mut network = self.network().map_err(|reason| AcquisitionError::Network {
            url: "Pi scanner network adapter".to_string(),
            reason,
        })?;
        let mut dns = network.clone();
        let mut key_verifier = IsolatedSignatureVerifier::production_with_network(
            self.config.workspace_parent.clone(),
            network.clone(),
        );
        acquire_with_cancellable_seams(
            request,
            &self.config,
            AcquisitionSeams {
                http: &mut network,
                resolver: &mut dns,
                git: &mut self.git,
                verifier: &mut key_verifier,
            },
            cancelled,
        )
    }

    /// Return whether a pre-model acquisition failure is plausibly transient.
    fn is_transient_pre_model(error: &AcquisitionError) -> bool {
        let reason = match error {
            AcquisitionError::Network { reason, .. } => reason.as_str(),
            AcquisitionError::Git { source } => {
                return source.to_string().to_ascii_lowercase().contains("timeout");
            }
            AcquisitionError::PackageBaseUnresolved { .. }
            | AcquisitionError::MembershipUnproven { .. }
            | AcquisitionError::RecipeInvalid { .. }
            | AcquisitionError::Workspace { .. }
            | AcquisitionError::Identity { .. } => return false,
        }
        .to_ascii_lowercase();
        [
            "timeout",
            "timed out",
            "temporar",
            "connection reset",
            "connection refused",
            "dns",
            "http 429",
            "rate limit",
            "status 500",
            "status 502",
            "status 503",
            "status 504",
        ]
        .iter()
        .any(|marker| reason.contains(marker))
    }

    /// Wait exactly one minute before the sole pre-model transient retry.
    fn wait_for_pre_model_retry(cancelled: &AtomicBool) -> Result<(), ExecutionFailure> {
        let deadline = Instant::now() + Duration::from_mins(1);
        while Instant::now() < deadline {
            if cancelled.load(Ordering::SeqCst) {
                return Err(ExecutionFailure::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Acquire immutable snapshots, run the restricted Pi engine, and recheck exact AUR HEAD.
    fn execute_frozen(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
        progress: &PiScanExecutionPhaseReporter<'_>,
    ) -> Result<ExecutionReceipt, ExecutionFailure> {
        let package_name =
            PackageName::new(target.package_name.clone()).map_err(package_failure)?;
        let mut pre_model_retry_used = false;
        progress.report(PiScanExecutionPhase::ResolvingMetadata);
        let rpc = if let Some(rpc) = self.rpc_by_base.get(target.package_base.as_str()) {
            rpc.clone()
        } else {
            let mut network = self.network().map_err(service_failure)?;
            match fetch_aur_rpc_package_base(&mut network, package_name.as_str()) {
                Ok(rpc) => rpc,
                Err(first_error) if Self::is_transient_pre_model(&first_error) => {
                    progress.report(PiScanExecutionPhase::WaitingToRetry);
                    Self::wait_for_pre_model_retry(cancelled)?;
                    pre_model_retry_used = true;
                    progress.report(PiScanExecutionPhase::ResolvingMetadata);
                    let mut retry_network = self.network().map_err(service_failure)?;
                    fetch_aur_rpc_package_base(&mut retry_network, package_name.as_str()).map_err(
                        |second_error| {
                            retried_acquisition_failure(
                                "pre-model AUR startup",
                                &first_error,
                                &second_error,
                            )
                        },
                    )?
                }
                Err(error) => return Err(acquisition_failure(&error)),
            }
        };
        let request = AcquisitionRequest {
            scan_id: target.scan_id.clone(),
            package_name,
            commit_oid: target.commit_oid.clone(),
            rpc,
            limits: AcquisitionLimits::default(),
            dry_run: false,
        };
        progress.report(PiScanExecutionPhase::AcquiringSources);
        let first_attempt = self.acquire_once(&request, cancelled);
        if cancelled.load(Ordering::SeqCst) {
            return Err(ExecutionFailure::Cancelled);
        }
        let acquisition = match first_attempt {
            Ok(acquisition) => acquisition,
            Err(first_error)
                if !pre_model_retry_used && Self::is_transient_pre_model(&first_error) =>
            {
                progress.report(PiScanExecutionPhase::WaitingToRetry);
                Self::wait_for_pre_model_retry(cancelled)?;
                progress.report(PiScanExecutionPhase::AcquiringSources);
                let second_attempt = self.acquire_once(&request, cancelled);
                if cancelled.load(Ordering::SeqCst) {
                    return Err(ExecutionFailure::Cancelled);
                }
                second_attempt.map_err(|second_error| {
                    retried_acquisition_failure(
                        "pre-model acquisition",
                        &first_error,
                        &second_error,
                    )
                })?
            }
            Err(error) => return Err(acquisition_failure(&error)),
        };
        if acquisition.status == AcquisitionStatus::Failed {
            return Err(ExecutionFailure::Package(
                "immutable acquisition failed an integrity check; no Pi scan was accepted"
                    .to_string(),
            ));
        }
        if cancelled.load(Ordering::SeqCst) {
            return Err(ExecutionFailure::Cancelled);
        }
        let pi_version = self.pi_version.as_deref().ok_or_else(|| {
            ExecutionFailure::Service(
                "Pi setup was not verified before execution; re-run scanner setup".to_string(),
            )
        })?;
        progress.report(PiScanExecutionPhase::RunningModel);
        let output = execute_scan(ProductionScanRequest {
            workspace_parent: &self.config.workspace_parent,
            executable: &self.config.pi_executable,
            snapshots: &acquisition.snapshots,
            input: ScanExecutionInput {
                prompt: &acquisition.prompt,
                identity: &acquisition.identity,
                evidence: &acquisition.evidence,
                models: &self.config.models,
                thinking: &self.config.thinking,
                pi_version,
                model_attempt_timeout: self.config.model_attempt_timeout,
                logical_timeout: self.config.logical_timeout,
                token_budget: target.reservation.per_scan_token_limit(),
                cancelled,
            },
        })
        .map_err(|error| map_execution_failure(&error))?;
        let mut result = output.result;
        if acquisition.status != AcquisitionStatus::Complete {
            result.coverage = Coverage::Incomplete;
            result
                .limitations
                .extend(acquisition.coverage_notes.clone());
            result.limitations.sort();
            result.limitations.dedup();
        }
        progress.report(PiScanExecutionPhase::RecheckingIdentity);
        let mutable_changed = retry_recheck_once(|| {
            self.recheck_mutable_sources(&acquisition.mutable_sources)
        })
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "Pi scan mutable-source recheck failed; result kept as stale");
            true
        });
        let head_changed =
            retry_recheck_once(|| self.recheck_head(target)).unwrap_or_else(|error| {
                tracing::warn!(%error, "Pi scan AUR HEAD recheck failed; result kept as stale");
                true
            });
        let stale =
            head_changed || mutable_changed || acquisition.status != AcquisitionStatus::Complete;
        if cancelled.load(Ordering::SeqCst) {
            return Err(ExecutionFailure::Cancelled);
        }
        let tokens = output.provenance.total_tokens();
        let cost_microusd = if target.reservation.per_scan_unlimited {
            attempts_cost_microusd(&self.route_pricing, &output.provenance.attempts)
        } else {
            target.reservation.cost_microusd
        };
        Ok(ExecutionReceipt {
            result,
            observed_head_oid: target.observed_head_oid.clone(),
            provenance: output.provenance,
            manifests: vec![acquisition.recipe_manifest, acquisition.source_manifest],
            usage: PiScanActualUsage {
                tokens,
                cost_microusd,
            },
            stale,
            mutable_sources: acquisition.mutable_sources,
        })
    }

    /// What: Requery official AUR HEAD and compare it to the frozen observed identity.
    ///
    /// Inputs:
    /// - `target`: Frozen identity whose observed HEAD is compared.
    ///
    /// Output:
    /// - `Ok(true)` when HEAD moved.
    ///
    /// Details:
    /// - The caller treats an error as "possibly moved": the paid result is kept and marked stale
    ///   instead of being discarded because of a post-scan network hiccup.
    fn recheck_head(&mut self, target: &FrozenScanIdentity) -> Result<bool, String> {
        let repo_url = AurRepoUrl::for_package_base(&target.package_base);
        let invocation = head_query_invocation(
            self.config.git_executable.as_os_str(),
            &repo_url,
            self.config.head_query_timeout,
        );
        let output = self
            .run_git(&invocation)
            .map_err(|error| error.to_string())?;
        let current = parse_head_oid(&output).map_err(|error| error.to_string())?;
        Ok(current != target.observed_head_oid)
    }
}

/// Pause before repeating a failed post-scan recheck.
const RECHECK_RETRY_DELAY: Duration = Duration::from_secs(5);

/// What: Run one post-scan identity recheck, retrying a failure once after a short pause.
///
/// Inputs:
/// - `recheck`: HEAD or mutable-source comparison returning whether the identity moved.
///
/// Output:
/// - The first successful comparison, or the second error.
///
/// Details:
/// - A failed recheck makes a paid result permanently stale, so one short retry absorbs a
///   brief network hiccup without delaying the normal path.
fn retry_recheck_once(mut recheck: impl FnMut() -> Result<bool, String>) -> Result<bool, String> {
    recheck().or_else(|first_error| {
        tracing::debug!(%first_error, "Pi scan recheck failed; retrying once");
        std::thread::sleep(RECHECK_RETRY_DELAY);
        recheck()
    })
}

/// Convert a displayable production seam failure into an orchestration service failure.
fn service_failure(error: impl std::fmt::Display) -> ExecutionFailure {
    ExecutionFailure::Service(error.to_string())
}

/// Convert a failure that only concerns the active package into a non-pausing failure.
fn package_failure(error: impl std::fmt::Display) -> ExecutionFailure {
    ExecutionFailure::Package(error.to_string())
}

/// What: Classify an acquisition failure by how much of the queue it affects.
///
/// Inputs:
/// - `error`: Typed acquisition failure for the active package.
///
/// Output:
/// - `Package` for recipe, membership, identity, and AUR-base problems; `Environment` for Git and
///   download failures; `Service` for the local workspace.
///
/// Details:
/// - A broken `.SRCINFO` or a package missing from the AUR says nothing about the next package,
///   so it must not stop the queue. A full disk or unusable temp directory affects every scan.
fn acquisition_failure(error: &AcquisitionError) -> ExecutionFailure {
    match error {
        AcquisitionError::PackageBaseUnresolved { .. }
        | AcquisitionError::MembershipUnproven { .. }
        | AcquisitionError::RecipeInvalid { .. }
        | AcquisitionError::Identity { .. } => package_failure(error),
        AcquisitionError::Git { .. } | AcquisitionError::Network { .. } => {
            ExecutionFailure::Environment(error.to_string())
        }
        AcquisitionError::Workspace { .. } => service_failure(error),
    }
}

/// What: Classify a failure that survived the one-minute pre-model retry.
///
/// Inputs:
/// - `stage`: Short name of the retried step.
/// - `first_error`, `second_error`: The transient first failure and the final one.
///
/// Output:
/// - The class of the final error, with a message naming both attempts.
///
/// Details:
/// - The retry only runs for transient-looking errors, but the second attempt can fail for a
///   different reason (for example a recipe that now parses as invalid), which must keep its
///   own class instead of always counting as an environment failure.
fn retried_acquisition_failure(
    stage: &str,
    first_error: &AcquisitionError,
    second_error: &AcquisitionError,
) -> ExecutionFailure {
    let reason =
        format!("{stage} failed twice after the one-minute retry: {first_error}; {second_error}");
    match acquisition_failure(second_error) {
        ExecutionFailure::Package(_) => ExecutionFailure::Package(reason),
        ExecutionFailure::Service(_) => ExecutionFailure::Service(reason),
        ExecutionFailure::Environment(_) | ExecutionFailure::Cancelled => {
            ExecutionFailure::Environment(reason)
        }
    }
}

/// What: Classify a Pi engine failure while preserving sticky cancellation.
///
/// Inputs:
/// - `error`: Logical scan engine failure.
///
/// Output:
/// - `Package` when the model could not produce a valid result for this package within its
///   bounds; `Environment` for Pi transport or RPC failures; `Service` for invalid input.
///
/// Details:
/// - Timeouts and exhausted attempts depend on the package size and content. Transport and RPC
///   failures may be a crashed Pi or an unreachable provider, so they count toward the
///   consecutive-failure pause instead of pausing at once.
/// - Invalid input almost always comes from configuration shared by every package (timeouts,
///   Pi version, model list, thinking level, a model Pi no longer offers), so it pauses at once
///   instead of failing the whole queue one package at a time.
fn map_execution_failure(error: &ExecutionError) -> ExecutionFailure {
    match error {
        ExecutionError::Cancelled => ExecutionFailure::Cancelled,
        ExecutionError::InvalidInput(_) => service_failure(error),
        ExecutionError::AttemptBudgetExceeded(_)
        | ExecutionError::AttemptTimeout
        | ExecutionError::LogicalTimeout
        | ExecutionError::AttemptsExhausted => package_failure(error),
        ExecutionError::Transport(_) | ExecutionError::Rpc(_) => {
            ExecutionFailure::Environment(error.to_string())
        }
    }
}

/// What: Acquisition seam wrapper that refuses new work once a scan is cancelled.
///
/// Inputs:
/// - `inner`: Real Git, HTTP, or DNS seam.
/// - `cancelled`: Sticky scan cancellation flag.
///
/// Output:
/// - The inner seam's result, or an inert "cancelled" error without calling it.
///
/// Details:
/// - The error makes the current source incomplete; the caller then checks the flag and
///   reports the whole execution as cancelled.
struct Cancellable<'a, T> {
    /// Wrapped seam.
    inner: &'a mut T,
    /// Sticky scan cancellation flag.
    cancelled: &'a AtomicBool,
}

impl<'a, T> Cancellable<'a, T> {
    /// Wrap one seam with the scan's cancellation flag.
    const fn new(inner: &'a mut T, cancelled: &'a AtomicBool) -> Self {
        Self { inner, cancelled }
    }

    /// Return whether cancellation was requested.
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Unwrapped seams one acquisition attempt drives.
struct AcquisitionSeams<'a, H, R, G> {
    /// Source and metadata downloads.
    http: &'a mut H,
    /// Host resolution, carrying the configured IP-family preference.
    resolver: &'a mut R,
    /// Direct-argv Git.
    git: &'a mut G,
    /// Signing-key fetches and `gpgv` verification.
    verifier: &'a mut IsolatedSignatureVerifier,
}

/// What: Run one immutable acquisition with every external seam behind the cancellation flag.
///
/// Inputs:
/// - `request`: Frozen acquisition request; its `dry_run` field selects preview behaviour.
/// - `config`: Workspace parent, Git executable, and optional HTTPS proxy.
/// - `seams`: Unwrapped HTTP, resolver, Git, and signature seams.
/// - `cancelled`: Sticky flag that refuses new seam work once set.
///
/// Output:
/// - The acquisition outcome or its bounded error.
///
/// Details:
/// - Scans and dry-run previews share this so neither can bypass cancellation. A refused
///   seam surfaces as an ordinary error; callers check the flag and report cancellation.
fn acquire_with_cancellable_seams<H, R, G>(
    request: &AcquisitionRequest,
    config: &ProductionAdapterConfig,
    AcquisitionSeams {
        http,
        resolver,
        git,
        verifier,
    }: AcquisitionSeams<'_, H, R, G>,
    cancelled: &AtomicBool,
) -> Result<AcquisitionOutcome, AcquisitionError>
where
    H: HttpFetcher,
    R: AddressResolver,
    G: GitCommandRunner,
{
    let mut verifier = Cancellable::new(verifier, cancelled);
    let mut http = Cancellable::new(http, cancelled);
    let mut resolver = Cancellable::new(resolver, cancelled);
    let mut git = Cancellable::new(git, cancelled);
    if let Some(proxy) = config.https_proxy.as_deref() {
        acquire_package_with_https_proxy(
            request,
            &config.workspace_parent,
            &config.git_executable,
            &mut http,
            &mut resolver,
            &mut git,
            &mut verifier,
            proxy,
        )
    } else {
        acquire_package(
            request,
            &config.workspace_parent,
            &config.git_executable,
            &mut http,
            &mut resolver,
            &mut git,
            &mut verifier,
        )
    }
}

/// What: Perform one acquisition-only preview of a frozen target under a cancellation flag.
///
/// Inputs:
/// - `target`: Frozen identity to acquire.
/// - `package_name`: Validated package name of `target`.
/// - `rpc`: AUR RPC facts for the package.
/// - `config`: Workspace parent, Git executable, and optional HTTPS proxy.
/// - `seams`: Unwrapped HTTP, resolver, Git, and signature seams.
/// - `cancelled`: Sticky flag that refuses new seam work once set.
///
/// Output:
/// - The preview receipt, or an error; a set flag always yields the cancellation reason.
///
/// Details:
/// - Used by dry-run preview and by service revalidation, which must stop on shutdown like
///   a real scan does.
fn dry_run_acquire<H, R, G>(
    target: &FrozenScanIdentity,
    package_name: PackageName,
    rpc: AurRpcData,
    config: &ProductionAdapterConfig,
    seams: AcquisitionSeams<'_, H, R, G>,
    cancelled: &AtomicBool,
) -> Result<DryRunAcquisitionReceipt, String>
where
    H: HttpFetcher,
    R: AddressResolver,
    G: GitCommandRunner,
{
    let request = AcquisitionRequest {
        scan_id: target.scan_id.clone(),
        package_name,
        commit_oid: target.commit_oid.clone(),
        rpc,
        limits: AcquisitionLimits::default(),
        dry_run: true,
    };
    let outcome = acquire_with_cancellable_seams(&request, config, seams, cancelled);
    if cancelled.load(Ordering::SeqCst) {
        return Err(CANCELLED_SEAM_REASON.to_string());
    }
    let outcome = outcome.map_err(|error| error.to_string())?;
    let status = match outcome.status {
        AcquisitionStatus::Complete => "complete",
        AcquisitionStatus::Incomplete => "incomplete",
        AcquisitionStatus::Failed => "failed",
    };
    Ok(DryRunAcquisitionReceipt {
        key: crate::state::pi_scan::PiScanQueueKey {
            package_base: target.package_base.clone(),
            commit_oid: target.commit_oid.clone(),
        },
        status: status.to_string(),
        manifest_count: 2,
        coverage_notes: outcome.coverage_notes,
    })
}

/// Reason attached to seam calls refused after cancellation.
const CANCELLED_SEAM_REASON: &str = "the scan was cancelled";

impl<T: GitCommandRunner> GitCommandRunner for Cancellable<'_, T> {
    fn run(&mut self, invocation: &GitInvocation) -> Result<GitOutput, ObserverError> {
        if self.is_cancelled() {
            return Err(ObserverError::GitCommand {
                operation: "cancelled".to_string(),
                reason: CANCELLED_SEAM_REASON.to_string(),
            });
        }
        self.inner.run(invocation)
    }
}

impl<T: HttpFetcher> HttpFetcher for Cancellable<'_, T> {
    fn fetch(&mut self, request: &HttpRequest) -> Result<HttpResponse, AcquisitionError> {
        if self.is_cancelled() {
            return Err(AcquisitionError::Network {
                url: request.url.clone(),
                reason: CANCELLED_SEAM_REASON.to_string(),
            });
        }
        self.inner.fetch(request)
    }
}

impl SignatureVerifier for Cancellable<'_, IsolatedSignatureVerifier> {
    fn verify(&mut self, request: &SignatureRequest<'_>) -> SignatureStatus {
        // The verifier checks the flag between key fetches itself, because one request can
        // fetch up to 16 keys; refusing only at entry would not stop a cancel mid-request.
        self.inner.verify_until_cancelled(request, self.cancelled)
    }
}

impl<T: AddressResolver> AddressResolver for Cancellable<'_, T> {
    fn resolve(&mut self, host: &str, port: u16) -> Result<Vec<IpAddr>, AcquisitionError> {
        if self.is_cancelled() {
            return Err(AcquisitionError::Network {
                url: host.to_string(),
                reason: CANCELLED_SEAM_REASON.to_string(),
            });
        }
        self.inner.resolve(host, port)
    }

    fn resolve_with_timeout(
        &mut self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> Result<Vec<IpAddr>, AcquisitionError> {
        if self.is_cancelled() {
            return Err(AcquisitionError::Network {
                url: host.to_string(),
                reason: CANCELLED_SEAM_REASON.to_string(),
            });
        }
        self.inner.resolve_with_timeout(host, port, timeout)
    }

    fn ip_preference(&self) -> crate::util::network::IpPreference {
        self.inner.ip_preference()
    }
}

/// What: Spawn the production single-owner orchestration service behind the existing UI channels.
///
/// Inputs:
/// - `options`: Explicit feature/dry-run paths plus validated production settings.
///
/// Output:
/// - The same typed channel surface used by the inert WS3 worker.
///
/// Details:
/// - Blocking observation/acquisition/Pi work runs through [`PiScanSequentialRunner`].
/// - Cancellation and shutdown are handled on independent async tasks so an active model call can
///   receive its sticky abort flag while the sequential request owner awaits completion.
///
/// # Errors
/// - Returns actionable configuration, executable, or durable-state failures without affecting
///   the rest of Pacsea.
pub(crate) fn spawn_production_pi_scan_worker(
    options: &PiScanRuntimeOptions,
) -> Result<PiScanRuntimeChannels, String> {
    let settings = options
        .production
        .clone()
        .ok_or_else(|| "production Pi scanner settings were not supplied".to_string())?;
    let root = options
        .state_path
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "Pi scanner state path has no private parent".to_string())?;
    let adapter_config = resolve_production_adapter_config(
        &settings.binary,
        root.join("workspaces"),
        settings.models.clone(),
        &settings.thinking,
        settings.model_attempt_timeout,
        settings.logical_timeout,
        settings.head_query_timeout,
        settings.observation_deadline,
        settings.reservation,
        &settings.https_proxy,
        options.dry_run,
    )?;
    let mut restored = if options.dry_run {
        StoredResultBatch {
            documents: Vec::new(),
            warnings: Vec::new(),
        }
    } else {
        load_all_results(
            &root.join("results-v1"),
            &root.join("quarantine").join("results"),
            unix_now(),
        )
        .map_err(|error| error.to_string())?
    };
    if !options.dry_run {
        restored.warnings.extend(apply_result_retention(
            &root.join("results-v1"),
            &root.join("quarantine").join("results"),
            &restored.documents,
            settings.result_retention_days,
            unix_now(),
        ));
    }
    let consent_binding = production_consent_binding(&settings);
    let legacy_bindings = legacy_consent_bindings(&settings);
    let legacy_binding_refs: Vec<&str> = legacy_bindings.iter().map(String::as_str).collect();
    let orchestrator = PiScanOrchestrator::new_with_legacy_consent_bindings(
        OrchestrationConfig {
            enabled: options.effective_enabled(),
            setup_confirmed: false,
            background_execution: settings.background_execution,
            initial_consent: crate::state::pi_scan::PiScanConsentState {
                background_observation: false,
                paid_execution: false,
            },
            consent_binding,
            consent_path: root.join("consent-v1.json"),
            consent_quarantine_dir: root.join("quarantine").join("consent"),
            dry_run: options.dry_run,
            state_path: root.join("orchestration-v1.json"),
            results_root: root.join("results-v1"),
            result_quarantine_dir: root.join("quarantine").join("results"),
            quarantine_dir: root.join("quarantine").join("orchestration"),
            baseline_path: root.join("baseline-v1.json"),
            baseline_quarantine_dir: root.join("quarantine").join("baseline"),
            observation_interval_seconds: settings.observation_interval_seconds,
            budget_limits: settings.budget_limits,
        },
        ProductionOrchestrationAdapter::new(adapter_config),
        &legacy_binding_refs,
    )
    .map_err(|error| error.to_string())?;
    let runner = PiScanSequentialRunner::new(orchestrator);
    Ok(spawn_production_channels(
        runner,
        settings,
        options.dry_run,
        restored,
    ))
}

/// Apply configured retention only after semantically validated result loads produced proof.
fn apply_result_retention(
    results_root: &Path,
    quarantine_dir: &Path,
    documents: &[crate::logic::pi_scan::result_store::StoredScanResult],
    retention_days: u32,
    now_unix: u64,
) -> Vec<String> {
    let mut by_base: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for document in documents {
        by_base
            .entry(document.package_base.clone())
            .or_default()
            .push(document);
    }
    let mut warnings = Vec::new();
    for (package_base, package_documents) in by_base {
        let summaries = package_documents
            .iter()
            .map(|document| StoredResultSummary {
                scan_id: document.scan_id.clone(),
                stored_at_unix: document.stored_at_unix,
                accepted_baseline: document.accepted_baseline,
            })
            .collect::<Vec<_>>();
        let plan = plan_retention(&summaries, now_unix, u64::from(retention_days));
        if plan.delete.is_empty() {
            continue;
        }
        let Some(proof_document) = package_documents
            .iter()
            .max_by_key(|document| document.stored_at_unix)
        else {
            continue;
        };
        let outcome = load_result(
            results_root,
            quarantine_dir,
            &package_base,
            &proof_document.scan_id,
            now_unix,
        )
        .and_then(|(_, receipt)| {
            cleanup_expired_results(results_root, &package_base, &plan, &receipt)
        });
        if let Err(error) = outcome {
            warnings.push(format!(
                "Pi result retention for {package_base} was skipped: {error}"
            ));
        }
    }
    warnings
}

/// What: Hash the user-visible provider/model/privacy configuration for consent.
///
/// Inputs:
/// - `settings`: Validated production runtime settings.
///
/// Output:
/// - Lowercase SHA-256 material binding.
///
/// Details:
/// - Binds only what the user chose: Pi binary, ordered routes, thinking level, and HTTPS
///   proxy. Budgets and the background preference are mutable policy. Build-dependent
///   values (extension digest, tool contract, prompt and result schema versions) are left
///   out so a Pacsea update keeps consent; the extension is still verified against this
///   build's digest before every launch.
pub(crate) fn production_consent_binding(settings: &ProductionRuntimeSettings) -> String {
    let material = serde_json::json!({
        "binding": "pacsea-pi-scan-consent-v2",
        "binary": settings.binary,
        "models": consent_model_values(settings),
        "thinking": settings.thinking,
        "https_proxy": settings.https_proxy,
    });
    let bytes = serde_json::to_vec(&material).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Serialize the ordered model routes exactly as every binding shape hashes them.
fn consent_model_values(settings: &ProductionRuntimeSettings) -> Vec<serde_json::Value> {
    settings
        .models
        .iter()
        .map(|model| serde_json::json!({"provider": model.provider, "model": model.model}))
        .collect()
}

/// What: Recompute every pre-v2 consent binding an earlier build could have persisted.
///
/// Inputs:
/// - `settings`: Current validated production runtime settings.
///
/// Output:
/// - Bindings for each historical extension digest in each historical operational-policy
///   shape (none, background, background plus budgets).
///
/// Details:
/// - A persisted binding matches only when its user-visible fields equal the current
///   settings, so migrating it never widens consent.
fn legacy_consent_bindings(settings: &ProductionRuntimeSettings) -> Vec<String> {
    let mut bindings = Vec::new();
    for extension_sha256 in crate::pi_agent::legacy_binding::EXTENSION_SHA256 {
        for (background, budget) in [(false, false), (true, false), (true, true)] {
            bindings.push(legacy_consent_binding(
                settings,
                extension_sha256,
                background,
                budget,
            ));
        }
    }
    bindings
}

/// What: Reproduce one exact pre-v2 consent binding.
///
/// Inputs:
/// - `settings`: Exact provider/model/privacy and operational settings.
/// - `extension_sha256`: Historical extension digest.
/// - `include_background_policy`: Whether to reproduce the former background-setting field.
/// - `include_budget_policy`: Whether to reproduce the older three budget fields.
///
/// Output:
/// - Lowercase SHA-256 material binding in the v1 shape.
///
/// Details:
/// - Uses frozen historical literals, never current build constants; fixed test vectors
///   guard the byte-exact shape.
fn legacy_consent_binding(
    settings: &ProductionRuntimeSettings,
    extension_sha256: &str,
    include_background_policy: bool,
    include_budget_policy: bool,
) -> String {
    use crate::pi_agent::legacy_binding;
    let mut material = serde_json::json!({
        "binary": settings.binary,
        "models": consent_model_values(settings),
        "thinking": settings.thinking,
        "https_proxy": settings.https_proxy,
        "extension_sha256": extension_sha256,
        "tool_contract": legacy_binding::TOOL_CONTRACT_VERSION,
        "prompt_version": legacy_binding::PROMPT_VERSION,
        "result_schema": legacy_binding::SCHEMA_VERSION,
    });
    if include_background_policy {
        material["background_execution"] = serde_json::json!(settings.background_execution);
    }
    if include_budget_policy {
        material["budget_starts_per_hour"] =
            serde_json::json!(settings.budget_limits.starts_per_hour);
        material["budget_tokens_per_24h"] =
            serde_json::json!(settings.budget_limits.tokens_per_24h);
        material["budget_cost_microusd_per_24h"] =
            serde_json::json!(settings.budget_limits.cost_microusd_per_24h);
    }
    let bytes = serde_json::to_vec(&material).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Compute lowercase SHA-256 hexadecimal without introducing a formatting dependency.
fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

/// Build channel pairs and launch the production request, cancellation, and shutdown owners.
fn spawn_production_channels(
    runner: PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    settings: ProductionRuntimeSettings,
    dry_run: bool,
    restored: StoredResultBatch,
) -> PiScanRuntimeChannels {
    let (request_tx, request_rx) = tokio::sync::mpsc::unbounded_channel();
    let (user_pause_tx, user_pause_rx) = tokio::sync::mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = tokio::sync::mpsc::unbounded_channel();
    let (session_tx, session_rx) = tokio::sync::mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = tokio::sync::mpsc::unbounded_channel();
    let (progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel();
    let (result_tx, result_rx) = tokio::sync::mpsc::unbounded_channel();
    let (notice_tx, notice_rx) = tokio::sync::mpsc::unbounded_channel();
    let (execution_tx, execution_rx) = tokio::sync::mpsc::unbounded_channel();
    let policy = Arc::new(ProductionPolicyProjection::default());

    if !restored.documents.is_empty() {
        drop(progress_tx.send(PiScanProgressMessage::RestoredResults {
            documents: restored.documents,
        }));
    }
    for warning in restored.warnings {
        reject(&result_tx, warning);
    }

    let request_senders = ProductionRequestSenders {
        progress: progress_tx.clone(),
        result: result_tx.clone(),
        execution: execution_tx,
        notice: notice_tx,
        policy: Arc::clone(&policy),
    };
    tokio::spawn(run_production_requests(
        runner.clone(),
        request_rx,
        request_senders.clone(),
        settings.clone(),
        dry_run,
    ));
    tokio::spawn(run_production_execution(
        runner.clone(),
        execution_rx,
        progress_tx.clone(),
        result_tx.clone(),
        settings,
        policy,
    ));
    tokio::spawn(run_production_user_pauses(
        runner.clone(),
        user_pause_rx,
        request_senders,
    ));
    tokio::spawn(run_production_cancellations(
        runner.clone(),
        cancel_rx,
        progress_tx.clone(),
        result_tx.clone(),
    ));
    tokio::spawn(run_production_shutdown(runner, shutdown_rx, progress_tx));
    tokio::spawn(drain_unused_session_registrations(session_rx, result_tx));

    PiScanRuntimeChannels {
        request_tx,
        user_pause_tx,
        cancel_tx,
        session_tx,
        shutdown_tx,
        progress_rx,
        result_rx,
        notice_rx,
    }
}

/// Runtime request-loop output channels grouped to keep protocol ownership cohesive.
#[derive(Clone)]
struct ProductionRequestSenders {
    /// Progress projection sender.
    progress: tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    /// Terminal and legacy rejection sender.
    result: tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    /// Sequential execution wake-up sender.
    execution: tokio::sync::mpsc::UnboundedSender<()>,
    /// Provenance-bearing runtime notice sender.
    notice: tokio::sync::mpsc::UnboundedSender<PiScanRuntimeNotice>,
    /// Shared fail-closed authorization projection consulted at every unattended start.
    policy: Arc<ProductionPolicyProjection>,
}

/// Session-owned consent projection controlling when external work may start.
#[derive(Clone, Copy, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "observation lifecycle, foreground payment, and background payment are independent runtime gates"
)]
struct RuntimeConsentProjection {
    /// Read-only background observation is currently consented.
    observation_enabled: bool,
    /// At least one consented observation completed successfully this runtime.
    observation_started: bool,
    /// Foreground paid execution is currently consented.
    paid_execution: bool,
    /// Paid background execution is independently consented.
    background_paid_execution: bool,
}

/// Synchronized complete session authorization consulted under the scheduler owner lock.
#[derive(Default)]
struct ProductionPolicyProjection {
    /// Owner-locked unattended-start authorization cell, initialized fail-closed.
    authorization: Arc<PiScanUnattendedAuthorization>,
}

impl ProductionPolicyProjection {
    /// Publish one complete authoritative session-level unattended authorization decision.
    fn publish(
        &self,
        consent: RuntimeConsentProjection,
        settings: &ProductionRuntimeSettings,
        dry_run: bool,
    ) {
        self.authorization
            .publish(production_background_wake_eligible(
                settings, consent, dry_run,
            ));
    }

    /// Clone the authorization cell whose read guard spans the owner-locked start decision.
    fn start_authorization(&self) -> Arc<PiScanUnattendedAuthorization> {
        Arc::clone(&self.authorization)
    }

    /// Return the current complete decision for focused projection tests.
    #[cfg(test)]
    fn unattended_execution_allowed(&self) -> bool {
        self.authorization.currently_allowed()
    }
}

/// Production rolling-budget revalidation cadence, independent of observation consent.
const PRODUCTION_BUDGET_REVALIDATION_INTERVAL: Duration = Duration::from_secs(30);

/// Return whether the periodic timer may attempt consented background observation.
#[must_use]
const fn background_observation_due(consent: RuntimeConsentProjection) -> bool {
    consent.observation_enabled
}

/// Return whether production may wake unattended execution under every session gate.
#[must_use]
const fn production_background_wake_eligible(
    settings: &ProductionRuntimeSettings,
    consent: RuntimeConsentProjection,
    dry_run: bool,
) -> bool {
    consent.observation_enabled
        && consent.observation_started
        && settings.background_execution
        && consent.paid_execution
        && consent.background_paid_execution
        && !dry_run
}

/// Queue unattended execution only when the centralized production predicate permits it.
fn request_background_execution_if_eligible(
    execution_tx: &tokio::sync::mpsc::UnboundedSender<()>,
    settings: &ProductionRuntimeSettings,
    consent: RuntimeConsentProjection,
    dry_run: bool,
) {
    if production_background_wake_eligible(settings, consent, dry_run) {
        request_execution(execution_tx);
    }
}

/// What happens to persisted pricing consent when the runtime starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupPricingConsent {
    /// The confirmed Pi version and pricing binding match the fresh probe.
    Unchanged,
    /// The confirmed binding is a pre-v2 binding of identical facts; rewrite it in place.
    Migrate,
    /// The Pi version or configured route pricing changed; consent must be given again.
    Reset,
}

/// What: Compare persisted pricing consent with a fresh startup probe.
///
/// Inputs:
/// - `setup`: Persisted setup confirmations.
/// - `current`: Fresh setup snapshot with current and legacy pricing bindings.
///
/// Output:
/// - [`StartupPricingConsent`] decision.
///
/// Details:
/// - A legacy binding only matches when the user-visible facts it hashed are unchanged, so
///   migration never widens consent. Build-dependent values no longer reset consent.
fn startup_pricing_consent(
    setup: &PiScanSetupConsentState,
    current: &SetupSnapshot,
) -> StartupPricingConsent {
    if setup.confirmed_pi_version != current.pi_version {
        StartupPricingConsent::Reset
    } else if setup.confirmed_pricing_binding == current.pricing_binding {
        StartupPricingConsent::Unchanged
    } else if current
        .legacy_pricing_bindings
        .contains(&setup.confirmed_pricing_binding)
    {
        StartupPricingConsent::Migrate
    } else {
        StartupPricingConsent::Reset
    }
}

/// What: Revalidate persisted setup consent against a fresh probe when the runtime starts.
///
/// Inputs:
/// - `runner`: Sequential owner used for the probe and any consent rewrite.
/// - `progress_tx`, `result_tx`: UI channels for verified facts and rejections.
/// - `runtime_consent`, `setup_consent`: Persisted consent loaded by the owner.
/// - `dry_run`: Skip the probe entirely when set.
///
/// Output:
/// - The consent to continue with, or `None` after a reported fatal error.
///
/// Details:
/// - See [`startup_pricing_consent`]: unchanged facts keep consent, a pre-v2 binding of the
///   same facts is rewritten in place, and anything else resets consent with a notice.
async fn revalidate_startup_consent(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    mut runtime_consent: crate::state::pi_scan::PiScanConsentState,
    mut setup_consent: PiScanSetupConsentState,
    dry_run: bool,
) -> Option<(
    crate::state::pi_scan::PiScanConsentState,
    PiScanSetupConsentState,
)> {
    let has_persisted_setup_consent = setup_consent.disclosure_confirmed
        || setup_consent.fallback_confirmed
        || setup_consent.readiness_warning_confirmed
        || !setup_consent.confirmed_pi_version.is_empty()
        || !setup_consent.confirmed_pricing_binding.is_empty();
    if !dry_run && has_persisted_setup_consent {
        let current_setup = match runner.setup_snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                reject(result_tx, error.to_string());
                return None;
            }
        };
        drop(progress_tx.send(PiScanProgressMessage::SetupVerified(current_setup.clone())));
        let decision = startup_pricing_consent(&setup_consent, &current_setup);
        if decision == StartupPricingConsent::Migrate {
            setup_consent
                .confirmed_pricing_binding
                .clone_from(&current_setup.pricing_binding);
            if let Err(error) = runner.update_setup_consent(setup_consent.clone()).await {
                reject(result_tx, error.to_string());
                return None;
            }
        }
        if decision == StartupPricingConsent::Reset {
            runtime_consent = crate::state::pi_scan::PiScanConsentState::default();
            setup_consent = crate::pi_scan_orchestrator::PiScanSetupConsentState {
                configuration_binding: setup_consent.configuration_binding,
                confirmed_pi_version: current_setup.pi_version.clone(),
                confirmed_pricing_binding: current_setup.pricing_binding.clone(),
                ..crate::pi_scan_orchestrator::PiScanSetupConsentState::default()
            };
            // Reset both, even when the first one fails, so no consent survives.
            let policy_reset = runner
                .update_runtime_policy(Some(runtime_consent), None, false, None)
                .await;
            let consent_reset = runner
                .update_setup_consent(PiScanSetupConsentState {
                    configuration_binding: String::new(),
                    disclosure_confirmed: false,
                    fallback_confirmed: false,
                    background_paid_execution: false,
                    readiness_warning_confirmed: false,
                    confirmed_pi_version: current_setup.pi_version,
                    confirmed_pricing_binding: current_setup.pricing_binding,
                })
                .await;
            if let Err(error) = policy_reset.and(consent_reset) {
                reject(result_tx, error.to_string());
                return None;
            }
            reject(
                result_tx,
                "Pi version or exact route pricing changed; persisted scanner consent was reset and must be confirmed again"
                    .to_string(),
            );
        }
    }
    Some((runtime_consent, setup_consent))
}

/// Own sequential observation, queue promotion, runtime policy, and execution requests.
async fn run_production_requests(
    runner: PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    mut request_rx: tokio::sync::mpsc::UnboundedReceiver<PiScanRequestMessage>,
    senders: ProductionRequestSenders,
    mut settings: ProductionRuntimeSettings,
    dry_run: bool,
) {
    let progress_tx = senders.progress.clone();
    let result_tx = senders.result.clone();
    let execution_tx = senders.execution.clone();
    let restored_state = match runner.state_snapshot().await {
        Ok(state) => state,
        Err(error) => {
            reject(&result_tx, error.to_string());
            return;
        }
    };
    drop(
        progress_tx.send(PiScanProgressMessage::RestoredRuntime(Box::new(
            restored_state,
        ))),
    );
    let (runtime_consent, setup_consent) = match runner.consent_snapshot().await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            reject(&result_tx, error.to_string());
            return;
        }
    };
    let Some((runtime_consent, setup_consent)) = revalidate_startup_consent(
        &runner,
        &progress_tx,
        &result_tx,
        runtime_consent,
        setup_consent,
        dry_run,
    )
    .await
    else {
        return;
    };
    let background_paid_execution = setup_consent.background_paid_execution;
    drop(progress_tx.send(PiScanProgressMessage::RestoredConsent {
        consent: runtime_consent,
        setup: setup_consent,
    }));
    let mut consent = RuntimeConsentProjection {
        observation_enabled: runtime_consent.background_observation,
        observation_started: false,
        paid_execution: runtime_consent.paid_execution,
        background_paid_execution,
    };
    senders.policy.publish(consent, &settings, dry_run);
    if consent.observation_enabled {
        let observed = runner.startup_observation(unix_now()).await;
        consent.observation_started = observed.is_ok();
        senders.policy.publish(consent, &settings, dry_run);
        publish_observation_with_queue(
            &runner,
            observed,
            "background startup observation",
            &progress_tx,
            &result_tx,
            dry_run,
            false,
        )
        .await;
        request_background_execution_if_eligible(&execution_tx, &settings, consent, dry_run);
    }
    let mut interval =
        tokio::time::interval(Duration::from_secs(settings.observation_interval_seconds));
    interval.tick().await;
    let mut budget_interval = tokio::time::interval(PRODUCTION_BUDGET_REVALIDATION_INTERVAL);
    budget_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    budget_interval.tick().await;
    loop {
        tokio::select! {
            request = request_rx.recv() => {
                let Some(request) = request else { break; };
                handle_production_request(
                    &runner,
                    request,
                    &senders,
                    &mut settings,
                    &mut consent,
                    dry_run,
                ).await;
            }
            _ = interval.tick(), if background_observation_due(consent) => {
                handle_production_periodic_observation(
                    &runner,
                    &senders,
                    &settings,
                    &mut consent,
                    dry_run,
                ).await;
            }
            _ = budget_interval.tick() => {
                handle_production_budget_revalidation(
                    &runner,
                    unix_now(),
                    &senders,
                    &settings,
                    &consent,
                    dry_run,
                ).await;
            }
        }
    }
}

/// Optional setup confirmations accompanying one explicit consent update.
#[derive(Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "disclosure, fallback, background payment, and readiness are independent consent decisions"
)]
struct ProductionSetupConsentUpdate {
    /// Disclosure confirmation.
    disclosure_confirmed: bool,
    /// Ordered fallback confirmation.
    fallback_confirmed: bool,
    /// Independent paid background-execution confirmation.
    background_paid_execution_confirmed: bool,
    /// Readiness-warning confirmation.
    readiness_warning_confirmed: bool,
}

/// What: Observe due packages and wake only consented unattended execution.
///
/// Inputs:
/// - `runner`: Serialized scanner owner.
/// - `senders`: Policy, UI, and execution channels.
/// - `settings`: Current runtime policy.
/// - `consent`: Mutable observation-success projection.
/// - `dry_run`: Never wakes execution in dry-run.
///
/// Output:
/// - Projects new work and updates observation success before any execution wake.
///
/// Details:
/// - The periodic timer remains independent of paid-execution consent.
async fn handle_production_periodic_observation(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    senders: &ProductionRequestSenders,
    settings: &ProductionRuntimeSettings,
    consent: &mut RuntimeConsentProjection,
    dry_run: bool,
) {
    let observed = runner.periodic_observation(unix_now()).await;
    *consent = RuntimeConsentProjection {
        observation_started: consent.observation_started || observed.is_ok(),
        ..*consent
    };
    senders.policy.publish(*consent, settings, dry_run);
    publish_observation_with_queue(
        runner,
        observed,
        "background periodic observation",
        &senders.progress,
        &senders.result,
        dry_run,
        false,
    )
    .await;
    request_background_execution_if_eligible(&senders.execution, settings, *consent, dry_run);
}

/// Runtime consent plus optional setup confirmations from one explicit caller action.
#[derive(Clone, Copy)]
struct ProductionConsentUpdate {
    /// Independent observation and paid-execution consent.
    consent: crate::state::pi_scan::PiScanConsentState,
    /// Material-bound setup confirmations when changed by the UI.
    setup: Option<ProductionSetupConsentUpdate>,
}

/// Request-owned data for one production budget adjustment.
struct ProductionBudgetAdjustmentRequest {
    /// Exact checked Double or affected-only Unlimited policy.
    adjustment: crate::state::pi_scan::PiScanBudgetAdjustment,
    /// Deterministic rolling-window timestamp.
    now_unix: u64,
    /// Typed acknowledgement destination owned by the caller.
    acknowledge: tokio::sync::mpsc::UnboundedSender<PiScanBudgetAdjustmentAcknowledgement>,
}

/// Apply one typed UI/runtime request to the central production owner.
#[allow(
    clippy::too_many_lines,
    reason = "the exhaustive typed request dispatcher keeps each security gate explicit"
)]
async fn handle_production_request(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    request: PiScanRequestMessage,
    senders: &ProductionRequestSenders,
    settings: &mut ProductionRuntimeSettings,
    consent_state: &mut RuntimeConsentProjection,
    dry_run: bool,
) {
    let progress_tx = &senders.progress;
    let result_tx = &senders.result;
    let execution_tx = &senders.execution;
    match request {
        PiScanRequestMessage::ProbeSetup if dry_run => reject(
            result_tx,
            "dry-run setup is inert and never probes Pi; select a target to preview bounded acquisition"
                .to_string(),
        ),
        PiScanRequestMessage::ProbeSetup => match runner.setup_snapshot().await {
            Ok(snapshot) => {
                drop(progress_tx.send(PiScanProgressMessage::SetupVerified(snapshot)));
            }
            Err(error) => reject(result_tx, error.to_string()),
        },
        PiScanRequestMessage::ManualObservation { package_names } => {
            publish_observation_with_queue(
                runner,
                runner
                    .manual_observation_selected(unix_now(), package_names)
                    .await,
                "selected-target observation",
                progress_tx,
                result_tx,
                dry_run,
                true,
            )
            .await;
        }
        PiScanRequestMessage::Enqueue(request) => {
            handle_production_enqueue(
                runner,
                request,
                progress_tx,
                result_tx,
                dry_run,
                execution_tx,
            )
            .await;
        }
        PiScanRequestMessage::SetConsentDetails {
            consent,
            disclosure_confirmed,
            fallback_confirmed,
            background_paid_execution_confirmed,
            readiness_warning_confirmed,
        } => {
            apply_production_consent(
                runner,
                ProductionConsentUpdate {
                    consent,
                    setup: Some(ProductionSetupConsentUpdate {
                        disclosure_confirmed,
                        fallback_confirmed,
                        background_paid_execution_confirmed,
                        readiness_warning_confirmed,
                    }),
                },
                senders,
                settings,
                consent_state,
                dry_run,
            )
            .await;
        }
        PiScanRequestMessage::SetConsent(consent) => {
            apply_production_consent(
                runner,
                ProductionConsentUpdate {
                    consent,
                    setup: None,
                },
                senders,
                settings,
                consent_state,
                dry_run,
            )
            .await;
        }
        PiScanRequestMessage::SetBackgroundExecution {
            enabled,
            acknowledge,
        } => {
            handle_production_background_execution(
                runner,
                enabled,
                acknowledge,
                senders,
                settings,
                *consent_state,
                dry_run,
            )
            .await;
        }
        PiScanRequestMessage::SetUserPaused(paused) => {
            handle_user_pause(runner, paused, senders).await;
        }
        PiScanRequestMessage::PauseForService => {
            publish_policy_result(
                runner.update_runtime_policy(None, None, true, None).await,
                result_tx,
            );
        }
        PiScanRequestMessage::ClearServicePause { .. } => reject(
            result_tx,
            "production service pauses clear only after exact setup and acquisition revalidation during an explicit target retry"
                .to_string(),
        ),
        PiScanRequestMessage::UpdateCandidates(candidates) => {
            match runner.set_update_candidates(candidates).await {
                Ok(())
                    if consent_state.observation_enabled && consent_state.observation_started =>
                {
                    let observed = runner.update_candidate_observation(unix_now()).await;
                    let observation_succeeded = observed.is_ok();
                    publish_observation_with_queue(
                        runner,
                        observed,
                        "background update-candidate observation",
                        progress_tx,
                        result_tx,
                        dry_run,
                        false,
                    )
                    .await;
                    if observation_succeeded {
                        request_background_execution_if_eligible(
                            execution_tx,
                            settings,
                            *consent_state,
                            dry_run,
                        );
                    }
                }
                Ok(()) => {}
                Err(error) => reject(result_tx, error.to_string()),
            }
        }
        PiScanRequestMessage::AcceptBaseline {
            package_base,
            commit_oid,
            scan_id,
            result_binding,
        } => match runner
            .accept_baseline(
                package_base,
                commit_oid,
                scan_id,
                result_binding.clone(),
                unix_now(),
            )
            .await
        {
            Ok(()) => {
                drop(result_tx.send(PiScanResultMessage::BaselineAccepted { result_binding }));
            }
            Err(error) => reject(result_tx, error.to_string()),
        },
        PiScanRequestMessage::ValidateContinuation {
            package_base,
            observed_head_oid,
            mutable_sources,
            result_binding,
        } => match runner
            .validate_continuation_with_sources(
                package_base.clone(),
                observed_head_oid,
                mutable_sources,
            )
            .await
        {
            Ok(stale) => {
                drop(result_tx.send(PiScanResultMessage::ContinuationValidated {
                    package_base,
                    result_binding,
                    stale,
                }));
            }
            Err(error) => reject(result_tx, error.to_string()),
        },
        PiScanRequestMessage::AdjustBudgets {
            adjustment,
            now_unix,
            acknowledge,
        } => {
            handle_production_budget_adjustment(
                runner,
                ProductionBudgetAdjustmentRequest {
                    adjustment,
                    now_unix,
                    acknowledge,
                },
                senders,
                settings,
                consent_state,
                dry_run,
            )
            .await;
        }
        PiScanRequestMessage::RevalidateBudgets { now_unix } => {
            handle_production_budget_revalidation(
                runner,
                now_unix,
                senders,
                settings,
                consent_state,
                dry_run,
            )
            .await;
        }
        PiScanRequestMessage::Complete { .. } => reject(
            result_tx,
            "production Pi completion is accepted only from the central orchestrator".to_string(),
        ),
    }
}

/// What: Return the first missing durable prerequisite for unattended paid execution.
///
/// Inputs:
/// - `settings`: Current route order whose fallback confirmation must match.
/// - `runtime`: Durable observation and foreground-paid consent.
/// - `setup`: Durable disclosure, background-paid, and verified setup identity.
///
/// Output:
/// - One actionable setup issue, or `None` when existing consent permits enablement.
///
/// Details:
/// - Readiness-warning acceptance is required only when setup produced a warning; that condition is
///   resolved by guided setup before these durable identity fields are accepted.
fn background_enablement_issue(
    settings: &ProductionRuntimeSettings,
    runtime: crate::state::pi_scan::PiScanConsentState,
    setup: &PiScanSetupConsentState,
) -> Option<String> {
    if !runtime.background_observation {
        return Some("background observation consent is not enabled".to_string());
    }
    if !runtime.paid_execution {
        return Some("foreground paid-execution consent is not enabled".to_string());
    }
    if !setup.disclosure_confirmed {
        return Some(
            "provider, privacy, cost, and coverage disclosure is not confirmed".to_string(),
        );
    }
    if !setup.background_paid_execution {
        return Some("independent paid background-execution consent is not enabled".to_string());
    }
    let fallback_required = settings.models.len() > 1;
    if setup.fallback_confirmed != fallback_required {
        return Some(
            "ordered fallback confirmation no longer matches the configured routes".to_string(),
        );
    }
    if setup.confirmed_pi_version.is_empty() || setup.confirmed_pricing_binding.is_empty() {
        return Some(
            "verified Pi version or exact route pricing confirmation is missing".to_string(),
        );
    }
    None
}

/// What: Persist one background preference away from the async request owner.
///
/// Inputs:
/// - `enabled`: Exact durable operational preference.
///
/// Output:
/// - Atomic settings result or actionable task/config failure text.
///
/// Details:
/// - Callers establish authorization ordering before or after awaiting this bounded blocking task.
async fn persist_background_enabled(enabled: bool) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        crate::theme::PiScanSettings::persist_background_enabled_atomic(enabled)
    })
    .await
    .map_err(|error| format!("Pi background preference persistence task failed: {error}"))?
}

/// What: Persist and hot-apply one unattended-execution preference with fail-closed ordering.
///
/// Inputs:
/// - Runtime owner, requested state, request-owned acknowledgement, shared policy/wake senders,
///   mutable request-owner settings, current consent projection, and dry-run state.
///
/// Output:
/// - Exactly one best-effort typed acknowledgement; eligible enablement may queue one wake.
///
/// Details:
/// - Disable revokes before file I/O and remains session-off on failure. Enable validates consent,
///   persists first, publishes authorization second, acknowledges, and only then wakes.
async fn handle_production_background_execution(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    enabled: bool,
    acknowledge: tokio::sync::mpsc::UnboundedSender<PiScanBackgroundExecutionAcknowledgement>,
    senders: &ProductionRequestSenders,
    settings: &mut ProductionRuntimeSettings,
    consent: RuntimeConsentProjection,
    dry_run: bool,
) {
    if dry_run {
        let _ =
            acknowledge.send(PiScanBackgroundExecutionAcknowledgement::DryRunPreview { enabled });
        return;
    }
    if !enabled {
        senders.policy.authorization.publish(false);
        settings.background_execution = false;
        let acknowledgement = persist_background_enabled(false).await.map_or_else(
                |error| PiScanBackgroundExecutionAcknowledgement::Failed {
                    requested_enabled: false,
                    effective_enabled: false,
                    reason: format!(
                        "{error}; background scans remain off for this session, but restart may restore the previous saved setting"
                    ),
                },
                |()| PiScanBackgroundExecutionAcknowledgement::Applied { enabled: false },
            );
        let _ = acknowledge.send(acknowledgement);
        return;
    }
    let (runtime, setup) = match runner.consent_snapshot().await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let _ = acknowledge.send(PiScanBackgroundExecutionAcknowledgement::Failed {
                requested_enabled: true,
                effective_enabled: settings.background_execution,
                reason: error.to_string(),
            });
            return;
        }
    };
    if let Some(reason) = background_enablement_issue(settings, runtime, &setup) {
        let _ = acknowledge.send(PiScanBackgroundExecutionAcknowledgement::NeedsSetup {
            requested_enabled: true,
            effective_enabled: settings.background_execution,
            reason,
        });
        return;
    }
    if let Err(error) = persist_background_enabled(true).await {
        let _ = acknowledge.send(PiScanBackgroundExecutionAcknowledgement::Failed {
            requested_enabled: true,
            effective_enabled: settings.background_execution,
            reason: error,
        });
        return;
    }
    settings.background_execution = true;
    senders.policy.publish(consent, settings, false);
    let _ = acknowledge.send(PiScanBackgroundExecutionAcknowledgement::Applied { enabled: true });
    request_background_execution_if_eligible(&senders.execution, settings, consent, false);
}

/// Apply, acknowledge, and conditionally wake one production budget adjustment.
async fn handle_production_budget_adjustment(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    request: ProductionBudgetAdjustmentRequest,
    senders: &ProductionRequestSenders,
    settings: &ProductionRuntimeSettings,
    consent: &RuntimeConsentProjection,
    dry_run: bool,
) {
    let adjustment = request.adjustment;
    match runner.adjust_budgets(adjustment, request.now_unix).await {
        Ok(result) if result.affected.is_empty() => {
            let _ =
                request
                    .acknowledge
                    .send(PiScanBudgetAdjustmentAcknowledgement::NoLongerBlocked {
                        adjustment,
                        result,
                        dry_run,
                    });
        }
        Ok(result) => {
            let budget_paused = result.budget_paused;
            let _ = request
                .acknowledge
                .send(PiScanBudgetAdjustmentAcknowledgement::Applied {
                    adjustment,
                    result,
                    durable: !dry_run,
                    dry_run,
                });
            if !budget_paused {
                request_background_execution_if_eligible(
                    &senders.execution,
                    settings,
                    *consent,
                    dry_run,
                );
            }
        }
        Err(error) => {
            let reason = error.to_string();
            let _ = request
                .acknowledge
                .send(PiScanBudgetAdjustmentAcknowledgement::Rejected {
                    adjustment,
                    reason: reason.clone(),
                });
            reject(&senders.result, reason);
        }
    }
}

/// Revalidate rolling budgets through the durable owner and wake only under every background gate.
async fn handle_production_budget_revalidation(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    now_unix: u64,
    senders: &ProductionRequestSenders,
    settings: &ProductionRuntimeSettings,
    consent: &RuntimeConsentProjection,
    dry_run: bool,
) {
    match runner.revalidate_budgets(now_unix).await {
        Ok(revalidation) => {
            let budget_paused = revalidation.budget_paused();
            if let crate::pi_scan_orchestrator::PiScanBudgetRevalidation::Changed { runtime } =
                revalidation
            {
                drop(
                    senders
                        .progress
                        .send(PiScanProgressMessage::BudgetRevalidated(runtime)),
                );
            }
            if !budget_paused {
                request_background_execution_if_eligible(
                    &senders.execution,
                    settings,
                    *consent,
                    dry_run,
                );
            }
        }
        Err(error) => reject(&senders.result, error.to_string()),
    }
}

/// Dispatch one foreground request through dry-run acquisition or durable promotion.
async fn handle_production_enqueue(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    request: crate::state::pi_scan::PiScanJobRequest,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    dry_run: bool,
    execution_tx: &tokio::sync::mpsc::UnboundedSender<()>,
) {
    if dry_run {
        match runner.dry_run_acquisition(request.key.clone()).await {
            Ok(receipt) => {
                drop(progress_tx.send(PiScanProgressMessage::DryRunPreview(request)));
                drop(result_tx.send(PiScanResultMessage::DryRunAcquired {
                    key: receipt.key,
                    status: receipt.status,
                    manifest_count: receipt.manifest_count,
                    coverage_notes: receipt.coverage_notes,
                }));
            }
            Err(error) => reject(result_tx, error.to_string()),
        }
        return;
    }
    match runner.promote_queued(request.key.clone()).await {
        Ok(request_id) => {
            let mut request = request;
            request.request_id = request_id;
            drop(progress_tx.send(PiScanProgressMessage::Queued {
                request,
                queue_len: 1,
            }));
            request_execution(execution_tx);
        }
        Err(error) => reject(result_tx, error.to_string()),
    }
}

/// Persist explicit consent and start newly consented observation when setup permits.
async fn apply_production_consent(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    update: ProductionConsentUpdate,
    senders: &ProductionRequestSenders,
    settings: &ProductionRuntimeSettings,
    consent_state: &mut RuntimeConsentProjection,
    dry_run: bool,
) {
    let progress_tx = &senders.progress;
    let result_tx = &senders.result;
    let execution_tx = &senders.execution;
    let previous_consent = *consent_state;
    let mut pending_consent = previous_consent;
    pending_consent.observation_enabled = update.consent.background_observation;
    pending_consent.paid_execution = update.consent.paid_execution;
    if let Some(setup) = update.setup {
        pending_consent.background_paid_execution = setup.background_paid_execution_confirmed;
    }
    if !production_background_wake_eligible(settings, pending_consent, dry_run) {
        senders.policy.publish(pending_consent, settings, dry_run);
    }
    let setup_identity = if let Some(setup) = update.setup {
        let needs_verification = setup.disclosure_confirmed
            || setup.fallback_confirmed
            || setup.readiness_warning_confirmed
            || update.consent.background_observation
            || update.consent.paid_execution;
        if needs_verification {
            match runner.setup_snapshot().await {
                Ok(snapshot) => {
                    drop(progress_tx.send(PiScanProgressMessage::SetupVerified(snapshot.clone())));
                    Some(snapshot)
                }
                Err(error) => {
                    reject(result_tx, error.to_string());
                    return;
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    let runtime_policy = runner
        .update_runtime_policy(Some(update.consent), None, false, None)
        .await;
    let setup_policy = if let Some(setup) = update.setup {
        let (pi_version, pricing_binding) = setup_identity.map_or_else(
            || (String::new(), String::new()),
            |snapshot| (snapshot.pi_version, snapshot.pricing_binding),
        );
        runner
            .update_setup_consent(PiScanSetupConsentState {
                configuration_binding: String::new(),
                disclosure_confirmed: setup.disclosure_confirmed,
                fallback_confirmed: setup.fallback_confirmed,
                background_paid_execution: setup.background_paid_execution_confirmed,
                readiness_warning_confirmed: setup.readiness_warning_confirmed,
                confirmed_pi_version: pi_version,
                confirmed_pricing_binding: pricing_binding,
            })
            .await
    } else {
        Ok(())
    };
    if let Err(error) = runtime_policy.and(setup_policy) {
        reject(result_tx, error.to_string());
        return;
    }
    consent_state.observation_enabled = update.consent.background_observation;
    consent_state.paid_execution = update.consent.paid_execution;
    if let Some(setup) = update.setup {
        consent_state.background_paid_execution = setup.background_paid_execution_confirmed;
    }
    let disclosure_allows_observation = update.setup.is_none_or(|setup| setup.disclosure_confirmed);
    if disclosure_allows_observation
        && update.consent.background_observation
        && !consent_state.observation_started
    {
        let observed = runner.startup_observation(unix_now()).await;
        consent_state.observation_started = observed.is_ok();
        publish_observation_with_queue(
            runner,
            observed,
            "background startup observation",
            progress_tx,
            result_tx,
            dry_run,
            false,
        )
        .await;
    }
    senders.policy.publish(*consent_state, settings, dry_run);
    request_background_execution_if_eligible(execution_tx, settings, *consent_state, dry_run);
}

/// What: Publish discoveries followed by the exact persisted queue requests they created.
///
/// Inputs:
/// - `runner`: Serialized owner of durable queue state.
/// - `observed`: Completed observation result.
/// - `context`: Error context for the caller.
/// - `progress_tx` and `result_tx`: UI projection channels.
/// - `dry_run`: Prevents projecting simulated work as queued.
/// - `manual_response`: Distinguishes a completed selected-target observation even when empty.
///
/// Output:
/// - Sends observation and matching queued progress messages.
///
/// Details:
/// - Reusing Queued keeps live projection identical to manual queueing and restore.
async fn publish_observation_with_queue(
    runner: &PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    observed: Result<Vec<FrozenScanIdentity>, OrchestrationError>,
    context: &str,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    dry_run: bool,
    manual_response: bool,
) {
    let discovered = observed.as_ref().map_or_else(
        |_| Vec::new(),
        |targets| {
            targets
                .iter()
                .map(|target| (target.package_base.clone(), target.commit_oid.clone()))
                .collect::<Vec<_>>()
        },
    );
    if manual_response {
        match observed {
            Ok(targets) => {
                drop(progress_tx.send(PiScanProgressMessage::ManualObserved { targets }));
            }
            Err(error) => reject(result_tx, format!("{context} failed: {error}")),
        }
    } else {
        publish_observation(observed, context, progress_tx, result_tx);
    }
    if dry_run || discovered.is_empty() {
        return;
    }
    let (requests, queue_len) = match runner.state_snapshot().await {
        Ok(state) => {
            let queue_len = state.runtime.queue.len();
            (state.runtime.queue, queue_len)
        }
        Err(error) => {
            reject(
                result_tx,
                format!("{context} queue projection failed: {error}"),
            );
            return;
        }
    };
    for request in requests.into_iter().filter(|request| {
        discovered
            .iter()
            .any(|(base, oid)| request.key.package_base == *base && request.key.commit_oid == *oid)
    }) {
        drop(progress_tx.send(PiScanProgressMessage::Queued { request, queue_len }));
    }
}

/// Publish a completed observation or reduce its failure to an optional-feature rejection.
fn publish_observation(
    observed: Result<Vec<FrozenScanIdentity>, OrchestrationError>,
    context: &str,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
) {
    match observed {
        Ok(targets) => {
            drop(progress_tx.send(PiScanProgressMessage::Observed { targets }));
        }
        Err(error) => reject(result_tx, format!("{context} failed: {error}")),
    }
}

/// Queue one execution wake-up without blocking the runtime request owner.
fn request_execution(execution_tx: &tokio::sync::mpsc::UnboundedSender<()>) {
    let _ = execution_tx.send(());
}

/// What: Own all production execution starts independently from policy request reception.
///
/// Inputs:
/// - Serialized runner, coalescing wake-up receiver, projection channels, and route settings.
///
/// Output:
/// - Sequential queue drain after each wake-up.
///
/// Details:
/// - The runner lock remains the sole execution owner. Separating this loop lets Pause/Resume
///   publish a truthful queued acknowledgement while a model call is still active.
async fn run_production_execution(
    runner: PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    mut execution_rx: tokio::sync::mpsc::UnboundedReceiver<()>,
    progress_tx: tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    settings: ProductionRuntimeSettings,
    policy: Arc<ProductionPolicyProjection>,
) {
    run_wake_loop(&mut execution_rx, || {
        drain_eligible_queue(&runner, &progress_tx, &result_tx, &settings, &policy)
    })
    .await;
}

/// What: Run `drain` once per batch of queued wake-ups until the wake channel closes.
///
/// Inputs:
/// - `wakes`: Execution wake-up channel.
/// - `drain`: Drains every currently eligible queue item.
///
/// Output:
/// - Returns when every wake sender is dropped.
///
/// Details:
/// - Pending wakes are coalesced before draining, never after. A wake sent while a drain
///   runs (for example after its final eligibility check) stays queued and causes one more
///   drain, so newly eligible work is never stranded.
async fn run_wake_loop<F, Fut>(wakes: &mut tokio::sync::mpsc::UnboundedReceiver<()>, mut drain: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    while wakes.recv().await.is_some() {
        while wakes.try_recv().is_ok() {}
        drain().await;
    }
}

/// Own foreground pause requests independently from general operations that may wait on execution.
async fn run_production_user_pauses(
    runner: PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    mut user_pause_rx: tokio::sync::mpsc::UnboundedReceiver<PiScanUserPauseMessage>,
    senders: ProductionRequestSenders,
) {
    while let Some(request) = user_pause_rx.recv().await {
        handle_user_pause(&runner, request.paused, &senders).await;
    }
}

/// What: Publish a truthful pause acknowledgement and persist it at the correct boundary.
///
/// Inputs:
/// - Runner, requested pause value, and the runtime output channels.
///
/// Output:
/// - Immediate `Queued` while active, followed by `Persisted` or `Failed`.
///
/// Details:
/// - Idle changes use the ordinary owner lock. Active changes are completed by `run_next` before
///   releasing its active registration, which prevents another job from starting first.
/// - An idle Resume also revalidates a service pause and wakes the queue, so Resume means the
///   scanner actually continues instead of waiting for an unrelated later wake-up.
async fn handle_user_pause<A: OrchestrationAdapter + Send + 'static>(
    runner: &PiScanSequentialRunner<A>,
    paused: bool,
    senders: &ProductionRequestSenders,
) {
    let notice_tx = &senders.notice;
    let result_tx = &senders.result;
    let queued = match runner.queue_user_pause_if_active(paused) {
        Ok(queued) => queued,
        Err(error) => {
            publish_policy_notice(notice_tx, paused, None, Err(error.to_string()));
            reject(result_tx, error.to_string());
            return;
        }
    };
    if let Some((correlation_id, completion)) = queued {
        publish_policy_notice(
            notice_tx,
            paused,
            Some(correlation_id),
            Ok(PiScanPolicyAcknowledgement::Queued),
        );
        let result = completion.await.map_err(|_| {
            "queued Pi pause persistence completion was lost; retry the policy action".to_string()
        });
        let result = result.and_then(|outcome| outcome.map_err(|error| error.to_string()));
        publish_policy_notice(
            notice_tx,
            paused,
            Some(correlation_id),
            result.map(|()| PiScanPolicyAcknowledgement::Persisted),
        );
        return;
    }
    let result = runner
        .update_runtime_policy(None, Some(paused), false, None)
        .await
        .map_err(|error| error.to_string());
    let resumed = !paused && result.is_ok();
    publish_policy_notice(
        notice_tx,
        paused,
        None,
        result.map(|()| PiScanPolicyAcknowledgement::Persisted),
    );
    if resumed {
        resume_after_service_pause(runner, senders).await;
    }
}

/// What: Clear a service pause after an explicit Resume, then wake the execution loop.
///
/// Inputs:
/// - `runner`: Serialized orchestration owner.
/// - `senders`: Progress, rejection, and execution wake-up channels.
///
/// Output:
/// - Publishes the authoritative runtime state when a service pause was cleared, a rejection
///   with the readiness reason when it stays, and always one execution wake-up.
///
/// Details:
/// - The wake-up is harmless when nothing is eligible: execution re-checks every start gate.
async fn resume_after_service_pause<A: OrchestrationAdapter + Send + 'static>(
    runner: &PiScanSequentialRunner<A>,
    senders: &ProductionRequestSenders,
) {
    match runner.revalidate_service_environment().await {
        Ok(true) => {
            // A job that started meanwhile publishes its own projection; a full snapshot would
            // overwrite its newer Started/PhaseChanged state.
            if let Ok(state) = runner.state_snapshot().await
                && state.runtime.active.is_none()
            {
                drop(
                    senders
                        .progress
                        .send(PiScanProgressMessage::RestoredRuntime(Box::new(state))),
                );
            }
        }
        Ok(false) => {}
        Err(error) => reject(
            &senders.result,
            format!("Pi Scan is still paused because the setup check failed: {error}"),
        ),
    }
    request_execution(&senders.execution);
}

/// Publish one provenance-bearing pause policy notice.
fn publish_policy_notice(
    notice_tx: &tokio::sync::mpsc::UnboundedSender<PiScanRuntimeNotice>,
    paused: bool,
    correlation_id: Option<u64>,
    acknowledgement: Result<PiScanPolicyAcknowledgement, String>,
) {
    let action = if paused {
        PiScanRuntimeAction::Pause
    } else {
        PiScanRuntimeAction::Resume
    };
    let acknowledgement =
        acknowledgement.unwrap_or_else(|reason| PiScanPolicyAcknowledgement::Failed { reason });
    drop(notice_tx.send(PiScanRuntimeNotice {
        provenance: PiScanNoticeProvenance {
            source: PiScanNoticeSource::Foreground,
            action: Some(action),
            correlation_id,
        },
        user_paused: paused,
        acknowledgement,
    }));
}

/// What: Drain eligible work without crossing from a foreground batch into background work.
///
/// Inputs:
/// - `runner`: Serialized queue and execution owner.
/// - `progress_tx`: Active and phase projection channel.
/// - `result_tx`: Terminal result and rejection channel.
/// - `settings`: Exact production route settings.
/// - `policy`: Current unattended-start authorization.
///
/// Output:
/// - Completes when no eligible work remains or after the last queued foreground item settles.
///
/// Details:
/// - A foreground selection may contain several packages. Those packages remain one batch, but
///   queued background packages wait for a later background wake.
async fn drain_eligible_queue<A: OrchestrationAdapter + Send + 'static>(
    runner: &PiScanSequentialRunner<A>,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    settings: &ProductionRuntimeSettings,
    policy: &ProductionPolicyProjection,
) {
    if settings.models.len() > 1 {
        match runner.consent_snapshot().await {
            Ok((_, setup)) if setup.fallback_confirmed => {}
            Ok(_) => {
                reject(
                    result_tx,
                    "ordered Pi fallback routes require explicit confirmation before execution"
                        .to_string(),
                );
                return;
            }
            Err(error) => {
                reject(result_tx, error.to_string());
                return;
            }
        }
    }
    loop {
        let Some(priority) =
            execute_one(runner, progress_tx, result_tx, policy.start_authorization()).await
        else {
            break;
        };
        if priority != PiScanPriority::Foreground {
            continue;
        }
        match runner.state_snapshot().await {
            Ok(state)
                if state
                    .runtime
                    .queue
                    .iter()
                    .any(|request| request.priority == PiScanPriority::Foreground) => {}
            Ok(_) => break,
            Err(error) => {
                reject(result_tx, error.to_string());
                break;
            }
        }
    }
}

/// What: Execute at most one queued item and return the priority that actually started.
///
/// Inputs:
/// - `runner`: Serialized queue and execution owner.
/// - `progress_tx`: Active and phase projection channel.
/// - `result_tx`: Terminal result and rejection channel.
/// - `unattended_authorization`: Start-time authorization for background work.
///
/// Output:
/// - The started item's priority after completion or cancellation, otherwise `None`.
///
/// Details:
/// - The caller uses the returned priority to keep foreground and background drain boundaries
///   separate without changing queue ordering or preemption.
async fn execute_one<A: OrchestrationAdapter + Send + 'static>(
    runner: &PiScanSequentialRunner<A>,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    unattended_authorization: Arc<PiScanUnattendedAuthorization>,
) -> Option<PiScanPriority> {
    let started_at = unix_now();
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (phase_tx, mut phase_rx) = tokio::sync::mpsc::unbounded_channel();
    let run = {
        let runner = runner.clone();
        tokio::spawn(async move {
            runner
                .run_next_with_progress_policy(
                    started_at,
                    started_tx,
                    phase_tx,
                    unattended_authorization,
                )
                .await
        })
    };
    let active = started_rx.recv().await;
    if let Some(item) = active.as_ref() {
        drop(progress_tx.send(PiScanProgressMessage::Started(item.clone())));
    }
    let phase_progress_tx = progress_tx.clone();
    let phase_forwarder = tokio::spawn(async move {
        while let Some(update) = phase_rx.recv().await {
            drop(phase_progress_tx.send(PiScanProgressMessage::PhaseChanged(update)));
        }
    });
    let active_priority = active.as_ref().map(|item| item.request.priority);
    let outcome = run.await;
    let _ = phase_forwarder.await;
    match outcome {
        Ok(Ok(Some(receipt))) => {
            let record = terminal_record_for_active(runner, active.as_ref()).await;
            publish_validated_completion(receipt, record, result_tx);
            active_priority
        }
        Ok(Ok(None)) => None,
        Ok(Err(OrchestrationError::Cancelled)) => {
            let record = terminal_record_for_active(runner, active.as_ref()).await;
            publish_cancelled(record, result_tx);
            active_priority
        }
        Ok(Err(OrchestrationError::PackageFailed(reason))) => {
            let record = terminal_record_for_active(runner, active.as_ref()).await;
            publish_failed(record, result_tx, reason);
            active_priority
        }
        Ok(Err(error)) => {
            let reason = error.to_string();
            let record = terminal_record_for_active(runner, active.as_ref()).await;
            publish_failed(record, result_tx, reason);
            publish_service_pause(runner, progress_tx).await;
            None
        }
        Err(error) => {
            reject(
                result_tx,
                format!("Pi orchestration execution task failed: {error}"),
            );
            None
        }
    }
}

/// Project a sticky service pause so the workspace shows why the queue stopped.
async fn publish_service_pause<A: OrchestrationAdapter + Send + 'static>(
    runner: &PiScanSequentialRunner<A>,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
) {
    let service = crate::state::pi_scan::PiScanPauseReason::Service;
    if let Ok(state) = runner.state_snapshot().await
        && state.runtime.pause_reasons.contains(&service)
    {
        drop(progress_tx.send(PiScanProgressMessage::Paused(
            crate::state::pi_scan::PiScanStartBlock::Paused(service),
        )));
    }
}

/// What: Resolve the exact persisted terminal record for one projected active item.
///
/// Inputs:
/// - `runner`: Single-owner orchestrator whose execution just settled.
/// - `active`: Exact active item previously projected to the UI.
///
/// Output:
/// - Matching terminal record, or `None` when no exact durable transition can be proven.
///
/// Details:
/// - Correlation, request ID, and immutable queue key must all match. Missing or unavailable
///   state is never replaced with a guessed terminal disposition.
async fn terminal_record_for_active<A: OrchestrationAdapter + Send + 'static>(
    runner: &PiScanSequentialRunner<A>,
    active: Option<&crate::state::pi_scan::PiScanActiveItem>,
) -> Option<PiScanTerminalRecord> {
    let active = active?;
    let state = runner.state_snapshot().await.ok()?;
    state.runtime.terminal.into_iter().rev().find(|record| {
        record.correlation_id == active.correlation_id
            && record.request.request_id == active.request.request_id
            && record.request.key == active.request.key
    })
}

/// What: Publish a validated result together with its exact persisted completion.
///
/// Inputs:
/// - `receipt`: Canonical validated result accepted by the orchestrator.
/// - `record`: Exact terminal record resolved from the completed active item.
/// - `result_tx`: UI result projection channel.
///
/// Output:
/// - Sends one atomic result carrying both display data and terminal progress.
///
/// Details:
/// - A missing or mismatched record emits no partial projection and logs that live progress
///   requires restoration from durable runtime state.
fn publish_validated_completion(
    receipt: crate::pi_scan_orchestrator::ExecutionReceipt,
    record: Option<PiScanTerminalRecord>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
) {
    let Some(record) = record.filter(|record| record.status == PiScanTerminalStatus::Completed)
    else {
        tracing::warn!(
            "validated Pi scan lacks its exact persisted completion record; live progress will recover from durable state"
        );
        return;
    };
    drop(result_tx.send(PiScanResultMessage::Validated {
        receipt: Box::new(receipt),
        record,
    }));
}

/// What: Publish an exact persisted cancellation or interruption.
///
/// Inputs:
/// - `record`: Exact terminal record resolved from the orchestrator.
/// - `result_tx`: UI result projection channel.
///
/// Output:
/// - Sends one cancellation/interruption result, or an actionable rejection if unavailable.
///
/// Details:
/// - The record status is preserved so shutdown interruption is never guessed as cancellation.
fn publish_cancelled(
    record: Option<PiScanTerminalRecord>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
) {
    let Some(record) = record else {
        reject(
            result_tx,
            "Pi scan ended without an exact persisted cancellation or interruption record"
                .to_string(),
        );
        return;
    };
    if !matches!(
        record.status,
        PiScanTerminalStatus::Cancelled | PiScanTerminalStatus::Interrupted
    ) {
        reject(
            result_tx,
            "Pi scan cancellation resolved to an unexpected terminal status".to_string(),
        );
        return;
    }
    drop(result_tx.send(PiScanResultMessage::Cancelled {
        record,
        warning: None,
    }));
}

/// What: Publish an exact persisted active-execution failure with actionable context.
///
/// Inputs:
/// - `record`: Exact terminal record resolved from the orchestrator.
/// - `result_tx`: UI result projection channel.
/// - `reason`: Bounded execution failure reason.
///
/// Output:
/// - Sends one failed terminal result, otherwise preserves legacy rejection feedback.
///
/// Details:
/// - Only a durable `Failed` record is projected into live counts; pre-start and persistence
///   errors without a proven terminal transition remain ordinary rejections.
fn publish_failed(
    record: Option<PiScanTerminalRecord>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
    reason: String,
) {
    let Some(record) = record.filter(|record| record.status == PiScanTerminalStatus::Failed) else {
        reject(result_tx, reason);
        return;
    };
    drop(result_tx.send(PiScanResultMessage::Failed { record, reason }));
}

/// Apply exact correlated cancellation while execution continues on the blocking pool.
async fn run_production_cancellations(
    runner: PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    mut cancel_rx: tokio::sync::mpsc::UnboundedReceiver<PiScanCancelMessage>,
    progress_tx: tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
    result_tx: tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
) {
    while let Some(cancel) = cancel_rx.recv().await {
        if runner.cancel(cancel.correlation_id) {
            drop(progress_tx.send(PiScanProgressMessage::Cancelling {
                correlation_id: cancel.correlation_id,
            }));
        } else {
            reject(
                &result_tx,
                format!(
                    "Pi cancellation correlation {} is no longer active",
                    cancel.correlation_id
                ),
            );
        }
    }
}

/// Cancel/reap the active service and acknowledge the durable shutdown boundary.
async fn run_production_shutdown(
    runner: PiScanSequentialRunner<ProductionOrchestrationAdapter>,
    mut shutdown_rx: tokio::sync::mpsc::UnboundedReceiver<PiScanShutdownMessage>,
    progress_tx: tokio::sync::mpsc::UnboundedSender<PiScanProgressMessage>,
) {
    while let Some(shutdown) = shutdown_rx.recv().await {
        let active_interrupted = runner.active_correlation().is_some();
        let result = runner.shutdown(unix_now()).await;
        let ack = PiScanShutdownAck {
            persisted: result.is_ok(),
            active_interrupted,
            warning: result.err().map(|error| error.to_string()),
        };
        drop(shutdown.acknowledge.send(ack.clone()));
        drop(progress_tx.send(PiScanProgressMessage::Shutdown(ack)));
    }
}

/// Reject unexpected legacy WS2 session registrations without leaking a child process.
async fn drain_unused_session_registrations(
    mut session_rx: tokio::sync::mpsc::UnboundedReceiver<PiScanSessionRegistration>,
    result_tx: tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
) {
    while let Some(mut registration) = session_rx.recv().await {
        let warning = registration.target.abort_and_reap().err();
        reject(
            &result_tx,
            warning.map_or_else(
                || {
                    "external Pi session registration is not accepted by the production orchestrator"
                        .to_string()
                },
                |reason| format!("external Pi session was rejected and cleanup failed: {reason}"),
            ),
        );
    }
}

/// Publish a runtime-policy failure while successful updates remain quiet.
fn publish_policy_result(
    result: Result<(), OrchestrationError>,
    result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>,
) {
    if let Err(error) = result {
        reject(result_tx, error.to_string());
    }
}

/// Send one bounded rejection without panicking when the UI has already closed.
fn reject(result_tx: &tokio::sync::mpsc::UnboundedSender<PiScanResultMessage>, reason: String) {
    drop(result_tx.send(PiScanResultMessage::Rejected { reason }));
}

/// Return current Unix seconds for orchestration accounting and persistence.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{
        ProbedModel, ProductionAdapterConfig, ProductionBudgetAdjustmentRequest,
        ProductionOrchestrationAdapter, ProductionPolicyProjection, ProductionRequestSenders,
        ProductionRuntimeSettings, RuntimeConsentProjection, StartupPricingConsent,
        background_observation_due, drain_eligible_queue, handle_production_background_execution,
        handle_production_budget_adjustment, handle_production_budget_revalidation,
        handle_production_request, legacy_consent_binding, legacy_consent_bindings,
        missing_selected_foreign_packages, production_background_wake_eligible,
        production_consent_binding, production_setup_snapshot, publish_cancelled, publish_failed,
        publish_observation, publish_observation_with_queue, publish_policy_notice,
        publish_validated_completion, request_background_execution_if_eligible,
        reservation_from_probed_models, resolve_production_adapter_config, startup_pricing_consent,
    };
    use crate::app::runtime::workers::pi_scan::{
        PiScanBackgroundExecutionAcknowledgement, PiScanBudgetAdjustmentAcknowledgement,
        PiScanNoticeSource, PiScanPolicyAcknowledgement, PiScanProgressMessage,
        PiScanRequestMessage, PiScanResultMessage, PiScanRuntimeAction,
    };
    use crate::logic::pi_scan::acquisition::AcquisitionError;
    use crate::logic::pi_scan::baseline::CommitBuildRelevance;
    use crate::logic::pi_scan::identity::{CommitOid, PackageBase};
    use crate::pi_agent::session::ModelChoice;
    use crate::pi_scan_orchestrator::{
        DiscoveredPackage, ExecutionFailure, FrozenScanIdentity, ORCHESTRATION_SCHEMA_VERSION,
        ObservationCommit, ObservationPackage, OrchestrationAdapter, OrchestrationConfig,
        OrchestrationError, OrchestrationState, PiScanOrchestrator, PiScanSetupConsentState,
        SetupSnapshot,
    };
    use crate::state::pi_scan::{
        PiScanAccountingClass, PiScanBudgetAdjustment, PiScanBudgetLimits, PiScanBudgetRecord,
        PiScanConsentState, PiScanJobRequest, PiScanPauseReason, PiScanPriority, PiScanQueueKey,
        PiScanReservation, PiScanTerminalRecord, PiScanTerminalStatus, USAGE_WINDOW_SECONDS,
    };
    use std::collections::{BTreeSet, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    /// Build deterministic production settings for consent-binding tests.
    fn consent_test_settings() -> ProductionRuntimeSettings {
        ProductionRuntimeSettings {
            binary: "pi".to_string(),
            models: vec![ModelChoice {
                provider: "provider".to_string(),
                model: "model".to_string(),
            }],
            background_execution: true,
            thinking: "medium".to_string(),
            observation_interval_seconds: 900,
            model_attempt_timeout: Duration::from_mins(5),
            logical_timeout: Duration::from_mins(12),
            head_query_timeout: Duration::from_secs(15),
            observation_deadline: Duration::from_secs(90),
            result_retention_days: 30,
            reservation: PiScanReservation {
                tokens: 10_000,
                cost_microusd: 50,
                per_scan_unlimited: false,
            },
            budget_limits: PiScanBudgetLimits {
                starts_per_hour: 5,
                tokens_per_24h: 500_000,
                cost_microusd_per_24h: 50,
            },
            https_proxy: String::new(),
        }
    }

    /// Build private orchestration paths under one test root and exact binding.
    fn consent_test_config(root: &Path, binding: String) -> OrchestrationConfig {
        OrchestrationConfig {
            enabled: true,
            setup_confirmed: false,
            background_execution: true,
            initial_consent: PiScanConsentState::default(),
            consent_binding: binding,
            consent_path: root.join("consent-v1.json"),
            consent_quarantine_dir: root.join("quarantine/consent"),
            dry_run: false,
            state_path: root.join("orchestration-v1.json"),
            results_root: root.join("results-v1"),
            result_quarantine_dir: root.join("quarantine/results"),
            quarantine_dir: root.join("quarantine/orchestration"),
            baseline_path: root.join("baseline-v1.json"),
            baseline_quarantine_dir: root.join("quarantine/baseline"),
            observation_interval_seconds: 900,
            budget_limits: consent_test_settings().budget_limits,
        }
    }

    /// Build an inert production adapter without resolving or invoking machine executables.
    fn consent_test_adapter(root: &Path) -> ProductionOrchestrationAdapter {
        ProductionOrchestrationAdapter::new(ProductionAdapterConfig {
            pi_executable: PathBuf::from("pi-not-invoked"),
            git_executable: PathBuf::from("git-not-invoked"),
            workspace_parent: root.join("workspaces"),
            models: consent_test_settings().models,
            thinking: "medium".to_string(),
            model_attempt_timeout: Duration::from_mins(5),
            logical_timeout: Duration::from_mins(12),
            head_query_timeout: Duration::from_secs(15),
            observation_deadline: Duration::from_secs(90),
            reservation: PiScanReservation {
                tokens: 10_000,
                cost_microusd: 50,
                per_scan_unlimited: false,
            },
            https_proxy: None,
        })
    }

    /// Reset one temporary configuration-root override when its test scope ends.
    struct ConfigRootGuard;

    impl ConfigRootGuard {
        /// Install one isolated configuration root for a filesystem-mutating test.
        fn install(root: &Path) -> Self {
            crate::theme::set_config_dir_override(Some(root.to_path_buf()));
            Self
        }
    }

    impl Drop for ConfigRootGuard {
        fn drop(&mut self) {
            crate::theme::set_config_dir_override(None);
        }
    }

    /// Build settings text whose normal parser yields one valid production runtime.
    fn restart_settings_text(background_enabled: bool, marker: &str) -> String {
        format!(
            "pi_scan_enabled = true\npi_scan_background_enabled = {background_enabled}\npi_scan_binary = pi\npi_scan_provider = provider\npi_scan_model = model\npi_scan_thinking = medium\npi_scan_background_cost_cap_24h = 0.00005\nrestart_test_marker = {marker}\n"
        )
    }

    /// Build the typed request channels used by focused production-owner tests.
    fn production_test_senders(
        policy: Arc<ProductionPolicyProjection>,
    ) -> (
        ProductionRequestSenders,
        tokio::sync::mpsc::UnboundedReceiver<()>,
    ) {
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        (
            ProductionRequestSenders {
                progress,
                result,
                execution,
                notice,
                policy,
            },
            execution_rx,
        )
    }

    /// Exercise one persisted toggle through normal settings parsing and runtime reconstruction.
    async fn assert_background_toggle_restart(
        initial_enabled: bool,
        requested_enabled: bool,
        marker: &str,
    ) {
        let temp = tempfile::tempdir().expect("temp");
        let _config_root = ConfigRootGuard::install(temp.path());
        std::fs::write(
            temp.path().join("settings.conf"),
            restart_settings_text(initial_enabled, marker),
        )
        .expect("initial settings");
        let loaded = crate::theme::settings();
        let options =
            crate::app::runtime::pi_scan_runtime_options_for_settings(&loaded.pi_scan, false);
        let mut runtime_settings = options.production.expect("valid production settings");
        assert_eq!(runtime_settings.background_execution, initial_enabled);
        let owner_root = temp.path().join("owner");
        let binding = production_consent_binding(&runtime_settings);
        let mut config = consent_test_config(&owner_root, binding.clone());
        config.background_execution = runtime_settings.background_execution;
        let mut owner = PiScanOrchestrator::new(config, consent_test_adapter(&owner_root))
            .expect("initial owner");
        persist_ready_test_consent(&mut owner);
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let policy = Arc::new(ProductionPolicyProjection::default());
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        policy.publish(consent, &runtime_settings, false);
        let (senders, mut execution_rx) = production_test_senders(Arc::clone(&policy));
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut consent_state = consent;

        handle_production_request(
            &runner,
            PiScanRequestMessage::SetBackgroundExecution {
                enabled: requested_enabled,
                acknowledge,
            },
            &senders,
            &mut runtime_settings,
            &mut consent_state,
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::Applied { enabled })
                if enabled == requested_enabled
        ));
        assert_eq!(runtime_settings.background_execution, requested_enabled);
        assert_eq!(policy.unattended_execution_allowed(), requested_enabled);
        if requested_enabled {
            assert!(execution_rx.try_recv().is_ok());
        } else {
            assert!(execution_rx.try_recv().is_err());
        }
        drop(runner);

        let restarted = crate::theme::settings();
        let restarted_options =
            crate::app::runtime::pi_scan_runtime_options_for_settings(&restarted.pi_scan, false);
        let restarted_settings = restarted_options
            .production
            .expect("valid restarted production settings");
        assert_eq!(restarted_settings.background_execution, requested_enabled);
        assert_eq!(production_consent_binding(&restarted_settings), binding);
        let mut restarted_config = consent_test_config(&owner_root, binding.clone());
        restarted_config.background_execution = restarted_settings.background_execution;
        let recovered =
            PiScanOrchestrator::new(restarted_config, consent_test_adapter(&owner_root))
                .expect("restarted owner");
        let (runtime, setup) = recovered.consent_snapshot();
        assert!(runtime.background_observation && runtime.paid_execution);
        assert!(setup.disclosure_confirmed);
        assert!(setup.background_paid_execution);
        assert_eq!(setup.configuration_binding, binding);
    }

    /// Deterministic adapter that blocks the first model execution until explicitly released.
    struct BlockingTestAdapter {
        /// Installed package bases returned to one observation cycle.
        packages: Vec<DiscoveredPackage>,
        /// Oldest-first scripted official-AUR observations.
        observations: VecDeque<ObservationPackage>,
        /// Marker published after the first execution starts.
        started: Arc<AtomicBool>,
        /// Gate allowing the first execution to complete.
        release: Arc<AtomicBool>,
        /// Number of model executions actually entered.
        execution_count: Arc<AtomicU64>,
        /// Failure returned by the first execution instead of blocking, when scripted.
        first_failure: Option<ExecutionFailure>,
    }

    impl OrchestrationAdapter for BlockingTestAdapter {
        fn probe_setup(&mut self) -> Result<SetupSnapshot, String> {
            Ok(blocking_test_setup())
        }

        fn enumerate_foreign(&mut self) -> Result<Vec<DiscoveredPackage>, String> {
            Ok(self.packages.clone())
        }

        fn observe_package(
            &mut self,
            _package: &DiscoveredPackage,
            _cursor: Option<&CommitOid>,
        ) -> Result<ObservationPackage, String> {
            self.observations
                .pop_front()
                .ok_or_else(|| "missing blocking test observation".to_string())
        }

        fn execute(
            &mut self,
            target: &FrozenScanIdentity,
            cancelled: &AtomicBool,
        ) -> Result<crate::pi_scan_orchestrator::ExecutionReceipt, ExecutionFailure> {
            let execution_number = self.execution_count.fetch_add(1, Ordering::SeqCst) + 1;
            if execution_number == 1
                && let Some(failure) = self.first_failure.take()
            {
                return Err(failure);
            }
            if execution_number == 1 {
                self.started.store(true, Ordering::SeqCst);
                for _ in 0..1_000 {
                    if self.release.load(Ordering::SeqCst) {
                        break;
                    }
                    if cancelled.load(Ordering::SeqCst) {
                        return Err(ExecutionFailure::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                if !self.release.load(Ordering::SeqCst) {
                    return Err(ExecutionFailure::Service(
                        "blocking test release deadline elapsed".to_string(),
                    ));
                }
            }
            Ok(blocking_test_receipt(target))
        }
    }

    /// Build the two-package blocking adapter used by the typed active-disable regression.
    fn blocking_test_adapter(
        started: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
        execution_count: Arc<AtomicU64>,
    ) -> BlockingTestAdapter {
        BlockingTestAdapter {
            packages: ["first", "second"]
                .into_iter()
                .map(|name| DiscoveredPackage {
                    package_base: PackageBase::new(name).expect("package base"),
                    installed_names: vec![name.to_string()],
                    installed_version: "1.0-1".to_string(),
                    candidate_version: None,
                })
                .collect(),
            observations: VecDeque::from([
                ObservationPackage {
                    package_base: PackageBase::new("first").expect("first base"),
                    head_oid: CommitOid::new("1".repeat(40)).expect("first OID"),
                    commits: vec![ObservationCommit {
                        oid: CommitOid::new("1".repeat(40)).expect("first OID"),
                        relevance: CommitBuildRelevance::BuildRelevant,
                    }],
                    truncated: false,
                    paused_for_rebaseline: false,
                },
                ObservationPackage {
                    package_base: PackageBase::new("second").expect("second base"),
                    head_oid: CommitOid::new("2".repeat(40)).expect("second OID"),
                    commits: vec![ObservationCommit {
                        oid: CommitOid::new("2".repeat(40)).expect("second OID"),
                        relevance: CommitBuildRelevance::BuildRelevant,
                    }],
                    truncated: false,
                    paused_for_rebaseline: false,
                },
            ]),
            started,
            release,
            execution_count,
            first_failure: None,
        }
    }

    /// Build one probe snapshot whose advertised routes carry the given flat rates.
    fn priced_setup_probe(
        routes: &[(&str, &str, u64)],
        catalog_binding: &str,
    ) -> crate::pi_agent::setup_probe::PiSetupProbeSnapshot {
        use crate::logic::pi_scan::pricing::{
            PricingAccounting, PricingSource, RoutePricing, TokenRates,
        };
        use crate::pi_agent::setup_probe::{
            PiSetupAdvertisedRoute, PiSetupIsolationContract, PiSetupProbeSnapshot,
            SETUP_PROBE_MAXIMUM_PRICING_AGE, SETUP_PROBE_RESERVATION_TOKENS,
        };
        PiSetupProbeSnapshot {
            executable: PathBuf::from("/opt/pi/bin/pi"),
            pi_version: crate::pi_agent::PiVersion {
                major: 0,
                minor: 84,
                patch: 0,
            },
            isolation: PiSetupIsolationContract {
                tool_contract_version: crate::pi_agent::TOOL_CONTRACT_VERSION.to_string(),
                extension_sha256: crate::pi_agent::process::EMBEDDED_EXTENSION_SHA256.to_string(),
                active_tools: vec!["pacsea_read_snapshot".to_string()],
                argv: vec!["--mode".to_string(), "rpc".to_string()],
            },
            routes: routes
                .iter()
                .map(|&(provider, model, rate)| PiSetupAdvertisedRoute {
                    provider: provider.to_string(),
                    model: model.to_string(),
                    pricing: RoutePricing {
                        provider: provider.to_string(),
                        model: model.to_string(),
                        rates: TokenRates {
                            input_microusd_per_million: rate,
                            output_microusd_per_million: rate,
                        },
                        source: PricingSource::PiModelCost,
                        accounting: PricingAccounting::Metered,
                    },
                    pricing_provenance: "pi-rpc:get_available_models/Model.cost".to_string(),
                    reservation: PiScanReservation {
                        tokens: SETUP_PROBE_RESERVATION_TOKENS,
                        cost_microusd: rate,
                        per_scan_unlimited: false,
                    },
                })
                .collect(),
            pricing_observed_at_unix_seconds: 1,
            maximum_pricing_age: SETUP_PROBE_MAXIMUM_PRICING_AGE,
            pricing_binding: catalog_binding.to_string(),
        }
    }

    /// Build one exact configured route.
    fn configured_route(provider: &str, model: &str) -> ModelChoice {
        ModelChoice {
            provider: provider.to_string(),
            model: model.to_string(),
        }
    }

    /// The startup projection follows the per-scan limit: zero is Unlimited, a finite limit
    /// prices the worst configured route at that many tokens.
    #[test]
    fn startup_projection_reservation_follows_per_scan_limit() {
        let models = vec![
            configured_route("provider-a", "model-a"),
            configured_route("provider-b", "model-b"),
        ];
        let probe = priced_setup_probe(
            &[
                ("provider-a", "model-a", 2_000_000),
                ("provider-b", "model-b", 4_000_000),
            ],
            "catalog",
        );
        let unlimited = production_setup_snapshot(&probe, &models, 0).expect("unlimited");
        assert_eq!(unlimited.reservation, PiScanReservation::UNLIMITED);
        let bounded = production_setup_snapshot(&probe, &models, 250_000).expect("bounded");
        assert_eq!(bounded.reservation.per_scan_token_limit(), Some(250_000));
        assert_eq!(bounded.reservation.cost_microusd, 1_000_000);
    }

    /// Unlimited scans charge each attempt at its own route's worst rate; an unpriced route
    /// over-charges instead of silently charging nothing.
    #[test]
    fn unlimited_scan_cost_sums_attempts_by_route() {
        let probe = priced_setup_probe(
            &[
                ("provider-a", "model-a", 1_000_000),
                ("provider-b", "model-b", 3_000_000),
            ],
            "catalog",
        );
        let pricing: Vec<_> = probe
            .routes
            .iter()
            .map(|route| {
                (
                    route.provider.clone(),
                    route.model.clone(),
                    route.pricing.clone(),
                )
            })
            .collect();
        let attempt = |provider: &str, model: &str, tokens: u64| {
            crate::logic::pi_scan::result::ModelAttemptRecord {
                provider: provider.to_string(),
                model: model.to_string(),
                validated: false,
                corrected: false,
                usage: crate::logic::pi_scan::result::UsageAccounting {
                    rpc_bytes: 0,
                    reported_tokens: Some(tokens),
                },
            }
        };
        let attempts = [
            attempt("provider-a", "model-a", 1_000),
            attempt("provider-b", "model-b", 2_000),
        ];
        assert_eq!(super::attempts_cost_microusd(&pricing, &attempts), 7_000);
        let unknown = [attempt("provider-z", "model-z", 1)];
        assert_eq!(super::attempts_cost_microusd(&pricing, &unknown), u64::MAX);
    }

    /// What: Pricing bindings written by earlier builds are recognized for the same facts.
    ///
    /// Inputs:
    /// - The two-route fixture probe with the primary route configured.
    ///
    /// Output:
    /// - The three captured pre-v2 vectors (one per historical extension digest) appear in
    ///   `legacy_pricing_bindings`; the v2 binding ignores build-dependent isolation facts.
    #[test]
    fn legacy_pricing_vectors_are_recognized_and_v2_ignores_build_facts() {
        let models = vec![configured_route("provider-a", "model-a")];
        let probe = priced_setup_probe(
            &[("provider-a", "model-a", 10), ("provider-b", "model-b", 20)],
            "catalog",
        );
        let snapshot = production_setup_snapshot(&probe, &models, 0).expect("snapshot");
        for vector in [
            "9389c992a9bc4d3255d5235ec931ee25b15cdfec265a5e76a18291e2e3d98ee3",
            "9933526df113298213140488cb1517584d18fbff3514bf228836b8f16badc9f0",
            "450a4171316ba5823b06c08a5280c69b77d2446bab278dfb7110da53292dcf06",
        ] {
            assert!(
                snapshot.legacy_pricing_bindings.iter().any(|b| b == vector),
                "{vector}"
            );
            assert_ne!(snapshot.pricing_binding, vector);
        }

        let mut rebuilt = probe;
        rebuilt.isolation.extension_sha256 = "f".repeat(64);
        rebuilt.isolation.tool_contract_version = "pacsea-scan-tools-2".to_string();
        rebuilt.isolation.argv.push("--new-flag".to_string());
        for route in &mut rebuilt.routes {
            route.reservation.tokens = 1;
        }
        let after_update = production_setup_snapshot(&rebuilt, &models, 0).expect("snapshot");
        assert_eq!(after_update.pricing_binding, snapshot.pricing_binding);
    }

    /// What: Startup keeps, migrates, or resets persisted pricing consent exactly.
    #[test]
    fn startup_pricing_consent_migrates_only_identical_legacy_facts() {
        let models = vec![configured_route("provider-a", "model-a")];
        let snapshot = |rate: u64| {
            production_setup_snapshot(
                &priced_setup_probe(&[("provider-a", "model-a", rate)], "catalog"),
                &models,
                0,
            )
            .expect("snapshot")
        };
        let current = snapshot(10);
        let consent = |binding: &str| crate::pi_scan_orchestrator::PiScanSetupConsentState {
            configuration_binding: "binding".to_string(),
            disclosure_confirmed: true,
            fallback_confirmed: false,
            background_paid_execution: true,
            readiness_warning_confirmed: true,
            confirmed_pi_version: current.pi_version.clone(),
            confirmed_pricing_binding: binding.to_string(),
        };
        assert_eq!(
            startup_pricing_consent(&consent(&current.pricing_binding), &current),
            StartupPricingConsent::Unchanged
        );
        assert_eq!(
            startup_pricing_consent(&consent(&current.legacy_pricing_bindings[0]), &current),
            StartupPricingConsent::Migrate
        );
        let repriced = snapshot(11);
        assert_eq!(
            startup_pricing_consent(&consent(&repriced.legacy_pricing_bindings[2]), &current),
            StartupPricingConsent::Reset
        );
        assert_eq!(
            startup_pricing_consent(&consent("unrelated"), &current),
            StartupPricingConsent::Reset
        );
        let mut newer_pi = consent(&current.pricing_binding);
        newer_pi.confirmed_pi_version = "0.85.0".to_string();
        assert_eq!(
            startup_pricing_consent(&newer_pi, &current),
            StartupPricingConsent::Reset
        );
    }

    /// A Pi price refresh on a route the scanner never uses must not reset persisted consent.
    #[test]
    fn startup_pricing_binding_ignores_unconfigured_route_prices() {
        let models = vec![configured_route("provider-a", "model-a")];
        let reviewed = priced_setup_probe(
            &[("provider-a", "model-a", 10), ("provider-b", "model-b", 20)],
            "catalog-at-setup",
        );
        let refreshed = priced_setup_probe(
            &[("provider-a", "model-a", 10), ("provider-b", "model-b", 25)],
            "catalog-after-refresh",
        );

        let at_setup = production_setup_snapshot(&reviewed, &models, 0).expect("setup projection");
        let at_startup =
            production_setup_snapshot(&refreshed, &models, 0).expect("startup projection");

        assert_eq!(at_setup.pricing_binding, at_startup.pricing_binding);
        assert_eq!(at_startup.available_models.len(), 2);
    }

    /// Price, order, and membership changes of configured routes still invalidate consent.
    #[test]
    fn startup_pricing_binding_tracks_configured_routes() {
        let catalog = [("provider-a", "model-a", 10), ("provider-b", "model-b", 20)];
        let primary_only = vec![configured_route("provider-a", "model-a")];
        let with_fallback = vec![
            configured_route("provider-a", "model-a"),
            configured_route("provider-b", "model-b"),
        ];
        let reordered = vec![
            configured_route("provider-b", "model-b"),
            configured_route("provider-a", "model-a"),
        ];
        let binding = |routes: &[(&str, &str, u64)], models: &[ModelChoice]| {
            production_setup_snapshot(&priced_setup_probe(routes, "catalog"), models, 0)
                .expect("projection")
                .pricing_binding
        };
        let baseline = binding(&catalog, &with_fallback);

        let primary_repriced = [("provider-a", "model-a", 11), ("provider-b", "model-b", 20)];
        let fallback_repriced = [("provider-a", "model-a", 10), ("provider-b", "model-b", 21)];
        assert_ne!(baseline, binding(&primary_repriced, &with_fallback));
        assert_ne!(baseline, binding(&fallback_repriced, &with_fallback));
        assert_ne!(baseline, binding(&catalog, &reordered));
        assert_ne!(baseline, binding(&catalog, &primary_only));
        assert_eq!(
            binding(&catalog, &primary_only),
            binding(&fallback_repriced, &primary_only)
        );
    }

    /// An unadvertised configured route fails closed instead of narrowing the binding.
    #[test]
    fn startup_projection_rejects_unadvertised_configured_route() {
        let probe = priced_setup_probe(&[("provider-a", "model-a", 10)], "catalog");
        let models = vec![
            configured_route("provider-a", "model-a"),
            configured_route("provider-b", "model-b"),
        ];

        let error = production_setup_snapshot(&probe, &models, 0).expect_err("must fail closed");

        assert!(error.contains("provider-b"), "{error}");
        assert!(production_setup_snapshot(&probe, &[], 0).is_err());
    }

    /// Build the exact verified setup identity used by the blocking adapter.
    fn blocking_test_setup() -> SetupSnapshot {
        SetupSnapshot {
            pi_version: "0.84.0".to_string(),
            available_models: vec![("provider".to_string(), "model".to_string())],
            selected_provider: "provider".to_string(),
            selected_model: "model".to_string(),
            reservation: PiScanReservation {
                tokens: 10_000,
                cost_microusd: 50,
                per_scan_unlimited: false,
            },
            route_reservations: vec![(
                "provider".to_string(),
                "model".to_string(),
                PiScanReservation {
                    tokens: 10_000,
                    cost_microusd: 50,
                    per_scan_unlimited: false,
                },
            )],
            pricing_binding: "pricing-v1".to_string(),
            legacy_pricing_bindings: Vec::new(),
            pricing_observed_at_unix_seconds: 1,
            maximum_pricing_age_seconds: 900,
            pricing_summary: vec!["provider/model test pricing".to_string()],
        }
    }

    /// Build one canonical successful receipt for the exact blocking-adapter target.
    fn blocking_test_receipt(
        target: &FrozenScanIdentity,
    ) -> crate::pi_scan_orchestrator::ExecutionReceipt {
        crate::pi_scan_orchestrator::ExecutionReceipt {
            result: crate::logic::pi_scan::result::MergedScanResult {
                identity: crate::logic::pi_scan::result::ExpectedIdentity {
                    scan_id: target.scan_id.clone(),
                    package_base: target.package_base.as_str().to_string(),
                    commit_oid: target.commit_oid.as_str().to_string(),
                },
                coverage: crate::logic::pi_scan::result::Coverage::Complete,
                limitations: Vec::new(),
                findings: Vec::new(),
            },
            observed_head_oid: target.observed_head_oid.clone(),
            provenance: crate::logic::pi_scan::result::ScanProvenance {
                pi_version: "0.84.0".to_string(),
                extension_sha256: "b".repeat(64),
                prompt_version: "pacsea-scan-prompt-1".to_string(),
                schema_version: "pacsea-scan-result-1".to_string(),
                tool_contract_version: "pacsea-scan-tools-1".to_string(),
                attempts: Vec::new(),
            },
            manifests: vec![crate::logic::pi_scan::manifest::CanonicalManifest::new(
                Vec::new(),
            )],
            usage: crate::state::pi_scan::PiScanActualUsage {
                tokens: 10,
                cost_microusd: 2,
            },
            stale: false,
            mutable_sources: Vec::new(),
        }
    }

    /// A foreground drain must stop before the next queued background package.
    #[tokio::test]
    async fn foreground_drain_stops_before_background_queue() {
        let temp = tempfile::tempdir().expect("temp");
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(true));
        let execution_count = Arc::new(AtomicU64::new(0));
        let adapter =
            blocking_test_adapter(Arc::clone(&started), release, Arc::clone(&execution_count));
        let mut config = consent_test_config(temp.path(), "foreground-drain-binding".to_string());
        config.setup_confirmed = true;
        config.initial_consent = PiScanConsentState {
            background_observation: true,
            paid_execution: true,
        };
        let mut owner = PiScanOrchestrator::new(config, adapter).expect("owner");
        owner
            .startup_observation(1)
            .expect("queue two background packages");
        let selected_key = owner
            .state()
            .runtime
            .queue
            .front()
            .expect("first queued package")
            .key
            .clone();
        owner
            .promote_queued(&selected_key)
            .expect("promote selected package");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let settings = consent_test_settings();
        let policy = ProductionPolicyProjection::default();
        policy.publish(
            RuntimeConsentProjection {
                observation_enabled: true,
                observation_started: true,
                paid_execution: true,
                background_paid_execution: true,
            },
            &settings,
            false,
        );
        let (progress_tx, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result_tx, _result_rx) = tokio::sync::mpsc::unbounded_channel();

        drain_eligible_queue(&runner, &progress_tx, &result_tx, &settings, &policy).await;

        let state = runner.state_snapshot().await.expect("state");
        assert_eq!(execution_count.load(Ordering::SeqCst), 1);
        assert_eq!(state.runtime.terminal.len(), 1);
        assert_eq!(state.runtime.queue.len(), 1);
        assert_eq!(state.runtime.queue[0].priority, PiScanPriority::Background);
    }

    /// Drain both packages as one foreground batch after the first execution fails.
    async fn drain_foreground_pair_after_failure(
        failure: ExecutionFailure,
    ) -> (u64, OrchestrationState) {
        let temp = tempfile::tempdir().expect("temp");
        let execution_count = Arc::new(AtomicU64::new(0));
        let mut adapter = blocking_test_adapter(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(true)),
            Arc::clone(&execution_count),
        );
        adapter.first_failure = Some(failure);
        let mut config = consent_test_config(temp.path(), "failure-drain-binding".to_string());
        config.setup_confirmed = true;
        config.initial_consent = PiScanConsentState {
            background_observation: true,
            paid_execution: true,
        };
        let mut owner = PiScanOrchestrator::new(config, adapter).expect("owner");
        owner.startup_observation(1).expect("queue two packages");
        let keys: Vec<_> = owner
            .state()
            .runtime
            .queue
            .iter()
            .map(|request| request.key.clone())
            .collect();
        for key in &keys {
            owner.promote_queued(key).expect("promote package");
        }
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let settings = consent_test_settings();
        let policy = ProductionPolicyProjection::default();
        let (progress_tx, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result_tx, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        drain_eligible_queue(&runner, &progress_tx, &result_tx, &settings, &policy).await;
        let state = runner.state_snapshot().await.expect("state");
        (execution_count.load(Ordering::SeqCst), state)
    }

    /// A package-only failure must not stop the remaining foreground batch.
    #[tokio::test]
    async fn foreground_drain_continues_after_a_package_failure() {
        let (executions, state) = drain_foreground_pair_after_failure(ExecutionFailure::Package(
            "the immutable AUR recipe could not be parsed".to_string(),
        ))
        .await;
        assert_eq!(executions, 2);
        assert!(state.runtime.queue.is_empty());
        assert!(state.runtime.pause_reasons.is_empty());
        let statuses: Vec<_> = state
            .runtime
            .terminal
            .iter()
            .map(|record| record.status)
            .collect();
        assert_eq!(
            statuses,
            [
                PiScanTerminalStatus::Failed,
                PiScanTerminalStatus::Completed
            ]
        );
    }

    /// A service failure still pauses and stops the batch fail-closed.
    #[tokio::test]
    async fn foreground_drain_stops_after_a_service_failure() {
        let (executions, state) =
            drain_foreground_pair_after_failure(ExecutionFailure::Service("disk full".to_string()))
                .await;
        assert_eq!(executions, 1);
        assert_eq!(state.runtime.queue.len(), 1);
        assert!(
            state
                .runtime
                .pause_reasons
                .contains(&crate::state::pi_scan::PiScanPauseReason::Service)
        );
    }

    /// An idle Resume revalidates the environment, clears a service pause, and wakes the queue.
    #[tokio::test]
    async fn resume_clears_a_revalidated_service_pause_and_wakes_execution() {
        let temp = tempfile::tempdir().expect("temp");
        let adapter = blocking_test_adapter(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicU64::new(0)),
        );
        let config = consent_test_config(temp.path(), "resume-binding".to_string());
        let mut owner = PiScanOrchestrator::new(config, adapter).expect("owner");
        owner
            .update_runtime_policy(None, Some(true), true, None)
            .expect("user and service pause");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, mut result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::new(ProductionPolicyProjection::default()),
        };

        super::handle_user_pause(&runner, false, &senders).await;

        let state = runner.state_snapshot().await.expect("state");
        assert!(state.runtime.pause_reasons.is_empty());
        assert!(execution_rx.try_recv().is_ok(), "resume wakes the queue");
        assert!(matches!(
            progress_rx.try_recv(),
            Ok(PiScanProgressMessage::RestoredRuntime(restored))
                if restored.runtime.pause_reasons.is_empty()
        ));
        assert!(result_rx.try_recv().is_err(), "no rejection on success");
    }

    /// Recipe, membership, and model-result failures concern one package; others do not.
    #[test]
    fn failures_are_classified_by_how_much_of_the_queue_they_affect() {
        use super::ExecutionError;
        use super::{acquisition_failure, map_execution_failure};
        let recipe = AcquisitionError::RecipeInvalid {
            source: crate::logic::pi_scan::recipe::SrcInfoError {
                line: 55,
                reason: "key must be non-empty".to_string(),
            },
        };
        assert!(matches!(
            acquisition_failure(&recipe),
            ExecutionFailure::Package(_)
        ));
        let unresolved = AcquisitionError::PackageBaseUnresolved {
            package_name: "gone".to_string(),
            reason: "no result".to_string(),
        };
        assert!(matches!(
            acquisition_failure(&unresolved),
            ExecutionFailure::Package(_)
        ));
        let network = AcquisitionError::Network {
            url: "https://example.com/a".to_string(),
            reason: "connection refused".to_string(),
        };
        assert!(matches!(
            acquisition_failure(&network),
            ExecutionFailure::Environment(_)
        ));
        let workspace = AcquisitionError::Workspace {
            path: std::path::PathBuf::from("/tmp/x"),
            reason: "no space left".to_string(),
        };
        assert!(matches!(
            acquisition_failure(&workspace),
            ExecutionFailure::Service(_)
        ));
        assert!(matches!(
            map_execution_failure(&ExecutionError::AttemptsExhausted),
            ExecutionFailure::Package(_)
        ));
        assert!(matches!(
            map_execution_failure(&ExecutionError::LogicalTimeout),
            ExecutionFailure::Package(_)
        ));
        assert!(matches!(
            map_execution_failure(&ExecutionError::Rpc("provider down".to_string())),
            ExecutionFailure::Environment(_)
        ));
        assert!(matches!(
            super::retried_acquisition_failure("stage", &network, &recipe),
            ExecutionFailure::Package(reason) if reason.contains("twice")
        ));
        assert!(matches!(
            super::retried_acquisition_failure("stage", &network, &network),
            ExecutionFailure::Environment(_)
        ));
        assert!(matches!(
            map_execution_failure(&ExecutionError::InvalidInput(
                "confirmed model is not available".to_string()
            )),
            ExecutionFailure::Service(_)
        ));
        assert_eq!(
            map_execution_failure(&ExecutionError::Cancelled),
            ExecutionFailure::Cancelled
        );
    }

    /// Persist one orchestration state envelope for production-owner recovery tests.
    fn persist_test_state(root: &Path, state: &OrchestrationState) {
        let path = root.join("orchestration-v1.json");
        let content = serde_json::json!({
            "schema_version": ORCHESTRATION_SCHEMA_VERSION,
            "state": state,
        });
        std::fs::write(
            path,
            serde_json::to_vec_pretty(&content).expect("state json"),
        )
        .expect("persist state fixture");
    }

    /// Persist fully confirmed runtime/setup consent under one test binding.
    fn persist_test_consent(orchestrator: &mut PiScanOrchestrator<ProductionOrchestrationAdapter>) {
        orchestrator
            .update_runtime_policy(
                Some(PiScanConsentState {
                    background_observation: true,
                    paid_execution: true,
                }),
                None,
                false,
                None,
            )
            .expect("runtime consent");
        orchestrator
            .update_setup_consent(PiScanSetupConsentState {
                configuration_binding: String::new(),
                disclosure_confirmed: true,
                fallback_confirmed: true,
                background_paid_execution: true,
                readiness_warning_confirmed: true,
                confirmed_pi_version: "0.84.0".to_string(),
                confirmed_pricing_binding: "pricing-v1".to_string(),
            })
            .expect("setup consent");
    }

    /// Persist setup and consent matching the single-route test settings exactly.
    fn persist_ready_test_consent(
        orchestrator: &mut PiScanOrchestrator<ProductionOrchestrationAdapter>,
    ) {
        orchestrator
            .update_runtime_policy(
                Some(PiScanConsentState {
                    background_observation: true,
                    paid_execution: true,
                }),
                None,
                false,
                None,
            )
            .expect("runtime consent");
        orchestrator
            .update_setup_consent(PiScanSetupConsentState {
                configuration_binding: String::new(),
                disclosure_confirmed: true,
                fallback_confirmed: false,
                background_paid_execution: true,
                readiness_warning_confirmed: false,
                confirmed_pi_version: "0.84.0".to_string(),
                confirmed_pricing_binding: "pricing-v1".to_string(),
            })
            .expect("setup consent");
    }

    /// Build one exact terminal record for result-publication tests.
    fn terminal_record(status: PiScanTerminalStatus) -> PiScanTerminalRecord {
        PiScanTerminalRecord {
            request: PiScanJobRequest {
                request_id: 7,
                key: PiScanQueueKey {
                    package_base: PackageBase::new("progress-demo").expect("package base"),
                    commit_oid: CommitOid::new("a".repeat(40)).expect("commit OID"),
                },
                priority: PiScanPriority::Foreground,
                reservation: PiScanReservation {
                    tokens: 1_000,
                    cost_microusd: 10,
                    per_scan_unlimited: false,
                },
                manual_budget_override_confirmed: false,
            },
            correlation_id: 19,
            status,
            finished_at_unix: 20,
        }
    }

    /// Build one deterministic validated receipt for progress-publication tests.
    fn execution_receipt() -> crate::pi_scan_orchestrator::ExecutionReceipt {
        let record = terminal_record(PiScanTerminalStatus::Completed);
        crate::pi_scan_orchestrator::ExecutionReceipt {
            result: crate::logic::pi_scan::result::MergedScanResult {
                identity: crate::logic::pi_scan::result::ExpectedIdentity {
                    scan_id: "scan-progress-demo".to_string(),
                    package_base: record.request.key.package_base.as_str().to_string(),
                    commit_oid: record.request.key.commit_oid.as_str().to_string(),
                },
                coverage: crate::logic::pi_scan::result::Coverage::Complete,
                limitations: Vec::new(),
                findings: Vec::new(),
            },
            observed_head_oid: record.request.key.commit_oid,
            provenance: crate::logic::pi_scan::result::ScanProvenance {
                pi_version: "0.84.0".to_string(),
                extension_sha256: "b".repeat(64),
                prompt_version: "pacsea-scan-prompt-1".to_string(),
                schema_version: "pacsea-scan-result-1".to_string(),
                tool_contract_version: "pacsea-scan-tools-1".to_string(),
                attempts: Vec::new(),
            },
            manifests: vec![crate::logic::pi_scan::manifest::CanonicalManifest::new(
                Vec::new(),
            )],
            usage: crate::state::pi_scan::PiScanActualUsage {
                tokens: 10,
                cost_microusd: 2,
            },
            stale: false,
            mutable_sources: Vec::new(),
        }
    }

    /// Successful publication must carry terminal progress atomically with the result.
    #[test]
    fn validated_completion_publishes_atomic_terminal_progress() {
        let (result_tx, mut result_rx) = tokio::sync::mpsc::unbounded_channel();

        publish_validated_completion(
            execution_receipt(),
            Some(terminal_record(PiScanTerminalStatus::Completed)),
            &result_tx,
        );

        assert!(matches!(
            result_rx.try_recv(),
            Ok(PiScanResultMessage::Validated { record, .. })
                if record.status == PiScanTerminalStatus::Completed
        ));
        assert!(matches!(
            result_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
    }

    /// Failed and interrupted publishers must preserve their exact terminal dispositions.
    #[test]
    fn terminal_publishers_preserve_failed_and_interrupted_statuses() {
        let (result_tx, mut result_rx) = tokio::sync::mpsc::unbounded_channel();

        publish_cancelled(
            Some(terminal_record(PiScanTerminalStatus::Interrupted)),
            &result_tx,
        );
        assert!(matches!(
            result_rx.try_recv(),
            Ok(PiScanResultMessage::Cancelled { record, warning: None })
                if record.status == PiScanTerminalStatus::Interrupted
        ));

        publish_failed(
            Some(terminal_record(PiScanTerminalStatus::Failed)),
            &result_tx,
            "typed failure".to_string(),
        );
        assert!(matches!(
            result_rx.try_recv(),
            Ok(PiScanResultMessage::Failed { record, reason })
                if record.status == PiScanTerminalStatus::Failed && reason == "typed failure"
        ));
    }

    /// Empty manual observations still publish a typed response for pending UI intent.
    #[tokio::test]
    async fn empty_manual_observation_publishes_completion() {
        let temp = tempfile::tempdir().expect("temp");
        let settings = consent_test_settings();
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result_tx, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        publish_observation_with_queue(
            &runner,
            Ok(Vec::new()),
            "selected-target observation",
            &progress_tx,
            &result_tx,
            false,
            true,
        )
        .await;
        assert!(
            matches!(progress_rx.try_recv(), Ok(PiScanProgressMessage::ManualObserved { targets }) if targets.is_empty())
        );
        assert!(progress_rx.try_recv().is_err());
    }

    /// What: Reject a candidate request without waking when setup is unconfirmed.
    ///
    /// Inputs:
    /// - A production owner with no setup consent and otherwise eligible session policy.
    ///
    /// Output:
    /// - No execution wake after `ensure_enabled` rejects observation.
    ///
    /// Details:
    /// - A successful production observation requires installed foreign packages, AUR RPC, and
    ///   a Pi setup probe; the inert test adapter cannot simulate that path without machine state.
    ///   The successful wake predicate is tested separately with typed consent and dry-run gates.
    #[tokio::test]
    async fn update_candidates_request_does_not_wake_without_setup() {
        let temp = tempfile::tempdir().expect("temp");
        let mut settings = consent_test_settings();
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (senders, mut execution_rx) =
            production_test_senders(Arc::new(ProductionPolicyProjection::default()));
        let mut consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        handle_production_request(
            &runner,
            PiScanRequestMessage::UpdateCandidates(Vec::new()),
            &senders,
            &mut settings,
            &mut consent,
            false,
        )
        .await;
        assert!(execution_rx.try_recv().is_err());
    }

    /// Update-candidate wakes use the same paid-background and dry-run gate as periodic work.
    #[test]
    fn candidate_wake_requires_paid_background_consent_and_real_execution() {
        let settings = consent_test_settings();
        let mut consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: false,
        };
        let (execution_tx, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        request_background_execution_if_eligible(&execution_tx, &settings, consent, false);
        assert!(execution_rx.try_recv().is_err());
        consent.background_paid_execution = true;
        request_background_execution_if_eligible(&execution_tx, &settings, consent, true);
        assert!(execution_rx.try_recv().is_err());
        request_background_execution_if_eligible(&execution_tx, &settings, consent, false);
        assert!(execution_rx.try_recv().is_ok());
    }

    /// A transient startup failure must not permanently disable consented periodic observation.
    #[test]
    fn background_observation_remains_due_after_startup_failure() {
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: false,
            paid_execution: true,
            background_paid_execution: true,
        };

        assert!(background_observation_due(consent));
    }

    /// A failed startup observation must block the post-adjustment background wake path.
    #[test]
    fn failed_startup_observation_blocks_adjustment_wake() {
        let settings = consent_test_settings();
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: false,
            paid_execution: true,
            background_paid_execution: true,
        };
        let (execution_tx, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();

        request_background_execution_if_eligible(&execution_tx, &settings, consent, false);

        assert!(!production_background_wake_eligible(
            &settings, consent, false
        ));
        assert!(matches!(
            execution_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
    }

    /// Every session-only unattended gate is read from the synchronized start-time projection.
    #[test]
    fn production_policy_projection_fails_closed_after_each_revocation() {
        let settings = consent_test_settings();
        let policy = ProductionPolicyProjection::default();
        let allowed = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        policy.publish(allowed, &settings, false);
        assert!(policy.unattended_execution_allowed());

        policy.publish(
            RuntimeConsentProjection {
                observation_enabled: false,
                ..allowed
            },
            &settings,
            false,
        );
        assert!(!policy.unattended_execution_allowed());
        policy.publish(
            RuntimeConsentProjection {
                background_paid_execution: false,
                ..allowed
            },
            &settings,
            false,
        );
        assert!(!policy.unattended_execution_allowed());
    }

    /// Rolling expiry revalidates and persists even when observation consent is disabled.
    #[tokio::test]
    async fn production_budget_revalidation_runs_without_observation_consent() {
        let temp = tempfile::tempdir().expect("temp");
        let settings = consent_test_settings();
        let mut state = OrchestrationState::default();
        state.runtime.budget_limits = settings.budget_limits;
        state
            .runtime
            .pause_reasons
            .insert(PiScanPauseReason::Budget);
        state
            .runtime
            .enqueue(PiScanJobRequest {
                request_id: 1,
                key: PiScanQueueKey {
                    package_base: PackageBase::new("expiry-demo").expect("package base"),
                    commit_oid: CommitOid::new("a".repeat(40)).expect("commit OID"),
                },
                priority: PiScanPriority::Background,
                reservation: PiScanReservation {
                    tokens: 10_000,
                    cost_microusd: 50,
                    per_scan_unlimited: false,
                },
                manual_budget_override_confirmed: false,
            })
            .expect("queue");
        state.runtime.budget.records.push(PiScanBudgetRecord {
            correlation_id: 1,
            started_at_unix: 1,
            class: PiScanAccountingClass::Background,
            reserved: PiScanReservation {
                tokens: settings.budget_limits.tokens_per_24h,
                cost_microusd: settings.budget_limits.cost_microusd_per_24h,
                per_scan_unlimited: false,
            },
            consumed_tokens: None,
            consumed_cost_microusd: None,
        });
        persist_test_state(temp.path(), &state);
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::new(ProductionPolicyProjection::default()),
        };
        let consent = RuntimeConsentProjection {
            observation_enabled: false,
            observation_started: false,
            paid_execution: true,
            background_paid_execution: true,
        };

        handle_production_budget_revalidation(
            &runner,
            USAGE_WINDOW_SECONDS + 2,
            &senders,
            &settings,
            &consent,
            false,
        )
        .await;

        let persisted = runner.state_snapshot().await.expect("state snapshot");
        assert!(
            !persisted
                .runtime
                .pause_reasons
                .contains(&PiScanPauseReason::Budget)
        );
        assert_eq!(
            persisted.runtime.budget.records,
            [] as [crate::state::pi_scan::PiScanBudgetRecord; 0]
        );
        assert!(matches!(
            progress_rx.try_recv(),
            Ok(PiScanProgressMessage::BudgetRevalidated(runtime))
                if !runtime.pause_reasons.contains(&PiScanPauseReason::Budget)
                    && runtime.budget.records.is_empty()
        ));
        assert!(matches!(
            execution_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
    }

    /// A rejected post-rename sync must restore settings and leave owner/restart policy unchanged.
    #[tokio::test]
    #[cfg(unix)]
    async fn budget_adjustment_post_rename_sync_failure_rolls_back_every_projection() {
        let temp = tempfile::tempdir().expect("temp");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        let settings_path = temp.path().join("settings.conf");
        let prior_settings = b"pi_scan_background_starts_per_hour = 5\npi_scan_background_token_cap_24h = 500000\npi_scan_background_cost_cap_24h = 0.00004\nunrelated = exact\n";
        std::fs::write(&settings_path, prior_settings).expect("settings");
        let mut settings = consent_test_settings();
        settings.budget_limits.cost_microusd_per_24h = 40;
        let mut state = OrchestrationState::default();
        state.runtime.budget_limits = settings.budget_limits;
        state
            .runtime
            .pause_reasons
            .insert(PiScanPauseReason::Budget);
        state
            .runtime
            .enqueue(PiScanJobRequest {
                request_id: 1,
                key: PiScanQueueKey {
                    package_base: PackageBase::new("rollback-demo").expect("base"),
                    commit_oid: CommitOid::new("b".repeat(40)).expect("OID"),
                },
                priority: PiScanPriority::Background,
                reservation: PiScanReservation {
                    tokens: 10_000,
                    cost_microusd: 50,
                    per_scan_unlimited: false,
                },
                manual_budget_override_confirmed: false,
            })
            .expect("queue");
        persist_test_state(temp.path(), &state);
        let mut config = consent_test_config(temp.path(), production_consent_binding(&settings));
        config.budget_limits = settings.budget_limits;
        let owner = PiScanOrchestrator::new(config.clone(), consent_test_adapter(temp.path()))
            .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::new(ProductionPolicyProjection::default()),
        };
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();
        crate::theme::fail_next_parent_directory_sync_after_rename();

        handle_production_budget_adjustment(
            &runner,
            ProductionBudgetAdjustmentRequest {
                adjustment: PiScanBudgetAdjustment::Double,
                now_unix: 2,
                acknowledge,
            },
            &senders,
            &settings,
            &RuntimeConsentProjection {
                observation_enabled: true,
                observation_started: true,
                paid_execution: true,
                background_paid_execution: true,
            },
            false,
        )
        .await;

        let acknowledgement = acknowledgement_rx.recv().await.expect("acknowledgement");
        assert!(
            matches!(
                &acknowledgement,
                PiScanBudgetAdjustmentAcknowledgement::Rejected { reason, .. }
                    if reason.contains("rollback restored the exact prior settings snapshot")
            ),
            "unexpected acknowledgement: {acknowledgement:?}"
        );
        assert!(execution_rx.try_recv().is_err());
        assert_eq!(
            std::fs::read(&settings_path).expect("settings bytes"),
            prior_settings
        );
        assert_eq!(
            runner
                .state_snapshot()
                .await
                .expect("owner state")
                .runtime
                .budget_limits,
            settings.budget_limits
        );
        drop(runner);
        let restarted =
            PiScanOrchestrator::new(config, consent_test_adapter(temp.path())).expect("restart");
        assert_eq!(
            restarted.state().runtime.budget_limits,
            settings.budget_limits
        );
        crate::theme::set_config_dir_override(None);
    }

    /// Background observation failures must identify their trigger in the status notice.
    #[test]
    fn background_observation_failure_names_its_trigger() {
        let (progress_tx, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result_tx, mut result_rx) = tokio::sync::mpsc::unbounded_channel();

        publish_observation(
            Err(OrchestrationError::Observation(
                "network unavailable".to_string(),
            )),
            "background startup observation",
            &progress_tx,
            &result_tx,
        );

        assert!(matches!(
            result_rx.try_recv(),
            Ok(PiScanResultMessage::Rejected { reason })
                if reason == "background startup observation failed: network unavailable"
        ));
    }

    /// Policy acknowledgement must carry typed foreground provenance independent of UI history.
    #[test]
    fn policy_notice_carries_action_and_correlation_provenance() {
        let (notice_tx, mut notice_rx) = tokio::sync::mpsc::unbounded_channel();

        publish_policy_notice(
            &notice_tx,
            true,
            Some(42),
            Ok(PiScanPolicyAcknowledgement::Queued),
        );

        let notice = notice_rx.try_recv().expect("typed notice");
        assert_eq!(notice.provenance.source, PiScanNoticeSource::Foreground);
        assert_eq!(notice.provenance.action, Some(PiScanRuntimeAction::Pause));
        assert_eq!(notice.provenance.correlation_id, Some(42));
        assert_eq!(notice.acknowledgement, PiScanPolicyAcknowledgement::Queued);
    }

    /// An uninstalled search result must produce scoped guidance instead of scanning everything.
    #[test]
    fn selected_target_must_be_an_installed_foreign_package() {
        let selected = BTreeSet::from(["pacsea-bin".to_string()]);
        let foreign = vec![("qml-vulkan".to_string(), "1.0-1".to_string())];

        assert_eq!(
            missing_selected_foreign_packages(&selected, &foreign),
            ["pacsea-bin"]
        );
    }

    /// HTTP 429 is transient so an execution-time metadata fetch receives the bounded retry.
    #[test]
    fn aur_rpc_rate_limit_is_transient_before_model_execution() {
        let error = AcquisitionError::Network {
            url: "https://aur.archlinux.org/rpc/v5/info".to_string(),
            reason: "AUR RPC rate limit reached (HTTP 429); wait before retrying".to_string(),
        };

        assert!(ProductionOrchestrationAdapter::is_transient_pre_model(
            &error
        ));
    }

    /// Verify Pi native per-million prices produce an exact conservative reservation.
    #[test]
    fn probed_model_prices_bound_the_reservation_exactly() {
        let available = vec![ProbedModel {
            provider: "anthropic".to_string(),
            model: "claude-x".to_string(),
            cost: Some(serde_json::json!({ "input": 3.0, "output": 15.0 })),
        }];
        let choices = vec![ModelChoice {
            provider: "anthropic".to_string(),
            model: "claude-x".to_string(),
        }];
        let reservation = reservation_from_probed_models(
            &available,
            &choices,
            PiScanReservation {
                tokens: 10_000,
                cost_microusd: 150_000,
                per_scan_unlimited: false,
            },
        )
        .expect("exact cap accepts");
        assert_eq!(reservation.tokens, 10_000);
        assert_eq!(reservation.cost_microusd, 150_000);
        assert!(
            reservation_from_probed_models(
                &available,
                &choices,
                PiScanReservation {
                    tokens: 10_000,
                    cost_microusd: 149_999,
                    per_scan_unlimited: false,
                },
            )
            .is_err(),
            "one micro-USD below the exact reservation must fail closed"
        );
    }

    /// Pre-v2 binding with the most recent historical extension and the background field.
    fn legacy_background_consent_binding(settings: &ProductionRuntimeSettings) -> String {
        legacy_consent_binding(
            settings,
            crate::pi_agent::legacy_binding::EXTENSION_SHA256[2],
            true,
            false,
        )
    }

    /// Pre-v2 binding with the most recent historical extension, background, and budgets.
    fn legacy_budget_inclusive_consent_binding(settings: &ProductionRuntimeSettings) -> String {
        legacy_consent_binding(
            settings,
            crate::pi_agent::legacy_binding::EXTENSION_SHA256[2],
            true,
            true,
        )
    }

    /// What: Fixed vectors written by earlier builds stay recognized for migration.
    ///
    /// Inputs:
    /// - The shared consent fixture settings.
    ///
    /// Output:
    /// - Every binding below, captured from the code of the build that wrote it, appears in
    ///   [`legacy_consent_bindings`]; the v2 binding is none of them.
    ///
    /// Details:
    /// - Pre-F1, F1, and the isError-extension build each embedded a different extension
    ///   digest, so a Pacsea update alone used to reset consent.
    #[test]
    fn historical_consent_binding_vectors_are_stable() {
        let settings = consent_test_settings();
        let legacy = legacy_consent_bindings(&settings);
        for vector in [
            // pre-F1 extension: background shape, budget shape
            "0e16b5e9abddab90234c4557064034780e7408487cd6ca519aa50143e22975ea",
            "8ffa99864e7718d8b51fb46422adda980edb099181cd027d9c6c02b88e50dcb6",
            // F1 extension: background shape, budget shape
            "6f95c9ca1255f07950c40c05ab4f44ec3255ccbea091f6c645b3b004e831b04e",
            "5b86647f88063b5a7f0767b7541239eb8a8b864c5afef4f15d25a446897ffe85",
            // isError extension: background shape, budget shape, operational-free shape
            "ae0f38f2c16fdd3d01889d352d93352a89dc9e1d69a336dd38266eb876d3d23f",
            "bd66f61395fffffd6f496a2b3591225e0fd6c0002ac35e052d19f8765328d4ec",
            "e44dce9592b327d0c2697eb7de7ee948cf9df7398e05434cb0dc3e352ef2f502",
        ] {
            assert!(legacy.iter().any(|binding| binding == vector), "{vector}");
        }
        assert!(!legacy.contains(&production_consent_binding(&settings)));
    }

    /// What: A changed user-visible choice matches no legacy binding of the old settings.
    #[test]
    fn legacy_consent_bindings_do_not_widen_to_changed_routes() {
        let settings = consent_test_settings();
        let original = legacy_consent_bindings(&settings);
        let mut changed = settings.clone();
        changed.models[0].model = "other-model".to_string();
        assert!(
            legacy_consent_bindings(&changed)
                .iter()
                .all(|binding| !original.contains(binding))
        );
        let mut proxied = settings;
        proxied.https_proxy = "https://proxy.example".to_string();
        assert!(
            legacy_consent_bindings(&proxied)
                .iter()
                .all(|binding| !original.contains(binding))
        );
    }

    /// Budget and background operational policy changes preserve material consent identity.
    #[test]
    fn production_consent_binding_excludes_mutable_operational_policy() {
        let settings = consent_test_settings();
        let original = production_consent_binding(&settings);
        let legacy_background = legacy_background_consent_binding(&settings);
        let legacy_budget = legacy_budget_inclusive_consent_binding(&settings);
        assert_ne!(legacy_background, original);
        assert_ne!(legacy_budget, original);
        assert_ne!(legacy_background, legacy_budget);
        let mut changed_policy = settings.clone();
        changed_policy.background_execution = false;
        changed_policy.budget_limits = PiScanBudgetLimits {
            starts_per_hour: 10,
            tokens_per_24h: 1_000_000,
            cost_microusd_per_24h: 100,
        };
        changed_policy.reservation = PiScanReservation::UNLIMITED;
        assert_eq!(production_consent_binding(&changed_policy), original);
        changed_policy.reservation = PiScanReservation {
            tokens: 250_000,
            cost_microusd: 9,
            per_scan_unlimited: false,
        };
        assert_eq!(production_consent_binding(&changed_policy), original);
        assert_ne!(
            legacy_background_consent_binding(&changed_policy),
            legacy_background
        );
        assert_ne!(
            legacy_budget_inclusive_consent_binding(&changed_policy),
            legacy_budget
        );
        let mut changed_route = settings;
        changed_route.models[0].model = "other-model".to_string();
        assert_ne!(production_consent_binding(&changed_route), original);
    }

    /// Successful enable persists through normal parsing/runtime reconstruction and keeps consent.
    #[tokio::test]
    async fn background_toggle_restart_round_trips_effective_policy_on_enable() {
        assert_background_toggle_restart(false, true, "enable-restart-boundary").await;
    }

    /// Successful disable persists through normal parsing/runtime reconstruction and keeps consent.
    #[tokio::test]
    async fn background_toggle_restart_round_trips_effective_policy_on_disable() {
        assert_background_toggle_restart(
            true,
            false,
            "disable-restart-boundary-with-longer-marker",
        )
        .await;
    }

    /// Enabling persists before publication and wakes only after every consent gate is ready.
    #[tokio::test]
    async fn background_toggle_enable_is_durable_before_authorization_and_wake() {
        let temp = tempfile::tempdir().expect("temp");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        std::fs::write(
            temp.path().join("settings.conf"),
            "pi_scan_background_enabled = false\n",
        )
        .expect("settings");
        let mut settings = consent_test_settings();
        settings.background_execution = false;
        let binding = production_consent_binding(&settings);
        let mut owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), binding),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        persist_ready_test_consent(&mut owner);
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let policy = Arc::new(ProductionPolicyProjection::default());
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::clone(&policy),
        };
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();

        handle_production_background_execution(
            &runner,
            true,
            acknowledge,
            &senders,
            &mut settings,
            consent,
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::Applied { enabled: true })
        ));
        assert!(settings.background_execution);
        assert!(policy.unattended_execution_allowed());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("settings.conf")).expect("settings"),
            "pi_scan_background_enabled = true\n"
        );
        assert!(execution_rx.try_recv().is_ok());
        crate::theme::set_config_dir_override(None);
    }

    /// Enable persistence failure never publishes authorization or wakes execution.
    #[tokio::test]
    #[cfg(unix)]
    async fn background_toggle_enable_save_failure_keeps_prior_off_state() {
        let temp = tempfile::tempdir().expect("temp");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        std::fs::write(
            temp.path().join("settings.conf"),
            "pi_scan_background_enabled = false\n",
        )
        .expect("settings");
        let mut settings = consent_test_settings();
        settings.background_execution = false;
        let mut owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        persist_ready_test_consent(&mut owner);
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let policy = Arc::new(ProductionPolicyProjection::default());
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::clone(&policy),
        };
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();
        crate::theme::fail_next_parent_directory_sync_after_rename();

        handle_production_background_execution(
            &runner,
            true,
            acknowledge,
            &senders,
            &mut settings,
            consent,
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::Failed {
                requested_enabled: true,
                effective_enabled: false,
                ..
            })
        ));
        assert!(!settings.background_execution);
        assert!(!policy.unattended_execution_allowed());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("settings.conf")).expect("settings"),
            "pi_scan_background_enabled = false\n"
        );
        assert!(execution_rx.try_recv().is_err());
        crate::theme::set_config_dir_override(None);
    }

    /// Missing durable consent rejects enablement without settings or runtime mutation.
    #[tokio::test]
    async fn background_toggle_enable_requires_existing_setup_and_consent() {
        let temp = tempfile::tempdir().expect("temp");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        std::fs::write(
            temp.path().join("settings.conf"),
            "pi_scan_background_enabled = false\n",
        )
        .expect("settings");
        let mut settings = consent_test_settings();
        settings.background_execution = false;
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let policy = Arc::new(ProductionPolicyProjection::default());
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::clone(&policy),
        };
        let consent = RuntimeConsentProjection {
            observation_enabled: false,
            observation_started: false,
            paid_execution: false,
            background_paid_execution: false,
        };
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();

        handle_production_background_execution(
            &runner,
            true,
            acknowledge,
            &senders,
            &mut settings,
            consent,
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::NeedsSetup {
                requested_enabled: true,
                effective_enabled: false,
                ..
            })
        ));
        assert!(!settings.background_execution);
        assert!(!policy.unattended_execution_allowed());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("settings.conf")).expect("settings"),
            "pi_scan_background_enabled = false\n"
        );
        assert!(execution_rx.try_recv().is_err());
        crate::theme::set_config_dir_override(None);
    }

    /// Disable revokes first and remains session-off when atomic persistence rolls back.
    #[tokio::test]
    #[cfg(unix)]
    async fn background_toggle_disable_save_failure_stays_fail_closed() {
        let temp = tempfile::tempdir().expect("temp");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        std::fs::write(
            temp.path().join("settings.conf"),
            "pi_scan_background_enabled = true\n",
        )
        .expect("settings");
        let mut settings = consent_test_settings();
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let policy = Arc::new(ProductionPolicyProjection::default());
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::clone(&policy),
        };
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        policy.publish(consent, &settings, false);
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();
        crate::theme::fail_next_parent_directory_sync_after_rename();

        handle_production_background_execution(
            &runner,
            false,
            acknowledge,
            &senders,
            &mut settings,
            consent,
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::Failed {
                requested_enabled: false,
                effective_enabled: false,
                ..
            })
        ));
        assert!(!settings.background_execution);
        assert!(!policy.unattended_execution_allowed());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("settings.conf")).expect("settings"),
            "pi_scan_background_enabled = true\n"
        );
        assert!(execution_rx.try_recv().is_err());
        crate::theme::set_config_dir_override(None);
    }

    /// Typed disable persists and acknowledges while one active job finishes and the next stays queued.
    #[tokio::test]
    async fn typed_background_disable_blocks_second_active_queue_start() {
        let temp = tempfile::tempdir().expect("temp");
        let _config_root = ConfigRootGuard::install(temp.path());
        std::fs::write(
            temp.path().join("settings.conf"),
            "pi_scan_background_enabled = true\n",
        )
        .expect("settings");
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let execution_count = Arc::new(AtomicU64::new(0));
        let fake_root = temp.path().join("blocking-owner");
        let adapter = blocking_test_adapter(
            Arc::clone(&started),
            Arc::clone(&release),
            Arc::clone(&execution_count),
        );
        let mut blocking_config = consent_test_config(&fake_root, "blocking-binding".to_string());
        blocking_config.setup_confirmed = true;
        blocking_config.initial_consent = PiScanConsentState {
            background_observation: true,
            paid_execution: true,
        };
        let mut blocking_owner =
            PiScanOrchestrator::new(blocking_config, adapter).expect("blocking owner");
        blocking_owner
            .startup_observation(1)
            .expect("queue two background jobs");
        let blocking_runner =
            crate::pi_scan_orchestrator::PiScanSequentialRunner::new(blocking_owner);
        let production_root = temp.path().join("production-owner");
        let mut settings = consent_test_settings();
        let production_owner = PiScanOrchestrator::new(
            consent_test_config(&production_root, production_consent_binding(&settings)),
            consent_test_adapter(&production_root),
        )
        .expect("production request owner");
        let production_runner =
            crate::pi_scan_orchestrator::PiScanSequentialRunner::new(production_owner);
        let policy = Arc::new(ProductionPolicyProjection::default());
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        policy.publish(consent, &settings, false);
        let (senders, mut execution_rx) = production_test_senders(Arc::clone(&policy));
        let running = blocking_runner.clone();
        let first_authorization = policy.start_authorization();
        let first = tokio::spawn(async move {
            let (started_tx, _started_rx) = tokio::sync::mpsc::unbounded_channel();
            let (phase_tx, _phase_rx) = tokio::sync::mpsc::unbounded_channel();
            running
                .run_next_with_progress_policy(2, started_tx, phase_tx, first_authorization)
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !started.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("first execution start deadline");
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut consent_state = consent;

        handle_production_request(
            &production_runner,
            PiScanRequestMessage::SetBackgroundExecution {
                enabled: false,
                acknowledge,
            },
            &senders,
            &mut settings,
            &mut consent_state,
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::Applied { enabled: false })
        ));
        assert!(!settings.background_execution);
        assert!(!policy.unattended_execution_allowed());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("settings.conf")).expect("settings"),
            "pi_scan_background_enabled = false\n"
        );
        assert!(execution_rx.try_recv().is_err());
        assert!(!first.is_finished());
        release.store(true, Ordering::SeqCst);
        assert!(
            first
                .await
                .expect("first join")
                .expect("first run")
                .is_some()
        );
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let (phase_tx, _phase_rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(
            blocking_runner
                .run_next_with_progress_policy(
                    3,
                    started_tx,
                    phase_tx,
                    policy.start_authorization(),
                )
                .await
                .expect("blocked second run")
                .is_none()
        );
        assert!(started_rx.try_recv().is_err());
        assert_eq!(execution_count.load(Ordering::SeqCst), 1);
        let state = blocking_runner.state_snapshot().await.expect("state");
        assert_eq!(state.runtime.terminal.len(), 1);
        assert_eq!(state.runtime.queue.len(), 1);
    }

    /// Dry-run reports a preview without changing policy, settings, disk, or execution wake state.
    #[tokio::test]
    async fn background_toggle_dry_run_is_inert() {
        let temp = tempfile::tempdir().expect("temp");
        crate::theme::set_config_dir_override(Some(temp.path().to_path_buf()));
        std::fs::write(
            temp.path().join("settings.conf"),
            "pi_scan_background_enabled = false\n",
        )
        .expect("settings");
        let mut settings = consent_test_settings();
        settings.background_execution = false;
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let policy = Arc::new(ProductionPolicyProjection::default());
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::clone(&policy),
        };
        let consent = RuntimeConsentProjection {
            observation_enabled: true,
            observation_started: true,
            paid_execution: true,
            background_paid_execution: true,
        };
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();

        handle_production_background_execution(
            &runner,
            true,
            acknowledge,
            &senders,
            &mut settings,
            consent,
            true,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBackgroundExecutionAcknowledgement::DryRunPreview { enabled: true })
        ));
        assert!(!settings.background_execution);
        assert!(!policy.unattended_execution_allowed());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("settings.conf")).expect("settings"),
            "pi_scan_background_enabled = false\n"
        );
        assert!(execution_rx.try_recv().is_err());
        crate::theme::set_config_dir_override(None);
    }

    /// A production stale Apply acknowledges without owner writes or execution wake.
    #[tokio::test]
    async fn production_no_hit_adjustment_is_write_free_and_wake_free() {
        let temp = tempfile::tempdir().expect("temp");
        let settings = consent_test_settings();
        let owner = PiScanOrchestrator::new(
            consent_test_config(temp.path(), production_consent_binding(&settings)),
            consent_test_adapter(temp.path()),
        )
        .expect("owner");
        let runner = crate::pi_scan_orchestrator::PiScanSequentialRunner::new(owner);
        let before = runner.state_snapshot().await.expect("before");
        let (progress, _progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result, _result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (execution, mut execution_rx) = tokio::sync::mpsc::unbounded_channel();
        let (notice, _notice_rx) = tokio::sync::mpsc::unbounded_channel();
        let senders = ProductionRequestSenders {
            progress,
            result,
            execution,
            notice,
            policy: Arc::new(ProductionPolicyProjection::default()),
        };
        let (acknowledge, mut acknowledgement_rx) = tokio::sync::mpsc::unbounded_channel();

        handle_production_budget_adjustment(
            &runner,
            ProductionBudgetAdjustmentRequest {
                adjustment: PiScanBudgetAdjustment::Unlimited,
                now_unix: 1,
                acknowledge,
            },
            &senders,
            &settings,
            &RuntimeConsentProjection {
                observation_enabled: true,
                observation_started: true,
                paid_execution: true,
                background_paid_execution: true,
            },
            false,
        )
        .await;

        assert!(matches!(
            acknowledgement_rx.recv().await,
            Some(PiScanBudgetAdjustmentAcknowledgement::NoLongerBlocked {
                adjustment: PiScanBudgetAdjustment::Unlimited,
                dry_run: false,
                ..
            })
        ));
        assert!(matches!(
            execution_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(runner.state_snapshot().await.expect("after"), before);
        assert!(!temp.path().join("orchestration-v1.json").exists());
    }

    /// Current consent survives restart when only the background preference changes.
    #[test]
    fn background_preference_restart_preserves_current_consent() {
        let temp = tempfile::tempdir().expect("temp");
        let mut enabled_settings = consent_test_settings();
        let binding = production_consent_binding(&enabled_settings);
        let mut first = PiScanOrchestrator::new(
            consent_test_config(temp.path(), binding.clone()),
            consent_test_adapter(temp.path()),
        )
        .expect("enabled owner");
        persist_ready_test_consent(&mut first);
        drop(first);

        enabled_settings.background_execution = false;
        assert_eq!(production_consent_binding(&enabled_settings), binding);
        let mut disabled_config = consent_test_config(temp.path(), binding.clone());
        disabled_config.background_execution = false;
        let recovered = PiScanOrchestrator::new(disabled_config, consent_test_adapter(temp.path()))
            .expect("disabled restart");

        let (runtime, setup) = recovered.consent_snapshot();
        assert!(runtime.background_observation && runtime.paid_execution);
        assert!(setup.disclosure_confirmed);
        assert!(setup.background_paid_execution);
        assert_eq!(setup.configuration_binding, binding);
    }

    /// Exact historical bindings, including ones bound to an older extension digest, migrate
    /// without losing consent.
    #[test]
    fn valid_legacy_operational_bindings_migrate_and_rewrite_both_fields() {
        let settings = consent_test_settings();
        let current = production_consent_binding(&settings);
        let allowance = legacy_consent_bindings(&settings);
        let allowance_refs: Vec<&str> = allowance.iter().map(String::as_str).collect();
        let pre_f1_extension = crate::pi_agent::legacy_binding::EXTENSION_SHA256[0];
        let candidates = [
            legacy_background_consent_binding(&settings),
            legacy_budget_inclusive_consent_binding(&settings),
            legacy_consent_binding(&settings, pre_f1_extension, false, false),
            legacy_consent_binding(&settings, pre_f1_extension, true, true),
        ];
        for legacy in &candidates {
            let temp = tempfile::tempdir().expect("temp");
            let mut first = PiScanOrchestrator::new(
                consent_test_config(temp.path(), legacy.clone()),
                consent_test_adapter(temp.path()),
            )
            .expect("legacy owner");
            persist_test_consent(&mut first);
            drop(first);

            let recovered = PiScanOrchestrator::new_with_legacy_consent_bindings(
                consent_test_config(temp.path(), current.clone()),
                consent_test_adapter(temp.path()),
                &allowance_refs,
            )
            .expect("migrated owner");

            let (runtime, setup) = recovered.consent_snapshot();
            assert!(runtime.background_observation && runtime.paid_execution);
            assert!(setup.disclosure_confirmed);
            assert!(setup.fallback_confirmed);
            assert!(setup.background_paid_execution);
            assert!(setup.readiness_warning_confirmed);
            assert_eq!(setup.confirmed_pi_version, "0.84.0");
            assert_eq!(setup.confirmed_pricing_binding, "pricing-v1");
            assert_eq!(setup.configuration_binding, current);
            let document: serde_json::Value = serde_json::from_slice(
                &std::fs::read(temp.path().join("consent-v1.json")).expect("consent bytes"),
            )
            .expect("consent JSON");
            assert_eq!(document["configuration_binding"], current);
            assert_eq!(document["setup"]["configuration_binding"], current);
        }
    }

    /// An unrelated mismatch must not be accepted through the bounded migration allowance.
    #[test]
    fn unrelated_consent_mismatch_resets_instead_of_migrating() {
        let temp = tempfile::tempdir().expect("temp");
        let settings = consent_test_settings();
        let current = production_consent_binding(&settings);
        let legacy_background = legacy_background_consent_binding(&settings);
        let legacy_budget = legacy_budget_inclusive_consent_binding(&settings);
        let unrelated = "unrelated-material-binding".to_string();
        let mut first = PiScanOrchestrator::new(
            consent_test_config(temp.path(), unrelated),
            consent_test_adapter(temp.path()),
        )
        .expect("unrelated owner");
        persist_test_consent(&mut first);
        drop(first);

        let recovered = PiScanOrchestrator::new_with_legacy_consent_bindings(
            consent_test_config(temp.path(), current.clone()),
            consent_test_adapter(temp.path()),
            &[&legacy_background, &legacy_budget],
        )
        .expect("reset owner");

        let (runtime, setup) = recovered.consent_snapshot();
        assert_eq!(runtime, PiScanConsentState::default());
        assert!(!setup.disclosure_confirmed);
        assert!(!setup.fallback_confirmed);
        assert!(!setup.background_paid_execution);
        assert!(!setup.readiness_warning_confirmed);
        assert_eq!(setup.configuration_binding, current);
    }

    /// Mixed historical binding fields must reset consent rather than migrate partially.
    #[test]
    fn partial_legacy_consent_match_resets_instead_of_migrating() {
        let temp = tempfile::tempdir().expect("temp");
        let settings = consent_test_settings();
        let current = production_consent_binding(&settings);
        let legacy_background = legacy_background_consent_binding(&settings);
        let legacy_budget = legacy_budget_inclusive_consent_binding(&settings);
        let mut first = PiScanOrchestrator::new(
            consent_test_config(temp.path(), legacy_background.clone()),
            consent_test_adapter(temp.path()),
        )
        .expect("legacy owner");
        persist_test_consent(&mut first);
        drop(first);
        let path = temp.path().join("consent-v1.json");
        let mut document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("consent bytes"))
                .expect("consent JSON");
        document["setup"]["configuration_binding"] = serde_json::json!(legacy_budget);
        std::fs::write(
            &path,
            serde_json::to_vec_pretty(&document).expect("consent JSON bytes"),
        )
        .expect("mixed consent fixture");

        let recovered = PiScanOrchestrator::new_with_legacy_consent_bindings(
            consent_test_config(temp.path(), current.clone()),
            consent_test_adapter(temp.path()),
            &[&legacy_background, &legacy_budget],
        )
        .expect("reset owner");

        let (runtime, setup) = recovered.consent_snapshot();
        assert_eq!(runtime, PiScanConsentState::default());
        assert!(!setup.disclosure_confirmed);
        assert!(!setup.background_paid_execution);
        assert_eq!(setup.configuration_binding, current);
    }

    /// Verify acquisition-only dry-run neither resolves nor probes the configured Pi binary.
    #[test]
    fn dry_run_configuration_keeps_pi_unresolved_and_uses_inert_setup_identity() {
        let temp = tempfile::tempdir().expect("temp");
        let config = resolve_production_adapter_config(
            "definitely-missing-pi-binary",
            temp.path().join("workspaces"),
            vec![ModelChoice {
                provider: "provider".to_string(),
                model: "model".to_string(),
            }],
            "medium",
            Duration::from_mins(5),
            Duration::from_mins(12),
            Duration::from_secs(15),
            Duration::from_secs(90),
            PiScanReservation {
                tokens: 10_000,
                cost_microusd: 1_000_000,
                per_scan_unlimited: false,
            },
            "",
            true,
        )
        .expect("dry-run config");
        assert!(!config.pi_executable.exists());
        let mut adapter = ProductionOrchestrationAdapter::new(config);
        let setup = adapter.dry_run_setup().expect("inert setup");
        assert_eq!(setup.pi_version, "dry-run-pi-not-launched");
        assert_eq!(setup.selected_provider, "provider");
        assert_eq!(setup.selected_model, "model");
    }

    /// Verify explicit proxy policy is credential-free HTTPS and retained exactly.
    #[test]
    fn production_proxy_policy_rejects_credentials_and_retains_explicit_https() {
        let temp = tempfile::tempdir().expect("temp");
        let build = |proxy: &str| {
            resolve_production_adapter_config(
                "unused-in-dry-run",
                temp.path().join("workspaces"),
                vec![ModelChoice {
                    provider: "provider".to_string(),
                    model: "model".to_string(),
                }],
                "medium",
                Duration::from_mins(5),
                Duration::from_mins(12),
                Duration::from_secs(15),
                Duration::from_secs(90),
                PiScanReservation {
                    tokens: 10_000,
                    cost_microusd: 1_000_000,
                    per_scan_unlimited: false,
                },
                proxy,
                true,
            )
        };
        assert!(build("https://user:secret@proxy.example").is_err());
        assert!(build("http://proxy.example").is_err());
        let config = build("https://proxy.example:8443").expect("explicit proxy");
        assert_eq!(
            config.https_proxy.as_deref(),
            Some("https://proxy.example:8443")
        );
    }

    /// Verify the real installed Pi can complete the isolated production setup without a model call.
    #[test]
    #[ignore = "requires installed Pi >=0.84.0 and one configured local model route"]
    fn live_production_setup_probe_verifies_tools_models_and_pricing() {
        let temp = tempfile::tempdir().expect("temp");
        let config = resolve_production_adapter_config(
            "pi",
            temp.path().join("workspaces"),
            vec![ModelChoice {
                provider: "openai-codex".to_string(),
                model: "gpt-5.6-luna".to_string(),
            }],
            "medium",
            Duration::from_mins(5),
            Duration::from_mins(12),
            Duration::from_secs(15),
            Duration::from_secs(90),
            PiScanReservation {
                tokens: 10_000,
                cost_microusd: 1_000_000,
                per_scan_unlimited: false,
            },
            "",
            false,
        )
        .expect("installed tools");
        let mut adapter = ProductionOrchestrationAdapter::new(config);
        let setup = adapter.probe_setup().expect("isolated no-model setup");
        let version = crate::pi_agent::capabilities::parse_pi_version(&setup.pi_version)
            .expect("installed Pi reports a semantic version");
        assert!(version >= crate::pi_agent::MINIMUM_PI_VERSION);
        assert_eq!(setup.selected_provider, "openai-codex");
        assert_eq!(setup.selected_model, "gpt-5.6-luna");
        assert!(setup.reservation.cost_microusd <= 1_000_000);
    }
}

#[cfg(test)]
mod wake_loop_tests {
    use super::run_wake_loop;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// What: Verify a wake sent during a drain triggers another drain.
    ///
    /// Inputs:
    /// - One initial wake; the first drain sends another wake just before it returns.
    ///
    /// Output:
    /// - Exactly two drains before the channel closes.
    ///
    /// Details:
    /// - Regression: wakes were discarded after the drain, so an enqueue that raced the final
    ///   eligibility check stayed queued until an unrelated wake arrived.
    #[tokio::test]
    async fn wake_during_drain_runs_another_drain() {
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
        wake_tx.send(()).expect("initial wake");
        let drains = Arc::new(AtomicUsize::new(0));
        let mut late_wake = Some(wake_tx);
        run_wake_loop(&mut wake_rx, || {
            let count = drains.fetch_add(1, Ordering::SeqCst) + 1;
            let sender = late_wake.take();
            async move {
                if count == 1
                    && let Some(sender) = sender
                {
                    sender.send(()).expect("late wake");
                }
            }
        })
        .await;
        assert_eq!(drains.load(Ordering::SeqCst), 2);
    }
}

#[cfg(test)]
mod cancellable_seam_tests {
    use super::Cancellable;
    use crate::logic::pi_scan::acquisition::{
        AcquisitionError, AddressResolver, HttpFetcher, HttpRequest, HttpResponse,
    };
    use crate::logic::pi_scan::observer::{
        GitCommandRunner, GitInvocation, GitOutput, ObserverError,
    };
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// Seam double that counts every call it receives.
    #[derive(Default)]
    struct CountingSeam {
        /// Calls that reached the real seam.
        calls: usize,
    }

    impl GitCommandRunner for CountingSeam {
        fn run(&mut self, _invocation: &GitInvocation) -> Result<GitOutput, ObserverError> {
            self.calls += 1;
            Ok(GitOutput {
                success: true,
                stdout: Vec::new(),
                stderr: String::new(),
            })
        }
    }

    impl HttpFetcher for CountingSeam {
        fn fetch(&mut self, _request: &HttpRequest) -> Result<HttpResponse, AcquisitionError> {
            self.calls += 1;
            Err(AcquisitionError::Network {
                url: "https://example.com/".to_string(),
                reason: "not scripted".to_string(),
            })
        }
    }

    impl AddressResolver for CountingSeam {
        fn resolve(&mut self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, AcquisitionError> {
            self.calls += 1;
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        }
    }

    /// Build a minimal Git invocation for the wrapper tests.
    fn invocation() -> GitInvocation {
        GitInvocation {
            executable: "/usr/bin/git".into(),
            argv: Vec::new(),
            passthrough_environment: Vec::new(),
            fixed_environment: Vec::new(),
            timeout: Duration::from_secs(1),
            stdout_limit: 1,
            storage_limit: None,
        }
    }

    /// What: Verify each acquisition seam delegates until cancellation, then refuses work.
    ///
    /// Inputs:
    /// - Counting Git, HTTP, and DNS doubles behind one shared cancellation flag.
    ///
    /// Output:
    /// - One delegated call per seam before cancellation and none after it.
    ///
    /// Details:
    /// - Regression: acquisition kept fetching every remaining source after Cancel.
    #[test]
    fn cancellable_seams_refuse_work_after_cancellation() {
        let cancelled = AtomicBool::new(false);
        let mut git = CountingSeam::default();
        let mut http = CountingSeam::default();
        let mut dns = CountingSeam::default();
        let request = HttpRequest {
            url: "https://example.com/source.tar".to_string(),
            pinned_address: IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            max_bytes: 1,
            timeout: Duration::from_secs(1),
        };
        {
            let mut git_seam = Cancellable::new(&mut git, &cancelled);
            let mut http_seam = Cancellable::new(&mut http, &cancelled);
            let mut dns_seam = Cancellable::new(&mut dns, &cancelled);
            assert!(git_seam.run(&invocation()).is_ok());
            let _ = http_seam.fetch(&request);
            assert!(dns_seam.resolve("example.com", 443).is_ok());
            cancelled.store(true, Ordering::SeqCst);
            assert!(git_seam.run(&invocation()).is_err());
            assert!(http_seam.fetch(&request).is_err());
            assert!(dns_seam.resolve("example.com", 443).is_err());
            assert!(
                dns_seam
                    .resolve_with_timeout("example.com", 443, Duration::from_secs(1))
                    .is_err()
            );
        }
        assert_eq!((git.calls, http.calls, dns.calls), (1, 1, 1));
    }

    /// Resolver double that reports a fixed address-family policy.
    struct PreferenceResolver(crate::util::network::IpPreference);

    impl AddressResolver for PreferenceResolver {
        fn resolve(&mut self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, AcquisitionError> {
            Ok(vec![IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))])
        }

        fn ip_preference(&self) -> crate::util::network::IpPreference {
            self.0
        }
    }

    /// What: Verify the cancellation wrapper passes the wrapped resolver's IP policy through.
    ///
    /// Inputs:
    /// - A resolver reporting `ipv6_only`, wrapped as production acquisition wraps it.
    ///
    /// Output:
    /// - The wrapper reports `ipv6_only`, not the trait default `system`.
    ///
    /// Details:
    /// - Regression: real scans always wrap the resolver, so a missing forward silently reset
    ///   `network_ip_preference` to `system` for every download and Git hop.
    #[test]
    fn cancellable_resolver_forwards_the_ip_preference() {
        use crate::util::network::IpPreference;
        let cancelled = AtomicBool::new(false);
        let mut inner = PreferenceResolver(IpPreference::Ipv6Only);
        let wrapped = Cancellable::new(&mut inner, &cancelled);
        assert_eq!(wrapped.ip_preference(), IpPreference::Ipv6Only);
    }

    /// Key fetcher double that counts every key request reaching the network seam.
    struct CountingKeyFetcher(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl crate::logic::pi_scan::signature::SigningKeyFetcher for CountingKeyFetcher {
        fn fetch_key(&mut self, _url: &str) -> Result<Vec<u8>, AcquisitionError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(b"key".to_vec())
        }
    }

    /// `GnuPG` double that must never run once the scan is cancelled.
    struct UnreachableGpg;

    impl crate::logic::pi_scan::signature::GpgCommandRunner for UnreachableGpg {
        fn run(
            &mut self,
            _invocation: &crate::logic::pi_scan::signature::GpgInvocation,
        ) -> Result<crate::logic::pi_scan::signature::GpgOutput, String> {
            Err("gpg must not run after cancellation".to_string())
        }
    }

    /// What: Verify the signature verifier, wrapped as production wraps it, honours cancellation.
    ///
    /// Inputs:
    /// - An isolated verifier with a counting key fetcher behind a raised cancellation flag.
    ///
    /// Output:
    /// - `Unavailable` and no key request reaching the fetcher.
    ///
    /// Details:
    /// - Regression: the verifier used an unwrapped network adapter, so a cancelled scan
    ///   still fetched up to 16 signing keys per signed source.
    #[test]
    fn cancellable_signature_verifier_fetches_no_key_after_cancellation() {
        use crate::logic::pi_scan::acquisition::{SignatureRequest, SignatureVerifier};
        use crate::logic::pi_scan::signature::IsolatedSignatureVerifier;
        use crate::logic::pi_scan::source::SignatureStatus;
        let temp = tempfile::tempdir().expect("workspace parent");
        let fetches = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut inner = IsolatedSignatureVerifier::with_seams(
            temp.path().to_path_buf(),
            Some("/fake/gpg".into()),
            Some("/fake/gpgv".into()),
            Box::new(CountingKeyFetcher(std::sync::Arc::clone(&fetches))),
            Box::new(UnreachableGpg),
            Duration::from_secs(1),
        );
        let cancelled = AtomicBool::new(true);
        let fingerprint = "0123456789ABCDEF0123456789ABCDEF01234567".to_string();
        let mut verifier = Cancellable::new(&mut inner, &cancelled);
        let status = verifier.verify(&SignatureRequest {
            data: b"covered",
            signature: b"signature",
            fingerprints: std::slice::from_ref(&fingerprint),
        });
        assert_eq!(status, SignatureStatus::Unavailable);
        assert_eq!(fetches.load(Ordering::SeqCst), 0);
    }

    /// Seam double counting calls into a shared total and optionally raising the flag on use.
    struct Tripwire {
        /// Calls that reached any seam sharing this counter.
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// Cancellation flag raised by the first call, when set.
        trip: Option<std::sync::Arc<AtomicBool>>,
    }

    impl Tripwire {
        /// Record one call and raise the flag if this double is a tripwire.
        fn hit(&self) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(trip) = &self.trip {
                trip.store(true, Ordering::SeqCst);
            }
        }
    }

    impl GitCommandRunner for Tripwire {
        fn run(&mut self, _invocation: &GitInvocation) -> Result<GitOutput, ObserverError> {
            self.hit();
            Ok(GitOutput {
                success: true,
                stdout: Vec::new(),
                stderr: String::new(),
            })
        }
    }

    impl HttpFetcher for Tripwire {
        fn fetch(&mut self, request: &HttpRequest) -> Result<HttpResponse, AcquisitionError> {
            self.hit();
            Err(AcquisitionError::Network {
                url: request.url.clone(),
                reason: "not scripted".to_string(),
            })
        }
    }

    impl AddressResolver for Tripwire {
        fn resolve(&mut self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, AcquisitionError> {
            self.hit();
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        }
    }

    /// Outcome of one dry-run preview driven through counting doubles.
    struct PreviewRun {
        /// Preview result.
        result: Result<super::DryRunAcquisitionReceipt, String>,
        /// Git, HTTP, and DNS calls that reached a double.
        seam_calls: usize,
        /// Signing-key requests that reached the key fetcher.
        key_fetches: usize,
    }

    /// What: Run one dry-run preview of a fixed target through counting doubles.
    ///
    /// Inputs:
    /// - `cancelled`: Flag the preview runs under.
    /// - `trip_on_first_call`: Whether the first seam call raises `cancelled`.
    ///
    /// Output:
    /// - The preview result and the calls that reached the doubles.
    ///
    /// Details:
    /// - The RPC facts are supplied, so no network adapter is ever built.
    fn run_preview(cancelled: &std::sync::Arc<AtomicBool>, trip_on_first_call: bool) -> PreviewRun {
        use crate::logic::pi_scan::identity::{CommitOid, PackageBase, PackageName};
        use crate::logic::pi_scan::signature::IsolatedSignatureVerifier;
        use crate::state::pi_scan::{PiScanPriority, PiScanReservation};
        let temp = tempfile::tempdir().expect("workspace parent");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let double = || Tripwire {
            calls: std::sync::Arc::clone(&calls),
            trip: trip_on_first_call.then(|| std::sync::Arc::clone(cancelled)),
        };
        let (mut http, mut resolver, mut git) = (double(), double(), double());
        let fetches = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut verifier = IsolatedSignatureVerifier::with_seams(
            temp.path().to_path_buf(),
            Some("/fake/gpg".into()),
            Some("/fake/gpgv".into()),
            Box::new(CountingKeyFetcher(std::sync::Arc::clone(&fetches))),
            Box::new(UnreachableGpg),
            Duration::from_secs(1),
        );
        let commit = CommitOid::new("a".repeat(40)).expect("commit");
        let target = crate::pi_scan_orchestrator::FrozenScanIdentity {
            scan_id: "scan-1-1".to_string(),
            package_name: "demo".to_string(),
            package_base: PackageBase::new("demo").expect("base"),
            installed_names: vec!["demo".to_string()],
            installed_version: "1.0-1".to_string(),
            candidate_version: None,
            commit_oid: commit.clone(),
            observed_head_oid: commit,
            cycle_id: "manual".to_string(),
            provider: "provider".to_string(),
            model: "model".to_string(),
            reservation: PiScanReservation {
                tokens: 10_000,
                cost_microusd: 50,
                per_scan_unlimited: false,
            },
            priority: PiScanPriority::Foreground,
        };
        let config = super::ProductionAdapterConfig {
            pi_executable: "/fake/pi".into(),
            git_executable: "/fake/git".into(),
            workspace_parent: temp.path().to_path_buf(),
            models: Vec::new(),
            thinking: "medium".to_string(),
            model_attempt_timeout: Duration::from_mins(5),
            logical_timeout: Duration::from_mins(12),
            head_query_timeout: Duration::from_secs(15),
            observation_deadline: Duration::from_secs(90),
            reservation: PiScanReservation {
                tokens: 10_000,
                cost_microusd: 50,
                per_scan_unlimited: false,
            },
            https_proxy: None,
        };
        let result = super::dry_run_acquire(
            &target,
            PackageName::new("demo").expect("name"),
            crate::logic::pi_scan::acquisition::AurRpcData::from_pairs(&[("demo", "demo")]),
            &config,
            super::AcquisitionSeams {
                http: &mut http,
                resolver: &mut resolver,
                git: &mut git,
                verifier: &mut verifier,
            },
            cancelled,
        );
        PreviewRun {
            result,
            seam_calls: calls.load(Ordering::SeqCst),
            key_fetches: fetches.load(Ordering::SeqCst),
        }
    }

    /// What: A dry-run preview started after cancellation reaches no external seam.
    ///
    /// Inputs:
    /// - A raised flag and counting Git, HTTP, DNS, and signing-key doubles.
    ///
    /// Output:
    /// - The cancellation reason and no call reaching any double.
    ///
    /// Details:
    /// - Regression: service revalidation and dry-run preview built uncancellable seams, so
    ///   shutdown could not stop their downloads, Git calls, or key fetches.
    #[test]
    fn dry_run_preview_after_cancellation_reaches_no_seam() {
        let cancelled = std::sync::Arc::new(AtomicBool::new(true));
        let run = run_preview(&cancelled, false);
        assert_eq!(
            run.result.err().as_deref(),
            Some(super::CANCELLED_SEAM_REASON)
        );
        assert_eq!((run.seam_calls, run.key_fetches), (0, 0));
    }

    /// What: Cancellation during a dry-run preview stops every later seam call.
    ///
    /// Inputs:
    /// - Doubles that raise the flag on the first call they receive.
    ///
    /// Output:
    /// - Exactly one call reaches a double and the preview reports cancellation.
    #[test]
    fn dry_run_preview_cancelled_mid_acquisition_stops_at_the_call_in_flight() {
        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let run = run_preview(&cancelled, true);
        assert_eq!(
            run.result.err().as_deref(),
            Some(super::CANCELLED_SEAM_REASON)
        );
        assert_eq!((run.seam_calls, run.key_fetches), (1, 0));
    }
}
