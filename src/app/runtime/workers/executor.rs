//! Background worker for executing commands via PTY.

use tokio::sync::mpsc;

use crate::install::{ExecutorOutput, ExecutorRequest};
#[cfg(not(target_os = "windows"))]
use crate::install::{
    build_downgrade_command_for_executor, build_install_command_for_executor,
    build_remove_command_for_executor, build_scan_command_for_executor,
    build_service_restart_command_for_executor, build_update_command_for_executor,
};

/// What: Handle install request by building command and executing via PTY.
///
/// Inputs:
/// - `items`: Packages to install
/// - `password`: Optional sudo password
/// - `dry_run`: Whether to run in dry-run mode
/// - `refresh_sync_db`: Run `pacman -Sy` before the official install (approved retry only)
/// - `res_tx`: Channel sender for output
///
/// Details:
/// - AUR helpers (paru/yay) need sudo for the final installation step
/// - Detects AUR commands and caches sudo credentials when password is provided
/// - Uses the same flow as custom commands for sudo passthrough
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Values are moved into spawn_blocking closure
fn handle_install_request(
    items: Vec<crate::state::PackageItem>,
    password: Option<crate::state::SecureString>,
    dry_run: bool,
    refresh_sync_db: bool,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    use crate::state::Source;

    tracing::info!(
        "[Runtime] Executor worker received install request: {} items, dry_run={}",
        items.len(),
        dry_run
    );

    // Check if there are AUR packages
    let has_aur = items.iter().any(|item| matches!(item.source, Source::Aur));
    let password = password_for_run(password, dry_run);

    // Official packages: sudo reads the password from the shell variable filled from stdin.
    // AUR packages: warm up the sudo timestamp first so paru/yay don't re-prompt.
    let cmd = match if has_aur {
        build_install_command_for_executor(&items, None, dry_run, refresh_sync_db)
    } else {
        build_install_command_for_executor(&items, password.as_deref(), dry_run, refresh_sync_db)
    } {
        Ok(c) => c,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };

    // `;` ensures the AUR command runs even if the warm-up returns non-zero.
    let final_cmd = if has_aur && password.is_some() {
        match crate::logic::privilege::active_tool() {
            Ok(tool) => crate::logic::privilege::build_credential_warmup(tool)
                .map_or_else(|| cmd.clone(), |warmup| format!("{warmup} ; {cmd}")),
            Err(err) => {
                let _ = res_tx.send(ExecutorOutput::Error(err));
                return;
            }
        }
    } else {
        cmd
    };

    let res_tx_clone = res_tx;
    tokio::task::spawn_blocking(move || {
        execute_command_pty(&final_cmd, password, res_tx_clone);
    });
}

/// What: Drop the password when it must not be sent to the child.
///
/// Inputs:
/// - `password`: Password from the password modal, if any.
/// - `dry_run`: Whether the operation only echoes its command.
///
/// Output:
/// - `Some(password)` only for real runs with a non-empty password.
///
/// Details:
/// - Dry runs never execute privileged commands, so the secret is not written anywhere.
#[cfg(not(target_os = "windows"))]
fn password_for_run(
    password: Option<crate::state::SecureString>,
    dry_run: bool,
) -> Option<crate::state::SecureString> {
    password.filter(|pass| !dry_run && !pass.is_empty())
}

/// What: Handle remove request by building command and executing via PTY.
///
/// Inputs:
/// - `names`: Package names to remove
/// - `password`: Optional sudo password
/// - `cascade`: Cascade removal mode
/// - `dry_run`: Whether to run in dry-run mode
/// - `res_tx`: Channel sender for output
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Values are moved into spawn_blocking closure
fn handle_remove_request(
    names: Vec<String>,
    password: Option<crate::state::SecureString>,
    cascade: crate::state::modal::CascadeMode,
    dry_run: bool,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tracing::info!(
        "[Runtime] Executor worker received remove request: {} packages, dry_run={}",
        names.len(),
        dry_run
    );
    let password = password_for_run(password, dry_run);
    let cmd = match build_remove_command_for_executor(&names, password.as_deref(), cascade, dry_run)
    {
        Ok(c) => c,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };
    let res_tx_clone = res_tx;
    tokio::task::spawn_blocking(move || {
        execute_command_pty(&cmd, password, res_tx_clone);
    });
}

