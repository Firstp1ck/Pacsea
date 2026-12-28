//! Lifecycle tests for the `pacman.log` transaction window (A.16 shared foundation).

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use super::event_loop::handle_executor_output;
use super::tick_handler::{
    dispatch_pending_executor_request, maybe_queue_aur_after_system_update_success,
    send_pending_executor_request,
};
use crate::install::{ExecutorOutput, ExecutorRequest};
use crate::logic::transaction_log::{PackageChange, set_test_log_path};
use crate::state::{AppState, Modal, PreflightAction, PreflightTab};

/// What: Temp `pacman.log` wired into `pacman_log_path` for this thread.
///
/// Inputs: None.
///
/// Output:
/// - Guard that owns the temp dir and resets the override on drop.
///
/// Details:
/// - Tests never read the host's log.
struct TestLog {
    /// Temp directory holding the log.
    dir: tempfile::TempDir,
}

impl TestLog {
    /// What: Create the log with one pre-existing line and point the override at it.
    ///
    /// Inputs: None.
    ///
    /// Output: The guard.
    ///
    /// Details: The old line must never appear in a delta.
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pacman.log");
        std::fs::write(&path, "[t] [ALPM] installed before (1-1)\n").expect("write");
        set_test_log_path(Some(path));
        Self { dir }
    }

    /// What: Append lines as pacman would.
    ///
    /// Inputs: `text` to append.
    ///
    /// Output: None.
    ///
    /// Details: Opens in append mode, like libalpm.
    fn append(&self, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(self.dir.path().join("pacman.log"))
            .expect("open");
        f.write_all(text.as_bytes()).expect("append");
    }
}

impl Drop for TestLog {
    fn drop(&mut self) {
        set_test_log_path(None);
    }
}

/// What: A system-update progress window (no items) with the given result.
///
/// Inputs: `success`.
///
/// Output: `Modal::PreflightExec`.
///
/// Details: System updates run with empty items.
fn update_exec_modal() -> Modal {
    Modal::PreflightExec {
        verbose: false,
        log_lines: Vec::new(),
        abortable: false,
        items: Vec::new(),
        action: PreflightAction::Install,
        tab: PreflightTab::Summary,
        success: None,
        header_chips: crate::state::modal::PreflightHeaderChips::default(),
    }
}

/// What: A real (non-dry-run) system update request.
///
/// Inputs: `continues_window`.
///
/// Output: `ExecutorRequest::Update`.
///
/// Details: Only the marker differs between the legs.
fn update_request(command: &str, continues_window: bool) -> ExecutorRequest {
    ExecutorRequest::Update {
        commands: vec![command.to_string()],
        password: None,
        dry_run: false,
        continues_window,
        mirror_defaults: None,
    }
}

/// What: Dispatch the queued request and drop it from the fake executor channel.
///
/// Inputs: `app`.
///
/// Output: None.
///
/// Details: Mirrors the tick's single dispatch point.
fn dispatch(app: &mut AppState) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    send_pending_executor_request(app, &tx);
    assert!(rx.try_recv().is_ok(), "request was not sent");
}

/// What: Successful `Finished` output.
///
/// Inputs: `success`.
///
/// Output: `ExecutorOutput::Finished`.
///
/// Details: Exit code follows `success`.
fn finished(success: bool) -> ExecutorOutput {
    ExecutorOutput::Finished {
        success,
        exit_code: Some(i32::from(!success)),
        failed_command: None,
    }
}

/// What: Names in the last record's delta.
///
/// Inputs: `app`.
///
/// Output: Package names of the net changes.
///
/// Details: Panics when there is no record or no delta.
fn recorded_names(app: &AppState) -> Vec<String> {
    let record = app.last_transaction.as_ref().expect("record");
    let delta = record.delta.as_ref().expect("delta");
    delta
        .changes
        .iter()
        .map(|c: &PackageChange| c.name.clone())
        .collect()
}

/// What: Deliver one key press through the real event dispatcher.
///
/// Inputs: `app`, `code`.
///
/// Output: None.
///
/// Details: Throwaway channels; only modal and window state are inspected.
pub(super) fn press_key(app: &mut AppState, code: KeyCode) {
    let (query_tx, _query_rx) = mpsc::unbounded_channel();
    let (details_tx, _details_rx) = mpsc::unbounded_channel();
    let (preview_tx, _preview_rx) = mpsc::unbounded_channel();
    let (add_tx, _add_rx) = mpsc::unbounded_channel();
    let (pkgb_tx, _pkgb_rx) = mpsc::unbounded_channel();
    let (comments_tx, _comments_rx) = mpsc::unbounded_channel();
    let (pkgb_check_tx, _pkgb_check_rx) = mpsc::unbounded_channel();
    let _ = crate::events::handle_event(
        &crossterm::event::Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        app,
        &query_tx,
        &details_tx,
        &preview_tx,
        &add_tx,
        &pkgb_tx,
        &comments_tx,
        &pkgb_check_tx,
    );
}

