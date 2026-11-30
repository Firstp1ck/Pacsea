//! Deterministic WS9 end-to-end orchestration tests using only injected fakes.

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pacsea::logic::pi_scan::baseline::CommitBuildRelevance;
use pacsea::logic::pi_scan::identity::{CommitOid, PackageBase};
use pacsea::logic::pi_scan::manifest::CanonicalManifest;
use pacsea::logic::pi_scan::result::{
    Coverage, ExpectedIdentity, MergedScanResult, ScanProvenance,
};
use pacsea::pi_scan_orchestrator::{
    DiscoveredPackage, DryRunAcquisitionReceipt, ExecutionFailure, ExecutionReceipt,
    FrozenScanIdentity, ObservationCommit, ObservationPackage, OrchestrationAdapter,
    OrchestrationConfig, OrchestrationError, PiScanOrchestrator, PiScanSequentialRunner,
    PiScanUnattendedAuthorization, SetupSnapshot, UpdateCandidate,
};
use pacsea::state::pi_scan::{
    PiScanActualUsage, PiScanBudgetAdjustment, PiScanPriority, PiScanQueueKey, PiScanReservation,
};

/// Ordered fake adapter proving orchestration ordering and policy gates without external I/O.
#[derive(Default)]
struct FakeAdapter {
    /// Setup response.
    setup: Option<SetupSnapshot>,
    /// Foreign packages returned by discovery.
    packages: Vec<DiscoveredPackage>,
    /// Scripted package observations.
    observations: VecDeque<ObservationPackage>,
    /// Scripted execution results.
    executions: VecDeque<Result<ExecutionReceipt, ExecutionFailure>>,
    /// Ordered operation log.
    log: Vec<String>,
    /// Optional marker used by the off-thread cancellation test.
    execution_started: Option<Arc<AtomicBool>>,
    /// Whether execution waits for sticky cancellation.
    wait_for_cancel: bool,
    /// Optional deterministic release gate for an active execution.
    execution_release: Option<Arc<AtomicBool>>,
    /// Whether execution returns an immediate canonical success.
    instant_success: bool,
    /// Scripted linked-continuation HEAD staleness.
    continuation_stale: Option<bool>,
    /// Scripted mutable-source staleness.
    mutable_stale: Option<bool>,
    /// Whether cancellation arrives just before the scripted receipt is returned.
    cancel_before_returning: bool,
    /// When present, service revalidation raises this marker, waits for its cancellation
    /// flag, then fails the way a refused network seam does.
    revalidation_waits_for_cancel: Option<Arc<AtomicBool>>,
}

impl OrchestrationAdapter for FakeAdapter {
    fn probe_setup(&mut self) -> Result<SetupSnapshot, String> {
        self.log.push("setup".to_string());
        self.setup
            .clone()
            .ok_or_else(|| "Pi or Git is missing; install both and re-run setup".to_string())
    }

    fn dry_run_setup(&mut self) -> Result<SetupSnapshot, String> {
        self.log.push("dry-setup".to_string());
        self.setup
            .clone()
            .ok_or_else(|| "configured dry-run identity is missing".to_string())
    }

    fn enumerate_foreign(&mut self) -> Result<Vec<DiscoveredPackage>, String> {
        self.log.push("enumerate".to_string());
        Ok(self.packages.clone())
    }

    fn set_update_candidates(&mut self, candidates: Vec<UpdateCandidate>) {
        self.log.push("update-candidates".to_string());
        for package in &mut self.packages {
            let candidate = candidates.iter().find(|candidate| {
                package
                    .installed_names
                    .iter()
                    .any(|name| name == &candidate.package_name)
            });
            if let Some(candidate) = candidate {
                package.installed_version = candidate.current_version.clone();
                package.candidate_version = Some(candidate.candidate_version.clone());
            }
        }
    }

    fn observe_package(
        &mut self,
        package: &DiscoveredPackage,
        _cursor: Option<&CommitOid>,
    ) -> Result<ObservationPackage, String> {
        self.log.push(format!("observe:{}", package.package_base));
        self.observations
            .pop_front()
            .ok_or_else(|| "missing fake observation".to_string())
    }

