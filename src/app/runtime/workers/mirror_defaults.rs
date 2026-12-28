//! Saves the mirror selection as defaults once a system update's mirror refresh succeeded.
//!
//! The update chain runs as one shell process, so its final exit status cannot tell whether
//! the first command (the mirror refresh) succeeded when a later command failed. The shell
//! instead creates a marker file in a private directory right after the refresh exits 0
//! (see [`crate::install::build_update_command_with_checkpoint`]). Success is read from that
//! file's existence, never from the command's output text.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::mpsc;

use crate::install::ExecutorOutput;

/// File the shell creates once the mirror refresh exited 0.
const MARKER_NAME: &str = "mirror-refresh-ok";
/// Attempts at finding an unused checkpoint directory name before giving up.
const CREATE_ATTEMPTS: u32 = 8;
/// Per-process sequence that keeps checkpoint directory names unique.
static CHECKPOINT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Advice appended when the selection could not be saved.
const MANUAL_SAVE_HINT: &str =
    "To keep this selection, set selected_countries and mirror_count in settings.conf.";

/// What: Private directory that holds the mirror refresh success marker for one update run.
///
/// Inputs:
/// - Created by [`MirrorRefreshCheckpoint::create`] before the update starts.
///
/// Output:
/// - [`Self::marker`] for the command builder; [`Self::first_command_succeeded`] afterwards.
///
/// Details:
/// - The directory is created with mode `0o700` and must not exist beforehand, so no other
///   local user can plant or pre-create the marker. It is removed on drop.
#[derive(Debug)]
pub struct MirrorRefreshCheckpoint {
    /// Private directory created for this run.
    dir: PathBuf,
    /// Marker path inside `dir`.
    marker: PathBuf,
}

impl MirrorRefreshCheckpoint {
    /// What: Create a fresh checkpoint directory in the system temp directory.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - The checkpoint, or an error naming the directory that could not be created.
    ///
    /// Details:
    /// - See [`Self::create_in`].
    ///
    /// # Errors
    /// - Returns `Err` when no private directory could be created.
    pub fn create() -> Result<Self, String> {
        Self::create_in(&std::env::temp_dir())
    }

    /// What: Create a fresh checkpoint directory below `base`.
    ///
    /// Inputs:
    /// - `base`: Existing parent directory.
    ///
    /// Output:
    /// - The checkpoint, or an error naming the directory that could not be created.
    ///
    /// Details:
    /// - `mkdir` fails on any existing entry, including a symlink, so a name is only used when
    ///   this call created it. Collisions retry with the next sequence number.
    ///
    /// # Errors
    /// - Returns `Err` when creation fails or every attempted name already exists.
    pub fn create_in(base: &Path) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for _ in 0..CREATE_ATTEMPTS {
            let sequence = CHECKPOINT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!(
                "pacsea-mirror-{}-{nanos}-{sequence}",
                std::process::id()
            ));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let marker = dir.join(MARKER_NAME);
                    return Ok(Self { dir, marker });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(format!("could not create {}: {err}", dir.display())),
            }
        }
        Err(format!(
            "could not find an unused directory name in {}",
            base.display()
        ))
    }

    /// What: Path the shell creates after the mirror refresh succeeded.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Marker path inside the private directory.
    ///
    /// Details:
    /// - Passed to [`crate::install::build_update_command_with_checkpoint`].
    #[must_use]
    pub fn marker(&self) -> &Path {
        &self.marker
    }

    /// What: Report whether the shell created the marker.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `true` only when the marker exists as a regular file.
    ///
    /// Details:
    /// - Call after the shell exited; the marker is never followed if it is a symlink.
    #[must_use]
    pub fn first_command_succeeded(&self) -> bool {
        std::fs::symlink_metadata(&self.marker).is_ok_and(|meta| meta.file_type().is_file())
    }
}

impl Drop for MirrorRefreshCheckpoint {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_dir_all(&self.dir) {
            tracing::debug!(
                "[Runtime] Could not remove mirror checkpoint {}: {err}",
                self.dir.display()
            );
        }
    }
}

