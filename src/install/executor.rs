//! PTY-based command executor for in-TUI execution.

use crate::state::SecureString;
use crate::state::{PackageItem, modal::CascadeMode};

/// What: Request types for command execution.
///
/// Inputs:
/// - Various operation types (Install, Remove, etc.) with their parameters.
///
/// Output:
/// - Sent to executor worker to trigger command execution.
///
/// Details:
/// - Each variant contains all necessary information to build and execute the command.
#[derive(Debug, Clone)]
pub enum ExecutorRequest {
    /// Install packages.
    Install {
        /// Packages to install.
        items: Vec<PackageItem>,
        /// Optional sudo password for official packages.
        password: Option<SecureString>,
        /// Whether to run in dry-run mode.
        dry_run: bool,
        /// Refresh the sync databases (`pacman -Sy`) before installing official packages.
        /// Only set after a plain `pacman -S` failed and the user chose the retry (A.6).
        refresh_sync_db: bool,
    },
    /// Remove packages.
    Remove {
        /// Package names to remove.
        names: Vec<String>,
        /// Optional sudo password.
        password: Option<SecureString>,
        /// Cascade removal mode.
        cascade: CascadeMode,
        /// Whether to run in dry-run mode.
        dry_run: bool,
    },
    /// Downgrade packages.
    Downgrade {
        /// Package names to downgrade.
        names: Vec<String>,
        /// Optional sudo password.
        password: Option<SecureString>,
        /// Whether to run in dry-run mode.
        dry_run: bool,
    },
    /// Custom command execution (for special cases like paru/yay installation).
    CustomCommand {
        /// Command string to execute.
        command: String,
        /// Optional sudo password for commands that need sudo (e.g., makepkg -si).
        password: Option<SecureString>,
        /// Whether to run in dry-run mode.
        dry_run: bool,
    },
    /// System update (mirrors, pacman, AUR, cache).
    Update {
        /// Commands to execute in sequence.
        commands: Vec<String>,
        /// Optional sudo password for commands that need sudo.
        password: Option<SecureString>,
        /// Whether to run in dry-run mode.
        dry_run: bool,
        /// `true` only for the AUR leg queued after the official leg of the same system
        /// update: it continues that run's `pacman.log` window instead of opening a new one.
        continues_window: bool,
        /// Mirror countries and count to save as defaults once the first command succeeds.
        ///
        /// The caller sets this only when the user opted to keep the selection and
        /// `commands[0]` is the mirror refresh. The executor saves both values together after
        /// that command exits 0 in a real (non-dry-run) run, whatever the later commands do.
        mirror_defaults: Option<(String, u16)>,
    },
    /// Restart running systemd services after a package run (A.16 wave 1).
    RestartServices {
        /// Unit names, each validated as a `.service` name.
        units: Vec<String>,
        /// Optional sudo password (written to the PTY's stdin, never into the command).
        password: Option<SecureString>,
        /// Whether to run in dry-run mode.
        dry_run: bool,
    },
    /// Security scan for AUR package (excluding aur-sleuth).
    Scan {
        /// Package name to scan.
        package: String,
        /// Scan configuration flags.
        do_clamav: bool,
        /// Trivy scan flag.
        do_trivy: bool,
        /// Semgrep scan flag.
        do_semgrep: bool,
        /// `ShellCheck` scan flag.
        do_shellcheck: bool,
        /// `VirusTotal` scan flag.
        do_virustotal: bool,
        /// Custom pattern scan flag.
        do_custom: bool,
        /// Whether to run in dry-run mode.
        dry_run: bool,
    },
}

/// What: How a dispatched request relates to the `pacman.log` transaction window.
///
/// Inputs:
/// - Returned by [`ExecutorRequest::transaction_start`].
///
/// Output:
/// - Tells the dispatch function whether to open, continue or skip a window.
///
/// Details:
/// - Only real (non-dry-run) Install, Remove, Update and Downgrade runs change packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransactionStart {
    /// Open a new window (closing any stale one first).
    Open {
        /// Kind of package run.
        kind: crate::logic::transaction_log::TransactionKind,
        /// Requested package names.
        requested: Vec<String>,
    },
    /// The AUR leg of a system update: keep the official leg's window open.
    Continue,
    /// Not a package run (or a dry run): no window.
    None,
}

impl ExecutorRequest {
    /// What: Decide what this request means for the transaction window.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - [`TransactionStart`] for the dispatch function.
    ///
    /// Details:
    /// - Dry runs execute nothing, so they never open or continue a window.
    /// - Scans and custom commands never open a window, so they cannot replace the
    ///   record of the last package run.
    #[must_use]
    pub fn transaction_start(&self) -> TransactionStart {
        use crate::logic::transaction_log::TransactionKind;
        match self {
            Self::Install { dry_run: true, .. }
            | Self::Remove { dry_run: true, .. }
            | Self::Downgrade { dry_run: true, .. }
            | Self::Update { dry_run: true, .. }
            | Self::Scan { .. }
            | Self::RestartServices { .. }
            | Self::CustomCommand { .. } => TransactionStart::None,
            Self::Install { items, .. } => TransactionStart::Open {
                kind: TransactionKind::Install,
                requested: items.iter().map(|i| i.name.clone()).collect(),
            },
            Self::Remove { names, .. } => TransactionStart::Open {
                kind: TransactionKind::Remove,
                requested: names.clone(),
            },
            Self::Downgrade { names, .. } => TransactionStart::Open {
                kind: TransactionKind::Downgrade,
                requested: names.clone(),
            },
            Self::Update {
                continues_window: true,
                ..
            } => TransactionStart::Continue,
            Self::Update { .. } => TransactionStart::Open {
                kind: TransactionKind::Update,
                requested: Vec::new(),
            },
        }
    }
}