    fn execute(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
    ) -> Result<ExecutionReceipt, ExecutionFailure> {
        self.log.push(format!("execute:{}", target.commit_oid));
        if let Some(started) = &self.execution_started {
            started.store(true, Ordering::SeqCst);
        }
        if self.wait_for_cancel {
            for _ in 0..200 {
                if cancelled.load(Ordering::SeqCst) {
                    return Err(ExecutionFailure::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            return Err(ExecutionFailure::Service(
                "fake cancellation deadline elapsed".to_string(),
            ));
        }
        if let Some(release) = &self.execution_release {
            while !release.load(Ordering::SeqCst) {
                if cancelled.load(Ordering::SeqCst) {
                    return Err(ExecutionFailure::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        if cancelled.load(Ordering::SeqCst) {
            return Err(ExecutionFailure::Cancelled);
        }
        if self.instant_success {
            return Ok(success(target, false));
        }
        if self.cancel_before_returning {
            cancelled.store(true, Ordering::SeqCst);
        }
        self.executions.pop_front().unwrap_or_else(|| {
            Err(ExecutionFailure::Service(
                "missing fake execution".to_string(),
            ))
        })
    }

    fn revalidate_service(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let Some(started) = &self.revalidation_waits_for_cancel else {
            return self.probe_setup().map(|_| ());
        };
        started.store(true, Ordering::SeqCst);
        self.log.push(format!(
            "revalidate:{}:cancelled={}",
            target.commit_oid,
            cancelled.load(Ordering::SeqCst)
        ));
        for _ in 0..400 {
            if cancelled.load(Ordering::SeqCst) {
                return Err("immutable acquisition failed: the scan was cancelled".to_string());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("fake revalidation was never cancelled".to_string())
    }

    fn dry_run_acquisition(
        &mut self,
        target: &FrozenScanIdentity,
        cancelled: &AtomicBool,
    ) -> Result<DryRunAcquisitionReceipt, String> {
        self.log.push(format!(
            "acquire-only:{}:cancelled={}",
            target.commit_oid,
            cancelled.load(Ordering::SeqCst)
        ));
        Ok(DryRunAcquisitionReceipt {
            key: PiScanQueueKey {
                package_base: target.package_base.clone(),
                commit_oid: target.commit_oid.clone(),
            },
            status: "complete".to_string(),
            manifest_count: 2,
            coverage_notes: Vec::new(),
        })
    }

    fn recheck_mutable_sources(
        &mut self,
        sources: &[pacsea::logic::pi_scan::acquisition::MutableSourceIdentity],
    ) -> Result<bool, String> {
        if sources.is_empty() {
            Ok(false)
        } else {
            self.log.push(format!("mutable-recheck:{}", sources.len()));
            self.mutable_stale
                .ok_or_else(|| "missing fake mutable-source recheck".to_string())
        }
    }

    fn recheck_continuation(
        &mut self,
        package_base: &PackageBase,
        observed_head_oid: &CommitOid,
    ) -> Result<bool, String> {
        self.log
            .push(format!("recheck:{package_base}:{observed_head_oid}"));
        self.continuation_stale
            .ok_or_else(|| "missing fake continuation recheck".to_string())
    }
}

/// Process-global config-root guard for isolated settings transaction tests.
struct ConfigOverrideGuard;

impl ConfigOverrideGuard {
    /// Install a temporary config root until this guard drops.
    fn install(path: &Path) -> Self {
        pacsea::theme::set_config_dir_override(Some(path.to_path_buf()));
        Self
    }
}

impl Drop for ConfigOverrideGuard {
    fn drop(&mut self) {
        pacsea::theme::set_config_dir_override(None);
    }
}

/// Build a setup-confirmed exact model and pricing snapshot.
fn setup() -> SetupSnapshot {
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
        pricing_binding: "test-pricing-v1".to_string(),
        legacy_pricing_bindings: Vec::new(),
        pricing_observed_at_unix_seconds: 1_000,
        maximum_pricing_age_seconds: 900,
        pricing_summary: vec!["provider/model · Pi native metadata · cost=0.05".to_string()],
    }
}

/// Build one discovered installed package group.
fn package(name: &str, base: &str) -> DiscoveredPackage {
    DiscoveredPackage {
        package_base: PackageBase::new(base).expect("base"),
        installed_names: vec![name.to_string()],
        installed_version: "1.0-1".to_string(),
        candidate_version: None,
    }
}

/// Build one full commit OID.
fn oid(value: u64) -> CommitOid {
    CommitOid::new(format!("{value:040x}")).expect("oid")
}

/// Build one successful canonical execution receipt.
fn success(target: &FrozenScanIdentity, stale: bool) -> ExecutionReceipt {
    ExecutionReceipt {
        result: MergedScanResult {
            identity: ExpectedIdentity {
                scan_id: target.scan_id.clone(),
                package_base: target.package_base.as_str().to_string(),
                commit_oid: target.commit_oid.as_str().to_string(),
            },
            coverage: Coverage::Complete,
            limitations: Vec::new(),
            findings: Vec::new(),
        },
        observed_head_oid: target.observed_head_oid.clone(),
        provenance: ScanProvenance {
            pi_version: "0.84.0".to_string(),
            extension_sha256: "a".repeat(64),
            prompt_version: "pacsea-scan-prompt-1".to_string(),
            schema_version: "pacsea-scan-result-1".to_string(),
            tool_contract_version: "pacsea-scan-tools-1".to_string(),
            attempts: Vec::new(),
        },
        manifests: vec![CanonicalManifest::new(Vec::new())],
        usage: PiScanActualUsage {
            tokens: 123,
            cost_microusd: 12,
        },
        stale,
        mutable_sources: Vec::new(),
    }
}

/// Build enabled runtime configuration rooted in one temporary directory.
fn config(root: &Path, dry_run: bool) -> OrchestrationConfig {
    OrchestrationConfig {
        enabled: true,
        setup_confirmed: true,
        background_execution: true,
        initial_consent: pacsea::state::pi_scan::PiScanConsentState {
            background_observation: true,
            paid_execution: true,
        },
        consent_binding: "test-binding-v1".to_string(),
        consent_path: root.join("consent-v1.json"),
        consent_quarantine_dir: root.join("quarantine").join("consent"),
        dry_run,
        state_path: root.join("orchestration-v1.json"),
        results_root: root.join("results-v1"),
        result_quarantine_dir: root.join("quarantine").join("results"),
        quarantine_dir: root.join("quarantine").join("orchestration"),
        baseline_path: root.join("baseline-v1.json"),
        baseline_quarantine_dir: root.join("quarantine").join("baseline"),
        observation_interval_seconds: 900,
        budget_limits: pacsea::state::pi_scan::PiScanBudgetLimits {
            starts_per_hour: 5,
            tokens_per_24h: 500_000,
            cost_microusd_per_24h: 1_000,
        },
    }
}

/// A selected unresolved target must not observe or fail on unrelated foreign packages.
#[test]
fn manual_observation_is_limited_to_selected_package_names() {
    let temp = tempfile::tempdir().expect("temp");
    let pacsea_head = oid(42);
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![
            package("qml-vulkan", "qml-vulkan"),
            package("pacsea-bin", "pacsea-bin"),
        ],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("pacsea-bin").expect("base"),
            head_oid: pacsea_head.clone(),
            commits: vec![ObservationCommit {
                oid: pacsea_head,
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let selected = BTreeSet::from(["pacsea-bin".to_string()]);

    let targets = orchestrator
        .manual_observation_selected(1, &selected)
        .expect("selected observation");

    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].package_name, "pacsea-bin");
    assert_eq!(targets[0].package_base.as_str(), "pacsea-bin");
}

#[test]
fn linked_continuation_rechecks_exact_head_without_a_model_call() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        continuation_stale: Some(true),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let package_base = PackageBase::new("demo").expect("base");
    let observed_head = oid(1);
    assert!(
        orchestrator
            .validate_continuation(&package_base, &observed_head)
            .expect("recheck")
    );
    assert_eq!(
        orchestrator.adapter().log,
        vec![
            "setup".to_string(),
            format!("recheck:{package_base}:{observed_head}")
        ]
    );
}

#[test]
fn disabled_and_missing_setup_fail_closed_without_discovery() {
    let temp = tempfile::tempdir().expect("temp");
    let mut disabled = config(temp.path(), false);
    disabled.enabled = false;
    let adapter = FakeAdapter::default();
    let mut orchestrator = PiScanOrchestrator::new(disabled, adapter).expect("construct");
    assert!(matches!(
        orchestrator.startup_observation(1),
        Err(OrchestrationError::Disabled(_))
    ));
    assert_eq!(orchestrator.adapter().log, [] as [std::string::String; 0]);

    let adapter = FakeAdapter::default();
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let error = orchestrator
        .startup_observation(1)
        .expect_err("setup fails");
    assert!(error.to_string().contains("install"));
    assert_eq!(orchestrator.adapter().log, vec!["setup"]);
}

#[test]
fn split_packages_and_every_commit_are_queued_oldest_first_once() {
    let temp = tempfile::tempdir().expect("temp");
    let mut adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo"), package("demo-doc", "demo")],
        ..FakeAdapter::default()
    };
    adapter.observations.push_back(ObservationPackage {
        package_base: PackageBase::new("demo").expect("base"),
        head_oid: oid(3),
        commits: vec![
            ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            },
            ObservationCommit {
                oid: oid(2),
                relevance: CommitBuildRelevance::ObservedNoRecipeDelta,
            },
            ObservationCommit {
                oid: oid(3),
                relevance: CommitBuildRelevance::Uncertain,
            },
        ],
        truncated: false,
        paused_for_rebaseline: false,
    });
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let queued = orchestrator.startup_observation(100).expect("observe");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].commit_oid, oid(3));
    assert_eq!(queued[0].installed_names, vec!["demo", "demo-doc"]);
    assert_eq!(orchestrator.state().ledger.len(), 3);
    assert_eq!(
        orchestrator
            .adapter()
            .log
            .iter()
            .filter(|line| line.starts_with("observe:"))
            .count(),
        1
    );
    assert!(temp.path().join("orchestration-v1.json").is_file());
}

#[test]
fn success_persists_canonical_result_reconciles_usage_and_continues() {
    let temp = tempfile::tempdir().expect("temp");
    let mut adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        ..FakeAdapter::default()
    };
    adapter.observations.push_back(ObservationPackage {
        package_base: PackageBase::new("demo").expect("base"),
        head_oid: oid(2),
        commits: vec![
            ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            },
            ObservationCommit {
                oid: oid(2),
                relevance: CommitBuildRelevance::BuildRelevant,
            },
        ],
        truncated: false,
        paused_for_rebaseline: false,
    });
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let targets = orchestrator.startup_observation(10).expect("observe");
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[0], true)));
    let receipt = orchestrator
        .run_next(11, &AtomicBool::new(false))
        .expect("run")
        .expect("receipt");
    assert!(receipt.stale);
    assert!(
        orchestrator
            .run_next(12, &AtomicBool::new(false))
            .expect("idle")
            .is_none()
    );
    assert_eq!(orchestrator.state().runtime.terminal.len(), 1);
    assert_eq!(
        orchestrator.state().runtime.budget.records[0].effective_tokens(),
        123
    );
    let result_dir = temp.path().join("results-v1/demo");
    assert_eq!(std::fs::read_dir(&result_dir).expect("results").count(), 1);
    let stored = std::fs::read_dir(&result_dir)
        .expect("results")
        .filter_map(Result::ok)
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .collect::<Vec<_>>();
    assert!(
        stored
            .iter()
            .any(|document| document.contains("\"stale\": true"))
    );
}

#[test]
fn failure_cancel_dry_run_budget_and_recovery_are_fail_closed() {
    let temp = tempfile::tempdir().expect("temp");
    let mut adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut dry = PiScanOrchestrator::new(config(temp.path(), true), adapter).expect("construct");
    let preview = dry.manual_observation(1).expect("dry observation");
    assert_eq!(preview.len(), 1);
    assert!(
        dry.run_next(2, &AtomicBool::new(false))
            .expect("dry")
            .is_none()
    );
    assert!(!temp.path().join("orchestration-v1.json").exists());
    assert!(
        !dry.adapter()
            .log
            .iter()
            .any(|line| line.starts_with("execute:"))
    );

    adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut live = PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    live.startup_observation(3).expect("observe");
    let cancelled = AtomicBool::new(true);
    let error = live.run_next(4, &cancelled).expect_err("cancel");
    assert!(matches!(error, OrchestrationError::Cancelled));
    assert!(live.state().runtime.active.is_none());
}

#[test]
fn manual_queue_requires_full_frozen_identity_and_exact_pricing() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let target = FrozenScanIdentity {
        scan_id: "manual-1".to_string(),
        package_name: "demo".to_string(),
        package_base: PackageBase::new("demo").expect("base"),
        installed_names: vec!["demo".to_string()],
        installed_version: "1.0-1".to_string(),
        candidate_version: None,
        commit_oid: oid(9),
        observed_head_oid: oid(9),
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
    orchestrator
        .enqueue_frozen(target.clone(), 1)
        .expect("queue");
    let mut invalid = target;
    invalid.model.clear();
    assert!(orchestrator.enqueue_frozen(invalid, 2).is_err());
}

/// A persisted foreground request revalidates a recoverable service pause before starting.
#[test]
fn foreground_start_recovers_a_revalidated_service_pause() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        instant_success: true,
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let target = FrozenScanIdentity {
        scan_id: "resume-1".to_string(),
        package_name: "demo".to_string(),
        package_base: PackageBase::new("demo").expect("base"),
        installed_names: vec!["demo".to_string()],
        installed_version: "1.0-1".to_string(),
        candidate_version: None,
        commit_oid: oid(10),
        observed_head_oid: oid(10),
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
    orchestrator.enqueue_frozen(target, 1).expect("queue");
    orchestrator
        .update_runtime_policy(None, None, true, None)
        .expect("persist service pause");

    assert!(
        orchestrator
            .run_next(2, &AtomicBool::new(false))
            .expect("foreground start revalidates service")
            .is_some()
    );
    assert!(orchestrator.state().runtime.pause_reasons.is_empty());
}

