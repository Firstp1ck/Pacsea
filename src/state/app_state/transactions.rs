//! `pacman.log` transaction window lifecycle on `AppState` (A.16).

use crate::install::TransactionStart;
use crate::logic::transaction_log::{
    OpenTransaction, TransactionRecord, TransactionWindow, pacman_log_path,
};
use crate::state::app_state::AppState;

impl AppState {
    /// What: Update the transaction window for an executor request that was just dispatched.
    ///
    /// Inputs:
    /// - `start`: What the request means for the window ([`TransactionStart`]).
    ///
    /// Output:
    /// - Opens, continues, or leaves no window; sets `current_run_transaction_id`.
    ///
    /// Details:
    /// - Called only from the single dispatch point, after the request was sent.
    /// - `Open` closes any stale window first, so a fresh update never merges into it.
    /// - `Continue` (the AUR leg of a system update) keeps the open window; without one it
    ///   behaves like a run with no window.
    /// - `None` closes a stale window and marks the run as window-less, so the summary of a
    ///   restart-services run or scan never shows the previous package run's record.
    pub fn begin_transaction_window(&mut self, start: TransactionStart) {
        match start {
            TransactionStart::Continue => {
                self.current_run_transaction_id = self.active_transaction.as_ref().map(|t| t.id);
            }
            TransactionStart::None => {
                self.close_transaction_window();
                self.current_run_transaction_id = None;
            }
            TransactionStart::Open { kind, requested } => {
                self.close_transaction_window();
                let id = self.next_transaction_id;
                self.next_transaction_id = self.next_transaction_id.wrapping_add(1);
                let window = pacman_log_path().and_then(|p| TransactionWindow::capture(&p));
                let service_decisions = self
                    .pending_service_plan
                    .iter()
                    .map(|s| (s.unit_name.clone(), s.restart_decision))
                    .collect();
                tracing::debug!(
                    id,
                    ?kind,
                    has_window = window.is_some(),
                    "Opened transaction window"
                );
                self.active_transaction = Some(OpenTransaction {
                    id,
                    window,
                    kind,
                    requested,
                    service_decisions,
                });
                self.current_run_transaction_id = Some(id);
            }
        }
    }

    /// What: Close the open transaction window into `last_transaction`.
    ///
    /// Inputs: None (uses `last_operation_success` as the run result).
    ///
    /// Output:
    /// - Replaces `last_transaction` when a window was open; otherwise no change.
    ///
    /// Details:
    /// - Reads the log slice once. Called when no follow-up leg was queued: on `Finished` or
    ///   `Error` with no AUR leg pending, when the AUR leg is dropped or declined, at the
    ///   hand-off to the summary, and before a new dispatch.
    pub fn close_transaction_window(&mut self) {
        if let Some(open) = self.active_transaction.take() {
            let record = open.close(self.last_operation_success);
            tracing::debug!(
                id = record.id,
                delta_available = record.delta.is_ok(),
                "Closed transaction window"
            );
            self.last_transaction = Some(record);
        }
    }

    /// What: Record of the run shown in the current progress window, if it has one.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `last_transaction` when its id matches the most recently dispatched run.
    ///
    /// Details:
    /// - Prevents an older record from being attributed to a window-less run.
    #[must_use]
    pub fn current_run_transaction(&self) -> Option<&TransactionRecord> {
        let id = self.current_run_transaction_id?;
        self.last_transaction.as_ref().filter(|r| r.id == id)
    }
}