/// What: Output messages from command execution.
///
/// Inputs:
/// - Generated by executor worker during command execution.
///
/// Output:
/// - Sent to main event loop for display in `PreflightExec` modal.
///
/// Details:
/// - Line messages contain output from the `PTY`, Finished indicates completion.
#[derive(Debug, Clone)]
pub enum ExecutorOutput {
    /// Output line from command execution.
    Line(String),
    /// Replace the last line (used for progress bars with carriage return).
    ReplaceLastLine(String),
    /// Command execution finished.
    Finished {
        /// Whether execution succeeded.
        success: bool,
        /// Exit code if available.
        exit_code: Option<i32>,
        /// Name of the failed command (if execution failed and this is an update operation).
        failed_command: Option<String>,
    },
    /// Error occurred during execution.
    Error(String),
}

/// What: Build install command string without hold tail for `PTY` execution.
///
/// Inputs:
/// - `items`: Packages to install.
/// - `password`: Optional sudo password; only signals that the executor supplies it on stdin.
/// - `dry_run`: Whether to run in dry-run mode.
/// - `refresh_sync_db`: Run `pacman -Sy` before the official install (user-approved retry only).
///
/// Output:
/// - Command string ready for `PTY` execution (no hold tail).
///
/// Details:
/// - Groups official and `AUR` packages separately; mixed installs run `pacman` then `paru`/`yay` with `--aur` on **AUR-only** names.
/// - Official packages install with plain `pacman -S` against the current sync databases, so
///   the install never becomes a partial upgrade on its own (A.6). `refresh_sync_db` is set
///   only when the user accepted the `-Sy` retry after a failed `-S`.
/// - Uses `--noconfirm` for non-interactive execution.
/// - Uses `sudo -S` for official packages; the password is read from stdin, never embedded.
/// - Removes hold tail since we're not spawning a terminal.
///
/// # Errors
///
/// Returns `Err` when the configured privilege tool cannot be resolved for official package paths.
pub fn build_install_command_for_executor(
    items: &[PackageItem],
    password: Option<&str>,
    dry_run: bool,
    refresh_sync_db: bool,
) -> Result<String, String> {
    use crate::state::Source;

    let mut official = Vec::new();
    let mut aur = Vec::new();
    for item in items {
        match item.source {
            Source::Official { .. } => official.push(item.name.clone()),
            Source::Aur => aur.push(item.name.clone()),
        }
    }
    let installed = crate::logic::deps::get_installed_packages();
    let provided = crate::logic::deps::get_provided_packages(&installed);
    let official_reinstall = official.iter().any(|name| {
        crate::logic::deps::is_package_installed_or_provided(name, &installed, &provided)
    });
    let aur_reinstall = aur.iter().any(|name| {
        crate::logic::deps::is_package_installed_or_provided(name, &installed, &provided)
    });
    let (official_plan, aur_plan) = crate::integrations::arch_toolkit::install::batch_install(
        &official,
        &aur,
        official_reinstall,
        aur_reinstall,
    )?;

    let official_command = match official_plan {
        Some(plan) if refresh_sync_db => {
            let sync_password = if dry_run { None } else { password };
            let sync = privilege_command(SYNC_DB_REFRESH_COMMAND, sync_password)?;
            let install = privilege_command(&plan, sync_password)?;
            Some(format!("{sync} && {install}"))
        }
        Some(plan) if dry_run => Some(privilege_command(&plan, None)?),
        Some(plan) => Some(privilege_command(&plan, password)?),
        None => None,
    };
    let body = match (official_command, aur_plan) {
        (Some(official), Some(aur)) => format!("{official} && {aur}"),
        (Some(official), None) => official,
        (None, Some(aur)) => aur,
        (None, None) => "echo nothing to install".to_string(),
    };
    if dry_run {
        Ok(format!(
            "echo DRY RUN: {}",
            super::utils::shell_single_quote(&body)
        ))
    } else {
        Ok(body)
    }
}

/// Sync database refresh run before an official install only after the user approved the
/// `-Sy` retry (A.6).
pub(super) const SYNC_DB_REFRESH_COMMAND: &str = "pacman -Sy";

/// What: Apply Pacsea privilege and optional password policy to a neutral toolkit command.
///
/// Inputs:
/// - `command`: Neutral shell-safe command body.
/// - `password`: Optional password used only when the active tool supports stdin authentication.
///
/// Output:
/// - Privilege-wrapped command or an actionable tool-resolution error.
///
/// Details:
/// - arch-toolkit never handles credentials; password ownership and redaction remain in Pacsea.
/// - The password is only used as a flag: the executor writes it to the child's stdin and the
///   command reads it from a shell variable, so it never appears in the command string (A.2).
fn privilege_command(command: &str, password: Option<&str>) -> Result<String, String> {
    let tool = crate::logic::privilege::active_tool()?;
    if password.is_some_and(|value| !value.is_empty())
        && let Some(piped) = crate::logic::privilege::build_password_pipe(tool, command)
    {
        return Ok(piped);
    }
    Ok(crate::logic::privilege::build_privilege_command(
        tool, command,
    ))
}

/// What: Build remove command string without hold tail for `PTY` execution.
///
/// Inputs:
/// - `names`: Package names to remove.
/// - `password`: Optional sudo password; only signals that the executor supplies it on stdin.
/// - `cascade`: Cascade removal mode.
/// - `dry_run`: Whether to run in dry-run mode.
///
/// Output:
/// - Command string ready for `PTY` execution (no hold tail).
///
/// Details:
/// - Uses `-R`, `-Rs`, or `-Rns` based on cascade mode.
/// - Uses `--noconfirm` for non-interactive execution.
/// - Uses `sudo -S` for remove operations; the password is read from stdin, never embedded.
/// - Removes hold tail since we're not spawning a terminal.
///
/// # Errors
///
/// Returns `Err` when the configured privilege tool cannot be resolved.
pub fn build_remove_command_for_executor(
    names: &[String],
    password: Option<&str>,
    cascade: crate::state::modal::CascadeMode,
    dry_run: bool,
) -> Result<String, String> {
    use super::utils::shell_single_quote;

    if names.is_empty() {
        return Ok(if dry_run {
            "echo DRY RUN: nothing to remove".to_string()
        } else {
            "echo nothing to remove".to_string()
        });
    }

    let base_cmd = crate::integrations::arch_toolkit::install::remove(names, cascade)?;
    if dry_run {
        let command = privilege_command(&base_cmd, None)?;
        Ok(format!("echo DRY RUN: {}", shell_single_quote(&command)))
    } else {
        privilege_command(&base_cmd, password)
    }
}