/// What: Build an orchestrator holding one foreground target behind a persisted service pause.
///
/// Inputs:
/// - `root`: Private state root.
/// - `adapter`: Fake adapter whose service revalidation the caller scripts.
///
/// Output:
/// - The orchestrator and the queued target's key.
fn service_paused_foreground(
    root: &Path,
    adapter: FakeAdapter,
) -> (PiScanOrchestrator<FakeAdapter>, PiScanQueueKey) {
    let mut orchestrator =
        PiScanOrchestrator::new(config(root, false), adapter).expect("construct");
    let target = FrozenScanIdentity {
        scan_id: "resume-1".to_string(),
        package_name: "demo".to_string(),
        package_base: PackageBase::new("demo").expect("base"),
        installed_names: vec!["demo".to_string()],
        installed_version: "1.0-1".to_string(),
        candidate_version: None,
        commit_oid: oid(10),
        observed_head_oid: oid(10),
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
    let key = PiScanQueueKey {
        package_base: target.package_base.clone(),
        commit_oid: target.commit_oid.clone(),
    };
    orchestrator.enqueue_frozen(target, 1).expect("queue");
    orchestrator
        .update_runtime_policy(None, None, true, None)
        .expect("persist service pause");
    (orchestrator, key)
}

/// Assert the service pause and the queued foreground target both survived untouched.
fn assert_service_pause_kept(state: &pacsea::pi_scan_orchestrator::OrchestrationState) {
    assert!(
        state
            .runtime
            .pause_reasons
            .contains(&pacsea::state::pi_scan::PiScanPauseReason::Service)
    );
    assert_eq!(state.runtime.queue.len(), 1);
    assert_eq!(
        state.runtime.terminal.len(),
        0,
        "no terminal record expected"
    );
}

/// What: Shutdown during foreground service revalidation stops it and reports cancellation.
///
/// Inputs:
/// - A foreground target behind a service pause and an adapter whose revalidation runs
///   until its cancellation flag is set, then fails as a refused network seam does.
///
/// Output:
/// - Shutdown completes, the start reports `Cancelled`, and the pause and queue are kept.
///
/// Details:
/// - Regression: revalidation ran with no cancellation flag, so shutdown waited for every
///   download, Git call, and key fetch, and the refused work read as a failed acquisition.
#[tokio::test]
async fn shutdown_during_foreground_service_revalidation_reports_cancelled() {
    let temp = tempfile::tempdir().expect("temp");
    let started = Arc::new(AtomicBool::new(false));
    let adapter = FakeAdapter {
        setup: Some(setup()),
        revalidation_waits_for_cancel: Some(Arc::clone(&started)),
        ..FakeAdapter::default()
    };
    let (orchestrator, _key) = service_paused_foreground(temp.path(), adapter);
    let runner = PiScanSequentialRunner::new(orchestrator);
    let execution_runner = runner.clone();
    let execution = tokio::spawn(async move { execution_runner.run_next(2).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !started.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("revalidation started");

    runner.shutdown(3).await.expect("bounded shutdown");

    assert!(matches!(
        execution.await.expect("join"),
        Err(OrchestrationError::Cancelled)
    ));
    assert_service_pause_kept(&runner.state_snapshot().await.expect("state"));
}

/// What: Service revalidation requested after shutdown is cancelled before it starts work.
///
/// Inputs:
/// - A shut-down runner and a foreground promotion that must revalidate a service pause.
///
/// Output:
/// - `Cancelled`, with the pause and queue kept.
#[tokio::test]
async fn service_revalidation_after_shutdown_reports_cancelled() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        revalidation_waits_for_cancel: Some(Arc::new(AtomicBool::new(false))),
        ..FakeAdapter::default()
    };
    let (orchestrator, key) = service_paused_foreground(temp.path(), adapter);
    let runner = PiScanSequentialRunner::new(orchestrator);
    runner.shutdown(2).await.expect("shutdown");

    assert!(matches!(
        runner.promote_queued(key).await,
        Err(OrchestrationError::Cancelled)
    ));
    assert_service_pause_kept(&runner.state_snapshot().await.expect("state"));
}

#[tokio::test]
async fn fast_run_reports_started_from_the_active_registration_seam() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        instant_success: true,
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    orchestrator.startup_observation(1).expect("observe");
    let runner = PiScanSequentialRunner::new(orchestrator);
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();

    let receipt = runner
        .run_next_with_started(2, started_tx)
        .await
        .expect("fast run")
        .expect("receipt");
    let started = started_rx.try_recv().expect("deterministic Started");

    assert_eq!(started.request.key.package_base.as_str(), "demo");
    assert_eq!(
        started.request.key.commit_oid.as_str(),
        receipt.result.identity.commit_oid
    );
}

#[tokio::test]
async fn active_pause_queues_then_persists_before_the_next_start() {
    let temp = tempfile::tempdir().expect("temp");
    let started = Arc::new(AtomicBool::new(false));
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo"), package("other", "other")],
        observations: VecDeque::from(vec![
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(1),
                commits: vec![ObservationCommit {
                    oid: oid(1),
                    relevance: CommitBuildRelevance::BuildRelevant,
                }],
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("other").expect("base"),
                head_oid: oid(2),
                commits: vec![ObservationCommit {
                    oid: oid(2),
                    relevance: CommitBuildRelevance::BuildRelevant,
                }],
                truncated: false,
                paused_for_rebaseline: false,
            },
        ]),
        execution_started: Some(Arc::clone(&started)),
        wait_for_cancel: true,
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    orchestrator.startup_observation(1).expect("observe");
    let runner = PiScanSequentialRunner::new(orchestrator);
    let execution_runner = runner.clone();
    let execution = tokio::spawn(async move { execution_runner.run_next(2).await });
    let correlation = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if started.load(Ordering::SeqCst)
                && let Some(correlation) = runner.active_correlation()
            {
                return correlation;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("active registration");

    let (queued_correlation, persisted) = runner
        .queue_user_pause_if_active(true)
        .expect("queue pause")
        .expect("active pause must queue");
    assert_eq!(queued_correlation, correlation);
    assert!(runner.cancel(correlation));
    assert!(matches!(
        execution.await.expect("join"),
        Err(OrchestrationError::Cancelled)
    ));
    persisted
        .await
        .expect("policy completion")
        .expect("policy persisted");

    let state = runner.state_snapshot().await.expect("state");
    assert!(
        state
            .runtime
            .pause_reasons
            .contains(&pacsea::state::pi_scan::PiScanPauseReason::User)
    );
    assert_eq!(state.runtime.queue.len(), 1);
    assert!(matches!(
        runner.run_next(3).await,
        Err(OrchestrationError::Paused(reason)) if reason.contains("User")
    ));
}

#[tokio::test]
async fn off_thread_runner_registers_exact_cancel_and_shuts_down_bounded() {
    let temp = tempfile::tempdir().expect("temp");
    let started = Arc::new(AtomicBool::new(false));
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        execution_started: Some(Arc::clone(&started)),
        wait_for_cancel: true,
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    orchestrator.startup_observation(1).expect("observe");
    let runner = PiScanSequentialRunner::new(orchestrator);
    let execution_runner = runner.clone();
    let execution = tokio::spawn(async move { execution_runner.run_next(2).await });

    let correlation = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if started.load(Ordering::SeqCst)
                && let Some(correlation) = runner.active_correlation()
            {
                return correlation;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("registration deadline");
    assert!(
        !runner.cancel(correlation + 1),
        "stale cancellation is inert"
    );
    assert!(runner.cancel(correlation), "exact cancellation is accepted");
    assert!(matches!(
        execution.await.expect("join"),
        Err(OrchestrationError::Cancelled)
    ));
    tokio::time::timeout(Duration::from_secs(2), runner.shutdown(3))
        .await
        .expect("shutdown deadline")
        .expect("shutdown");
}

/// What: A runner that has shut down must not start queued work afterwards.
///
/// Inputs:
/// - One queued package with an instantly succeeding fake adapter; shutdown runs first.
///
/// Output:
/// - The later `run_next` returns `Ok(None)` and the adapter is never asked to execute.
///
/// Details:
/// - Regression: shutdown set flags only on an already registered item, so work registered
///   after (or racing) shutdown ran with fresh, unset flags.
#[tokio::test]
async fn shutdown_is_sticky_for_later_registrations() {
    let temp = tempfile::tempdir().expect("temp");
    let (mut orchestrator, _targets) = observed_queue(temp.path(), &["demo"]);
    orchestrator.adapter_mut().instant_success = true;
    let runner = PiScanSequentialRunner::new(orchestrator);
    tokio::time::timeout(Duration::from_secs(2), runner.shutdown(2))
        .await
        .expect("shutdown deadline")
        .expect("shutdown");
    assert!(matches!(runner.run_next(3).await, Ok(None)));
    assert!(runner.active_correlation().is_none());
}

#[test]
fn failed_execution_terminalizes_and_the_next_item_continues() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo"), package("other", "other")],
        observations: VecDeque::from(vec![
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(1),
                commits: vec![ObservationCommit {
                    oid: oid(1),
                    relevance: CommitBuildRelevance::BuildRelevant,
                }],
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("other").expect("base"),
                head_oid: oid(2),
                commits: vec![ObservationCommit {
                    oid: oid(2),
                    relevance: CommitBuildRelevance::BuildRelevant,
                }],
                truncated: false,
                paused_for_rebaseline: false,
            },
        ]),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let targets = orchestrator.startup_observation(1).expect("observe");
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Err(ExecutionFailure::Service(
            "provider failed".to_string(),
        )));
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[1], false)));
    assert!(matches!(
        orchestrator.run_next(2, &AtomicBool::new(false)),
        Err(OrchestrationError::Execution(reason)) if reason == "provider failed"
    ));
    assert_eq!(
        orchestrator.state().runtime.terminal[0].status,
        pacsea::state::pi_scan::PiScanTerminalStatus::Failed
    );
    assert!(matches!(
        orchestrator.run_next(3, &AtomicBool::new(false)),
        Err(OrchestrationError::Paused(reason)) if reason.contains("Service")
    ));
    let second_key = PiScanQueueKey {
        package_base: targets[1].package_base.clone(),
        commit_oid: targets[1].commit_oid.clone(),
    };
    orchestrator
        .promote_queued(&second_key)
        .expect("manual promotion clears a successfully revalidated service pause");
    assert!(
        orchestrator
            .run_next(4, &AtomicBool::new(false))
            .expect("explicit second")
            .is_some()
    );
}

