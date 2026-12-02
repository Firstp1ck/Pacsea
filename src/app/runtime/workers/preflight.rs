use tokio::sync::mpsc;

use crate::state::PackageItem;

/// What: Spawn background worker for dependency resolution.
///
/// Inputs:
/// - `deps_req_rx`: Channel receiver for dependency resolution requests (with action)
/// - `deps_res_tx`: Channel sender for dependency resolution responses
///
/// Details:
/// - Runs blocking dependency resolution in a thread pool
/// - For Install action: calls `resolve_dependencies` for forward dependencies
/// - For Remove action: calls `resolve_reverse_dependencies` for reverse dependencies
/// - Always sends a result, even if the task panics, to ensure flags are reset
/// - Every result, including the panic fallback, carries the request action and target names
pub fn spawn_dependency_worker(
    mut deps_req_rx: mpsc::UnboundedReceiver<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    deps_res_tx: mpsc::UnboundedSender<crate::state::modal::DependencyResolutionResult>,
) {
    let deps_res_tx_bg = deps_res_tx;
    tokio::spawn(async move {
        tracing::info!("[Runtime] Dependency worker started, waiting for requests...");
        while let Some((items, action)) = deps_req_rx.recv().await {
            tracing::info!(
                "[Runtime] Dependency worker received request: {} items, action={:?}",
                items.len(),
                action
            );
            // Run blocking dependency resolution in a thread pool
            let panic_fallback =
                crate::state::modal::DependencyResolutionResult::empty(action, &items);
            let items_clone = items;
            let res_tx = deps_res_tx_bg.clone();
            let res_tx_error = deps_res_tx_bg.clone(); // Clone for error handling
            let handle = tokio::task::spawn_blocking(move || {
                let result = match action {
                    crate::state::modal::PreflightAction::Install => {
                        tracing::info!(
                            "[Runtime] Resolving forward dependencies for {} packages",
                            items_clone.len()
                        );
                        crate::state::modal::DependencyResolutionResult {
                            dependencies: crate::logic::deps::resolve_dependencies(&items_clone),
                            ..crate::state::modal::DependencyResolutionResult::empty(
                                action,
                                &items_clone,
                            )
                        }
                    }
                    crate::state::modal::PreflightAction::Remove => {
                        tracing::info!(
                            "[Runtime] Resolving reverse dependencies for {} packages",
                            items_clone.len()
                        );
                        let report = crate::logic::deps::resolve_reverse_dependencies(&items_clone);
                        tracing::info!(
                            "[Runtime] Reverse dependency resolution completed: {} deps found, failed={}",
                            report.dependencies.len(),
                            report.error.is_some()
                        );
                        crate::state::modal::DependencyResolutionResult {
                            dependencies: report.dependencies,
                            error: report.error,
                            ..crate::state::modal::DependencyResolutionResult::empty(
                                action,
                                &items_clone,
                            )
                        }
                    }
                    crate::state::modal::PreflightAction::Downgrade
                    | crate::state::modal::PreflightAction::RestartServices => {
                        // For downgrade, we don't need to resolve dependencies
                        // Downgrade is similar to remove in that we might want to check reverse deps
                        // but for now, return empty since downgrade tool handles its own logic
                        tracing::info!(
                            "[Runtime] Downgrade action: skipping dependency resolution"
                        );
                        crate::state::modal::DependencyResolutionResult::empty(action, &items_clone)
                    }
                };
                tracing::info!(
                    "[Runtime] Dependency resolution done, sending {} deps to result channel",
                    result.dependencies.len()
                );
                let send_result = res_tx.send(result);
                tracing::info!(
                    "[Runtime] deps_res_tx.send result: {:?}",
                    send_result.is_ok()
                );
            });
            // CRITICAL: Always await and send a result, even if task panics
            // This ensures deps_resolving flag is always reset
            tokio::spawn(async move {
                match handle.await {
                    Ok(()) => {
                        // Task completed successfully, result already sent
                        tracing::debug!("[Runtime] Dependency resolution task completed");
                    }
                    Err(e) => {
                        // Task panicked - send empty result to reset flag
                        tracing::error!("[Runtime] Dependency resolution task panicked: {:?}", e);
                        let _ = res_tx_error.send(panic_fallback);
                    }
                }
            });
        }
        tracing::debug!("[Runtime] Dependency resolution worker exiting (channel closed)");
    });
}