/// What: Handle a service restart request: revalidate, build the command, run it in the PTY.
///
/// Inputs:
/// - `units`: Units the user selected.
/// - `password`: Optional sudo password.
/// - `dry_run`: Whether to echo the command instead of running it.
/// - `res_tx`: Channel sender for output.
///
/// Output:
/// - Streams the restart output; units that stopped meanwhile are reported and skipped.
///
/// Details:
/// - Revalidation (`systemctl is-active`) is read-only and also runs in dry-run.
/// - Logs only `password_provided`, never the password.
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Values are moved into spawn_blocking closure
fn handle_restart_services_request(
    units: Vec<String>,
    password: Option<crate::state::SecureString>,
    dry_run: bool,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tracing::info!(
        unit_count = units.len(),
        dry_run,
        password_provided = password.is_some(),
        "[Runtime] Executor worker received restart-services request"
    );
    let (units, skipped) = match crate::logic::services::restart::revalidate_running(&units) {
        Ok(split) => split,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };
    for unit in &skipped {
        let _ = res_tx.send(ExecutorOutput::Line(format!(
            "Skipping {unit}: it is no longer running"
        )));
    }
    let password = password_for_run(password, dry_run);
    let cmd = match build_service_restart_command_for_executor(&units, password.as_deref(), dry_run)
    {
        Ok(c) => c,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };
    tokio::task::spawn_blocking(move || {
        execute_command_pty(&cmd, password, res_tx);
    });
}

/// What: Handle downgrade request by building command and executing via PTY.
///
/// Inputs:
/// - `names`: Package names to downgrade
/// - `password`: Optional sudo password
/// - `dry_run`: Whether to run in dry-run mode
/// - `res_tx`: Channel sender for output
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Values are moved into spawn_blocking closure
fn handle_downgrade_request(
    names: Vec<String>,
    password: Option<crate::state::SecureString>,
    dry_run: bool,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tracing::info!(
        "[Runtime] Executor worker received downgrade request: {} packages, dry_run={}",
        names.len(),
        dry_run
    );
    let cmd = match build_downgrade_command_for_executor(&names, password.as_deref(), dry_run) {
        Ok(c) => c,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };
    let res_tx_clone = res_tx;
    tokio::task::spawn_blocking(move || {
        execute_command_pty(&cmd, None, res_tx_clone);
    });
}

/// What: Handle update request by building command and executing via PTY.
///
/// Inputs:
/// - `commands`: Commands to execute
/// - `password`: Optional sudo password
/// - `dry_run`: Whether to run in dry-run mode
/// - `mirror_defaults`: Countries and count to save once `commands[0]` (the mirror refresh)
///   succeeded; `None` leaves the run unchanged
/// - `res_tx`: Channel sender for output
///
/// Details:
/// - With `mirror_defaults` in a real run, see [`handle_update_with_mirror_defaults`].
/// - Dry runs never save; they log one note instead.
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Values are moved into spawn_blocking closure
fn handle_update_request(
    commands: Vec<String>,
    password: Option<crate::state::SecureString>,
    dry_run: bool,
    mirror_defaults: Option<(String, u16)>,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tracing::info!(
        "[Runtime] Executor worker received update request: {} commands, dry_run={}, mirror_defaults={}",
        commands.len(),
        dry_run,
        mirror_defaults.is_some()
    );
    let password = password_for_run(password, dry_run);
    if let Some(defaults) = mirror_defaults {
        if dry_run {
            let _ = res_tx.send(ExecutorOutput::Line(
                super::mirror_defaults::DRY_RUN_NOTE.to_string(),
            ));
        } else {
            handle_update_with_mirror_defaults(&commands, password, defaults, res_tx);
            return;
        }
    }
    let cmd = match build_update_command_for_executor(&commands, password.as_deref(), dry_run) {
        Ok(c) => c,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };
    tracing::debug!("[Runtime] Built update command (length={})", cmd.len());
    let res_tx_clone = res_tx;
    tokio::task::spawn_blocking(move || {
        tracing::debug!("[Runtime] spawn_blocking started for update command");
        execute_command_pty(&cmd, password, res_tx_clone);
        tracing::debug!("[Runtime] spawn_blocking completed for update command");
    });
}

/// What: Run a real update whose first command is the mirror refresh, then save its defaults.
///
/// Inputs:
/// - `commands`: Update commands; `commands[0]` is the mirror refresh
/// - `password`: Password for the run (already dropped when empty)
/// - `defaults`: Countries and count the refresh used
/// - `res_tx`: Channel sender for output
///
/// Details:
/// - A private checkpoint marker records whether the refresh exited 0; both settings are saved
///   together only then, independently of later commands. Output text is never consulted.
/// - If no checkpoint can be prepared, the update still runs and the log says why the
///   defaults were not saved.
/// - Build errors are reported as the single final `Error`, exactly like other runs.
#[cfg(not(target_os = "windows"))]
fn handle_update_with_mirror_defaults(
    commands: &[String],
    password: Option<crate::state::SecureString>,
    defaults: (String, u16),
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    use super::mirror_defaults::{MirrorRefreshCheckpoint, run_and_save_mirror_defaults};

    let checkpoint = MirrorRefreshCheckpoint::create();
    let marker = checkpoint
        .as_ref()
        .ok()
        .map(MirrorRefreshCheckpoint::marker);
    let cmd = match crate::install::build_update_command_with_checkpoint(
        commands,
        password.as_deref(),
        false,
        marker,
    ) {
        Ok(c) => c,
        Err(err) => {
            let _ = res_tx.send(ExecutorOutput::Error(err));
            return;
        }
    };
    tracing::debug!(
        "[Runtime] Built update command with mirror checkpoint (length={})",
        cmd.len()
    );
    tokio::task::spawn_blocking(move || {
        run_and_save_mirror_defaults(
            move |inner_tx| execute_command_pty(&cmd, password, inner_tx),
            &defaults,
            checkpoint,
            &res_tx,
            crate::theme::save_mirror_defaults,
        );
    });
}