/// What: Build downgrade command string without hold tail for `PTY` execution.
///
/// Inputs:
/// - `names`: Package names to downgrade.
/// - `_password`: Optional password (unused - downgrade runs interactively in PTY).
/// - `dry_run`: Whether to run in dry-run mode.
///
/// Output:
/// - Command string ready for `PTY` execution (no hold tail).
///
/// Details:
/// - Uses the `downgrade` tool to downgrade packages.
/// - Checks if `downgrade` tool is available before executing.
/// - Read-only package checks use `pacman -Qi` without privilege escalation.
/// - Removes hold tail since we're not spawning a terminal.
///
/// # Errors
///
/// Returns `Err` when the configured privilege tool cannot be resolved.
pub fn build_downgrade_command_for_executor(
    names: &[String],
    _password: Option<&str>,
    dry_run: bool,
) -> Result<String, String> {
    use super::utils::shell_single_quote;
    if names.is_empty() {
        return Ok(if dry_run {
            "echo DRY RUN: nothing to downgrade".to_string()
        } else {
            "echo nothing to downgrade".to_string()
        });
    }

    let names_str = names.join(" ");

    let tool = crate::logic::privilege::active_tool()?;
    let bin = tool.binary_name();

    if dry_run {
        let cmd = crate::logic::privilege::build_privilege_command(
            tool,
            &format!("downgrade {names_str}"),
        );
        let quoted = shell_single_quote(&cmd);
        Ok(format!("echo DRY RUN: {quoted}"))
    } else {
        Ok(format!(
            "if (command -v downgrade >/dev/null 2>&1) || pacman -Qi downgrade >/dev/null 2>&1; then {bin} downgrade {names_str}; else echo 'downgrade tool not found. Install \"downgrade\" package.'; fi"
        ))
    }
}

/// What: Build system update command string by chaining multiple commands.
///
/// Inputs:
/// - `commands`: List of commands to execute in sequence.
/// - `password`: Optional sudo password for commands that need sudo.
/// - `dry_run`: Whether to run in dry-run mode.
///
/// Output:
/// - Command string ready for `PTY` execution (commands chained with `&&`).
///
/// Details:
/// - Chains commands with `&&` so execution stops on first failure.
/// - For commands starting with `sudo`, pipes the stdin-supplied password if provided.
/// - In dry-run mode, wraps each command in `echo DRY RUN:`.
/// - Removes hold tail since we're not spawning a terminal.
///
/// # Errors
///
/// Returns `Err` when the configured privilege tool cannot be resolved for non-dry-run paths
/// or credential warm-up.
pub fn build_update_command_for_executor(
    commands: &[String],
    password: Option<&str>,
    dry_run: bool,
) -> Result<String, String> {
    build_update_command_with_checkpoint(commands, password, dry_run, None)
}

/// What: Build the system update command, optionally recording when the first command succeeds.
///
/// Inputs:
/// - `commands`: Commands to execute in sequence.
/// - `password`: Optional sudo password; only signals that the executor supplies it on stdin.
/// - `dry_run`: Whether to run in dry-run mode.
/// - `first_success_marker`: File the shell creates right after `commands[0]` exits 0.
///
/// Output:
/// - Command string ready for `PTY` execution.
///
/// Details:
/// - Same chain as [`build_update_command_for_executor`]; with a marker, see
///   [`join_update_commands`]. Dry runs never get a marker because nothing really runs.
///
/// # Errors
///
/// Returns `Err` when the configured privilege tool cannot be resolved for non-dry-run paths
/// or credential warm-up.
pub fn build_update_command_with_checkpoint(
    commands: &[String],
    password: Option<&str>,
    dry_run: bool,
    first_success_marker: Option<&std::path::Path>,
) -> Result<String, String> {
    use super::utils::shell_single_quote;

    if commands.is_empty() {
        return Ok(if dry_run {
            "echo DRY RUN: nothing to update".to_string()
        } else {
            "echo nothing to update".to_string()
        });
    }

    let processed_commands: Vec<String> = if dry_run {
        // Check if we should simulate failure for testing (first command only, if it's pacman)
        let simulate_failure = std::env::var("PACSEA_TEST_SIMULATE_PACMAN_FAILURE").is_ok()
            && !commands.is_empty()
            && commands[0].contains("pacman");

        if simulate_failure {
            tracing::info!(
                "[DRY-RUN] Simulating pacman failure for testing - first command will fail with exit code 1"
            );
        }

        commands
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                // Properly quote the command to avoid syntax errors with complex shell constructs
                let quoted = shell_single_quote(c);
                if simulate_failure && idx == 0 {
                    // Simulate pacman failure for testing confirmation popup
                    // Use false to ensure the command fails with exit code 1
                    // The && will prevent subsequent commands from running
                    format!("echo DRY RUN: {quoted} && false")
                } else {
                    format!("echo DRY RUN: {quoted}")
                }
            })
            .collect()
    } else {
        let tool = crate::logic::privilege::active_tool()?;
        let prefix = format!("{} ", tool.binary_name());
        commands
            .iter()
            .map(|cmd| {
                password.map_or_else(
                    || cmd.clone(),
                    |_| {
                        cmd.strip_prefix(&prefix).map_or_else(
                            || cmd.clone(),
                            |base_cmd| {
                                crate::logic::privilege::build_password_pipe(tool, base_cmd)
                                    .unwrap_or_else(|| cmd.clone())
                            },
                        )
                    },
                )
            })
            .collect()
    };

    let marker = if dry_run { None } else { first_success_marker };
    let joined = join_update_commands(&processed_commands, marker);

    // Warm up privilege credentials so internal sudo/doas calls don't re-prompt.
    if password.is_some() {
        let tool = crate::logic::privilege::active_tool()?;
        if let Some(warmup) = crate::logic::privilege::build_credential_warmup(tool) {
            return Ok(format!("{warmup} ; {joined}"));
        }
    }

    Ok(joined)
}