/// What: Decide and perform the mirror-default save, and describe the result for the log.
///
/// Inputs:
/// - `defaults`: Country list and mirror count the refresh used.
/// - `first_command`: `Ok(true)` when the marker exists, `Ok(false)` when it does not, or
///   `Err(reason)` when no checkpoint could be prepared.
/// - `save`: Persists both values together; returns the stored country list.
///
/// Output:
/// - One log line saying whether the defaults were saved and, if not, why and what to do.
///
/// Details:
/// - `save` runs only for `Ok(true)`, so a failed or skipped refresh never changes settings.
#[must_use]
pub fn mirror_defaults_note<S>(
    defaults: &(String, u16),
    first_command: Result<bool, &str>,
    save: S,
) -> String
where
    S: FnOnce(&str, u16) -> Result<String, String>,
{
    match first_command {
        Err(reason) => format!(
            "Mirror defaults were not saved: Pacsea could not prepare the mirror refresh check ({reason}). {MANUAL_SAVE_HINT}"
        ),
        Ok(false) => {
            "Mirror defaults were not saved because the mirror refresh did not finish successfully."
                .to_string()
        }
        Ok(true) => match save(&defaults.0, defaults.1) {
            Ok(countries) => format!(
                "Saved mirror defaults to settings.conf: {countries}, {} mirrors.",
                defaults.1
            ),
            Err(err) => format!(
                "The mirror refresh succeeded, but the mirror defaults could not be saved ({err}). {MANUAL_SAVE_HINT}"
            ),
        },
    }
}

/// Log line for dry runs that asked to save mirror defaults.
pub const DRY_RUN_NOTE: &str = "Dry run: mirror countries and count were not saved as defaults.";