/// What: Handle scan request by building command and executing via PTY.
///
/// Inputs:
/// - `package`: Package name to scan
/// - `do_clamav`/`do_trivy`/`do_semgrep`/`do_shellcheck`/`do_virustotal`/`do_custom`: Scan flags
/// - `dry_run`: Whether to run in dry-run mode
/// - `res_tx`: Channel sender for output
#[cfg(not(target_os = "windows"))]
#[allow(
    clippy::needless_pass_by_value, // Values are moved into spawn_blocking closure
    clippy::too_many_arguments, // Scan configuration requires multiple flags
    clippy::fn_params_excessive_bools // Scan configuration requires multiple bool flags
)]
fn handle_scan_request(
    package: String,
    do_clamav: bool,
    do_trivy: bool,
    do_semgrep: bool,
    do_shellcheck: bool,
    do_virustotal: bool,
    do_custom: bool,
    dry_run: bool,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tracing::info!(
        "[Runtime] Executor worker received scan request: package={}, dry_run={}",
        package,
        dry_run
    );
    let cmd = build_scan_command_for_executor(
        &package,
        do_clamav,
        do_trivy,
        do_semgrep,
        do_shellcheck,
        do_virustotal,
        do_custom,
        dry_run,
    );
    let res_tx_clone = res_tx;
    tokio::task::spawn_blocking(move || {
        execute_command_pty(&cmd, None, res_tx_clone);
    });
}

/// What: Handle custom command request by building command and executing via PTY.
///
/// Inputs:
/// - `command`: Command string to execute
/// - `password`: Optional sudo password
/// - `dry_run`: Whether to run in dry-run mode
/// - `res_tx`: Channel sender for output
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Values are moved into spawn_blocking closure
fn handle_custom_command_request(
    command: String,
    password: Option<crate::state::SecureString>,
    dry_run: bool,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tracing::info!(
        "[Runtime] Executor worker received custom command request, dry_run={}",
        dry_run
    );
    let password = password_for_run(password, dry_run);
    let cmd = if dry_run {
        // Properly quote the command to avoid syntax errors with complex shell constructs
        use crate::install::shell_single_quote;
        let quoted = shell_single_quote(&command);
        format!("echo DRY RUN: {quoted}")
    } else if password.is_some() {
        // Cache sudo credentials from the stdin-supplied password so privileged steps inside the
        // command (e.g. `makepkg -si`, `sudo pacman -Fy`) do not prompt. This replaces a
        // world-readable SUDO_ASKPASS script that stored the password in /tmp (A.2).
        let tool = match crate::logic::privilege::active_tool() {
            Ok(t) => t,
            Err(err) => {
                let _ = res_tx.send(ExecutorOutput::Error(err));
                return;
            }
        };
        crate::logic::privilege::build_credential_warmup(tool)
            .map_or_else(|| command.clone(), |warmup| format!("{warmup} ; {command}"))
    } else {
        command
    };
    let res_tx_clone = res_tx;
    tokio::task::spawn_blocking(move || {
        execute_command_pty(&cmd, password, res_tx_clone);
    });
}

/// What: Spawn background worker for command execution via PTY.
///
/// Inputs:
/// - `executor_req_rx`: Channel receiver for executor requests
/// - `executor_res_tx`: Channel sender for executor output
///
/// Details:
/// - Executes commands in a PTY to capture full terminal output
/// - Streams output line by line to the main event loop
/// - Handles install, remove, downgrade, update, scan, and custom command operations
#[cfg(not(target_os = "windows"))]
pub fn spawn_executor_worker(
    executor_req_rx: mpsc::UnboundedReceiver<ExecutorRequest>,
    executor_res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    let executor_res_tx_bg = executor_res_tx;
    tokio::spawn(async move {
        let mut executor_req_rx = executor_req_rx;
        tracing::info!("[Runtime] Executor worker started, waiting for requests...");
        while let Some(request) = executor_req_rx.recv().await {
            let res_tx = executor_res_tx_bg.clone();
            match request {
                ExecutorRequest::Install {
                    items,
                    password,
                    dry_run,
                    refresh_sync_db,
                } => handle_install_request(items, password, dry_run, refresh_sync_db, res_tx),
                ExecutorRequest::Remove {
                    names,
                    password,
                    cascade,
                    dry_run,
                } => handle_remove_request(names, password, cascade, dry_run, res_tx),
                ExecutorRequest::Downgrade {
                    names,
                    password,
                    dry_run,
                } => handle_downgrade_request(names, password, dry_run, res_tx),
                ExecutorRequest::RestartServices {
                    units,
                    password,
                    dry_run,
                } => handle_restart_services_request(units, password, dry_run, res_tx),
                ExecutorRequest::Update {
                    commands,
                    password,
                    dry_run,
                    mirror_defaults,
                    ..
                } => handle_update_request(commands, password, dry_run, mirror_defaults, res_tx),
                #[cfg(not(target_os = "windows"))]
                ExecutorRequest::Scan {
                    package,
                    do_clamav,
                    do_trivy,
                    do_semgrep,
                    do_shellcheck,
                    do_virustotal,
                    do_custom,
                    dry_run,
                } => handle_scan_request(
                    package,
                    do_clamav,
                    do_trivy,
                    do_semgrep,
                    do_shellcheck,
                    do_virustotal,
                    do_custom,
                    dry_run,
                    res_tx,
                ),
                ExecutorRequest::CustomCommand {
                    command,
                    password,
                    dry_run,
                } => handle_custom_command_request(command, password, dry_run, res_tx),
            }
        }
        tracing::debug!("[Runtime] Executor worker exiting (channel closed)");
    });
}