/// What: Chain update commands with `&&`, optionally creating a marker after the first one.
///
/// Inputs:
/// - `commands`: Fully processed commands (privilege and password wrapping already applied).
/// - `first_success_marker`: File to create once `commands[0]` has exited 0.
///
/// Output:
/// - `a && b && c` without a marker. With one, `a` becomes the group `{ a<newline>}`,
///   followed by `{ : 2>/dev/null >'marker' || :; }`, then `b && c`, all joined by `&&`.
///
/// Details:
/// - The first command is grouped so its own `;`, `||` or trailing comment cannot let the
///   marker run after a failure; the group's status is the command's own exit status.
/// - Creating the marker never fails the chain: if the file cannot be created the update
///   continues and the defaults are simply not saved.
/// - The marker path is single-quoted, so it is never interpreted by the shell.
#[must_use]
pub fn join_update_commands(
    commands: &[String],
    first_success_marker: Option<&std::path::Path>,
) -> String {
    let (Some(marker), Some((first, rest))) = (first_success_marker, commands.split_first()) else {
        return commands.join(" && ");
    };
    let quoted = super::utils::shell_single_quote(&marker.to_string_lossy());
    let mut parts = Vec::with_capacity(commands.len() + 1);
    parts.push(format!("{{ {first}\n}}"));
    parts.push(format!("{{ : 2>/dev/null >{quoted} || :; }}"));
    parts.extend(rest.iter().cloned());
    parts.join(" && ")
}

/// What: Build scan command string for `PTY` execution (excluding aur-sleuth).
///
/// Inputs:
/// - `package`: Package name to scan.
/// - `do_clamav`/`do_trivy`/`do_semgrep`/`do_shellcheck`/`do_virustotal`/`do_custom`: Scan configuration flags.
/// - `dry_run`: Whether to run in dry-run mode.
///
/// Output:
/// - Command string ready for `PTY` execution (no hold tail, excludes aur-sleuth).
///
/// Details:
/// - Builds scan pipeline commands excluding aur-sleuth (which runs separately in terminal).
/// - Sets environment variables for scan configuration.
/// - Removes hold tail since we're not spawning a terminal.
#[cfg(not(target_os = "windows"))]
#[must_use]
#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
pub fn build_scan_command_for_executor(
    package: &str,
    do_clamav: bool,
    do_trivy: bool,
    do_semgrep: bool,
    do_shellcheck: bool,
    do_virustotal: bool,
    do_custom: bool,
    dry_run: bool,
) -> String {
    use super::utils::shell_single_quote;
    use crate::install::scan::pkg::build_scan_cmds_for_pkg_without_sleuth;

    // Prepend environment exports so subsequent steps honor the selection
    let mut cmds: Vec<String> = Vec::new();
    cmds.push(format!(
        "export PACSEA_SCAN_DO_CLAMAV={}",
        if do_clamav { "1" } else { "0" }
    ));
    cmds.push(format!(
        "export PACSEA_SCAN_DO_TRIVY={}",
        if do_trivy { "1" } else { "0" }
    ));
    cmds.push(format!(
        "export PACSEA_SCAN_DO_SEMGREP={}",
        if do_semgrep { "1" } else { "0" }
    ));
    cmds.push(format!(
        "export PACSEA_SCAN_DO_SHELLCHECK={}",
        if do_shellcheck { "1" } else { "0" }
    ));
    cmds.push(format!(
        "export PACSEA_SCAN_DO_VIRUSTOTAL={}",
        if do_virustotal { "1" } else { "0" }
    ));
    cmds.push(format!(
        "export PACSEA_SCAN_DO_CUSTOM={}",
        if do_custom { "1" } else { "0" }
    ));
    // Export default pattern sets
    cmds.push("export PACSEA_PATTERNS_CRIT='/dev/(tcp|udp)/|bash -i *>& *[^ ]*/dev/(tcp|udp)/[0-9]+|exec [0-9]{2,}<>/dev/(tcp|udp)/|rm -rf[[:space:]]+/|dd if=/dev/zero of=/dev/sd[a-z]|[>]{1,2}[[:space:]]*/dev/sd[a-z]|: *\\(\\) *\\{ *: *\\| *: *& *\\};:|/etc/sudoers([[:space:]>]|$)|echo .*[>]{2}.*(/etc/sudoers|/root/.ssh/authorized_keys)|/etc/ld\\.so\\.preload|LD_PRELOAD=|authorized_keys.*[>]{2}|ssh-rsa [A-Za-z0-9+/=]+.*[>]{2}.*authorized_keys|curl .*(169\\.254\\.169\\.254)'".to_string());
    cmds.push("export PACSEA_PATTERNS_HIGH='eval|base64 -d|wget .*(sh|bash|dash|ksh|zsh)([^A-Za-z]|$)|curl .*(sh|bash|dash|ksh|zsh)([^A-Za-z]|$)|sudo[[:space:]]|chattr[[:space:]]|useradd|adduser|groupadd|systemctl|service[[:space:]]|crontab|/etc/cron\\.|[>]{2}.*(\\.bashrc|\\.bash_profile|/etc/profile|\\.zshrc)|cat[[:space:]]+/etc/shadow|cat[[:space:]]+~/.ssh/id_rsa|cat[[:space:]]+~/.bash_history|systemctl stop (auditd|rsyslog)|service (auditd|rsyslog) stop|scp .*@|curl -F|nc[[:space:]].*<|tar -czv?f|zip -r'".to_string());
    cmds.push("export PACSEA_PATTERNS_MEDIUM='whoami|uname -a|hostname|id|groups|nmap|netstat -anp|ss -anp|ifconfig|ip addr|arp -a|grep -ri .*secret|find .*-name.*(password|\\.key)|env[[:space:]]*\\|[[:space:]]*grep -i pass|wget https?://|curl https?://'".to_string());
    cmds.push("export PACSEA_PATTERNS_LOW='http_proxy=|https_proxy=|ALL_PROXY=|yes[[:space:]]+> */dev/null *&|ulimit -n [0-9]{5,}'".to_string());

    // Append the scan pipeline commands (excluding sleuth)
    cmds.extend(build_scan_cmds_for_pkg_without_sleuth(package));

    let full_cmd = cmds.join(" && ");

    if dry_run {
        let quoted = shell_single_quote(&full_cmd);
        format!("echo DRY RUN: {quoted}")
    } else {
        full_cmd
    }
}

