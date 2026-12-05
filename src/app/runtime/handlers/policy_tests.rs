//! Verify actual runtime result boundaries instead of reproducing their cache updates.

use crate::state::modal::{
    DependencyInfo, DependencyResolutionResult, DependencySource, DependencyStatus,
    PackageFileInfo, PreflightAction, PreflightTab, ServiceImpact, ServiceRestartDecision,
};
use crate::state::{AppState, PackageItem, Source};
use tokio::sync::mpsc;

/// A selected package used by each result stage.
fn package() -> PackageItem {
    PackageItem {
        name: "target".into(),
        version: "1.0".into(),
        description: String::new(),
        source: Source::Aur,
        popularity: None,
        out_of_date: None,
        orphaned: false,
    }
}

/// One dependency whose relationship matches the selected package.
fn dependency() -> DependencyInfo {
    DependencyInfo {
        name: "dependent".into(),
        version: "2.0".into(),
        status: DependencyStatus::Installed {
            version: "2.0".into(),
        },
        source: DependencySource::Official {
            repo: "extra".into(),
        },
        required_by: vec!["target".into()],
        depends_on: vec!["target".into()],
        is_core: false,
        is_system: false,
    }
}

/// Nondefault file metadata, independent of the machine's package database.
fn files() -> PackageFileInfo {
    PackageFileInfo {
        name: "target".into(),
        files: Vec::new(),
        total_count: 7,
        new_count: 3,
        changed_count: 4,
        removed_count: 0,
        config_count: 2,
        pacnew_candidates: 1,
        pacsave_candidates: 0,
    }
}

/// One restart decision that must survive asynchronous result delivery.
fn service() -> ServiceImpact {
    ServiceImpact {
        unit_name: "fixture.service".into(),
        providers: vec!["target".into()],
        is_active: true,
        needs_restart: true,
        recommended_decision: ServiceRestartDecision::Restart,
        restart_decision: ServiceRestartDecision::Restart,
    }
}

/// An open preflight with every result stage in flight.
fn app(action: PreflightAction) -> AppState {
    AppState {
        modal: crate::state::modal::preflight_modal_for_tests(
            vec![package()],
            action,
            PreflightTab::Deps,
        ),
        deps_requests_in_flight: 1,
        deps_resolving: true,
        preflight_deps_resolving: true,
        files_resolving: true,
        preflight_files_resolving: true,
        services_resolving: true,
        preflight_services_resolving: true,
        ..Default::default()
    }
}

/// What: Deliver independent result stages in every order through their production handlers.
/// Inputs: All six dependency/file/service delivery orders.
/// Output: All three distinct payloads reach the modal and their caches.
/// Details: No copied result-processing algorithm or external command participates.
#[test]
fn result_delivery_order_preserves_each_stage() {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut app = app(PreflightAction::Install);
        let (tx, _rx) = mpsc::unbounded_channel();
        let result = DependencyResolutionResult {
            action: PreflightAction::Install,
            targets: vec!["target".into()],
            dependencies: vec![dependency()],
            error: None,
        };
        for stage in order {
            match stage {
                0 => super::handle_dependency_result(&mut app, &result, &tx),
                1 => super::handle_file_result(&mut app, &[files()], &tx),
                2 => super::handle_service_result(&mut app, &[service()], &tx),
                _ => unreachable!(),
            }
        }
        let crate::state::Modal::Preflight {
            dependency_info,
            file_info,
            service_info,
            services_loaded,
            ..
        } = &app.modal
        else {
            panic!("preflight missing");
        };
        assert_eq!(dependency_info[0].name, "dependent");
        assert_eq!(file_info[0].total_count, 7);
        assert_eq!(service_info[0].unit_name, "fixture.service");
        assert!(*services_loaded);
        assert_eq!(app.install_list_deps[0].name, "dependent");
        assert_eq!(app.install_list_files[0].total_count, 7);
        assert_eq!(app.install_list_services[0].unit_name, "fixture.service");
        assert!(app.deps_cache_dirty && app.files_cache_dirty && app.services_cache_dirty);
        assert!(!app.deps_resolving && !app.files_resolving && !app.services_resolving);
    }
}

/// What: Ignore late results from every stage after cancellation.
/// Inputs: Nonempty dependency, file and service results with cancellation already set.
/// Output: Caches and modal remain empty and resolving flags clear.
/// Details: Calls the same handlers as the runtime event loop.
#[test]
fn cancellation_rejects_late_results_from_each_stage() {
    let mut app = app(PreflightAction::Install);
    app.preflight_cancelled
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let (tx, _rx) = mpsc::unbounded_channel();
    super::handle_dependency_result(
        &mut app,
        &DependencyResolutionResult {
            action: PreflightAction::Install,
            targets: vec!["target".into()],
            dependencies: vec![dependency()],
            error: None,
        },
        &tx,
    );
    super::handle_file_result(&mut app, &[files()], &tx);
    super::handle_service_result(&mut app, &[service()], &tx);
    let crate::state::Modal::Preflight {
        dependency_info,
        file_info,
        service_info,
        ..
    } = &app.modal
    else {
        panic!("preflight missing");
    };
    assert!(dependency_info.is_empty() && file_info.is_empty() && service_info.is_empty());
    assert!(
        app.install_list_deps.is_empty()
            && app.install_list_files.is_empty()
            && app.install_list_services.is_empty()
    );
    assert!(!app.deps_cache_dirty && !app.files_cache_dirty && !app.services_cache_dirty);
    assert!(
        !app.preflight_deps_resolving
            && !app.preflight_files_resolving
            && !app.preflight_services_resolving
    );
}

/// What: Deliver reverse dependencies to an actual removal modal.
/// Inputs: A matching removal request and one dependent package.
/// Output: The dependent's version and relationship survive the production handler and rendering.
/// Details: Replaces a legacy integration fixture that assigned the expected modal rows itself.
#[test]
fn removal_result_reaches_dependency_view() {
    let mut app = app(PreflightAction::Remove);
    let (tx, _rx) = mpsc::unbounded_channel();
    super::handle_dependency_result(
        &mut app,
        &DependencyResolutionResult {
            action: PreflightAction::Remove,
            targets: vec!["target".into()],
            dependencies: vec![dependency()],
            error: None,
        },
        &tx,
    );
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).expect("terminal");
    terminal
        .draw(|frame| crate::ui::ui(frame, &mut app))
        .expect("render removal");
    let crate::state::Modal::Preflight {
        action,
        dependency_info,
        ..
    } = &app.modal
    else {
        panic!("preflight missing");
    };
    assert_eq!(*action, PreflightAction::Remove);
    assert_eq!(dependency_info.len(), 1);
    assert_eq!(dependency_info[0].name, "dependent");
    assert_eq!(dependency_info[0].version, "2.0");
    assert_eq!(dependency_info[0].depends_on, ["target"]);
    assert_eq!(dependency_info[0].required_by, ["target"]);
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(text.contains("dependent"));
}

/// Empty service results complete analysis, unlike an unresolved empty cache.
#[test]
fn empty_service_result_completes_stage() {
    let mut app = app(PreflightAction::Install);
    let (tx, _rx) = mpsc::unbounded_channel();
    super::handle_service_result(&mut app, &[], &tx);
    let crate::state::Modal::Preflight {
        service_info,
        services_loaded,
        ..
    } = &app.modal
    else {
        panic!("preflight missing");
    };
    assert!(service_info.is_empty());
    assert!(*services_loaded);
    assert!(!app.services_resolving && !app.preflight_services_resolving);
    assert!(app.services_cache_dirty);
}