#[test]
/// What: Official leg then AUR leg produce one record with both legs' changes.
///
/// Inputs: Update with a stored password and a pending AUR command; both legs succeed.
///
/// Output: One record (one id) holding the official and the AUR package.
///
/// Details: The AUR request carries `continues_window: true`, so no recapture happens.
fn official_then_aur_leg_is_one_record() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_aur_update_command: Some("paru -Sua".to_string()),
        pending_executor_password: Some("pw".to_string().into()),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    let id = app.active_transaction.as_ref().expect("window").id;
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    assert!(
        app.active_transaction.is_some(),
        "window closed before AUR leg"
    );
    maybe_queue_aur_after_system_update_success(&mut app);
    assert!(matches!(
        app.pending_executor_request,
        Some(ExecutorRequest::Update {
            continues_window: true,
            ..
        })
    ));
    dispatch(&mut app);
    assert_eq!(app.active_transaction.as_ref().map(|t| t.id), Some(id));
    log.append("[t] [ALPM] upgraded aurpkg (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    assert!(app.active_transaction.is_none());
    assert_eq!(app.last_transaction.as_ref().map(|r| r.id), Some(id));
    assert_eq!(recorded_names(&app), vec!["linux", "aurpkg"]);
}

#[test]
/// What: An update that ran without a stored password drops the AUR leg and closes.
///
/// Inputs: Official leg succeeds with `pending_executor_password: None`.
///
/// Output: No queued request, window closed into a record with the official changes.
///
/// Details: Passwordless sudo / interactive handoff path (`tick_handler` AUR drop).
fn no_password_update_closes_when_aur_leg_dropped() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_aur_update_command: Some("paru -Sua".to_string()),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    maybe_queue_aur_after_system_update_success(&mut app);
    assert!(app.pending_executor_request.is_none());
    assert!(app.active_transaction.is_none());
    assert_eq!(recorded_names(&app), vec!["linux"]);
}

#[test]
/// What: Declining `ConfirmAurUpdate` closes the window.
///
/// Inputs: Official leg fails with an AUR leg pending; user presses `n`.
///
/// Output: No open window; the record is the failed official leg.
///
/// Details: Before the fix nothing would close it until the next dispatch.
fn declined_confirm_aur_update_closes_window() {
    let _log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_aur_update_command: Some("paru -Sua".to_string()),
        pending_executor_password: Some("pw".to_string().into()),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    handle_executor_output(&mut app, finished(false));
    assert!(matches!(app.modal, Modal::ConfirmAurUpdate { .. }));
    assert!(app.active_transaction.is_some());
    press_key(&mut app, KeyCode::Char('n'));
    assert!(app.active_transaction.is_none());
    let record = app.last_transaction.as_ref().expect("record");
    assert_eq!(record.success, Some(false));
}

#[test]
/// What: A fresh update after an unclosed window opens a new one instead of merging.
///
/// Inputs: Window left open (AUR leg pending), then a new non-continuing update.
///
/// Output: The old window becomes the record; the new window has a new id and offset.
///
/// Details: Only `continues_window: true` suppresses recapture.
fn fresh_update_does_not_merge_into_unclosed_window() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_aur_update_command: Some("paru -Sua".to_string()),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    let first = app.active_transaction.as_ref().expect("window").id;
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    app.executor_running = false;
    app.modal = update_exec_modal();
    app.pending_executor_request = Some(update_request("sudo pacman -Syu", false));
    dispatch(&mut app);
    let second = app.active_transaction.as_ref().expect("window");
    assert_ne!(second.id, first);
    assert_eq!(app.last_transaction.as_ref().map(|r| r.id), Some(first));
    assert_eq!(recorded_names(&app), vec!["linux"]);
    let start = second.window.as_ref().expect("log window").start_offset;
    assert!(start > 0);
    log.append("[t] [ALPM] upgraded mesa (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    app.pending_aur_update_command = None;
    app.close_transaction_window();
    assert_eq!(recorded_names(&app), vec!["mesa"]);
}

#[test]
/// What: Window-less runs leave the last package record alone.
///
/// Inputs: A closed record, then a dry-run install and restart-services runs (dry and real).
///
/// Output: `last_transaction` unchanged; `current_run_transaction` is `None`.
///
/// Details: Otherwise pressing a follow-up action would act on nothing.
fn window_less_runs_keep_last_transaction() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    let id = app.last_transaction.as_ref().expect("record").id;
    assert_eq!(app.current_run_transaction().map(|r| r.id), Some(id));
    app.modal = update_exec_modal();
    app.pending_executor_request = Some(ExecutorRequest::Install {
        items: Vec::new(),
        password: None,
        dry_run: true,
        refresh_sync_db: false,
    });
    dispatch(&mut app);
    handle_executor_output(&mut app, finished(true));
    assert_eq!(app.last_transaction.as_ref().map(|r| r.id), Some(id));
    assert!(app.current_run_transaction().is_none());
    for dry_run in [true, false] {
        app.modal = update_exec_modal();
        app.pending_executor_request = Some(ExecutorRequest::RestartServices {
            units: vec!["nginx.service".to_string()],
            password: None,
            dry_run,
        });
        dispatch(&mut app);
        handle_executor_output(&mut app, finished(true));
        assert_eq!(app.last_transaction.as_ref().map(|r| r.id), Some(id));
        assert!(app.current_run_transaction().is_none());
    }
}