/// What: Spawn background worker for file resolution.
///
/// Inputs:
/// - `files_req_rx`: Channel receiver for file resolution requests (with action)
/// - `files_res_tx`: Channel sender for file resolution responses
pub fn spawn_file_worker(
    mut files_req_rx: mpsc::UnboundedReceiver<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    files_res_tx: mpsc::UnboundedSender<Vec<crate::state::modal::PackageFileInfo>>,
) {
    let files_res_tx_bg = files_res_tx;
    tokio::spawn(async move {
        while let Some((items, action)) = files_req_rx.recv().await {
            tracing::info!(
                "[Runtime] File worker received request: {} items, action={:?}",
                items.len(),
                action
            );
            // Run blocking file resolution in a thread pool
            let items_clone = items;
            let action_clone = action;
            let res_tx = files_res_tx_bg.clone();
            tokio::task::spawn_blocking(move || {
                let files = crate::logic::files::resolve_file_changes(&items_clone, action_clone);
                tracing::debug!(
                    "[Background] Sending file result: {} entries for packages: {:?}",
                    files.len(),
                    files.iter().map(|f| &f.name).collect::<Vec<_>>()
                );
                for file_info in &files {
                    tracing::debug!(
                        "[Background] Package '{}' - total={}, new={}, changed={}, removed={}, config={}",
                        file_info.name,
                        file_info.total_count,
                        file_info.new_count,
                        file_info.changed_count,
                        file_info.removed_count,
                        file_info.config_count
                    );
                }
                if let Err(e) = res_tx.send(files) {
                    // Channel closed is expected during shutdown, log at debug level
                    tracing::debug!(
                        "[Background] Failed to send file result (channel closed): {}",
                        e
                    );
                } else {
                    tracing::debug!("[Background] Successfully sent file result");
                }
            });
        }
    });
}

/// What: Spawn background worker for service impact resolution.
///
/// Inputs:
/// - `services_req_rx`: Channel receiver for service resolution requests (with action)
/// - `services_res_tx`: Channel sender for service resolution responses
pub fn spawn_service_worker(
    mut services_req_rx: mpsc::UnboundedReceiver<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    services_res_tx: mpsc::UnboundedSender<Vec<crate::state::modal::ServiceImpact>>,
) {
    let services_res_tx_bg = services_res_tx;
    tokio::spawn(async move {
        while let Some((items, action)) = services_req_rx.recv().await {
            tracing::info!(
                "[Runtime] Service worker received request: {} items, action={:?}",
                items.len(),
                action
            );
            // Run blocking service resolution in a thread pool
            let items_clone = items;
            let action_clone = action;
            let res_tx = services_res_tx_bg.clone();
            tokio::task::spawn_blocking(move || {
                let services =
                    crate::logic::services::resolve_service_impacts(&items_clone, action_clone);
                tracing::debug!(
                    "[Background] Sending service result: {} entries",
                    services.len()
                );
                if let Err(e) = res_tx.send(services) {
                    // Channel closed is expected during shutdown, log at debug level
                    tracing::debug!(
                        "[Background] Failed to send service result (channel closed): {}",
                        e
                    );
                } else {
                    tracing::debug!("[Background] Successfully sent service result");
                }
            });
        }
    });
}