/// What: Build an orchestrator that observed one build-relevant commit per named package.
///
/// Inputs:
/// - `root`: Private temporary state root.
/// - `names`: Package names; each is its own base with a distinct commit.
///
/// Output:
/// - The orchestrator and its queued frozen targets in queue order.
///
/// Details:
/// - Uses the fake adapter only; no network or Pi process is involved.
fn observed_queue(
    root: &Path,
    names: &[&str],
) -> (PiScanOrchestrator<FakeAdapter>, Vec<FrozenScanIdentity>) {
    let observations = names
        .iter()
        .zip(1_u64..)
        .map(|(name, index)| ObservationPackage {
            package_base: PackageBase::new(*name).expect("base"),
            head_oid: oid(index),
            commits: vec![ObservationCommit {
                oid: oid(index),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        })
        .collect();
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: names.iter().map(|name| package(name, name)).collect(),
        observations,
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(root, false), adapter).expect("construct");
    let targets = orchestrator.startup_observation(1).expect("observe");
    (orchestrator, targets)
}

/// What: A failure that only concerns one package must not pause the queue.
///
/// Inputs:
/// - Two queued packages; the first fails with a package-only failure (broken recipe).
///
/// Output:
/// - The first item is terminal Failed, no pause reason is set, and the second item runs.
///
/// Details:
/// - Regression for a single unparsable `.SRCINFO` stopping every later scan.
#[test]
fn package_failure_fails_only_that_item_and_the_queue_continues() {
    let temp = tempfile::tempdir().expect("temp");
    let (mut orchestrator, targets) = observed_queue(temp.path(), &["demo", "other"]);
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Err(ExecutionFailure::Package(
            "the immutable AUR recipe could not be parsed".to_string(),
        )));
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[1], false)));
    assert!(matches!(
        orchestrator.run_next(2, &AtomicBool::new(false)),
        Err(OrchestrationError::PackageFailed(reason)) if reason.contains("recipe")
    ));
    assert_eq!(
        orchestrator.state().runtime.terminal[0].status,
        pacsea::state::pi_scan::PiScanTerminalStatus::Failed
    );
    assert!(orchestrator.state().runtime.pause_reasons.is_empty());
    assert!(
        orchestrator
            .run_next(3, &AtomicBool::new(false))
            .expect("second package runs without a manual retry")
            .is_some()
    );
}

/// What: A failure after a successful Pi run must terminalize the item, not strand the queue.
///
/// Inputs:
/// - Two queued packages; the results root is a regular file, so saving the first result fails.
///
/// Output:
/// - The first item is terminal Failed with no active item left, and the second item runs.
///
/// Details:
/// - Regression: post-run errors left `runtime.active` set, so every later `run_next`
///   returned `Ok(None)` with work still queued.
#[test]
fn post_run_save_failure_terminalizes_and_the_queue_continues() {
    let temp = tempfile::tempdir().expect("temp");
    let (mut orchestrator, targets) = observed_queue(temp.path(), &["demo", "other"]);
    let results_root = temp.path().join("results-v1");
    std::fs::write(&results_root, b"not a directory").expect("block results root");
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[0], false)));
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[1], false)));
    assert!(matches!(
        orchestrator.run_next(2, &AtomicBool::new(false)),
        Err(OrchestrationError::PackageFailed(_))
    ));
    assert!(orchestrator.state().runtime.active.is_none());
    assert_eq!(
        orchestrator.state().runtime.terminal[0].status,
        pacsea::state::pi_scan::PiScanTerminalStatus::Failed
    );
    std::fs::remove_file(&results_root).expect("unblock results root");
    assert!(
        orchestrator
            .run_next(3, &AtomicBool::new(false))
            .expect("second package runs")
            .is_some()
    );
    assert_eq!(
        orchestrator.state().runtime.terminal[1].status,
        pacsea::state::pi_scan::PiScanTerminalStatus::Completed
    );
}

/// What: A receipt returned after cancellation must not be accepted as a completed scan.
///
/// Inputs:
/// - One queued package whose execution is cancelled during its final rechecks.
///
/// Output:
/// - `Cancelled`, a terminal Cancelled record, and no saved result document.
///
/// Details:
/// - Regression: the `Ok(receipt)` path never looked at the cancellation flag, so the UI
///   showed Cancelling while the item completed.
#[test]
fn receipt_after_cancellation_is_cancelled_not_completed() {
    let temp = tempfile::tempdir().expect("temp");
    let (mut orchestrator, targets) = observed_queue(temp.path(), &["demo"]);
    orchestrator.adapter_mut().cancel_before_returning = true;
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[0], false)));
    assert!(matches!(
        orchestrator.run_next(2, &AtomicBool::new(false)),
        Err(OrchestrationError::Cancelled)
    ));
    assert!(orchestrator.state().runtime.active.is_none());
    assert_eq!(
        orchestrator.state().runtime.terminal[0].status,
        pacsea::state::pi_scan::PiScanTerminalStatus::Cancelled
    );
    let saved = std::fs::read_dir(temp.path().join("results-v1")).map_or(0, Iterator::count);
    assert_eq!(saved, 0, "a cancelled scan must not save a result");
}

/// What: Environment failures pause only after several consecutive packages fail.
///
/// Inputs:
/// - Four queued packages whose first three executions fail with environment failures.
///
/// Output:
/// - The first two fail without pausing; the third sets the service pause; the fourth waits.
///
/// Details:
/// - A success in between resets the streak, so isolated network hiccups never pause.
#[test]
fn consecutive_environment_failures_pause_after_the_threshold() {
    let temp = tempfile::tempdir().expect("temp");
    let (mut orchestrator, _targets) =
        observed_queue(temp.path(), &["one", "two", "three", "four"]);
    for _ in 0..pacsea::pi_scan_orchestrator::ENVIRONMENT_FAILURES_BEFORE_PAUSE {
        orchestrator
            .adapter_mut()
            .executions
            .push_back(Err(ExecutionFailure::Environment(
                "Pi RPC transport failed".to_string(),
            )));
    }
    for now in 2..4 {
        assert!(matches!(
            orchestrator.run_next(now, &AtomicBool::new(false)),
            Err(OrchestrationError::PackageFailed(_))
        ));
        assert!(orchestrator.state().runtime.pause_reasons.is_empty());
    }
    assert!(matches!(
        orchestrator.run_next(4, &AtomicBool::new(false)),
        Err(OrchestrationError::Execution(reason)) if reason.contains("in a row")
    ));
    assert!(
        orchestrator
            .state()
            .runtime
            .pause_reasons
            .contains(&pacsea::state::pi_scan::PiScanPauseReason::Service)
    );
    assert!(matches!(
        orchestrator.run_next(5, &AtomicBool::new(false)),
        Err(OrchestrationError::Paused(_))
    ));

    assert!(
        orchestrator
            .revalidate_service_environment()
            .expect("setup probe succeeds")
    );
    assert!(orchestrator.state().runtime.pause_reasons.is_empty());
    assert!(
        !orchestrator
            .revalidate_service_environment()
            .expect("nothing left to clear")
    );
}

/// What: Resume revalidation keeps the pause when the setup probe still fails.
///
/// Inputs:
/// - A service-paused queue whose fake setup probe now reports Pi as missing.
///
/// Output:
/// - A readiness error and an unchanged service pause.
///
/// Details:
/// - Only the environment is checked; no package is re-acquired.
#[test]
fn service_revalidation_keeps_pause_when_setup_still_fails() {
    let temp = tempfile::tempdir().expect("temp");
    let (mut orchestrator, _targets) = observed_queue(temp.path(), &["demo"]);
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Err(ExecutionFailure::Service("disk full".to_string())));
    assert!(orchestrator.run_next(2, &AtomicBool::new(false)).is_err());
    orchestrator.adapter_mut().setup = None;
    assert!(matches!(
        orchestrator.revalidate_service_environment(),
        Err(OrchestrationError::Readiness(_))
    ));
    assert!(
        orchestrator
            .state()
            .runtime
            .pause_reasons
            .contains(&pacsea::state::pi_scan::PiScanPauseReason::Service)
    );
}

#[test]
fn failed_or_cancelled_identity_can_be_retried_without_reobservation() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let target = orchestrator
        .startup_observation(1)
        .expect("observe")
        .remove(0);
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Err(ExecutionFailure::Service(
            "provider failed".to_string(),
        )));
    assert!(orchestrator.run_next(2, &AtomicBool::new(false)).is_err());

    let key = PiScanQueueKey {
        package_base: target.package_base.clone(),
        commit_oid: target.commit_oid.clone(),
    };
    orchestrator.promote_queued(&key).expect("retry requeues");
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&target, false)));
    assert!(
        orchestrator
            .run_next(3, &AtomicBool::new(false))
            .expect("retry executes")
            .is_some()
    );
}