#[test]
/// What: Log lines written as soon as the request is sent belong to the run.
///
/// Inputs:
/// - A real update; the injected send step appends an `[ALPM] upgraded` line before it
///   returns, as a fast executor would.
///
/// Output:
/// - The closed record contains that package.
///
/// Details:
/// - Regression: the window used to be captured after the send, so the worker could
///   write early lines before the start offset and the delta silently missed them.
fn window_captured_before_request_is_sent() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch_pending_executor_request(&mut app, |_request| {
        log.append("[t] [ALPM] upgraded early (1-1 -> 2-1)\n");
        Ok(())
    });
    handle_executor_output(&mut app, finished(true));
    assert_eq!(recorded_names(&app), vec!["early"]);
}

#[test]
/// What: A failed send leaves no window open and keeps the previous record.
///
/// Inputs:
/// - A closed record from an earlier run, then a real update whose send fails.
///
/// Output:
/// - No open window, the executor is idle, and `last_transaction` is unchanged.
///
/// Details:
/// - The window is captured before the send, so a failure must discard it again.
fn failed_send_discards_window() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    let id = app.last_transaction.as_ref().expect("record").id;
    app.modal = update_exec_modal();
    app.pending_executor_request = Some(update_request("sudo pacman -Syu", false));
    dispatch_pending_executor_request(&mut app, |_request| Err("closed".to_string()));
    assert!(app.active_transaction.is_none());
    assert!(!app.executor_running);
    assert_eq!(app.last_transaction.as_ref().map(|r| r.id), Some(id));
    assert_eq!(recorded_names(&app), vec!["linux"]);
}

/// What: Package names in the queued post-summary request's delta.
///
/// Inputs: `app`.
///
/// Output: Net-change names, or `None` when no summary is queued or it has no delta.
///
/// Details: Reads `pending_post_summary_items`.
fn queued_summary_names(app: &AppState) -> Option<Vec<String>> {
    let request = app.pending_post_summary_items.as_ref()?;
    let delta = request.delta.as_ref()?;
    Some(delta.changes.iter().map(|c| c.name.clone()).collect())
}

#[test]
/// What: Enter while the run is still going neither closes the window nor queues a summary.
///
/// Inputs:
/// - A running update (window open); Enter; more log lines; `Finished`; Enter again.
///
/// Output:
/// - The first Enter is ignored (window open, modal kept, a toast explains why); the
///   summary queued by the second Enter contains the changes from the whole run.
///
/// Details:
/// - Regression: Enter closed the window mid-run, so later changes were missing from the
///   record and the summary was built from a partial delta.
fn enter_while_running_keeps_window_open() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    press_key(&mut app, KeyCode::Enter);
    assert!(app.active_transaction.is_some(), "window closed mid-run");
    assert!(
        app.pending_post_summary_items.is_none(),
        "summary queued mid-run"
    );
    assert!(matches!(app.modal, Modal::PreflightExec { .. }));
    assert!(app.toast_message.is_some());
    log.append("[t] [ALPM] upgraded mesa (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    press_key(&mut app, KeyCode::Enter);
    assert_eq!(
        queued_summary_names(&app),
        Some(vec!["linux".to_string(), "mesa".to_string()])
    );
}

#[test]
/// What: Enter between the official and the AUR leg does not end the run.
///
/// Inputs:
/// - Official leg finished successfully with the AUR leg still pending; Enter.
///
/// Output:
/// - The window stays open and no summary is queued.
///
/// Details:
/// - The AUR leg is queued on the next tick; closing here would split the record.
fn enter_before_aur_leg_keeps_window_open() {
    let log = TestLog::new();
    let mut app = AppState {
        modal: update_exec_modal(),
        pending_aur_update_command: Some("paru -Sua".to_string()),
        pending_executor_password: Some("pw".to_string().into()),
        pending_executor_request: Some(update_request("sudo pacman -Syu", false)),
        ..AppState::default()
    };
    dispatch(&mut app);
    log.append("[t] [ALPM] upgraded linux (1-1 -> 2-1)\n");
    handle_executor_output(&mut app, finished(true));
    press_key(&mut app, KeyCode::Enter);
    assert!(
        app.active_transaction.is_some(),
        "window closed before AUR leg"
    );
    assert!(app.pending_post_summary_items.is_none());
}