#[cfg(not(target_os = "windows"))]
/// What: Send the buffered line, replacing the previous line when it is a progress bar.
///
/// Inputs:
/// - `line_buffer`: Current line, cleared afterwards.
/// - `res_tx`: Channel sender for output lines.
/// - `allow_replace`: Whether a progress-bar line may replace the previous line (`\r` and
///   cursor moves) or must be appended (`\n`).
///
/// Output:
/// - Number of messages sent (0 or 1).
///
/// Details:
/// - ANSI escapes are stripped before sending; blank lines are dropped.
/// - A progress bar needs both brackets and a percentage, so regular output such as
///   `(1/1) Arming ConditionNeedsUpdate...` is never replaced.
fn flush_line(
    line_buffer: &mut String,
    res_tx: &mpsc::UnboundedSender<ExecutorOutput>,
    allow_replace: bool,
) -> usize {
    let mut sent = 0;
    if !line_buffer.trim().is_empty() {
        let cleaned = strip_ansi_escapes::strip_str(&*line_buffer);
        if !cleaned.trim().is_empty() {
            let looks_like_progress =
                cleaned.contains('[') && cleaned.contains(']') && cleaned.contains('%');
            let output = if allow_replace && looks_like_progress {
                ExecutorOutput::ReplaceLastLine(cleaned)
            } else {
                ExecutorOutput::Line(cleaned)
            };
            if res_tx.send(output).is_ok() {
                sent = 1;
            } else {
                tracing::warn!("[PTY] Failed to send line - channel closed");
            }
        }
    }
    line_buffer.clear();
    sent
}