/// What: Spawn background worker for sandbox resolution.
///
/// Inputs:
/// - `sandbox_req_rx`: Channel receiver for sandbox resolution requests
/// - `sandbox_res_tx`: Channel sender for sandbox resolution responses
/// - `toolkit`: Shared configured arch-toolkit clients
///
/// Details:
/// - Uses async version for parallel HTTP fetches
pub fn spawn_sandbox_worker(
    mut sandbox_req_rx: mpsc::UnboundedReceiver<Vec<PackageItem>>,
    sandbox_res_tx: mpsc::UnboundedSender<Vec<crate::logic::sandbox::SandboxInfo>>,
    toolkit: crate::integrations::arch_toolkit::ToolkitContext,
) {
    let sandbox_res_tx_bg = sandbox_res_tx;
    tokio::spawn(async move {
        while let Some(items) = sandbox_req_rx.recv().await {
            // Use async version for parallel HTTP fetches
            let items_clone = items;
            let res_tx = sandbox_res_tx_bg.clone();
            let toolkit = toolkit.clone();
            tokio::spawn(async move {
                let sandbox_info = crate::logic::sandbox::resolve_sandbox_info_with_context(
                    &toolkit,
                    &items_clone,
                )
                .await;
                tracing::debug!(
                    "[Background] Sending sandbox result: {} entries for packages: {:?}",
                    sandbox_info.len(),
                    sandbox_info
                        .iter()
                        .map(|s| &s.package_name)
                        .collect::<Vec<_>>()
                );
                if let Err(e) = res_tx.send(sandbox_info) {
                    // Channel closed is expected during shutdown, log at debug level
                    tracing::debug!(
                        "[Background] Failed to send sandbox result (channel closed): {}",
                        e
                    );
                } else {
                    tracing::debug!("[Background] Successfully sent sandbox result");
                }
            });
        }
    });
}

/// What: Spawn background worker for preflight summary computation.
///
/// Inputs:
/// - `summary_req_rx`: Channel receiver for summary computation requests
/// - `summary_res_tx`: Channel sender for summary computation responses
///
/// Details:
/// - Runs blocking summary computation in a thread pool
/// - Always sends a result, even if the task panics, to avoid breaking the UI
pub fn spawn_summary_worker(
    mut summary_req_rx: mpsc::UnboundedReceiver<(
        Vec<PackageItem>,
        crate::state::modal::PreflightAction,
    )>,
    summary_res_tx: mpsc::UnboundedSender<crate::logic::preflight::PreflightSummaryOutcome>,
) {
    let summary_res_tx_bg = summary_res_tx;
    tokio::spawn(async move {
        while let Some((items, action)) = summary_req_rx.recv().await {
            // Run blocking summary computation in a thread pool
            let fallback_targets: Vec<String> =
                items.iter().map(|item| item.name.clone()).collect();
            let items_clone = items;
            let res_tx = summary_res_tx_bg.clone();
            let res_tx_error = summary_res_tx_bg.clone();
            let handle = tokio::task::spawn_blocking(move || {
                let summary =
                    crate::logic::preflight::compute_preflight_summary(&items_clone, action);
                let _ = res_tx.send(summary);
            });
            // CRITICAL: Always await and send a result, even if task panics
            tokio::spawn(async move {
                match handle.await {
                    Ok(()) => {
                        // Task completed successfully, result already sent
                        tracing::debug!("[Runtime] Preflight summary computation task completed");
                    }
                    Err(e) => {
                        // Task panicked - send minimal result to reset flag
                        tracing::error!(
                            "[Runtime] Preflight summary computation task panicked: {:?}",
                            e
                        );
                        // Create a minimal summary to avoid breaking the UI
                        let minimal_summary = crate::logic::preflight::PreflightSummaryOutcome {
                            summary: crate::state::modal::PreflightSummaryData {
                                packages: Vec::new(),
                                package_count: 0,
                                aur_count: 0,
                                download_bytes: 0,
                                install_delta_bytes: 0,
                                risk_score: 0,
                                risk_level: crate::state::modal::RiskLevel::Low,
                                risk_reasons: Vec::new(),
                                major_bump_packages: Vec::new(),
                                core_system_updates: Vec::new(),
                                pacnew_candidates: 0,
                                pacsave_candidates: 0,
                                config_warning_packages: Vec::new(),
                                service_restart_units: Vec::new(),
                                summary_warnings: vec!["Summary computation failed".to_string()],
                                summary_notes: Vec::new(),
                            },
                            header: crate::state::modal::PreflightHeaderChips {
                                package_count: 0,
                                download_bytes: 0,
                                install_delta_bytes: 0,
                                aur_count: 0,
                                risk_score: 0,
                                risk_level: crate::state::modal::RiskLevel::Low,
                            },
                            reverse_deps_report: None,
                            targets: fallback_targets,
                            action,
                        };
                        let _ = res_tx_error.send(minimal_summary);
                    }
                }
            });
        }
        tracing::debug!("[Runtime] Preflight summary computation worker exiting (channel closed)");
    });
}