/// What: Build the service restart command for a given privilege tool.
///
/// Inputs:
/// - `tool`: Resolved privilege tool.
/// - `units`: Units to restart.
/// - `password_provided`: Whether the executor writes a password to the PTY's stdin.
/// - `dry_run`: Whether to echo the command instead of running it.
///
/// Output:
/// - `<priv> systemctl --no-ask-password try-restart -- 'a.service' …`, or an `echo DRY RUN:`
///   line; `Err` when a unit name is invalid.
///
/// Details:
/// - Every unit must match `^[A-Za-z0-9:_.\\@-]+\.service$` and is then single-quoted.
/// - `try-restart` never starts a unit that stopped meanwhile; `--no-ask-password` keeps
///   polkit from waiting on the PTY. No `daemon-reload` (systemd's pacman hook does it).
/// - The password is never part of the string (read from `$__pacsea_pw`).
///
/// # Errors
///
/// Returns `Err` naming the first invalid unit.
pub fn build_service_restart_command(
    tool: crate::logic::privilege::PrivilegeTool,
    units: &[String],
    password_provided: bool,
    dry_run: bool,
) -> Result<String, String> {
    use super::utils::shell_single_quote;

    if units.is_empty() {
        return Ok(if dry_run {
            "echo DRY RUN: nothing to restart".to_string()
        } else {
            "echo nothing to restart".to_string()
        });
    }
    if let Some(bad) = units
        .iter()
        .find(|u| !crate::logic::services::restart::is_valid_service_unit_name(u))
    {
        return Err(format!(
            "Refusing to restart {bad:?}: not a valid systemd service name. Restart it manually with systemctl."
        ));
    }
    let quoted: Vec<String> = units.iter().map(|u| shell_single_quote(u)).collect();
    let base = format!(
        "systemctl --no-ask-password try-restart -- {}",
        quoted.join(" ")
    );
    if dry_run {
        let command = crate::logic::privilege::build_privilege_command(tool, &base);
        return Ok(format!("echo DRY RUN: {}", shell_single_quote(&command)));
    }
    if password_provided
        && let Some(piped) = crate::logic::privilege::build_password_pipe(tool, &base)
    {
        return Ok(piped);
    }
    Ok(crate::logic::privilege::build_privilege_command(
        tool, &base,
    ))
}