#[cfg(not(target_os = "windows"))]
/// What: Find a cursor line-movement escape sequence at the end of the buffer.
///
/// Inputs:
/// - `line_buffer`: Raw line text, possibly ending in an escape sequence.
///
/// Output:
/// - Byte index where the sequence starts, or `None`.
///
/// Details:
/// - Matches CSI `A`, `B`, `E` and `F` (cursor up, down, next line, previous line) with an
///   optional count. pacman's multi-line download display moves between rows with these
///   instead of newlines, so stripping them merged "core is up to date" and
///   "extra is up to date" into one line (A.21).
fn trailing_cursor_move_start(line_buffer: &str) -> Option<usize> {
    let start = line_buffer.rfind('\u{1b}')?;
    let params = line_buffer[start..].strip_prefix("\u{1b}[")?;
    let last = params.chars().last()?;
    let digits = &params[..params.len() - last.len_utf8()];
    (matches!(last, 'A' | 'B' | 'E' | 'F') && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(start)
}

#[cfg(not(target_os = "windows"))]
/// What: Process text characters and send lines via channel.
///
/// Inputs:
/// - `text`: Text to process
/// - `line_buffer`: Mutable reference to current line buffer
/// - `res_tx`: Channel sender for output lines
///
/// Output:
/// - Number of messages sent.
///
/// Details:
/// - `\n` ends a line; `\r` and cursor line moves end a line that a progress bar may replace.
/// - The buffer carries partial lines and partial escape sequences across PTY reads.
fn process_text_chars(
    text: &str,
    line_buffer: &mut String,
    res_tx: &mpsc::UnboundedSender<ExecutorOutput>,
) -> usize {
    let mut lines_sent = 0;
    for ch in text.chars() {
        match ch {
            '\n' => lines_sent += flush_line(line_buffer, res_tx, false),
            '\r' => lines_sent += flush_line(line_buffer, res_tx, true),
            _ => {
                line_buffer.push(ch);
                if ch.is_ascii_uppercase()
                    && let Some(start) = trailing_cursor_move_start(line_buffer)
                {
                    line_buffer.truncate(start);
                    lines_sent += flush_line(line_buffer, res_tx, true);
                }
            }
        }
    }
    lines_sent
}

#[cfg(not(target_os = "windows"))]
/// What: Spawns a reader thread that reads from PTY and sends data to channel.
///
/// Inputs:
/// - `reader`: PTY reader to read from
/// - `data_tx`: Channel sender to send read bytes
///
/// Details:
/// - Reads in 4KB chunks and sends to channel
/// - Sends empty vec on EOF to signal completion
#[cfg(not(target_os = "windows"))]
fn spawn_pty_reader_thread(
    reader: Box<dyn std::io::Read + Send>,
    data_tx: std::sync::mpsc::Sender<Vec<u8>>,
) {
    std::thread::spawn(move || {
        tracing::debug!("[PTY Reader] Reader thread started");
        let mut reader = reader;
        let mut total_bytes_read: usize = 0;
        loop {
            let mut buf = [0u8; 4096];
            match reader.read(&mut buf) {
                Ok(0) => {
                    tracing::debug!(
                        "[PTY Reader] EOF received, total bytes read: {}",
                        total_bytes_read
                    );
                    let _ = data_tx.send(Vec::new());
                    break;
                }
                Ok(n) => {
                    total_bytes_read += n;
                    tracing::trace!(
                        "[PTY Reader] Read {} bytes (total: {})",
                        n,
                        total_bytes_read
                    );
                    if data_tx.send(buf[..n].to_vec()).is_err() {
                        tracing::debug!("[PTY Reader] Receiver dropped, exiting");
                        break;
                    }
                }
                Err(e) => {
                    tracing::debug!(
                        "[PTY Reader] Read error: {}, total bytes: {}",
                        e,
                        total_bytes_read
                    );
                    break;
                }
            }
        }
        tracing::debug!("[PTY Reader] Reader thread exiting");
    });
}

/// What: Process byte buffer handling incomplete UTF-8 sequences.
///
/// Inputs:
/// - `byte_buffer`: Buffer containing raw bytes to process
/// - `line_buffer`: Buffer for accumulating line text
/// - `res_tx`: Channel to send processed output
///
/// Output:
/// - Number of lines sent to channel
///
/// Details:
/// - Handles split UTF-8 sequences at buffer boundaries
/// - Falls back to lossy conversion if needed
#[cfg(not(target_os = "windows"))]
fn process_byte_buffer_utf8(
    byte_buffer: &mut Vec<u8>,
    line_buffer: &mut String,
    res_tx: &mpsc::UnboundedSender<ExecutorOutput>,
) -> usize {
    let mut lines_sent = 0;

    loop {
        // Try to decode the full buffer
        if let Ok(text) = String::from_utf8(byte_buffer.clone()) {
            byte_buffer.clear();
            lines_sent += process_text_chars(&text, line_buffer, res_tx);
            break;
        }

        // Buffer is small - might be incomplete UTF-8 sequence, wait for more
        if byte_buffer.len() < 4 {
            break;
        }

        // Try to find valid UTF-8 by trimming bytes from the end
        let mut found_valid = false;
        for trim_len in 1..=4.min(byte_buffer.len()) {
            let test_len = byte_buffer.len().saturating_sub(trim_len);
            if test_len == 0 {
                break;
            }

            if let Ok(text) = String::from_utf8(byte_buffer[..test_len].to_vec()) {
                lines_sent += process_text_chars(&text, line_buffer, res_tx);
                byte_buffer.drain(..test_len);
                found_valid = true;
                break;
            }
        }

        if !found_valid {
            // Fall back to lossy conversion
            let text = String::from_utf8_lossy(byte_buffer);
            lines_sent += process_text_chars(&text, line_buffer, res_tx);
            byte_buffer.clear();
            break;
        }
    }

    lines_sent
}

/// What: Send remaining line content and finished message.
///
/// Inputs:
/// - `line_buffer`: Any remaining line content to send
/// - `lines_sent`: Current count of lines sent
/// - `exit_code_u32`: Exit code from process
/// - `res_tx`: Channel to send output
/// - `context`: String describing the context (for logging)
#[cfg(not(target_os = "windows"))]
fn send_finish_message(
    line_buffer: &str,
    lines_sent: &mut usize,
    exit_code_u32: u32,
    res_tx: &mpsc::UnboundedSender<ExecutorOutput>,
    context: &str,
) {
    // Send any remaining line
    if !line_buffer.trim().is_empty() {
        let cleaned = strip_ansi_escapes::strip_str(line_buffer);
        if res_tx.send(ExecutorOutput::Line(cleaned)).is_ok() {
            *lines_sent += 1;
        }
    }

    let success = exit_code_u32 == 0;
    let exit_code = i32::try_from(exit_code_u32).ok();
    tracing::info!(
        "[PTY] Process finished{}: success={}, exit_code={:?}, total_lines_sent={}",
        context,
        success,
        exit_code,
        lines_sent
    );
    let _ = res_tx.send(ExecutorOutput::Finished {
        success,
        exit_code,
        failed_command: None,
    });
}

/// What: Execute command in PTY and stream output.
///
/// Inputs:
/// - `cmd`: Command string to execute
/// - `password`: Optional password; when present it is written as the first stdin line
/// - `res_tx`: Channel sender for output lines
///
/// Details:
/// - Creates a PTY, spawns bash to execute the command
/// - Reads output line by line and sends via channel
/// - Strips ANSI escape codes from output using `strip-ansi-escapes` crate
/// - Sends Finished message when command completes
/// - With a password, echo is disabled on the PTY, the command is prefixed with
///   [`crate::logic::privilege::with_password_prelude`] and the password is written to the PTY
///   input, so it never appears in argv, in output, or on disk (A.2).
#[cfg(not(target_os = "windows"))]
#[allow(clippy::needless_pass_by_value)] // Pass by value needed for move into closure
pub fn execute_command_pty(
    cmd: &str,
    password: Option<crate::state::SecureString>,
    res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    use std::sync::mpsc as std_mpsc;

    tracing::debug!("[PTY] Starting execute_command_pty");
    tracing::debug!("[PTY] Command length: {} chars", cmd.len());

    // Open PTY
    let pty_system = native_pty_system();
    let pty_size = PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    };

    tracing::debug!("[PTY] Opening PTY");
    let pty = match pty_system.openpty(pty_size) {
        Ok(pty) => pty,
        Err(e) => {
            tracing::error!("[PTY] Failed to open PTY: {e}");
            let _ = res_tx.send(ExecutorOutput::Error(format!("Failed to open PTY: {e}")));
            return;
        }
    };

    let full_cmd = if password.is_some() {
        if let Err(e) = disable_pty_echo(pty.master.as_ref()) {
            tracing::error!("[PTY] Failed to disable echo for password input: {e}");
            let _ = res_tx.send(ExecutorOutput::Error(format!(
                "Could not prepare a private terminal for the password ({e}). Nothing was run; retry, or configure passwordless sudo."
            )));
            return;
        }
        crate::logic::privilege::with_password_prelude(cmd)
    } else {
        cmd.to_string()
    };

    // Spawn command
    let mut cmd_builder = CommandBuilder::new("bash");
    cmd_builder.arg("-c");
    cmd_builder.arg(&full_cmd);

    tracing::debug!("[PTY] Spawning bash command");
    let mut child = match pty.slave.spawn_command(cmd_builder) {
        Ok(child) => child,
        Err(e) => {
            tracing::error!("[PTY] Failed to spawn command: {e}");
            let _ = res_tx.send(ExecutorOutput::Error(format!("Failed to spawn: {e}")));
            return;
        }
    };

    // Keep the writer alive until the child exits: dropping it sends EOF to the PTY input.
    let _password_writer = match password.as_deref() {
        Some(pass) => match write_password_line(pty.master.as_ref(), pass) {
            Ok(writer) => Some(writer),
            Err(e) => {
                tracing::error!("[PTY] Failed to send password to child: {e}");
                let _ = child.kill();
                let _ = res_tx.send(ExecutorOutput::Error(format!(
                    "Could not pass the password to the command ({e}). Nothing was run; retry."
                )));
                return;
            }
        },
        None => None,
    };

    // Setup reader thread
    let reader = pty
        .master
        .try_clone_reader()
        .expect("Failed to clone reader");
    let _master = pty.master; // Keep master alive
    let (data_tx, data_rx) = std_mpsc::channel::<Vec<u8>>();
    spawn_pty_reader_thread(reader, data_tx);

    // Process output
    let mut byte_buffer = Vec::new();
    let mut line_buffer = String::new();
    let mut lines_sent: usize = 0;

    tracing::debug!("[PTY] Entering main processing loop");
    loop {
        // Check if child has exited
        match child.try_wait() {
            Ok(Some(status)) => {
                tracing::debug!("[PTY] Child exited with code: {:?}", status.exit_code());
                drain_remaining_data(
                    &data_rx,
                    &mut byte_buffer,
                    &mut line_buffer,
                    &mut lines_sent,
                    &res_tx,
                );
                send_finish_message(
                    &line_buffer,
                    &mut lines_sent,
                    status.exit_code(),
                    &res_tx,
                    "",
                );
                return;
            }
            Ok(None) => {} // Still running
            Err(e) => {
                tracing::error!("[PTY] Error checking child status: {e}");
                let _ = res_tx.send(ExecutorOutput::Error(format!("Process error: {e}")));
                return;
            }
        }

        // Receive data with timeout
        match data_rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(data) if data.is_empty() => {
                tracing::debug!("[PTY] Got EOF signal");
                break;
            }
            Ok(data) => {
                byte_buffer.extend_from_slice(&data);
                lines_sent += process_byte_buffer_utf8(&mut byte_buffer, &mut line_buffer, &res_tx);
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                tracing::debug!("[PTY] Read thread disconnected");
                break;
            }
        }
    }

    // Wait for process and send finish (EOF path)
    tracing::debug!("[PTY] Waiting for child process after EOF");
    match child.wait() {
        Ok(status) => {
            send_finish_message(
                &line_buffer,
                &mut lines_sent,
                status.exit_code(),
                &res_tx,
                " (post-loop)",
            );
        }
        Err(e) => {
            tracing::error!("[PTY] Child wait error: {e}");
            let _ = res_tx.send(ExecutorOutput::Error(format!("Wait error: {e}")));
        }
    }
}