#[test]
fn zero_background_cost_budget_is_unlimited_before_external_execution() {
    let temp = tempfile::tempdir().expect("temp");
    let mut unlimited = config(temp.path(), false);
    unlimited.budget_limits.cost_microusd_per_24h = 0;
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        instant_success: true,
        ..FakeAdapter::default()
    };
    let mut orchestrator = PiScanOrchestrator::new(unlimited, adapter).expect("construct");
    orchestrator.startup_observation(1).expect("observe");
    assert!(
        orchestrator
            .run_next(2, &AtomicBool::new(false))
            .expect("zero cost is Unlimited")
            .is_some()
    );
    assert!(
        orchestrator
            .adapter()
            .log
            .iter()
            .any(|entry| entry.starts_with("execute:"))
    );
}

#[test]
fn budget_adjustment_persists_settings_runtime_consent_and_resumes_after_restart() {
    let temp = tempfile::tempdir().expect("temp");
    let config_root = temp.path().join("config");
    std::fs::create_dir_all(&config_root).expect("config root");
    std::fs::write(
        config_root.join("settings.conf"),
        "pi_scan_provider = provider\npi_scan_model = model\npi_scan_background_starts_per_hour = 5\npi_scan_background_token_cap_24h = 500000\npi_scan_background_cost_cap_24h = 0.00004\n",
    )
    .expect("settings");
    let _override = ConfigOverrideGuard::install(&config_root);
    let mut bounded = config(temp.path(), false);
    bounded.budget_limits.cost_microusd_per_24h = 40;
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut first = PiScanOrchestrator::new(bounded, adapter).expect("construct");
    let target = first.startup_observation(1).expect("observe")[0].clone();
    first
        .update_setup_consent(pacsea::pi_scan_orchestrator::PiScanSetupConsentState {
            configuration_binding: String::new(),
            disclosure_confirmed: true,
            fallback_confirmed: true,
            background_paid_execution: true,
            readiness_warning_confirmed: true,
            confirmed_pi_version: "0.84.0".to_string(),
            confirmed_pricing_binding: "test-pricing-v1".to_string(),
        })
        .expect("setup consent");
    assert!(matches!(
        first.run_next(2, &AtomicBool::new(false)),
        Err(OrchestrationError::Paused(_))
    ));

    let adjusted = first
        .adjust_budgets(PiScanBudgetAdjustment::Double, 2)
        .expect("durable adjustment");

    assert_eq!(adjusted.current_limits.cost_microusd_per_24h, 80);
    assert!(!adjusted.budget_paused);
    let settings = std::fs::read_to_string(config_root.join("settings.conf")).expect("settings");
    assert!(settings.contains("pi_scan_background_cost_cap_24h = 0.00008"));
    assert!(settings.contains("pi_scan_provider = provider"));
    drop(first);

    let mut restarted_config = config(temp.path(), false);
    restarted_config.budget_limits.cost_microusd_per_24h = 80;
    let mut restarted = PiScanOrchestrator::new(
        restarted_config,
        FakeAdapter {
            setup: Some(setup()),
            instant_success: true,
            ..FakeAdapter::default()
        },
    )
    .expect("restart");
    let (runtime_consent, setup_consent) = restarted.consent_snapshot();
    assert!(runtime_consent.background_observation && runtime_consent.paid_execution);
    assert!(setup_consent.disclosure_confirmed);
    assert!(setup_consent.background_paid_execution);
    assert_eq!(
        restarted
            .state()
            .runtime
            .budget_limits
            .cost_microusd_per_24h,
        80
    );
    restarted.adapter_mut().instant_success = true;
    assert!(
        restarted
            .run_next(3, &AtomicBool::new(false))
            .expect("post-restart drain")
            .is_some()
    );
    assert_eq!(
        restarted
            .state()
            .runtime
            .terminal
            .last()
            .map(|record| &record.request.key),
        Some(&PiScanQueueKey {
            package_base: target.package_base,
            commit_oid: target.commit_oid,
        })
    );
}

#[test]
fn no_hit_budget_adjustment_does_not_touch_settings_or_owner_state() {
    let temp = tempfile::tempdir().expect("temp");
    let config_root = temp.path().join("config");
    std::fs::create_dir_all(&config_root).expect("config root");
    let settings_path = config_root.join("settings.conf");
    std::fs::write(
        &settings_path,
        "pi_scan_background_starts_per_hour = 5\npi_scan_background_token_cap_24h = 500000\npi_scan_background_cost_cap_24h = 0.00004\nunrelated = keep\n",
    )
    .expect("settings");
    let _override = ConfigOverrideGuard::install(&config_root);
    let mut owner = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("construct");
    owner
        .update_runtime_policy(None, None, false, None)
        .expect("seed owner state");
    let state_path = temp.path().join("orchestration-v1.json");
    let settings_before = std::fs::read(&settings_path).expect("settings before");
    let state_before = std::fs::read(&state_path).expect("state before");
    let runtime_before = owner.state().runtime.clone();

    let result = owner
        .adjust_budgets(PiScanBudgetAdjustment::Unlimited, 1)
        .expect("no-hit acknowledgement");

    assert!(result.affected.is_empty());
    assert_eq!(owner.state().runtime, runtime_before);
    assert_eq!(
        std::fs::read(&settings_path).expect("settings after"),
        settings_before
    );
    assert_eq!(
        std::fs::read(&state_path).expect("state after"),
        state_before
    );
}

#[test]
fn budget_adjustment_rolls_back_settings_when_owner_persistence_fails() {
    let temp = tempfile::tempdir().expect("temp");
    let config_root = temp.path().join("config");
    std::fs::create_dir_all(&config_root).expect("config root");
    let settings_path = config_root.join("settings.conf");
    std::fs::write(
        &settings_path,
        "pi_scan_background_starts_per_hour = 5\npi_scan_background_token_cap_24h = 500000\npi_scan_background_cost_cap_24h = 0.00004\n",
    )
    .expect("settings");
    let _override = ConfigOverrideGuard::install(&config_root);
    let mut bounded = config(temp.path(), false);
    bounded.budget_limits.cost_microusd_per_24h = 40;
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut orchestrator = PiScanOrchestrator::new(bounded, adapter).expect("construct");
    orchestrator.startup_observation(1).expect("observe");
    assert!(matches!(
        orchestrator.run_next(2, &AtomicBool::new(false)),
        Err(OrchestrationError::Paused(_))
    ));
    let state_path = temp.path().join("orchestration-v1.json");
    std::fs::remove_file(&state_path).expect("remove state");
    std::fs::create_dir(&state_path).expect("blocking directory");

    assert!(
        orchestrator
            .adjust_budgets(PiScanBudgetAdjustment::Double, 2)
            .is_err()
    );
    assert_eq!(
        orchestrator
            .state()
            .runtime
            .budget_limits
            .cost_microusd_per_24h,
        40
    );
    let settings = std::fs::read_to_string(settings_path).expect("settings");
    assert!(settings.contains("pi_scan_background_cost_cap_24h = 0.00004"));
    assert!(!settings.contains("pi_scan_background_cost_cap_24h = 0.00008"));
}

#[test]
fn persisted_full_identity_queue_recovers_and_executes() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let target = {
        let mut first =
            PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
        first.startup_observation(1).expect("observe")[0].clone()
    };
    let mut recovered = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            executions: VecDeque::from(vec![Ok(success(&target, false))]),
            ..FakeAdapter::default()
        },
    )
    .expect("recover");
    assert_eq!(recovered.state().runtime.queue.len(), 1);
    assert_eq!(recovered.state().targets.len(), 1);
    assert!(
        recovered
            .run_next(2, &AtomicBool::new(false))
            .expect("execute")
            .is_some()
    );
}

#[test]
fn quarantined_orchestration_remains_unavailable_on_second_restart() {
    let temp = tempfile::tempdir().expect("temp");
    let state_path = temp.path().join("orchestration-v1.json");
    std::fs::write(&state_path, b"{not-json").expect("corrupt state");
    let Err(first) = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    ) else {
        panic!("first load must quarantine corrupt state");
    };
    assert!(first.to_string().contains("quarantined"));
    assert!(!state_path.exists());
    assert!(
        temp.path()
            .join("quarantine/orchestration/orchestration-unavailable-v1")
            .is_file()
    );

    let Err(second) = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    ) else {
        panic!("second load must remain unavailable");
    };
    assert!(second.to_string().contains("remains unavailable"));
}