/// What: Run an update, then save mirror defaults before forwarding its single final message.
///
/// Inputs:
/// - `run`: Executes the update and sends its output to the given sender (the PTY runner).
/// - `defaults`: Country list and mirror count to save.
/// - `checkpoint`: Checkpoint whose marker the command creates, or why none exists.
/// - `res_tx`: Channel to the UI.
/// - `save`: Persists both values together (see [`mirror_defaults_note`]).
///
/// Output:
/// - Forwards every output line unchanged, then one note line, then exactly one final
///   `Finished` or `Error` message.
///
/// Details:
/// - Blocks the calling thread; call it from `spawn_blocking`. The runner gets its own
///   thread so lines still stream while it works.
/// - The marker is read only after the runner returned, so the shell has exited.
/// - When the runner ends without a final message (for example a panic), an `Error` is sent
///   so the UI never waits forever.
pub fn run_and_save_mirror_defaults<R, S>(
    run: R,
    defaults: &(String, u16),
    checkpoint: Result<MirrorRefreshCheckpoint, String>,
    res_tx: &mpsc::UnboundedSender<ExecutorOutput>,
    save: S,
) where
    R: FnOnce(mpsc::UnboundedSender<ExecutorOutput>) + Send + 'static,
    S: FnOnce(&str, u16) -> Result<String, String>,
{
    let (inner_tx, mut inner_rx) = mpsc::unbounded_channel();
    let runner = std::thread::spawn(move || run(inner_tx));
    let mut final_message = None;
    while let Some(message) = inner_rx.blocking_recv() {
        if matches!(
            message,
            ExecutorOutput::Finished { .. } | ExecutorOutput::Error(_)
        ) {
            final_message = Some(message);
            break;
        }
        let _ = res_tx.send(message);
    }
    let runner_panicked = runner.join().is_err();
    let first_command = match &checkpoint {
        Ok(checkpoint) => Ok(checkpoint.first_command_succeeded()),
        Err(reason) => Err(reason.as_str()),
    };
    let note = mirror_defaults_note(defaults, first_command, save);
    drop(checkpoint);
    let _ = res_tx.send(ExecutorOutput::Line(note));
    let final_message = final_message.unwrap_or_else(|| {
        let reason = if runner_panicked {
            "the update runner stopped unexpectedly"
        } else {
            "the update ended without reporting a result"
        };
        ExecutorOutput::Error(format!(
            "System update status is unknown: {reason}. Check pacman.log before retrying."
        ))
    });
    let _ = res_tx.send(final_message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// What: Collect everything a channel received.
    ///
    /// Inputs:
    /// - `rx`: Receiver whose senders are finished.
    ///
    /// Output:
    /// - All messages in order.
    ///
    /// Details:
    /// - Non-blocking; callers only use it after the run returned.
    fn drain(rx: &mut mpsc::UnboundedReceiver<ExecutorOutput>) -> Vec<ExecutorOutput> {
        let mut out = Vec::new();
        while let Ok(message) = rx.try_recv() {
            out.push(message);
        }
        out
    }

    /// What: Count final (`Finished` or `Error`) messages.
    ///
    /// Inputs:
    /// - `messages`: Output sequence.
    ///
    /// Output:
    /// - Number of final messages.
    ///
    /// Details:
    /// - The UI expects exactly one.
    fn final_count(messages: &[ExecutorOutput]) -> usize {
        messages
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    ExecutorOutput::Finished { .. } | ExecutorOutput::Error(_)
                )
            })
            .count()
    }

    /// What: Defaults used by the tests.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Two countries, one of them custom, and 30 mirrors.
    ///
    /// Details:
    /// - The custom name proves no catalog filtering happens on this path.
    fn defaults() -> (String, u16) {
        ("Germany, Japan, Atlantis".to_string(), 30)
    }

    #[test]
    /// What: A successful refresh saves both values even when the later package step fails.
    ///
    /// Inputs:
    /// - A fake run that creates the marker, then finishes with exit code 1.
    ///
    /// Output:
    /// - `save` called once with both values; the note precedes the single `Finished`.
    ///
    /// Details:
    /// - The fake run sends output text claiming failure to show text is never consulted.
    fn saves_after_refresh_success_despite_later_failure() {
        let checkpoint = MirrorRefreshCheckpoint::create().expect("checkpoint");
        let marker = checkpoint.marker().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let saved = Cell::new(None);
        run_and_save_mirror_defaults(
            move |out: mpsc::UnboundedSender<ExecutorOutput>| {
                std::fs::write(&marker, b"").expect("marker");
                let _ = out.send(ExecutorOutput::Line("error: target not found".into()));
                let _ = out.send(ExecutorOutput::Finished {
                    success: false,
                    exit_code: Some(1),
                    failed_command: None,
                });
            },
            &defaults(),
            Ok(checkpoint),
            &tx,
            |countries, count| {
                saved.set(Some((countries.to_string(), count)));
                Ok(countries.to_string())
            },
        );
        let messages = drain(&mut rx);
        assert_eq!(saved.take(), Some(defaults()));
        assert_eq!(final_count(&messages), 1);
        assert!(matches!(
            messages.last(),
            Some(ExecutorOutput::Finished { success: false, .. })
        ));
        assert!(matches!(
            &messages[messages.len() - 2],
            ExecutorOutput::Line(note) if note.starts_with("Saved mirror defaults")
        ));
    }

    #[test]
    /// What: A failed refresh never saves, even if the output claims success.
    ///
    /// Inputs:
    /// - A fake run that prints a success-looking line but never creates the marker.
    ///
    /// Output:
    /// - `save` is not called; the note explains why; one final message.
    ///
    /// Details:
    /// - Guards against deriving success from log text.
    fn refresh_failure_does_not_save() {
        let checkpoint = MirrorRefreshCheckpoint::create().expect("checkpoint");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let called = Cell::new(false);
        run_and_save_mirror_defaults(
            |out: mpsc::UnboundedSender<ExecutorOutput>| {
                let _ = out.send(ExecutorOutput::Line("mirrorlist updated".into()));
                let _ = out.send(ExecutorOutput::Finished {
                    success: false,
                    exit_code: Some(1),
                    failed_command: None,
                });
            },
            &defaults(),
            Ok(checkpoint),
            &tx,
            |_, _| {
                called.set(true);
                Ok(String::new())
            },
        );
        let messages = drain(&mut rx);
        assert!(!called.get());
        assert_eq!(final_count(&messages), 1);
        assert!(messages.iter().any(|m| matches!(
            m,
            ExecutorOutput::Line(note) if note.contains("did not finish successfully")
        )));
    }

    #[test]
    /// What: A save failure is reported and the run's own final message is kept.
    ///
    /// Inputs:
    /// - Marker created, run finishes successfully, `save` fails.
    ///
    /// Output:
    /// - The note names the failure and the manual fix; `Finished { success: true }` is last.
    ///
    /// Details:
    /// - A settings problem must not turn a successful update into a failed one.
    fn save_error_is_reported_without_changing_result() {
        let checkpoint = MirrorRefreshCheckpoint::create().expect("checkpoint");
        let marker = checkpoint.marker().to_path_buf();
        let (tx, mut rx) = mpsc::unbounded_channel();
        run_and_save_mirror_defaults(
            move |out: mpsc::UnboundedSender<ExecutorOutput>| {
                std::fs::write(&marker, b"").expect("marker");
                let _ = out.send(ExecutorOutput::Finished {
                    success: true,
                    exit_code: Some(0),
                    failed_command: None,
                });
            },
            &defaults(),
            Ok(checkpoint),
            &tx,
            |_, _| Err("disk full".to_string()),
        );
        let messages = drain(&mut rx);
        assert_eq!(final_count(&messages), 1);
        assert!(messages.iter().any(|m| matches!(
            m,
            ExecutorOutput::Line(note)
                if note.contains("disk full") && note.contains("selected_countries")
        )));
        assert!(matches!(
            messages.last(),
            Some(ExecutorOutput::Finished { success: true, .. })
        ));
    }

    #[test]
    /// What: Without a checkpoint nothing is saved and the run still reports normally.
    ///
    /// Inputs:
    /// - `Err` checkpoint and a run ending in an executor `Error`.
    ///
    /// Output:
    /// - No save; the note names the reason; the `Error` stays the only final message.
    ///
    /// Details:
    /// - Errors such as a PTY failure are final messages too.
    fn missing_checkpoint_does_not_save() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let called = Cell::new(false);
        run_and_save_mirror_defaults(
            |out: mpsc::UnboundedSender<ExecutorOutput>| {
                let _ = out.send(ExecutorOutput::Error("Failed to open PTY".into()));
            },
            &defaults(),
            Err("permission denied".to_string()),
            &tx,
            |_, _| {
                called.set(true);
                Ok(String::new())
            },
        );
        let messages = drain(&mut rx);
        assert!(!called.get());
        assert_eq!(final_count(&messages), 1);
        assert!(messages.iter().any(|m| matches!(
            m,
            ExecutorOutput::Line(note) if note.contains("permission denied")
        )));
    }

    #[test]
    /// What: A runner that ends without a final message still yields exactly one.
    ///
    /// Inputs:
    /// - A run that only sends a line and returns.
    ///
    /// Output:
    /// - One synthesized `Error` that says the status is unknown.
    ///
    /// Details:
    /// - Prevents the UI from waiting forever.
    fn missing_final_message_is_synthesized() {
        let checkpoint = MirrorRefreshCheckpoint::create().expect("checkpoint");
        let (tx, mut rx) = mpsc::unbounded_channel();
        run_and_save_mirror_defaults(
            |out: mpsc::UnboundedSender<ExecutorOutput>| {
                let _ = out.send(ExecutorOutput::Line("partial".into()));
            },
            &defaults(),
            Ok(checkpoint),
            &tx,
            |_, _| Ok(String::new()),
        );
        let messages = drain(&mut rx);
        assert_eq!(final_count(&messages), 1);
        assert!(matches!(
            messages.last(),
            Some(ExecutorOutput::Error(e)) if e.contains("status is unknown")
        ));
    }

    #[test]
    /// What: The checkpoint directory is private, single-use and removed on drop.
    ///
    /// Inputs:
    /// - A temp base directory.
    ///
    /// Output:
    /// - Mode `0o700`, no marker initially, directory gone after drop; a symlink marker
    ///   does not count as success.
    ///
    /// Details:
    /// - Uses a dedicated temp directory so nothing outside it is touched.
    fn checkpoint_is_private_and_cleaned_up() {
        use std::os::unix::fs::PermissionsExt;

        let base = tempfile::tempdir().expect("tempdir");
        let checkpoint = MirrorRefreshCheckpoint::create_in(base.path()).expect("checkpoint");
        let dir = checkpoint.marker().parent().expect("parent").to_path_buf();
        let mode = std::fs::metadata(&dir).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(!checkpoint.first_command_succeeded());
        let target = base.path().join("elsewhere");
        std::fs::write(&target, b"").expect("target");
        std::os::unix::fs::symlink(&target, checkpoint.marker()).expect("symlink");
        assert!(!checkpoint.first_command_succeeded());
        drop(checkpoint);
        assert!(!dir.exists());
    }

    #[test]
    /// What: The real PTY chain creates the marker only when the first command exits 0.
    ///
    /// Inputs:
    /// - `true && marker && false` and `false && marker && true` built by the install builder.
    ///
    /// Output:
    /// - Marker present (overall failure) in the first case, absent in the second.
    ///
    /// Details:
    /// - Runs only bash builtins through the production PTY runner; nothing privileged runs.
    fn pty_chain_marks_only_first_command_success() {
        for (first, rest, expect_marker, expect_success) in [
            ("true", "false", true, false),
            ("false", "true", false, false),
            ("true # trailing comment", "true", true, true),
        ] {
            let checkpoint = MirrorRefreshCheckpoint::create().expect("checkpoint");
            let cmd = crate::install::join_update_commands(
                &[first.to_string(), rest.to_string()],
                Some(checkpoint.marker()),
            );
            let (tx, mut rx) = mpsc::unbounded_channel();
            crate::app::runtime::workers::executor::execute_command_pty(&cmd, None, tx);
            let success = drain(&mut rx).into_iter().find_map(|m| match m {
                ExecutorOutput::Finished { success, .. } => Some(success),
                _ => None,
            });
            assert_eq!(success, Some(expect_success), "{cmd}");
            assert_eq!(checkpoint.first_command_succeeded(), expect_marker, "{cmd}");
        }
    }
}