/// What: Turn off input echo on a PTY before a password is written to it.
///
/// Inputs:
/// - `master`: PTY master whose slave device will run the child.
///
/// Output:
/// - `Ok(())` when ECHO is cleared; `Err` with a reason otherwise.
///
/// Details:
/// - Opens the slave device by path with `O_NOCTTY` so Pacsea never adopts it as controlling
///   terminal. Termios settings apply to the whole PTY pair, so input written before the child
///   starts reading is not echoed into the captured output.
#[cfg(not(target_os = "windows"))]
fn disable_pty_echo(master: &dyn portable_pty::MasterPty) -> Result<(), String> {
    use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
    use std::os::unix::fs::OpenOptionsExt;

    let path = master
        .tty_name()
        .ok_or_else(|| "the PTY has no device path".to_string())?;
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(nix::fcntl::OFlag::O_NOCTTY.bits())
        .open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut termios = tcgetattr(&tty).map_err(|e| format!("tcgetattr: {e}"))?;
    termios.local_flags.remove(LocalFlags::ECHO);
    tcsetattr(&tty, SetArg::TCSANOW, &termios).map_err(|e| format!("tcsetattr: {e}"))
}

/// What: Write the password line to the PTY input.
///
/// Inputs:
/// - `master`: PTY master of the running child.
/// - `password`: Password to send.
///
/// Output:
/// - The PTY writer, which the caller keeps alive until the child exits.
///
/// Details:
/// - The child reads exactly one line via [`crate::logic::privilege::PASSWORD_STDIN_PRELUDE`].
#[cfg(not(target_os = "windows"))]
fn write_password_line(
    master: &dyn portable_pty::MasterPty,
    password: &str,
) -> Result<Box<dyn std::io::Write + Send>, String> {
    let mut writer = master.take_writer().map_err(|e| e.to_string())?;
    writer
        .write_all(password.as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
        .map_err(|e| e.to_string())?;
    Ok(writer)
}

/// What: Drain remaining data from channel after child exits.
///
/// Inputs:
/// - `data_rx`: Channel receiver
/// - `byte_buffer`: Buffer to accumulate bytes
/// - `line_buffer`: Buffer for line text
/// - `lines_sent`: Counter for lines sent
/// - `res_tx`: Channel to send output
#[cfg(not(target_os = "windows"))]
fn drain_remaining_data(
    data_rx: &std::sync::mpsc::Receiver<Vec<u8>>,
    byte_buffer: &mut Vec<u8>,
    line_buffer: &mut String,
    lines_sent: &mut usize,
    res_tx: &mpsc::UnboundedSender<ExecutorOutput>,
) {
    while let Ok(data) = data_rx.recv_timeout(std::time::Duration::from_millis(100)) {
        if data.is_empty() {
            break;
        }
        byte_buffer.extend_from_slice(&data);
        if let Ok(text) = String::from_utf8(byte_buffer.clone()) {
            byte_buffer.clear();
            *lines_sent += process_text_chars(&text, line_buffer, res_tx);
        }
    }
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use super::*;

    /// What: Feed text through `process_text_chars` and collect the output messages.
    ///
    /// Inputs:
    /// - `chunks`: PTY reads, processed in order with one shared line buffer.
    ///
    /// Output:
    /// - `(text, replaced)` per message; `replaced` is true for `ReplaceLastLine`.
    ///
    /// Details:
    /// - Splitting the input into chunks checks state carried across reads.
    fn feed(chunks: &[&str]) -> Vec<(String, bool)> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut buffer = String::new();
        for chunk in chunks {
            process_text_chars(chunk, &mut buffer, &tx);
        }
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            match msg {
                ExecutorOutput::Line(l) => out.push((l, false)),
                ExecutorOutput::ReplaceLastLine(l) => out.push((l, true)),
                _ => {}
            }
        }
        out
    }

    #[test]
    /// What: pacman's cursor-moved status rows become separate lines.
    ///
    /// Inputs:
    /// - Bytes captured from `pacman -Sy` in the test VM, split mid escape sequence.
    ///
    /// Output:
    /// - "core is up to date", "multilib is up to date" and "extra is up to date" as
    ///   separate lines.
    ///
    /// Details:
    /// - Regression test for A.21: the rows used to merge into one line.
    fn cursor_moves_split_lines() {
        let out = feed(&[
            ":: Synchronizing package databases...\r\n core\r\n extra\r\n multilib\r\n",
            "\u{1b}[3F core is up to date\u{1b}[K\u{1b}[",
            "2E multilib is up to date\u{1b}[K\u{1b}[1F extra is up to date\u{1b}[K\u{1b}[2E",
        ]);
        let texts: Vec<&str> = out.iter().map(|(t, _)| t.trim()).collect();
        assert_eq!(
            texts,
            vec![
                ":: Synchronizing package databases...",
                "core",
                "extra",
                "multilib",
                "core is up to date",
                "multilib is up to date",
                "extra is up to date",
            ]
        );
    }

    #[test]
    /// What: Progress bars still replace the previous line; colour codes do not split lines.
    ///
    /// Inputs:
    /// - Two `\r`-terminated progress updates, then a coloured line ending in `\n`.
    ///
    /// Output:
    /// - The second update is a replacement; the coloured line stays one plain line.
    ///
    /// Details:
    /// - Guards the A.21 change against breaking progress handling or SGR sequences.
    fn progress_and_colours_unchanged() {
        let out = feed(&[
            " core  1 KiB [###---] 50%\r core  2 KiB [######] 100%\r",
            "\u{1b}[1;32mok\u{1b}[0m done\n",
        ]);
        assert_eq!(out.len(), 3);
        assert!(out[1].1, "progress update must replace");
        assert_eq!(out[2], ("ok done".to_string(), false));
    }

    /// What: Run a command through the PTY executor and collect its output lines.
    ///
    /// Inputs:
    /// - `cmd`: Shell command.
    /// - `password`: Optional password passed to the executor.
    ///
    /// Output:
    /// - All `Line`/`ReplaceLastLine` texts and the final success flag.
    ///
    /// Details:
    /// - Runs synchronously; only bash is executed, never a privilege tool.
    fn run(cmd: &str, password: Option<&str>) -> (Vec<String>, Option<bool>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        execute_command_pty(cmd, password.map(crate::state::SecureString::from), tx);
        let mut lines = Vec::new();
        let mut success = None;
        while let Ok(out) = rx.try_recv() {
            match out {
                ExecutorOutput::Line(l) | ExecutorOutput::ReplaceLastLine(l) => lines.push(l),
                ExecutorOutput::Finished { success: ok, .. } => success = Some(ok),
                ExecutorOutput::Error(e) => lines.push(format!("ERROR: {e}")),
            }
        }
        (lines, success)
    }

    /// What: Verify the password reaches the shell over stdin without echo or argv (A.2).
    ///
    /// Inputs:
    /// - A password with spaces, quotes and `$`, and a command comparing the prelude variable.
    ///
    /// Output:
    /// - The shell sees the exact password; no output line contains it.
    ///
    /// Details:
    /// - Guards the PTY echo being disabled before the password line is written.
    #[test]
    fn pty_password_reaches_shell_variable_without_echo() {
        let password = "p@ss w0rd'\"$x";
        let (lines, success) = run(
            r#"[ "$__pacsea_pw" = 'p@ss w0rd'"'"'"$x' ] && echo PW_MATCH || echo PW_MISMATCH"#,
            Some(password),
        );
        assert_eq!(success, Some(true), "lines: {lines:?}");
        assert!(
            lines.iter().any(|l| l.contains("PW_MATCH")),
            "lines: {lines:?}"
        );
        assert!(
            lines.iter().all(|l| !l.contains("w0rd")),
            "password echoed into output: {lines:?}"
        );
    }

    /// What: Verify children of the shell do not inherit the password variable (A.2).
    ///
    /// Inputs:
    /// - A command that starts a child shell and prints the variable from there.
    ///
    /// Output:
    /// - The child sees an empty value.
    ///
    /// Details:
    /// - The prelude variable must stay unexported so AUR build scripts cannot read it.
    #[test]
    fn pty_password_variable_is_not_exported() {
        let (lines, _) = run(
            r#"bash -c 'echo "CHILD=[${__pacsea_pw-}]"'"#,
            Some("hunter2-secret"),
        );
        assert!(
            lines.iter().any(|l| l.contains("CHILD=[]")),
            "lines: {lines:?}"
        );
    }

    /// What: Verify commands without a password still run unchanged.
    ///
    /// Inputs:
    /// - A plain echo with no password.
    ///
    /// Output:
    /// - The output line arrives and the run succeeds.
    ///
    /// Details:
    /// - No prelude is added, so nothing waits on stdin.
    #[test]
    fn pty_runs_without_password() {
        let (lines, success) = run("echo plain-ok", None);
        assert_eq!(success, Some(true));
        assert!(
            lines.iter().any(|l| l.contains("plain-ok")),
            "lines: {lines:?}"
        );
    }
}

#[cfg(target_os = "windows")]
/// What: Placeholder executor worker for Windows (unsupported).
///
/// Inputs:
/// - `executor_req_rx`: Channel receiver for executor requests
/// - `executor_res_tx`: Channel sender for executor output
///
/// Details:
/// - Windows is not supported for PTY-based execution
pub fn spawn_executor_worker(
    mut executor_req_rx: mpsc::UnboundedReceiver<ExecutorRequest>,
    executor_res_tx: mpsc::UnboundedSender<ExecutorOutput>,
) {
    tokio::spawn(async move {
        while let Some(_request) = executor_req_rx.recv().await {
            let _ = executor_res_tx.send(ExecutorOutput::Error(
                "PTY execution is not supported on Windows".to_string(),
            ));
        }
    });
}