/// What: Build the service restart command with the configured privilege tool.
///
/// Inputs:
/// - `units`: Units to restart.
/// - `password`: Optional password; only signals that the executor supplies it on stdin.
/// - `dry_run`: Whether to echo the command instead of running it.
///
/// Output:
/// - Command string for `PTY` execution.
///
/// Details:
/// - See [`build_service_restart_command`].
///
/// # Errors
///
/// Returns `Err` when no privilege tool is available or a unit name is invalid.
pub fn build_service_restart_command_for_executor(
    units: &[String],
    password: Option<&str>,
    dry_run: bool,
) -> Result<String, String> {
    let tool = crate::logic::privilege::active_tool()?;
    build_service_restart_command(
        tool,
        units,
        password.is_some_and(|p| !p.is_empty()),
        dry_run,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Source;

    #[test]
    /// What: The restart command uses `try-restart`, `--no-ask-password` and quoted units.
    ///
    /// Inputs:
    /// - Two units, with and without a password, with sudo and doas.
    ///
    /// Output:
    /// - `sudo systemctl --no-ask-password try-restart -- 'a.service' 'b@x.service'`; the
    ///   password form pipes `$__pacsea_pw` and never contains a password.
    ///
    /// Details:
    /// - Pure builder; nothing runs.
    fn service_restart_command_shape() {
        use crate::logic::privilege::PrivilegeTool;
        let units = vec!["a.service".to_string(), "b@x.service".to_string()];
        let plain = build_service_restart_command(PrivilegeTool::Sudo, &units, false, false)
            .expect("command");
        assert_eq!(
            plain,
            "sudo systemctl --no-ask-password try-restart -- 'a.service' 'b@x.service'"
        );
        let piped = build_service_restart_command(PrivilegeTool::Sudo, &units, true, false)
            .expect("command");
        assert!(piped.contains("$__pacsea_pw"), "{piped}");
        assert!(
            piped.ends_with(
                "sudo -S -p '' systemctl --no-ask-password try-restart -- 'a.service' 'b@x.service'"
            ),
            "{piped}"
        );
        let doas = build_service_restart_command(PrivilegeTool::Doas, &units, true, false)
            .expect("command");
        assert!(
            doas.starts_with("doas systemctl --no-ask-password try-restart"),
            "{doas}"
        );
    }

    #[test]
    /// What: Hostile unit names are rejected; dry-run echoes; an empty list is a no-op.
    ///
    /// Inputs:
    /// - A name with a shell metacharacter, a dry run, and an empty list.
    ///
    /// Output:
    /// - `Err`, an `echo DRY RUN:` line, and `echo nothing to restart`.
    ///
    /// Details:
    /// - The hostile name never reaches a command string.
    fn service_restart_command_rejects_and_dry_runs() {
        use crate::logic::privilege::PrivilegeTool;
        let hostile = vec!["x.service'; rm -rf /; '.service".to_string()];
        assert!(
            build_service_restart_command(PrivilegeTool::Sudo, &hostile, false, false).is_err()
        );
        let dry = build_service_restart_command(
            PrivilegeTool::Sudo,
            &["nginx.service".to_string()],
            true,
            true,
        )
        .expect("command");
        assert!(dry.starts_with("echo DRY RUN: "), "{dry}");
        assert!(dry.contains("try-restart"), "{dry}");
        assert!(!dry.contains("__pacsea_pw"), "{dry}");
        assert_eq!(
            build_service_restart_command(PrivilegeTool::Sudo, &[], false, false).expect("command"),
            "echo nothing to restart"
        );
    }

    /// What: Create a test package item with specified source.
    ///
    /// Inputs:
    /// - `name`: Package name
    /// - `source`: Package source (Official or AUR)
    ///
    /// Output:
    /// - `PackageItem` ready for testing
    ///
    /// Details:
    /// - Helper to create test packages with consistent structure
    fn create_test_package(name: &str, source: Source) -> PackageItem {
        PackageItem {
            name: name.into(),
            version: "1.0.0".into(),
            description: String::new(),
            source,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }
    }

    #[test]
    /// What: Verify executor command builder creates correct commands without hold tail.
    ///
    /// Inputs:
    /// - Official and AUR packages.
    /// - Optional password.
    /// - Dry-run flag.
    ///
    /// Output:
    /// - Commands without hold tail, suitable for PTY execution.
    ///
    /// Details:
    /// - Ensures commands are properly formatted and don't include terminal hold prompts.
    /// - Uses privilege abstraction so output adapts to active tool (sudo or doas).
    #[cfg(unix)]
    fn executor_build_install_command_variants() {
        let fixture = crate::privilege_fixture::PrivilegeFixture::new(
            crate::logic::privilege::AuthMode::Prompt,
            false,
        );
        let tool = crate::logic::privilege::active_tool().expect("privilege tool");
        let bin = tool.binary_name();

        let official_pkg = create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );

        let aur_pkg = create_test_package("yay-bin", Source::Aur);

        let cmd1 = build_install_command_for_executor(
            std::slice::from_ref(&official_pkg),
            None,
            false,
            false,
        )
        .expect("build install");
        assert!(cmd1.contains("pacman -S --needed --noconfirm -- ripgrep"));
        assert!(!cmd1.contains("Press any key to close"));

        // Official package with password (only works when tool supports stdin password)
        let cmd2 = build_install_command_for_executor(
            std::slice::from_ref(&official_pkg),
            Some("pass"),
            false,
            false,
        )
        .expect("build install");
        if tool.capabilities().supports_stdin_password {
            assert!(cmd2.contains("printf "), "expected printf in: {cmd2}");
            assert!(cmd2.contains("pacman -S --needed --noconfirm -- ripgrep"));
        } else {
            assert!(
                cmd2.contains(&format!("{bin} pacman")),
                "doas fallback should use plain command: {cmd2}"
            );
        }

        // AUR package
        let cmd3 =
            build_install_command_for_executor(std::slice::from_ref(&aur_pkg), None, false, false)
                .expect("build install");
        assert!(cmd3.contains("command -v paru"));
        assert!(cmd3.contains("paru -S --aur"));
        assert!(!cmd3.contains("Press any key to close"));

        // Dry run
        let cmd4 = build_install_command_for_executor(
            std::slice::from_ref(&official_pkg),
            None,
            true,
            false,
        )
        .expect("build install");
        assert!(cmd4.starts_with("echo DRY RUN:"));
        fixture.write_command(
            "pacman",
            "case \"$1\" in -Qq|-Qqn) echo ripgrep;; -Qm) exit 0;; *) exit 1;; esac",
        );
        let reinstall = build_install_command_for_executor(&[official_pkg], None, false, false)
            .expect("reinstall command");
        assert!(reinstall.contains("pacman -S --noconfirm -- ripgrep"));
        assert!(!reinstall.contains("--needed"));
        drop(fixture);
    }

    #[test]
    /// What: Verify command builder handles mixed official and AUR packages.
    ///
    /// Inputs:
    /// - Mixed list of official and AUR packages.
    ///
    /// Output:
    /// - Command that installs all packages using appropriate tool.
    ///
    /// Details:
    /// - Official names go through `pacman`; AUR names use `paru`/`yay` with `--aur` only on the AUR target list.
    fn executor_build_mixed_packages() {
        let tool = crate::logic::privilege::active_tool().expect("privilege tool");
        let bin = tool.binary_name();

        let official_pkg = create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );
        let aur_pkg = create_test_package("yay-bin", Source::Aur);

        let cmd = build_install_command_for_executor(&[official_pkg, aur_pkg], None, false, false)
            .expect("build install");
        assert!(
            cmd.contains(&format!("{bin} pacman")),
            "expected privileged pacman in mixed install: {cmd}"
        );
        assert!(
            cmd.contains("ripgrep"),
            "expected official pkg in cmd: {cmd}"
        );
        assert!(
            cmd.contains("paru -S --aur") || cmd.contains("yay -S --aur"),
            "expected helper --aur for AUR targets: {cmd}"
        );
        assert!(
            cmd.contains("yay-bin"),
            "expected AUR pkg name in helper invocation: {cmd}"
        );
    }

    #[test]
    /// What: Verify command builder handles empty package list.
    ///
    /// Inputs:
    /// - Empty package list.
    ///
    /// Output:
    /// - Command that indicates nothing to install.
    ///
    /// Details:
    /// - Empty list should produce a safe no-op command.
    fn executor_build_empty_list() {
        let cmd =
            build_install_command_for_executor(&[], None, false, false).expect("build install");
        assert!(cmd.contains("nothing to install") || cmd.is_empty());
    }

    #[test]
    /// What: Verify command builder handles multiple official packages.
    ///
    /// Inputs:
    /// - Multiple official packages.
    ///
    /// Output:
    /// - Command that installs all packages via pacman.
    ///
    /// Details:
    /// - Multiple packages should be space-separated in the command.
    #[cfg(unix)]
    fn executor_build_multiple_official() {
        let _fixture = crate::privilege_fixture::PrivilegeFixture::new(
            crate::logic::privilege::AuthMode::Prompt,
            false,
        );
        let pkg1 = create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );
        let pkg2 = create_test_package(
            "fd",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );

        let cmd = build_install_command_for_executor(&[pkg1, pkg2], None, false, false)
            .expect("build install");
        assert!(cmd.contains("ripgrep"));
        assert!(cmd.contains("fd"));
        assert!(cmd.contains("sudo pacman -S --needed --noconfirm -- ripgrep fd"));
    }

    #[test]
    /// What: Verify dry-run mode produces echo commands.
    ///
    /// Inputs:
    /// - Package list with `dry_run=true`.
    ///
    /// Output:
    /// - Command that starts with "echo DRY RUN:".
    ///
    /// Details:
    /// - Dry-run should never execute actual install commands.
    fn executor_build_dry_run() {
        let pkg = create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );

        let cmd =
            build_install_command_for_executor(&[pkg], None, true, false).expect("build install");
        assert!(cmd.starts_with("echo DRY RUN:"));
        // In dry-run mode, the command is wrapped in echo, so it may contain the original command text
        // The important thing is that it starts with "echo DRY RUN:" which prevents execution
    }

    #[test]
    /// What: Official installs use plain `pacman -S`; `-Sy` only for the approved retry (A.6).
    ///
    /// Inputs:
    /// - One official package, built for a real run without and with `refresh_sync_db`, and
    ///   for a dry run with `refresh_sync_db`.
    ///
    /// Output:
    /// - Without the flag no `pacman -Sy` appears; with it the refresh runs first and the
    ///   install follows only if the refresh succeeds; the dry run echoes both.
    ///
    /// Details:
    /// - Only builds strings; nothing is executed.
    fn executor_install_refreshes_sync_db_only_on_retry() {
        let pkg = create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );
        let plain =
            build_install_command_for_executor(std::slice::from_ref(&pkg), None, false, false)
                .expect("build install");
        assert!(!plain.contains("pacman -Sy"), "partial upgrade in: {plain}");
        assert!(plain.contains("pacman -S "), "{plain}");

        let retry =
            build_install_command_for_executor(std::slice::from_ref(&pkg), None, false, true)
                .expect("build retry");
        let sync_at = retry.find("pacman -Sy &&").expect("refresh first");
        let install_at = retry.find("pacman -S ").expect("install after refresh");
        assert!(sync_at < install_at, "{retry}");

        let dry = build_install_command_for_executor(&[pkg], None, true, true).expect("build dry");
        assert!(dry.starts_with("echo DRY RUN:"), "{dry}");
        assert!(dry.contains("pacman -Sy"), "{dry}");
    }

    #[test]
    /// What: Verify executor command strings never contain the password (A.2).
    ///
    /// Inputs:
    /// - Install, remove and update builders called with a recognizable password.
    ///
    /// Output:
    /// - No built command string contains the password text.
    ///
    /// Details:
    /// - The command string becomes `bash -c` argv, which `/proc/<pid>/cmdline` exposes to every
    ///   local user; the password must reach sudo through the child's stdin instead.
    fn executor_commands_never_embed_password() {
        let password = "Pw0rd-Secret-123";
        let pkg = create_test_package(
            "ripgrep",
            Source::Official {
                repo: "extra".into(),
                arch: "x86_64".into(),
            },
        );
        let install = build_install_command_for_executor(
            std::slice::from_ref(&pkg),
            Some(password),
            false,
            false,
        )
        .expect("build install");
        let retry = build_install_command_for_executor(&[pkg], Some(password), false, true)
            .expect("build install retry");
        let remove = build_remove_command_for_executor(
            &["ripgrep".to_string()],
            Some(password),
            CascadeMode::Basic,
            false,
        )
        .expect("build remove");
        let tool = crate::logic::privilege::active_tool().expect("privilege tool");
        let update = build_update_command_for_executor(
            &[format!("{} pacman -Syu --noconfirm", tool.binary_name())],
            Some(password),
            false,
        )
        .expect("build update");
        for cmd in [install, retry, remove, update] {
            assert!(
                !cmd.contains(password),
                "password leaked into command: {cmd}"
            );
        }
    }

    #[test]
    /// What: Verify remove command builder creates correct commands without hold tail.
    ///
    /// Inputs:
    /// - Package names, cascade mode, optional password, dry-run flag.
    ///
    /// Output:
    /// - Commands without hold tail, suitable for PTY execution.
    ///
    /// Details:
    /// - Ensures commands are properly formatted and don't include terminal hold prompts.
    fn executor_build_remove_command_variants() {
        use crate::state::modal::CascadeMode;

        let tool = crate::logic::privilege::active_tool().expect("privilege tool");
        let bin = tool.binary_name();
        let names = vec!["test-pkg1".to_string(), "test-pkg2".to_string()];

        // Basic mode without password
        let cmd1 = build_remove_command_for_executor(&names, None, CascadeMode::Basic, false)
            .expect("build remove");
        assert!(
            cmd1.contains(&format!("{bin} pacman -R --noconfirm")),
            "expected '{bin} pacman -R --noconfirm' in: {cmd1}"
        );
        assert!(cmd1.contains("test-pkg1"));
        assert!(cmd1.contains("test-pkg2"));
        assert!(!cmd1.contains("Press any key to close"));

        // Cascade mode with password
        let cmd2 =
            build_remove_command_for_executor(&names, Some("pass"), CascadeMode::Cascade, false)
                .expect("build remove");
        if tool.capabilities().supports_stdin_password {
            assert!(cmd2.contains("printf "), "expected printf in: {cmd2}");
            assert!(
                cmd2.contains(&format!("{bin} -S -p '' pacman -Rs --noconfirm")),
                "expected '{bin} -S -p '' pacman -Rs --noconfirm' in: {cmd2}"
            );
        } else {
            assert!(
                cmd2.contains(&format!("{bin} pacman -Rs --noconfirm")),
                "expected '{bin} pacman -Rs --noconfirm' in: {cmd2}"
            );
        }

        // CascadeWithConfigs mode
        let cmd3 =
            build_remove_command_for_executor(&names, None, CascadeMode::CascadeWithConfigs, false)
                .expect("build remove");
        assert!(
            cmd3.contains(&format!("{bin} pacman -Rns --noconfirm")),
            "expected '{bin} pacman -Rns --noconfirm' in: {cmd3}"
        );

        // Dry run
        let cmd4 = build_remove_command_for_executor(&names, None, CascadeMode::Basic, true)
            .expect("build remove");
        assert!(cmd4.starts_with("echo DRY RUN:"));
        assert!(cmd4.contains("pacman -R --noconfirm"));

        // Empty list
        let cmd5 = build_remove_command_for_executor(&[], None, CascadeMode::Basic, false)
            .expect("build remove");
        assert_eq!(cmd5, "echo nothing to remove");
    }

    #[test]
    /// What: Verify downgrade executor command uses tool-aware execution and unprivileged package check.
    ///
    /// Inputs:
    /// - Non-empty package names list.
    /// - Dry-run and non-dry-run modes.
    ///
    /// Output:
    /// - Dry-run command prefixed with `echo DRY RUN:`.
    /// - Live command that checks `downgrade` availability and runs `<tool> downgrade ...`.
    ///
    /// Details:
    /// - `pacman -Qi downgrade` must remain unprivileged because it is read-only.
    fn executor_build_downgrade_command_uses_unprivileged_qi_check() {
        let names = vec!["linux".to_string(), "linux-headers".to_string()];
        let tool = crate::logic::privilege::active_tool().expect("privilege tool");
        let bin = tool.binary_name();

        let live =
            build_downgrade_command_for_executor(&names, None, false).expect("build downgrade");
        assert!(
            live.contains("pacman -Qi downgrade"),
            "expected unprivileged pacman -Qi check in: {live}"
        );
        assert!(
            live.contains(&format!("{bin} downgrade linux linux-headers")),
            "expected tool-aware downgrade command in: {live}"
        );

        let dry =
            build_downgrade_command_for_executor(&names, None, true).expect("build downgrade");
        assert!(dry.starts_with("echo DRY RUN:"));
        assert!(dry.contains(&format!("{bin} downgrade linux linux-headers")));
    }

    #[test]
    /// What: Without a marker the update chain is the plain `&&` join.
    ///
    /// Inputs:
    /// - Two commands and no marker.
    ///
    /// Output:
    /// - `a && b`, byte-for-byte as before mirror defaults existed.
    ///
    /// Details:
    /// - Guards unrelated update runs against any change in shape.
    fn join_update_commands_without_marker_is_unchanged() {
        let cmds = vec!["a".to_string(), "b".to_string()];
        assert_eq!(join_update_commands(&cmds, None), "a && b");
        assert_eq!(join_update_commands(&[], None), "");
    }

    #[test]
    /// What: With a marker, the marker step sits right after the grouped first command.
    ///
    /// Inputs:
    /// - A first command ending in a comment, a second command and a path with a quote.
    ///
    /// Output:
    /// - The first command is grouped and closed on a new line, the marker path is quoted,
    ///   and the remaining commands follow in order.
    ///
    /// Details:
    /// - Pure string check; nothing runs.
    fn join_update_commands_inserts_quoted_marker_after_first() {
        let cmds = vec!["refresh # note".to_string(), "update".to_string()];
        let marker = std::path::Path::new("/tmp/pac'sea/ok");
        let joined = join_update_commands(&cmds, Some(marker));
        assert_eq!(
            joined,
            "{ refresh # note\n} && { : 2>/dev/null >'/tmp/pac'\"'\"'sea/ok' || :; } && update"
        );
    }

    #[test]
    /// What: Dry runs never receive a marker, so they can never save defaults.
    ///
    /// Inputs:
    /// - A dry-run update with a marker path.
    ///
    /// Output:
    /// - The command contains only `echo DRY RUN:` steps and no marker path.
    ///
    /// Details:
    /// - Dry-run building needs no privilege tool.
    fn update_checkpoint_is_ignored_in_dry_run() {
        let marker = std::path::Path::new("/tmp/pacsea-marker-test/ok");
        let cmd = build_update_command_with_checkpoint(
            &["refresh".to_string(), "update".to_string()],
            None,
            true,
            Some(marker),
        )
        .expect("dry-run update");
        assert!(!cmd.contains("pacsea-marker-test"), "{cmd}");
        assert_eq!(cmd, "echo DRY RUN: 'refresh' && echo DRY RUN: 'update'");
    }
}