#[test]
fn material_configuration_change_invalidates_all_persisted_consent() {
    let temp = tempfile::tempdir().expect("temp");
    let mut first = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("construct");
    first
        .update_runtime_policy(
            Some(pacsea::state::pi_scan::PiScanConsentState {
                background_observation: true,
                paid_execution: true,
            }),
            None,
            false,
            None,
        )
        .expect("runtime consent");
    first
        .update_setup_consent(pacsea::pi_scan_orchestrator::PiScanSetupConsentState {
            configuration_binding: String::new(),
            disclosure_confirmed: true,
            fallback_confirmed: true,
            background_paid_execution: false,
            readiness_warning_confirmed: true,
            confirmed_pi_version: "0.84.0".to_string(),
            confirmed_pricing_binding: "test-pricing-v1".to_string(),
        })
        .expect("setup consent");
    assert!(temp.path().join("consent-v1.json").is_file());
    drop(first);

    let mut changed = config(temp.path(), false);
    changed.consent_binding = "test-binding-v2".to_string();
    let recovered = PiScanOrchestrator::new(
        changed,
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("recover under changed material config");
    let (runtime, setup) = recovered.consent_snapshot();
    assert!(!runtime.background_observation);
    assert!(!runtime.paid_execution);
    assert!(!setup.disclosure_confirmed);
    assert!(!setup.fallback_confirmed);
    assert!(!setup.readiness_warning_confirmed);
    assert_eq!(setup.configuration_binding, "test-binding-v2");
}

#[test]
fn continuation_rechecks_mutable_source_identity_and_invalidates_result() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        continuation_stale: Some(false),
        mutable_stale: Some(true),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let package_base = PackageBase::new("demo").expect("base");
    let observed_head = oid(1);
    let mutable_sources = vec![pacsea::logic::pi_scan::acquisition::MutableSourceIdentity {
        declaration: "git+https://example.invalid/demo.git#branch=main".to_string(),
        repository_url: "https://example.invalid/demo.git".to_string(),
        reference: "refs/heads/main".to_string(),
        resolved_oid: oid(2),
    }];

    assert!(
        orchestrator
            .validate_continuation_with_sources(&package_base, &observed_head, &mutable_sources,)
            .expect("recheck")
    );
    assert!(
        orchestrator
            .adapter()
            .log
            .contains(&"mutable-recheck:1".to_string())
    );
}

#[test]
fn periodic_observation_respects_the_fifteen_minute_floor() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(1),
                commits: Vec::new(),
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(1),
                commits: Vec::new(),
                truncated: false,
                paused_for_rebaseline: false,
            },
        ]),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    orchestrator.startup_observation(100).expect("startup");
    assert_eq!(
        orchestrator.periodic_observation(999).expect("not due"),
        [] as [pacsea::pi_scan_orchestrator::FrozenScanIdentity; 0]
    );
    assert_eq!(
        orchestrator
            .adapter()
            .log
            .iter()
            .filter(|entry| entry.starts_with("observe:"))
            .count(),
        1
    );
    orchestrator.periodic_observation(1_000).expect("due");
    assert_eq!(
        orchestrator
            .adapter()
            .log
            .iter()
            .filter(|entry| entry.starts_with("observe:"))
            .count(),
        2
    );
}

#[test]
fn acquisition_only_dry_run_skips_pi_execution_and_persistence() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut dry_run_config = config(temp.path(), true);
    dry_run_config.setup_confirmed = false;
    dry_run_config.initial_consent = pacsea::state::pi_scan::PiScanConsentState::default();
    let mut orchestrator = PiScanOrchestrator::new(dry_run_config, adapter).expect("construct");
    let target = orchestrator.manual_observation(1).expect("observe")[0].clone();
    let receipt = orchestrator
        .dry_run_acquisition(&PiScanQueueKey {
            package_base: target.package_base,
            commit_oid: target.commit_oid,
        })
        .expect("acquire only");

    assert_eq!(receipt.status, "complete");
    assert_eq!(receipt.manifest_count, 2);
    assert_eq!(
        orchestrator.adapter().log,
        vec![
            "dry-setup".to_string(),
            "enumerate".to_string(),
            "observe:demo".to_string(),
            format!("acquire-only:{}:cancelled=false", oid(1)),
        ]
    );
    assert!(!temp.path().join("orchestration-v1.json").exists());
    assert!(!temp.path().join("results-v1").exists());
}

#[test]
fn accepted_current_head_baseline_enables_later_history_scans() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(2),
                commits: vec![
                    ObservationCommit {
                        oid: oid(1),
                        relevance: CommitBuildRelevance::BuildRelevant,
                    },
                    ObservationCommit {
                        oid: oid(2),
                        relevance: CommitBuildRelevance::BuildRelevant,
                    },
                ],
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(4),
                commits: vec![
                    ObservationCommit {
                        oid: oid(3),
                        relevance: CommitBuildRelevance::BuildRelevant,
                    },
                    ObservationCommit {
                        oid: oid(4),
                        relevance: CommitBuildRelevance::BuildRelevant,
                    },
                ],
                truncated: false,
                paused_for_rebaseline: false,
            },
        ]),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    let baseline_target = orchestrator.startup_observation(1).expect("observe")[0].clone();
    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&baseline_target, false)));
    orchestrator
        .run_next(2, &AtomicBool::new(false))
        .expect("run")
        .expect("receipt");
    orchestrator
        .accept_baseline(
            &baseline_target.package_base,
            &baseline_target.commit_oid,
            &baseline_target.scan_id,
            "validated-binding",
            3,
        )
        .expect("accept baseline");

    let later = orchestrator.manual_observation(4).expect("later history");
    assert_eq!(
        later
            .iter()
            .map(|target| target.commit_oid.clone())
            .collect::<Vec<_>>(),
        vec![oid(3), oid(4)]
    );
    assert!(temp.path().join("baseline-v1.json").is_file());
}

#[test]
fn typed_update_candidate_is_frozen_into_current_head_target() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(5),
                commits: Vec::new(),
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(5),
                commits: Vec::new(),
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(5),
                commits: Vec::new(),
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("demo").expect("base"),
                head_oid: oid(5),
                commits: Vec::new(),
                truncated: false,
                paused_for_rebaseline: false,
            },
        ]),
        ..FakeAdapter::default()
    };
    let mut orchestrator =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("construct");
    orchestrator.set_update_candidates(vec![UpdateCandidate {
        package_name: "demo".to_string(),
        current_version: "1.0-1".to_string(),
        candidate_version: "2.0-1".to_string(),
    }]);
    let targets = orchestrator
        .update_candidate_observation(10)
        .expect("update observation");

    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].commit_oid, oid(5));
    assert_eq!(targets[0].candidate_version.as_deref(), Some("2.0-1"));
    assert_eq!(targets[0].cycle_id, "cycle-10");
    assert_eq!(
        targets[0].priority,
        pacsea::state::pi_scan::PiScanPriority::Background
    );
    assert_eq!(orchestrator.state().ledger.len(), 1);
    assert_eq!(orchestrator.state().cursors.get("demo"), Some(&oid(5)));
    assert_eq!(orchestrator.state().runtime.queue.len(), 1);
    let periodic = orchestrator
        .periodic_observation(910)
        .expect("periodic after candidate");
    assert_eq!(
        periodic,
        [] as [pacsea::pi_scan_orchestrator::FrozenScanIdentity; 0]
    );
    assert_eq!(orchestrator.state().runtime.queue.len(), 1);

    orchestrator
        .adapter_mut()
        .executions
        .push_back(Ok(success(&targets[0], false)));
    assert!(
        orchestrator
            .run_next(11, &AtomicBool::new(false))
            .expect("complete first update scan")
            .is_some()
    );
    let repeated = orchestrator
        .update_candidate_observation(12)
        .expect("repeat update observation");
    assert_eq!(
        repeated,
        [] as [pacsea::pi_scan_orchestrator::FrozenScanIdentity; 0]
    );
    assert!(orchestrator.state().runtime.queue.is_empty());
    let periodic_after_completion = orchestrator
        .periodic_observation(1810)
        .expect("periodic after completion");
    assert_eq!(
        periodic_after_completion,
        [] as [pacsea::pi_scan_orchestrator::FrozenScanIdentity; 0]
    );
    assert_eq!(orchestrator.state().ledger.len(), 1);
}

/// Dry-run update discovery does not persist or queue paid background work.
#[test]
fn update_candidate_dry_run_keeps_ledger_and_queue_empty() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![ObservationPackage {
            package_base: PackageBase::new("demo").expect("base"),
            head_oid: oid(8),
            commits: Vec::new(),
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        ..FakeAdapter::default()
    };
    let mut scanner = PiScanOrchestrator::new(config(temp.path(), true), adapter).expect("scanner");
    scanner.set_update_candidates(vec![UpdateCandidate {
        package_name: "demo".to_string(),
        current_version: "1".to_string(),
        candidate_version: "2".to_string(),
    }]);
    assert_eq!(
        scanner
            .update_candidate_observation(1)
            .expect("observe")
            .len(),
        1
    );
    assert_eq!(
        scanner.state().ledger,
        [] as [pacsea::pi_scan_orchestrator::OrchestrationLedgerEntry; 0]
    );
    assert!(scanner.state().cursors.is_empty());
    assert!(scanner.state().runtime.queue.is_empty());
}

/// A preexisting queued identity without a ledger entry cannot abort later observation.
#[test]
fn observation_duplicate_queue_identity_still_advances_ledger_and_cursor() {
    let temp = tempfile::tempdir().expect("temp");
    let observation = ObservationPackage {
        package_base: PackageBase::new("demo").expect("base"),
        head_oid: oid(8),
        commits: Vec::new(),
        truncated: false,
        paused_for_rebaseline: false,
    };
    let dry_adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![observation.clone()]),
        ..FakeAdapter::default()
    };
    let mut preview =
        PiScanOrchestrator::new(config(&temp.path().join("preview"), true), dry_adapter)
            .expect("preview");
    preview.set_update_candidates(vec![UpdateCandidate {
        package_name: "demo".to_string(),
        current_version: "1".to_string(),
        candidate_version: "2".to_string(),
    }]);
    let frozen = preview
        .update_candidate_observation(1)
        .expect("preview identity")
        .remove(0);
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![observation]),
        ..FakeAdapter::default()
    };
    let mut scanner =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("scanner");
    scanner
        .enqueue_frozen(frozen, 1)
        .expect("preexisting queue");
    scanner.set_update_candidates(vec![UpdateCandidate {
        package_name: "demo".to_string(),
        current_version: "1".to_string(),
        candidate_version: "2".to_string(),
    }]);
    assert_eq!(
        scanner
            .update_candidate_observation(2)
            .expect("duplicate does not abort"),
        [] as [pacsea::pi_scan_orchestrator::FrozenScanIdentity; 0]
    );
    assert_eq!(scanner.state().ledger.len(), 1);
    assert_eq!(scanner.state().cursors.get("demo"), Some(&oid(8)));
    assert_eq!(scanner.state().runtime.queue.len(), 1);
}

/// A completed commit cannot be requeued even when old state lacks its ledger entry.
#[test]
fn completed_identity_without_ledger_is_not_requeued() {
    let temp = tempfile::tempdir().expect("temp");
    let observation = ObservationPackage {
        package_base: PackageBase::new("demo").expect("base"),
        head_oid: oid(8),
        commits: Vec::new(),
        truncated: false,
        paused_for_rebaseline: false,
    };
    let dry_adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![observation.clone()]),
        ..FakeAdapter::default()
    };
    let mut preview =
        PiScanOrchestrator::new(config(&temp.path().join("preview"), true), dry_adapter)
            .expect("preview");
    preview.set_update_candidates(vec![UpdateCandidate {
        package_name: "demo".to_string(),
        current_version: "1".to_string(),
        candidate_version: "2".to_string(),
    }]);
    let frozen = preview
        .update_candidate_observation(1)
        .expect("preview identity")
        .remove(0);
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("demo", "demo")],
        observations: VecDeque::from(vec![observation]),
        ..FakeAdapter::default()
    };
    let mut scanner =
        PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("scanner");
    scanner
        .adapter_mut()
        .executions
        .push_back(Ok(success(&frozen, false)));
    scanner
        .enqueue_frozen(frozen, 1)
        .expect("preexisting queue");
    assert!(
        scanner
            .run_next(1, &AtomicBool::new(false))
            .expect("complete")
            .is_some()
    );
    scanner.set_update_candidates(vec![UpdateCandidate {
        package_name: "demo".to_string(),
        current_version: "1".to_string(),
        candidate_version: "2".to_string(),
    }]);
    assert_eq!(
        scanner
            .update_candidate_observation(2)
            .expect("duplicate does not abort"),
        [] as [pacsea::pi_scan_orchestrator::FrozenScanIdentity; 0]
    );
    assert_eq!(scanner.state().ledger.len(), 1);
    assert_eq!(scanner.state().cursors.get("demo"), Some(&oid(8)));
    assert!(scanner.state().runtime.queue.is_empty());
}

/// Grant runtime and setup consent through the orchestrator, persisting both documents.
fn grant_and_persist_consent(root: &Path) {
    let mut first = PiScanOrchestrator::new(
        config(root, false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("construct");
    first
        .update_runtime_policy(
            Some(pacsea::state::pi_scan::PiScanConsentState {
                background_observation: true,
                paid_execution: true,
            }),
            None,
            false,
            None,
        )
        .expect("runtime consent");
    first
        .update_setup_consent(pacsea::pi_scan_orchestrator::PiScanSetupConsentState {
            configuration_binding: String::new(),
            disclosure_confirmed: true,
            fallback_confirmed: true,
            background_paid_execution: true,
            readiness_warning_confirmed: true,
            confirmed_pi_version: "0.84.0".to_string(),
            confirmed_pricing_binding: "test-pricing-v1".to_string(),
        })
        .expect("setup consent");
    assert!(root.join("consent-v1.json").is_file());
    assert!(root.join("orchestration-v1.json").is_file());
}

/// Assert a restarted orchestrator holds no runtime or setup consent.
fn assert_consent_revoked(root: &Path) {
    let recovered = PiScanOrchestrator::new(
        config(root, false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("restart");
    let (runtime, setup) = recovered.consent_snapshot();
    assert!(!runtime.background_observation);
    assert!(!runtime.paid_execution);
    assert!(!setup.disclosure_confirmed);
    assert!(!setup.background_paid_execution);
    assert_eq!(setup.configuration_binding, "test-binding-v1");
    assert!(
        root.join("consent-v1.json").is_file(),
        "the revoked consent is persisted again"
    );
}

/// What: Deleting the consent document revokes consent instead of reviving the state copy.
///
/// Inputs:
/// - Persisted orchestration state with granted consent and a removed consent document.
///
/// Output:
/// - The restarted orchestrator has no runtime or setup consent.
#[test]
fn missing_consent_document_revokes_consent_kept_in_state() {
    let temp = tempfile::tempdir().expect("temp");
    grant_and_persist_consent(temp.path());
    std::fs::remove_file(temp.path().join("consent-v1.json")).expect("revoke by deletion");
    assert_consent_revoked(temp.path());
}

/// What: A quarantined corrupt consent document cannot come back as consent on restart.
///
/// Inputs:
/// - Granted consent, then a corrupt consent document.
///
/// Output:
/// - The first start fails closed; the next start has no consent.
#[test]
fn quarantined_consent_document_does_not_restore_consent_on_restart() {
    let temp = tempfile::tempdir().expect("temp");
    grant_and_persist_consent(temp.path());
    std::fs::write(temp.path().join("consent-v1.json"), b"{ corrupt").expect("corrupt");
    assert!(
        PiScanOrchestrator::new(
            config(temp.path(), false),
            FakeAdapter {
                setup: Some(setup()),
                ..FakeAdapter::default()
            },
        )
        .is_err(),
        "a corrupt consent document fails the first start"
    );
    assert_consent_revoked(temp.path());
}

#[test]
fn persisted_explicit_consent_is_not_flattened_on_restart() {
    let temp = tempfile::tempdir().expect("temp");
    let mut first = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("construct");
    first
        .update_runtime_policy(
            Some(pacsea::state::pi_scan::PiScanConsentState {
                background_observation: false,
                paid_execution: false,
            }),
            None,
            false,
            None,
        )
        .expect("persist consent");
    drop(first);

    let recovered = PiScanOrchestrator::new(
        config(temp.path(), false),
        FakeAdapter {
            setup: Some(setup()),
            ..FakeAdapter::default()
        },
    )
    .expect("recover");
    assert!(!recovered.state().runtime.consent.background_observation);
    assert!(!recovered.state().runtime.consent.paid_execution);
}

/// Exercise one two-item background drain authorization revocation while the first item is active.
async fn assert_unattended_revocation_stops_second_start() {
    let temp = tempfile::tempdir().expect("temp");
    let started = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("first", "first"), package("second", "second")],
        observations: VecDeque::from(vec![
            ObservationPackage {
                package_base: PackageBase::new("first").expect("base"),
                head_oid: oid(1),
                commits: vec![ObservationCommit {
                    oid: oid(1),
                    relevance: CommitBuildRelevance::BuildRelevant,
                }],
                truncated: false,
                paused_for_rebaseline: false,
            },
            ObservationPackage {
                package_base: PackageBase::new("second").expect("base"),
                head_oid: oid(2),
                commits: vec![ObservationCommit {
                    oid: oid(2),
                    relevance: CommitBuildRelevance::BuildRelevant,
                }],
                truncated: false,
                paused_for_rebaseline: false,
            },
        ]),
        execution_started: Some(Arc::clone(&started)),
        execution_release: Some(Arc::clone(&release)),
        instant_success: true,
        ..FakeAdapter::default()
    };
    let mut owner = PiScanOrchestrator::new(config(temp.path(), false), adapter).expect("owner");
    owner.startup_observation(1).expect("queue two jobs");
    let runner = PiScanSequentialRunner::new(owner);
    let authorization = Arc::new(PiScanUnattendedAuthorization::new(true));
    let running = runner.clone();
    let first_authorization = Arc::clone(&authorization);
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
    .expect("first start deadline");

    let waiting = runner.clone();
    let waiting_authorization = Arc::clone(&authorization);
    let waiting_started = Arc::new(AtomicBool::new(false));
    let waiting_started_in_task = Arc::clone(&waiting_started);
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (phase_tx, _phase_rx) = tokio::sync::mpsc::unbounded_channel();
    let second = tokio::spawn(async move {
        waiting_started_in_task.store(true, Ordering::SeqCst);
        waiting
            .run_next_with_progress_policy(3, started_tx, phase_tx, waiting_authorization)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !waiting_started.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("second owner-lock attempt deadline");

    authorization.publish(false);
    release.store(true, Ordering::SeqCst);
    assert!(
        first
            .await
            .expect("first join")
            .expect("first run")
            .is_some()
    );
    assert!(
        second
            .await
            .expect("second join")
            .expect("gated second run")
            .is_none()
    );
    assert!(started_rx.try_recv().is_err());
    let state = runner.state_snapshot().await.expect("state");
    assert_eq!(state.runtime.terminal.len(), 1);
    assert_eq!(state.runtime.queue.len(), 1);
}

#[tokio::test]
async fn dynamic_authorization_enables_an_initially_disabled_background_config() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = FakeAdapter {
        setup: Some(setup()),
        packages: vec![package("dynamic", "dynamic")],
        observations: VecDeque::from([ObservationPackage {
            package_base: PackageBase::new("dynamic").expect("base"),
            head_oid: oid(1),
            commits: vec![ObservationCommit {
                oid: oid(1),
                relevance: CommitBuildRelevance::BuildRelevant,
            }],
            truncated: false,
            paused_for_rebaseline: false,
        }]),
        instant_success: true,
        ..FakeAdapter::default()
    };
    let mut runtime_config = config(temp.path(), false);
    runtime_config.background_execution = false;
    let mut owner = PiScanOrchestrator::new(runtime_config, adapter).expect("owner");
    owner.startup_observation(1).expect("queue background job");
    let runner = PiScanSequentialRunner::new(owner);
    let (started_tx, _started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (phase_tx, _phase_rx) = tokio::sync::mpsc::unbounded_channel();

    let receipt = runner
        .run_next_with_progress_policy(
            2,
            started_tx,
            phase_tx,
            Arc::new(PiScanUnattendedAuthorization::new(true)),
        )
        .await
        .expect("dynamic authorization start");

    assert!(receipt.is_some());
    let state = runner.state_snapshot().await.expect("state");
    assert!(state.runtime.queue.is_empty());
    assert_eq!(state.runtime.terminal.len(), 1);
}

#[tokio::test]
async fn observation_revocation_while_first_background_job_is_active_blocks_second() {
    assert_unattended_revocation_stops_second_start().await;
}

#[tokio::test]
async fn background_paid_revocation_while_first_background_job_is_active_blocks_second() {
    assert_unattended_revocation_stops_second_start().await;
}

/// Create one file whose modification time lies `age` in the past.
fn write_aged(path: &Path, age: Duration) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent directory");
    }
    let file = std::fs::File::create(path).expect("aged file");
    let modified = std::time::SystemTime::now()
        .checked_sub(age)
        .expect("representable past time");
    file.set_modified(modified).expect("set modification time");
}

/// Name of a temporary file in the shape atomic saves produce for `target`.
fn save_temporary_name(target: &str) -> String {
    format!(".{target}.4242.1764633600000000000.7.tmp")
}

/// What: Startup removes stale atomic-save temporaries and nothing else.
///
/// Inputs:
/// - Stale save temporaries beside the state files and in a result package directory, a
///   fresh save temporary, non-matching files, and a matching symlink.
///
/// Output:
/// - Only the stale, regular, exactly matching temporaries are deleted.
///
/// Details:
/// - Regression: a crash between temp creation and rename left a uniquely named temp that
///   no later save or startup ever removed, so they accumulated.
#[cfg(unix)]
#[test]
fn startup_removes_only_stale_save_temporaries() {
    let temp = tempfile::tempdir().expect("temp root");
    let root = temp.path();
    let stale = Duration::from_hours(1);
    let stale_state = root.join(save_temporary_name("orchestration-v1.json"));
    let stale_result = root
        .join("results-v1")
        .join("yay")
        .join(save_temporary_name("scan-1.json"));
    let fresh_consent = root.join(save_temporary_name("consent-v1.json"));
    let unrelated = root.join("notes.tmp");
    let near_miss = root.join(".orchestration-v1.json.pid.1.2.tmp");
    let foreign_legacy_shape = root.join(".tmp-notes-v1.json");
    write_aged(&stale_state, stale);
    write_aged(&stale_result, stale);
    write_aged(&fresh_consent, Duration::ZERO);
    write_aged(&unrelated, stale);
    write_aged(&near_miss, stale);
    write_aged(&foreign_legacy_shape, stale);
    let outside = tempfile::tempdir().expect("symlink target root");
    let link_target = outside.path().join("victim");
    write_aged(&link_target, stale);
    let link = root.join(save_temporary_name("baseline-v1.json"));
    std::os::unix::fs::symlink(&link_target, &link).expect("symlink");

    let _owner = PiScanOrchestrator::new(config(root, false), FakeAdapter::default())
        .expect("orchestrator opens");

    assert!(
        !stale_state.exists(),
        "stale state temporary must be removed"
    );
    assert!(
        !stale_result.exists(),
        "stale result temporary must be removed"
    );
    assert!(fresh_consent.exists(), "a save in progress must be kept");
    assert!(unrelated.exists());
    assert!(near_miss.exists());
    assert!(foreign_legacy_shape.exists());
    assert!(
        std::fs::symlink_metadata(&link).is_ok(),
        "a symlink must be left alone"
    );
    assert!(
        link_target.exists(),
        "a symlink target must never be touched"
    );
}

/// What: Startup removes stale fixed-name temporaries left by releases before unique names.
///
/// Inputs:
/// - Every fixed temporary name the old atomic saves used (`orchestration-v1.json.tmp`,
///   `.tmp-consent-v1.json`, `.tmp-baseline-v1.json`, `.tmp-<scan_id>.json` in a package
///   directory), each stale, plus a fresh copy, near-miss names, and a matching symlink.
///
/// Output:
/// - Only the stale regular files with exactly those names are deleted.
///
/// Details:
/// - Regression: the old names were never removed after a crash, because cleanup matched
///   only the unique-name format introduced later.
#[cfg(unix)]
#[test]
fn startup_removes_stale_legacy_fixed_name_temporaries() {
    let temp = tempfile::tempdir().expect("temp root");
    let root = temp.path();
    let stale = Duration::from_hours(1);
    let package_dir = root.join("results-v1").join("yay");
    let removed = [
        root.join("orchestration-v1.json.tmp"),
        root.join(".tmp-consent-v1.json"),
        root.join(".tmp-baseline-v1.json"),
        package_dir.join(".tmp-scan-1764633600-7.json"),
    ];
    for path in &removed {
        write_aged(path, stale);
    }
    let fresh_dir = root.join("results-v1").join("paru");
    let fresh = fresh_dir.join(".tmp-scan-1.json");
    write_aged(&fresh, Duration::ZERO);
    let kept = [
        root.join(".tmp-orchestration-v1.json"),
        root.join(".tmp-consent-v1.json.bak"),
        root.join(".tmp-"),
        root.join("baseline-v1.json.tmp"),
        root.join(".tmp-scan-1.json"),
        package_dir.join(".tmp-.json"),
        package_dir.join(".tmp-a..b.json"),
        package_dir.join(".tmp-bad name.json"),
        package_dir.join(".tmp-scan-1.json.tmp"),
        package_dir.join("orchestration-v1.json.tmp"),
    ];
    for path in &kept {
        write_aged(path, stale);
    }
    let link_dir = root.join("results-v1").join("pikaur");
    std::fs::create_dir_all(&link_dir).expect("package directory");
    let outside = tempfile::tempdir().expect("symlink target root");
    let link_target = outside.path().join("victim");
    write_aged(&link_target, stale);
    let link = link_dir.join(".tmp-scan-2.json");
    std::os::unix::fs::symlink(&link_target, &link).expect("symlink");

    let _owner = PiScanOrchestrator::new(config(root, false), FakeAdapter::default())
        .expect("orchestrator opens");

    for path in &removed {
        assert!(
            !path.exists(),
            "stale legacy temporary kept: {}",
            path.display()
        );
    }
    assert!(fresh.exists(), "a fresh legacy temporary must be kept");
    for path in &kept {
        assert!(path.exists(), "non-legacy name removed: {}", path.display());
    }
    assert!(
        std::fs::symlink_metadata(&link).is_ok(),
        "a symlink must be left alone"
    );
    assert!(
        link_target.exists(),
        "a symlink target must never be touched"
    );
}

/// What: Dry-run startup removes no fixed-name legacy temporary either.
///
/// Inputs:
/// - Stale copies of every legacy fixed temporary name and a dry-run configuration.
///
/// Output:
/// - Every file still exists after the orchestrator opens.
#[test]
fn dry_run_startup_removes_no_legacy_temporaries() {
    let temp = tempfile::tempdir().expect("temp root");
    let root = temp.path();
    let legacy = [
        root.join("orchestration-v1.json.tmp"),
        root.join(".tmp-consent-v1.json"),
        root.join(".tmp-baseline-v1.json"),
        root.join("results-v1").join("yay").join(".tmp-scan-1.json"),
    ];
    for path in &legacy {
        write_aged(path, Duration::from_hours(1));
    }

    let _owner = PiScanOrchestrator::new(config(root, true), FakeAdapter::default())
        .expect("dry-run orchestrator opens");

    for path in &legacy {
        assert!(path.exists(), "dry-run removed {}", path.display());
    }
}

/// What: Dry-run startup removes no temporary file.
///
/// Inputs:
/// - A stale matching save temporary and a dry-run configuration.
///
/// Output:
/// - The temporary still exists after the orchestrator opens.
#[test]
fn dry_run_startup_removes_no_temporaries() {
    let temp = tempfile::tempdir().expect("temp root");
    let stale_state = temp
        .path()
        .join(save_temporary_name("orchestration-v1.json"));
    write_aged(&stale_state, Duration::from_hours(1));

    let _owner = PiScanOrchestrator::new(config(temp.path(), true), FakeAdapter::default())
        .expect("dry-run orchestrator opens");

    assert!(stale_state.exists());
}
