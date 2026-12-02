//! Privilege escalation abstraction for sudo/doas support.
//!
//! # doas capability spike (Phase 0)
//!
//! **Target package:** `opendoas` (Arch: `extra/opendoas`)
//! **Minimum supported behavior:** `OpenDoas` as packaged in Arch Linux repos.
//!
//! ## Supported patterns
//!
//! | Pattern | sudo | doas |
//! |---|---|---|
//! | Non-interactive check | `sudo -n true` | `doas -n true` |
//! | Direct command execution | `sudo <cmd>` | `doas <cmd>` |
//! | Passwordless execution | sudoers `NOPASSWD` | `permit nopass` in `/etc/doas.conf` |
//! | Password via stdin | `sudo -S` reads stdin | **NOT supported** |
//! | Credential refresh | `sudo -v` | **NOT supported** |
//! | Credential invalidation | `sudo -k` | **NOT supported** |
//! | Askpass env var | `SUDO_ASKPASS` | **NOT supported** |
//!
//! ## Implications for Pacsea
//!
//! - When doas requires a password, it prompts via its own terminal interaction.
//! - The in-app password modal **cannot** be used with doas (no stdin pipe support).
//! - Pacsea skips the password modal for doas and lets the spawned terminal handle prompting.
//! - Credential warm-up (`sudo -S -v`) is unavailable for doas.
//! - `doas -n true` works identically to `sudo -n true` for passwordless detection.

use std::fmt;
use std::process::Command;

/// What: Privilege escalation tool supported by Pacsea.
///
/// Inputs: None (enum variant selection).
///
/// Output: Identifies which privilege tool to invoke.
///
/// Details:
/// - `Sudo` uses the standard sudo binary with full feature support
///   (stdin password, credential caching, askpass).
/// - `Doas` uses the `OpenDoas` binary with limited feature support
///   (no stdin password, no credential caching).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivilegeTool {
    /// Standard sudo — full feature support.
    Sudo,
    /// `OpenDoas` — limited feature support (no stdin password pipe, no credential caching).
    Doas,
}

/// What: User-configured privilege tool selection mode parsed from `settings.conf`.
///
/// Inputs: None (enum variant selection).
///
/// Output: Controls how Pacsea selects the privilege escalation tool.
///
/// Details:
/// - `Auto` (default): prefer doas if available on `$PATH`, fall back to sudo.
/// - `Sudo`: always use sudo; fail with actionable error if unavailable.
/// - `Doas`: always use doas; fail with actionable error if unavailable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrivilegeMode {
    /// Auto-detect: prefer doas if available, fall back to sudo.
    #[default]
    Auto,
    /// Always use sudo.
    Sudo,
    /// Always use doas.
    Doas,
}

/// What: Capability flags describing which features a privilege tool supports.
///
/// Inputs: None (populated per tool via [`PrivilegeTool::capabilities`]).
///
/// Output: Boolean flags for each optional capability.
///
/// Details:
/// - sudo supports all capabilities.
/// - doas supports none of these optional capabilities.
/// - Used to route behavior: e.g. skip password modal when stdin pipe is unsupported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct PrivilegeCapabilities {
    /// Tool supports reading password from stdin (`sudo -S`).
    pub supports_stdin_password: bool,
    /// Tool supports credential validation/refresh without running a command (`sudo -v`).
    pub supports_credential_refresh: bool,
    /// Tool supports credential invalidation (`sudo -k`).
    pub supports_credential_invalidation: bool,
    /// Tool supports the `ASKPASS` environment variable (`SUDO_ASKPASS`).
    pub supports_askpass: bool,
}

// ---------------------------------------------------------------------------
// PrivilegeTool implementation
// ---------------------------------------------------------------------------

impl PrivilegeTool {
    /// What: Return the shell binary name for this tool.
    ///
    /// Inputs: None.
    ///
    /// Output: `"sudo"` or `"doas"`.
    ///
    /// Details: Used in command construction and `which` lookups.
    #[must_use]
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Sudo => "sudo",
            Self::Doas => "doas",
        }
    }

    /// What: Return the capability flags for this tool.
    ///
    /// Inputs: None.
    ///
    /// Output: [`PrivilegeCapabilities`] with tool-specific flags.
    ///
    /// Details:
    /// - sudo: all capabilities enabled.
    /// - doas: all capabilities disabled (see module-level docs for rationale).
    #[must_use]
    pub const fn capabilities(self) -> PrivilegeCapabilities {
        match self {
            Self::Sudo => PrivilegeCapabilities {
                supports_stdin_password: true,
                supports_credential_refresh: true,
                supports_credential_invalidation: true,
                supports_askpass: true,
            },
            Self::Doas => PrivilegeCapabilities {
                supports_stdin_password: false,
                supports_credential_refresh: false,
                supports_credential_invalidation: false,
                supports_askpass: false,
            },
        }
    }

    /// What: Check whether this tool's binary exists on `$PATH`.
    ///
    /// Inputs: None.
    ///
    /// Output: `true` if the binary is found.
    ///
    /// Details:
    /// - In integration test context (`PACSEA_INTEGRATION_TEST=1`), honors
    ///   `PACSEA_TEST_PRIVILEGE_AVAILABLE` (comma-separated list, or `"none"`).
    /// - Production: delegates to `which::which`.
    #[must_use]
    pub fn is_available(self) -> bool {
        if is_integration_test_context()
            && let Ok(val) = std::env::var("PACSEA_TEST_PRIVILEGE_AVAILABLE")
        {
            if val == "none" {
                return false;
            }
            return val.split(',').any(|t| t.trim() == self.binary_name());
        }
        which::which(self.binary_name()).is_ok()
    }

    /// What: Check whether passwordless privilege escalation is available.
    ///
    /// Inputs: None.
    ///
    /// Output: `Ok(true)` if non-interactive execution succeeds, `Err` if the check itself fails.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the tool binary cannot be executed (e.g. not installed).
    ///
    /// Details:
    /// - Runs `<tool> -n true` (`-n` = non-interactive, `true` = no-op command).
    /// - Both sudo and doas support the `-n` flag.
    /// - In integration test context, honors `PACSEA_TEST_SUDO_PASSWORDLESS`.
    pub fn check_passwordless(self) -> Result<bool, String> {
        if is_integration_test_context()
            && let Ok(val) = std::env::var("PACSEA_TEST_SUDO_PASSWORDLESS")
        {
            tracing::debug!(
                tool = self.binary_name(),
                val = %val,
                "Using test override for passwordless check"
            );
            return Ok(val == "1");
        }

        let status = Command::new(self.binary_name())
            .args(["-n", "true"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("Failed to check passwordless {}: {e}", self.binary_name()))?;

        Ok(status.success())
    }
}

impl fmt::Display for PrivilegeTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.binary_name())
    }
}

// ---------------------------------------------------------------------------
// PrivilegeMode implementation
// ---------------------------------------------------------------------------

impl PrivilegeMode {
    /// What: Parse a config file value into a `PrivilegeMode`.
    ///
    /// Inputs:
    /// - `val`: Raw config string (e.g. `"auto"`, `"sudo"`, `"doas"`).
    ///
    /// Output: `Some(mode)` on recognized value, `None` otherwise.
    ///
    /// Details: Case-insensitive matching after trim.
    #[must_use]
    pub fn from_config_key(val: &str) -> Option<Self> {
        match val.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "sudo" => Some(Self::Sudo),
            "doas" => Some(Self::Doas),
            _ => None,
        }
    }

    /// What: Return the canonical config key string for this mode.
    ///
    /// Inputs: None.
    ///
    /// Output: `"auto"`, `"sudo"`, or `"doas"`.
    ///
    /// Details: Inverse of [`from_config_key`](Self::from_config_key).
    #[must_use]
    pub const fn as_config_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Sudo => "sudo",
            Self::Doas => "doas",
        }
    }
}

impl fmt::Display for PrivilegeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_config_key())
    }
}

// ---------------------------------------------------------------------------
// AuthMode
// ---------------------------------------------------------------------------

/// What: Authentication strategy for privilege escalation.
///
/// Inputs: None (enum variant selection).
///
/// Output: Controls how Pacsea handles authentication before privileged operations.
///
/// Details:
/// - `Prompt` (default): Pacsea shows its own password modal/prompt and uses stdin password
///   piping (`sudo -S`) for stdin-capable tools.
///   For tools without stdin support (doas), resolver logic coerces this mode to `Interactive`.
/// - `PasswordlessOnly`: Skip password prompt only when `{tool} -n true` succeeds;
///   fall back to `Prompt` otherwise.
/// - `Interactive`: Skip Pacsea's password capture entirely and let the privilege
///   tool handle authentication directly (fingerprint via PAM, terminal password, etc.).
///   Works with both sudo and doas when PAM is configured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthMode {
    /// Pacsea captures the password for stdin-capable tools; non-stdin tools are coerced to interactive.
    #[default]
    Prompt,
    /// Skip password prompt only when passwordless escalation is available.
    PasswordlessOnly,
    /// Let the privilege tool handle authentication interactively (PAM fingerprint, etc.).
    Interactive,
}

impl AuthMode {
    /// What: Parse a config file value into an `AuthMode`.
    ///
    /// Inputs:
    /// - `val`: Raw config string (e.g. `"prompt"`, `"passwordless_only"`, `"interactive"`).
    ///
    /// Output: `Some(mode)` on recognized value, `None` otherwise.
    ///
    /// Details: Case-insensitive matching after trim; accepts underscores and hyphens.
    #[must_use]
    pub fn from_config_key(val: &str) -> Option<Self> {
        match val.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "prompt" => Some(Self::Prompt),
            "passwordless_only" | "passwordless" => Some(Self::PasswordlessOnly),
            "interactive" => Some(Self::Interactive),
            _ => None,
        }
    }

    /// What: Return the canonical config key string for this mode.
    ///
    /// Inputs: None.
    ///
    /// Output: `"prompt"`, `"passwordless_only"`, or `"interactive"`.
    ///
    /// Details: Inverse of [`from_config_key`](Self::from_config_key).
    #[must_use]
    pub const fn as_config_key(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::PasswordlessOnly => "passwordless_only",
            Self::Interactive => "interactive",
        }
    }

    /// What: Whether this mode skips Pacsea's password modal entirely.
    ///
    /// Inputs: None.
    ///
    /// Output: `true` for `Interactive`, `false` for `Prompt` and `PasswordlessOnly`.
    ///
    /// Details:
    /// - `PasswordlessOnly` does not unconditionally skip — it still needs a runtime
    ///   `{tool} -n true` check before skipping.
    /// - `Interactive` always skips the modal because the tool handles auth directly.
    #[must_use]
    pub const fn always_skips_password_modal(self) -> bool {
        matches!(self, Self::Interactive)
    }
}

impl fmt::Display for AuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_config_key())
    }
}

// ---------------------------------------------------------------------------
// Resolver
// ---------------------------------------------------------------------------

/// What: Resolve which privilege tool to use based on the configured mode.
///
/// Inputs:
/// - `mode`: User-configured [`PrivilegeMode`].
///
/// Output: `Ok(tool)` on success, `Err` with actionable message on failure.
///
/// # Errors
///
/// - `Auto`: neither doas nor sudo found on `$PATH`.
/// - `Sudo`/`Doas`: the explicitly requested tool is not on `$PATH`.
///
/// Details:
/// - `Auto` prefers doas over sudo when both are available.
/// - Explicit modes fail fast with a message suggesting config changes.
pub fn resolve_privilege_tool(mode: PrivilegeMode) -> Result<PrivilegeTool, String> {
    match mode {
        PrivilegeMode::Auto => {
            let doas_ok = PrivilegeTool::Doas.is_available();
            let sudo_ok = PrivilegeTool::Sudo.is_available();
            tracing::debug!(
                mode = %mode,
                doas_available = doas_ok,
                sudo_available = sudo_ok,
                "Resolving privilege tool"
            );
            if doas_ok {
                tracing::info!(
                    tool = "doas",
                    reason = "auto: doas preferred when available",
                    "Selected privilege tool"
                );
                Ok(PrivilegeTool::Doas)
            } else if sudo_ok {
                tracing::info!(
                    tool = "sudo",
                    reason = "auto: doas unavailable, falling back",
                    "Selected privilege tool"
                );
                Ok(PrivilegeTool::Sudo)
            } else {
                Err("Neither doas nor sudo found on $PATH. \
                     Install one to perform privileged operations: \
                     `pacman -S sudo` or `pacman -S opendoas`."
                    .to_string())
            }
        }
        PrivilegeMode::Sudo => {
            if PrivilegeTool::Sudo.is_available() {
                tracing::info!(
                    tool = "sudo",
                    reason = "explicit config",
                    "Selected privilege tool"
                );
                Ok(PrivilegeTool::Sudo)
            } else {
                Err(
                    "sudo is not available on $PATH. Install sudo (`pacman -S sudo`) \
                     or change privilege_tool to 'auto' or 'doas' in settings.conf."
                        .to_string(),
                )
            }
        }
        PrivilegeMode::Doas => {
            if PrivilegeTool::Doas.is_available() {
                tracing::info!(
                    tool = "doas",
                    reason = "explicit config",
                    "Selected privilege tool"
                );
                Ok(PrivilegeTool::Doas)
            } else {
                Err(
                    "doas is not available on $PATH. Install opendoas (`pacman -S opendoas`) \
                     or change privilege_tool to 'auto' or 'sudo' in settings.conf."
                        .to_string(),
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Convenience resolver
// ---------------------------------------------------------------------------

/// What: Resolve the privilege tool for a given mode, applying Auto-only fallback policy.
///
/// Inputs:
/// - `mode`: Privilege selection mode (from settings, tests, or callers).
///
/// Output:
/// - `Ok(PrivilegeTool)` when resolution succeeds, including `Ok(Sudo)` after `Auto`
///   resolution failure (with warning logged).
/// - `Err(String)` with an actionable message when `Sudo` or `Doas` mode is set but that
///   binary is missing from `$PATH`.
///
/// Details:
/// - Explicit modes never substitute the other tool; `Auto` may fall back to sudo so
///   behaviour stays lenient when no privilege binary is installed.
fn active_tool_for_mode(mode: PrivilegeMode) -> Result<PrivilegeTool, String> {
    match resolve_privilege_tool(mode) {
        Ok(tool) => Ok(tool),
        Err(err) if mode == PrivilegeMode::Auto => {
            tracing::warn!(
                configured_mode = %mode,
                error = %err,
                fallback = "sudo",
                "Privilege tool auto-resolution failed — falling back to sudo; privileged commands may fail if sudo is missing"
            );
            Ok(PrivilegeTool::Sudo)
        }
        Err(err) => Err(err),
    }
}

/// What: Resolve the privilege tool using the cached application settings.
///
/// Inputs: None (reads `crate::theme::settings().privilege_mode`).
///
/// Output:
/// - `Ok(PrivilegeTool)` for successful resolution, or `Ok(Sudo)` after `Auto` failure
///   (see [`active_tool_for_mode`]).
/// - `Err(String)` when explicit `sudo` or `doas` mode cannot be satisfied.
///
/// Details:
/// - Callers should propagate or display `Err` so misconfiguration is visible.
/// - Same fallback rules as [`active_tool_for_mode`].
///
/// # Errors
///
/// Returns `Err` when [`PrivilegeMode::Sudo`] or [`PrivilegeMode::Doas`] is configured but
/// that tool is not available on `$PATH`. [`PrivilegeMode::Auto`] never errors here: it falls
/// back to [`PrivilegeTool::Sudo`] after logging a warning.
#[must_use = "caller should handle missing explicit privilege tools"]
pub fn active_tool() -> Result<PrivilegeTool, String> {
    let settings = crate::theme::settings();
    active_tool_for_mode(settings.privilege_mode)
}

// ---------------------------------------------------------------------------
// Interactive authentication
// ---------------------------------------------------------------------------

/// What: Run the privilege tool interactively to let the user authenticate.
///
/// Inputs:
/// - `tool`: Resolved privilege tool (sudo or doas).
///
/// Output:
/// - `Ok(true)` if authentication succeeded, `Ok(false)` if it failed.
///
/// # Errors
///
/// Returns `Err` if the tool binary cannot be executed.
///
/// Details:
/// - For sudo: runs `sudo -v` which validates credentials without executing a command.
///   On success, the credential cache is refreshed so subsequent `sudo` calls don't re-prompt.
/// - For doas: runs `doas true` (a no-op command) to trigger authentication.
///   If `persist` is configured in `doas.conf`, subsequent `doas` calls won't re-prompt.
///   Without `persist`, each `doas` invocation will re-prompt (known limitation).
/// - The caller is responsible for ensuring the terminal is in a state where the user
///   can interact with the prompt (e.g. not in TUI raw mode).
pub fn run_interactive_auth(tool: PrivilegeTool) -> Result<bool, String> {
    if is_integration_test_context() {
        tracing::debug!(tool = %tool, "Skipping interactive auth in integration test context");
        return Ok(true);
    }

    let mut cmd = Command::new(tool.binary_name());
    if tool.capabilities().supports_credential_refresh {
        cmd.arg("-v");
    } else {
        cmd.arg("true");
    }

    let status = cmd.status().map_err(|e| {
        format!(
            "Failed to run {} for interactive authentication: {e}",
            tool.binary_name()
        )
    })?;

    Ok(status.success())
}

// ---------------------------------------------------------------------------
// Fingerprint / PAM detection
// ---------------------------------------------------------------------------

/// What: Detect whether the active privilege tool's PAM configuration includes `pam_fprintd`.
///
/// Inputs:
/// - `tool`: Resolved privilege tool (sudo or doas).
///
/// Output:
/// - `true` if `/etc/pam.d/{tool}` exists and contains a reference to `pam_fprintd`.
///
/// Details:
/// - Reads `/etc/pam.d/sudo` or `/etc/pam.d/doas` and checks for `pam_fprintd.so`.
/// - Also checks `/etc/pam.d/system-auth` and `/etc/pam.d/system-local-login` as common
///   include targets where `pam_fprintd` may be configured instead of the tool-specific file.
/// - Informational only — never blocks execution.
/// - Returns `false` on any I/O error (missing file, permission denied).
pub fn detect_pam_fingerprint(tool: PrivilegeTool) -> bool {
    use std::fs;

    let tool_pam_path = format!("/etc/pam.d/{}", tool.binary_name());
    let pam_files = [
        tool_pam_path.as_str(),
        "/etc/pam.d/system-auth",
        "/etc/pam.d/system-local-login",
    ];

    for path in &pam_files {
        if let Ok(contents) = fs::read_to_string(path)
            && contents.contains("pam_fprintd")
        {
            tracing::debug!(path = %path, "Detected pam_fprintd in PAM configuration");
            return true;
        }
    }

    false
}

/// What: Check whether a fingerprint reader is enrolled via `fprintd-list`.
///
/// Inputs:
/// - None.
///
/// Output:
/// - `true` if `fprintd-list` reports at least one enrolled finger.
///
/// Details:
/// - Runs `fprintd-list $USER` and checks the output for enrolled fingerprint entries.
/// - Returns `false` if `fprintd-list` is not installed, the command fails, or no fingers
///   are enrolled.
/// - Does not require root; `fprintd-list` reads enrollment data via D-Bus.
/// - Informational only — never blocks execution.
pub fn detect_fprintd_enrolled() -> bool {
    let username = std::env::var("USER").unwrap_or_default();
    if username.is_empty() {
        return false;
    }

    let output = Command::new("fprintd-list").arg(&username).output();

    match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let has_finger = stdout.lines().any(|line| {
                let trimmed = line.trim().to_lowercase();
                trimmed.contains("left-") || trimmed.contains("right-")
            });
            if has_finger {
                tracing::debug!("fprintd-list reports enrolled fingerprint(s)");
            }
            has_finger
        }
        _ => false,
    }
}

/// What: Cached result of fingerprint availability detection.
///
/// Details:
/// - Combines PAM configuration check and `fprintd-list` enrollment check.
/// - Cached via `OnceLock` since fingerprint availability doesn't change during a session.
static FINGERPRINT_AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// What: Check whether fingerprint authentication appears to be available.
///
/// Inputs:
/// - None (uses the active privilege tool from settings).
///
/// Output:
/// - `true` if both PAM fingerprint integration and an enrolled finger are detected.
///
/// Details:
/// - Result is cached for the lifetime of the process (checked once, never re-checked).
/// - Requires both `pam_fprintd` in the tool's PAM stack AND at least one enrolled finger.
/// - Informational only — used to show a hint in the password modal, never gates execution.
#[must_use]
pub fn is_fingerprint_available() -> bool {
    *FINGERPRINT_AVAILABLE.get_or_init(|| {
        let Ok(tool) = active_tool() else {
            return false;
        };

        let pam_configured = detect_pam_fingerprint(tool);
        if !pam_configured {
            tracing::debug!(tool = %tool, "No pam_fprintd in PAM config for tool");
            return false;
        }

        let enrolled = detect_fprintd_enrolled();
        if !enrolled {
            tracing::debug!("pam_fprintd configured but no enrolled fingerprints found");
        }
        enrolled
    })
}

// ---------------------------------------------------------------------------
// Command builders
// ---------------------------------------------------------------------------

/// What: Build a privilege-escalated command string.
///
/// Inputs:
/// - `tool`: Resolved privilege tool.
/// - `command`: The unprivileged command to wrap.
///
/// Output: Shell string like `"sudo pacman -S foo"` or `"doas pacman -S foo"`.
///
/// Details: Simple prefix — does not handle password piping.
#[must_use]
pub fn build_privilege_command(tool: PrivilegeTool, command: &str) -> String {
    format!("{} {command}", tool.binary_name())
}

/// Name of the non-exported shell variable that holds the password inside Pacsea's shells.
///
/// The executor writes the password as the first line of the child's stdin and the command
/// starts with [`PASSWORD_STDIN_PRELUDE`], which reads it into this variable.
pub const PASSWORD_SHELL_VAR: &str = "__pacsea_pw";

/// Shell prelude that reads the password line from stdin into [`PASSWORD_SHELL_VAR`].
///
/// The variable is a plain shell variable (not exported), so programs started by the shell
/// never inherit it, and `printf` is a bash builtin, so the value never appears in any argv.
/// `unset` comes first because `read` keeps the export attribute of a variable inherited from
/// Pacsea's own environment.
pub const PASSWORD_STDIN_PRELUDE: &str = "unset __pacsea_pw; IFS= read -r __pacsea_pw; ";

/// What: Prefix a shell command with the stdin password prelude.
///
/// Inputs:
/// - `command`: Shell command that references `"$__pacsea_pw"` (via [`build_password_pipe`] or
///   [`build_credential_warmup`]).
///
/// Output:
/// - Command that first reads the password line from stdin, then runs `command`.
///
/// Details:
/// - The caller must write exactly one line (`password` + `\n`) to the child's stdin.
#[must_use]
pub fn with_password_prelude(command: &str) -> String {
    format!("{PASSWORD_STDIN_PRELUDE}{command}")
}

/// What: Build a command that pipes the stdin-supplied password to the privilege tool.
///
/// Inputs:
/// - `tool`: Resolved privilege tool.
/// - `command`: The unprivileged command to wrap.
///
/// Output:
/// - `Some(cmd)` for tools that support stdin password (sudo).
/// - `None` for tools that do not (doas).
///
/// Details:
/// - The password itself is never part of the string: it is read from `"$__pacsea_pw"`, which
///   [`with_password_prelude`] fills from the child's stdin (A.2: argv is world-readable).
/// - `-p ''` suppresses sudo's own prompt so it does not leak into captured output.
#[must_use]
pub fn build_password_pipe(tool: PrivilegeTool, command: &str) -> Option<String> {
    if !tool.capabilities().supports_stdin_password {
        return None;
    }
    Some(format!(
        "printf '%s\\n' \"${PASSWORD_SHELL_VAR}\" | {} -S -p '' {command}",
        tool.binary_name()
    ))
}

/// What: Build a credential warm-up command that caches the stdin-supplied password.
///
/// Inputs:
/// - `tool`: Resolved privilege tool.
///
/// Output:
/// - `Some(cmd)` for tools that support credential refresh (sudo).
/// - `None` for tools that do not (doas).
///
/// Details:
/// - For sudo: `printf '%s\n' "$__pacsea_pw" | sudo -S -p '' -v 2>/dev/null`.
/// - Requires [`with_password_prelude`]; the password is never embedded in the command.
/// - Warms up the credential cache so subsequent sudo calls don't re-prompt.
#[must_use]
pub fn build_credential_warmup(tool: PrivilegeTool) -> Option<String> {
    if !tool.capabilities().supports_credential_refresh {
        return None;
    }
    Some(format!(
        "printf '%s\\n' \"${PASSWORD_SHELL_VAR}\" | {} -S -p '' -v 2>/dev/null",
        tool.binary_name()
    ))
}

/// What: Build a credential invalidation command.
///
/// Inputs:
/// - `tool`: Resolved privilege tool.
///
/// Output:
/// - `Some(cmd)` for tools that support credential invalidation (sudo).
/// - `None` for tools that do not (doas).
///
/// Details:
/// - For sudo: `sudo -k` invalidates cached credentials.
/// - doas has no credential cache to invalidate.
#[must_use]
pub fn build_credential_invalidation(tool: PrivilegeTool) -> Option<String> {
    if !tool.capabilities().supports_credential_invalidation {
        return None;
    }
    Some(format!("{} -k", tool.binary_name()))
}

/// Prompt text passed to `sudo -p` during password validation, used to detect re-prompts.
const VALIDATION_PROMPT_MARKER: &str = "[pacsea-password-check]";

/// Upper bound for one password validation run before the child is killed.
const VALIDATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// What: Count validation prompts in captured stderr.
///
/// Inputs:
/// - `stderr`: Bytes the validation child has written so far.
///
/// Output:
/// - Number of [`VALIDATION_PROMPT_MARKER`] occurrences.
///
/// Details:
/// - A second prompt means the first password was rejected and sudo is asking again.
fn count_prompts(stderr: &[u8]) -> usize {
    String::from_utf8_lossy(stderr)
        .matches(VALIDATION_PROMPT_MARKER)
        .count()
}

/// What: Validate a password against the privilege tool.
///
/// Inputs:
/// - `tool`: Resolved privilege tool.
/// - `password`: Password to validate.
///
/// Output:
/// - `Ok(true)` if valid, `Ok(false)` if invalid.
/// - `Err` if the tool doesn't support stdin password or the check fails.
///
/// # Errors
///
/// - Returns `Err` if the tool does not support stdin password validation.
/// - Returns `Err` if the validation command cannot be executed or times out.
///
/// Details:
/// - Only works for tools with `supports_stdin_password` (currently sudo only).
/// - First invalidates cached credentials, then tests the password.
/// - The password is written to the child's stdin, never passed in argv (A.2).
/// - A rejected password costs one PAM attempt: sudo is killed at its re-prompt (A.4).
pub fn validate_password(tool: PrivilegeTool, password: &str) -> Result<bool, String> {
    if !tool.capabilities().supports_stdin_password {
        return Err(format!(
            "{tool} does not support password validation via stdin. \
             Configure passwordless {tool} or switch to sudo in settings.conf."
        ));
    }

    let bin = tool.binary_name();
    let _ = Command::new(bin)
        .arg("-k")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    check_password_via_stdin(
        bin,
        &["-S", "-p", VALIDATION_PROMPT_MARKER, "-v"],
        password,
        VALIDATION_TIMEOUT,
    )
}

/// What: Run a stdin-authenticating program once and report whether it accepted the password.
///
/// Inputs:
/// - `program`: Program to run (sudo in production, a fake in tests).
/// - `args`: Arguments; must make the program print [`VALIDATION_PROMPT_MARKER`] per prompt.
/// - `password`: Password written as one stdin line.
/// - `timeout`: Upper bound for the whole run.
///
/// Output:
/// - `Ok(true)` when the program exits successfully, `Ok(false)` when it rejects the password.
///
/// # Errors
///
/// - Returns `Err` when the program cannot be started, its pipes fail, or it exceeds `timeout`.
///
/// Details:
/// - Runs with `LC_ALL=C` so prompts and messages are stable.
fn check_password_via_stdin(
    program: &str,
    args: &[&str],
    password: &str,
    timeout: std::time::Duration,
) -> Result<bool, String> {
    use std::io::{Read, Write};

    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to execute {program} validation: {e}"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{program} validation: stderr unavailable"))?;
    // Keep stdin open: closing it makes sudo read EOF at its re-prompt, which PAM records as a
    // second failure (A.4). The child is killed at the second prompt instead.
    let mut stdin = child.stdin.take();
    if let Some(pipe) = stdin.as_mut() {
        let written = pipe
            .write_all(password.as_bytes())
            .and_then(|()| pipe.write_all(b"\n"))
            .and_then(|()| pipe.flush());
        if let Err(e) = written {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{program} validation: could not send password: {e}"
            ));
        }
    }

    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let deadline = std::time::Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(chunk) => {
                seen.extend_from_slice(&chunk);
                if count_prompts(&seen) >= 2 {
                    // Rejected and re-prompting: stop before a second PAM attempt starts.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(false);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{program} validation timed out after {}s",
                    timeout.as_secs()
                ));
            }
        }
    }
    drop(stdin);
    child
        .wait()
        .map(|status| status.success())
        .map_err(|e| format!("{program} validation: wait failed: {e}"))
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// What: Returns true only when running in integration test context.
///
/// Inputs: None (reads env var `PACSEA_INTEGRATION_TEST`).
///
/// Output: `true` if `PACSEA_INTEGRATION_TEST=1` is set, `false` otherwise.
///
/// Details: Guards test-only env overrides so production never honors them.
fn is_integration_test_context() -> bool {
    if !std::env::var("PACSEA_INTEGRATION_TEST").is_ok_and(|v| v == "1") {
        return false;
    }

    // Keep test-only overrides available in integration tests even when they run in
    // release mode (`cargo test --release`), while preventing normal release app runs
    // from honoring these bypass env vars.
    #[cfg(debug_assertions)]
    {
        true
    }

    #[cfg(not(debug_assertions))]
    {
        is_running_cargo_test_binary()
    }
}

/// What: Determine whether the current executable is a Cargo-generated test binary.
///
/// Inputs:
/// - None.
///
/// Output:
/// - `true` when running from `target/*/deps/*` test artifacts, otherwise `false`.
///
/// Details:
/// - Integration tests compile the library without `cfg(test)`, so this runtime check keeps
///   `PACSEA_INTEGRATION_TEST` overrides functional for `cargo test --release`.
/// - Normal `cargo run --release` / installed binaries do not execute from `target/*/deps`.
#[cfg(not(debug_assertions))]
fn is_running_cargo_test_binary() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    exe.components()
        .any(|component| component.as_os_str() == "deps")
}

/// What: Public wrapper for [`is_integration_test_context`].
///
/// Inputs: None.
///
/// Output: `true` when the process is running inside the integration test harness.
///
/// Details: Exposed so `password.rs` can gate test overrides.
#[must_use]
pub fn is_integration_test() -> bool {
    is_integration_test_context()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- PrivilegeTool -------------------------------------------------------

    #[test]
    fn tool_binary_name_sudo() {
        assert_eq!(PrivilegeTool::Sudo.binary_name(), "sudo");
    }

    #[test]
    fn tool_binary_name_doas() {
        assert_eq!(PrivilegeTool::Doas.binary_name(), "doas");
    }

    #[test]
    fn tool_display_matches_binary_name() {
        assert_eq!(format!("{}", PrivilegeTool::Sudo), "sudo");
        assert_eq!(format!("{}", PrivilegeTool::Doas), "doas");
    }

    #[test]
    fn sudo_capabilities_all_enabled() {
        let caps = PrivilegeTool::Sudo.capabilities();
        assert!(caps.supports_stdin_password);
        assert!(caps.supports_credential_refresh);
        assert!(caps.supports_credential_invalidation);
        assert!(caps.supports_askpass);
    }

    #[test]
    fn doas_capabilities_all_disabled() {
        let caps = PrivilegeTool::Doas.capabilities();
        assert!(!caps.supports_stdin_password);
        assert!(!caps.supports_credential_refresh);
        assert!(!caps.supports_credential_invalidation);
        assert!(!caps.supports_askpass);
    }

    // -- PrivilegeMode -------------------------------------------------------

    #[test]
    fn mode_from_config_key_valid() {
        assert_eq!(
            PrivilegeMode::from_config_key("auto"),
            Some(PrivilegeMode::Auto)
        );
        assert_eq!(
            PrivilegeMode::from_config_key("sudo"),
            Some(PrivilegeMode::Sudo)
        );
        assert_eq!(
            PrivilegeMode::from_config_key("doas"),
            Some(PrivilegeMode::Doas)
        );
    }

    #[test]
    fn mode_from_config_key_case_insensitive() {
        assert_eq!(
            PrivilegeMode::from_config_key("AUTO"),
            Some(PrivilegeMode::Auto)
        );
        assert_eq!(
            PrivilegeMode::from_config_key("Sudo"),
            Some(PrivilegeMode::Sudo)
        );
        assert_eq!(
            PrivilegeMode::from_config_key("DOAS"),
            Some(PrivilegeMode::Doas)
        );
    }

    #[test]
    fn mode_from_config_key_with_whitespace() {
        assert_eq!(
            PrivilegeMode::from_config_key("  auto  "),
            Some(PrivilegeMode::Auto)
        );
    }

    #[test]
    fn mode_from_config_key_invalid() {
        assert_eq!(PrivilegeMode::from_config_key(""), None);
        assert_eq!(PrivilegeMode::from_config_key("su"), None);
        assert_eq!(PrivilegeMode::from_config_key("runas"), None);
    }

    #[test]
    fn mode_as_config_key_roundtrip() {
        for mode in [
            PrivilegeMode::Auto,
            PrivilegeMode::Sudo,
            PrivilegeMode::Doas,
        ] {
            let key = mode.as_config_key();
            assert_eq!(PrivilegeMode::from_config_key(key), Some(mode));
        }
    }

    #[test]
    fn mode_default_is_auto() {
        assert_eq!(PrivilegeMode::default(), PrivilegeMode::Auto);
    }

    #[test]
    fn mode_display() {
        assert_eq!(format!("{}", PrivilegeMode::Auto), "auto");
        assert_eq!(format!("{}", PrivilegeMode::Sudo), "sudo");
        assert_eq!(format!("{}", PrivilegeMode::Doas), "doas");
    }

    // -- AuthMode -------------------------------------------------------

    #[test]
    fn auth_mode_from_config_key_valid() {
        assert_eq!(AuthMode::from_config_key("prompt"), Some(AuthMode::Prompt));
        assert_eq!(
            AuthMode::from_config_key("passwordless_only"),
            Some(AuthMode::PasswordlessOnly)
        );
        assert_eq!(
            AuthMode::from_config_key("interactive"),
            Some(AuthMode::Interactive)
        );
    }

    #[test]
    fn auth_mode_from_config_key_case_insensitive() {
        assert_eq!(AuthMode::from_config_key("PROMPT"), Some(AuthMode::Prompt));
        assert_eq!(
            AuthMode::from_config_key("Interactive"),
            Some(AuthMode::Interactive)
        );
        assert_eq!(
            AuthMode::from_config_key("PASSWORDLESS_ONLY"),
            Some(AuthMode::PasswordlessOnly)
        );
    }

    #[test]
    fn auth_mode_from_config_key_hyphen_alias() {
        assert_eq!(
            AuthMode::from_config_key("passwordless-only"),
            Some(AuthMode::PasswordlessOnly)
        );
    }

    #[test]
    fn auth_mode_from_config_key_short_alias() {
        assert_eq!(
            AuthMode::from_config_key("passwordless"),
            Some(AuthMode::PasswordlessOnly)
        );
    }

    #[test]
    fn auth_mode_from_config_key_with_whitespace() {
        assert_eq!(
            AuthMode::from_config_key("  interactive  "),
            Some(AuthMode::Interactive)
        );
    }

    #[test]
    fn auth_mode_from_config_key_invalid() {
        assert_eq!(AuthMode::from_config_key(""), None);
        assert_eq!(AuthMode::from_config_key("fingerprint"), None);
        assert_eq!(AuthMode::from_config_key("password"), None);
    }

    #[test]
    fn auth_mode_as_config_key_roundtrip() {
        for mode in [
            AuthMode::Prompt,
            AuthMode::PasswordlessOnly,
            AuthMode::Interactive,
        ] {
            let key = mode.as_config_key();
            assert_eq!(AuthMode::from_config_key(key), Some(mode));
        }
    }

    #[test]
    fn auth_mode_default_is_prompt() {
        assert_eq!(AuthMode::default(), AuthMode::Prompt);
    }

    #[test]
    fn auth_mode_display() {
        assert_eq!(format!("{}", AuthMode::Prompt), "prompt");
        assert_eq!(
            format!("{}", AuthMode::PasswordlessOnly),
            "passwordless_only"
        );
        assert_eq!(format!("{}", AuthMode::Interactive), "interactive");
    }

    #[test]
    fn auth_mode_always_skips_password_modal() {
        assert!(!AuthMode::Prompt.always_skips_password_modal());
        assert!(!AuthMode::PasswordlessOnly.always_skips_password_modal());
        assert!(AuthMode::Interactive.always_skips_password_modal());
    }

    // -- Resolver (env-controlled) -------------------------------------------

    #[test]
    fn resolve_auto_prefers_doas_when_both_available() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo,doas");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Auto);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(PrivilegeTool::Doas));
    }

    #[test]
    fn resolve_auto_falls_back_to_sudo() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Auto);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(PrivilegeTool::Sudo));
    }

    #[test]
    fn resolve_auto_fails_when_none_available() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "none");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Auto);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        let err = result.expect_err("should fail when no tool available");
        assert!(err.contains("Neither doas nor sudo found"));
    }

    #[test]
    fn resolve_explicit_sudo_succeeds() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Sudo);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(PrivilegeTool::Sudo));
    }

    #[test]
    fn resolve_explicit_sudo_fails_when_missing() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "doas");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Sudo);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert!(result.is_err());
        let err = result.expect_err("should fail when sudo unavailable");
        assert!(err.contains("sudo is not available"));
    }

    #[test]
    fn resolve_explicit_doas_succeeds() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "doas");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Doas);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(PrivilegeTool::Doas));
    }

    #[test]
    fn resolve_explicit_doas_fails_when_missing() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo");
        }
        let result = resolve_privilege_tool(PrivilegeMode::Doas);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert!(result.is_err());
        let err = result.expect_err("should fail when doas unavailable");
        assert!(err.contains("doas is not available"));
    }

    // -- Command builders ----------------------------------------------------

    #[test]
    fn build_privilege_command_sudo() {
        let cmd = build_privilege_command(PrivilegeTool::Sudo, "pacman -S foo");
        assert_eq!(cmd, "sudo pacman -S foo");
    }

    #[test]
    fn build_privilege_command_doas() {
        let cmd = build_privilege_command(PrivilegeTool::Doas, "pacman -S foo");
        assert_eq!(cmd, "doas pacman -S foo");
    }

    #[test]
    fn build_password_pipe_sudo_returns_some() {
        let result = build_password_pipe(PrivilegeTool::Sudo, "pacman -S foo");
        let cmd = result.expect("sudo should support password pipe");
        assert!(cmd.contains("printf "));
        assert!(cmd.contains("sudo -S -p '' pacman -S foo"));
    }

    #[test]
    fn build_password_pipe_doas_returns_none() {
        let result = build_password_pipe(PrivilegeTool::Doas, "pacman -S foo");
        assert!(result.is_none());
    }

    #[test]
    fn build_credential_warmup_sudo_returns_some() {
        let result = build_credential_warmup(PrivilegeTool::Sudo);
        let cmd = result.expect("sudo should support credential warmup");
        assert!(cmd.contains("sudo -S -p '' -v"));
    }

    #[test]
    fn build_credential_warmup_doas_returns_none() {
        let result = build_credential_warmup(PrivilegeTool::Doas);
        assert!(result.is_none());
    }

    #[test]
    fn build_credential_invalidation_sudo_returns_some() {
        let cmd = build_credential_invalidation(PrivilegeTool::Sudo)
            .expect("sudo should support credential invalidation");
        assert_eq!(cmd, "sudo -k");
    }

    #[test]
    fn build_credential_invalidation_doas_returns_none() {
        let result = build_credential_invalidation(PrivilegeTool::Doas);
        assert!(result.is_none());
    }

    // -- Password validation -------------------------------------------------

    #[test]
    fn validate_password_doas_returns_err() {
        let result = validate_password(PrivilegeTool::Doas, "any");
        let err = result.expect_err("doas should not support password validation");
        assert!(err.contains("does not support"));
    }

    // -- Availability (env-controlled) ---------------------------------------

    #[test]
    fn is_available_test_override_none() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "none");
        }
        assert!(!PrivilegeTool::Sudo.is_available());
        assert!(!PrivilegeTool::Doas.is_available());
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    #[test]
    fn is_available_test_override_sudo_only() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo");
        }
        assert!(PrivilegeTool::Sudo.is_available());
        assert!(!PrivilegeTool::Doas.is_available());
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    #[test]
    fn is_available_test_override_both() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo,doas");
        }
        assert!(PrivilegeTool::Sudo.is_available());
        assert!(PrivilegeTool::Doas.is_available());
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    // -- is_integration_test -------------------------------------------------

    #[test]
    fn is_integration_test_when_set() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
        }
        assert!(is_integration_test());
        unsafe {
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    #[test]
    fn is_integration_test_when_unset() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert!(!is_integration_test());
    }

    #[test]
    fn is_integration_test_wrong_value() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "0");
        }
        assert!(!is_integration_test());
        unsafe {
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
    }

    // -- active_tool ---------------------------------------------------------

    #[test]
    fn active_tool_returns_ok_with_sudo_or_doas() {
        let tool = active_tool().expect("active_tool should resolve in this environment");
        assert!(
            tool == PrivilegeTool::Sudo || tool == PrivilegeTool::Doas,
            "active_tool should return Sudo or Doas"
        );
    }

    #[test]
    fn active_tool_for_mode_explicit_doas_errors_when_missing() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "sudo");
        }
        let result = super::active_tool_for_mode(PrivilegeMode::Doas);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        let err = result.expect_err("explicit doas without doas on PATH should error");
        assert!(err.contains("doas is not available"));
    }

    #[test]
    fn active_tool_for_mode_explicit_sudo_errors_when_missing() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "doas");
        }
        let result = super::active_tool_for_mode(PrivilegeMode::Sudo);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        let err = result.expect_err("explicit sudo without sudo on PATH should error");
        assert!(err.contains("sudo is not available"));
    }

    #[test]
    fn active_tool_for_mode_auto_none_falls_back_to_sudo() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_PRIVILEGE_AVAILABLE", "none");
        }
        let result = super::active_tool_for_mode(PrivilegeMode::Auto);
        unsafe {
            std::env::remove_var("PACSEA_TEST_PRIVILEGE_AVAILABLE");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(
            result,
            Ok(PrivilegeTool::Sudo),
            "Auto with no tools should still return Ok(Sudo) after fallback"
        );
    }

    // -- Password validation over stdin -------------------------------------

    /// What: Write an executable fake `sudo` into `dir` that logs argv and stdin attempts.
    ///
    /// Inputs:
    /// - `dir`: Temporary directory.
    ///
    /// Output:
    /// - Path of the fake program.
    ///
    /// Details:
    /// - Mimics `sudo -S -p MARKER -v`: prints the marker, reads a line, accepts `right-pw`,
    ///   otherwise prints "Sorry, try again." and re-prompts up to 3 times. Each read is logged to
    ///   `attempts` as `ok`, `bad` or `eof` (an EOF read is the extra PAM failure in A.4).
    fn fake_sudo(dir: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-sudo");
        let script = format!(
            "#!/bin/bash\nprintf '%s ' \"$@\" > '{d}/argv'\nfor i in 1 2 3; do\n  printf '%s' \"$3\" >&2\n  if ! IFS= read -r pw; then echo eof >> '{d}/attempts'; exit 1; fi\n  if [ \"$pw\" = right-pw ]; then echo ok >> '{d}/attempts'; exit 0; fi\n  echo bad >> '{d}/attempts'; echo 'Sorry, try again.' >&2\ndone\nexit 1\n",
            d = dir.display()
        );
        std::fs::write(&path, script).expect("write fake sudo");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("chmod fake sudo");
        path
    }

    /// What: Verify validation sends the password over stdin, not argv (A.2).
    ///
    /// Inputs:
    /// - Fake sudo and the correct password.
    ///
    /// Output:
    /// - `Ok(true)`; the logged argv does not contain the password.
    ///
    /// Details:
    /// - Previously the password was interpolated into `sh -c` argv.
    #[test]
    fn check_password_via_stdin_keeps_password_out_of_argv() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = fake_sudo(dir.path());
        let ok = check_password_via_stdin(
            fake.to_str().expect("utf8 path"),
            &["-S", "-p", VALIDATION_PROMPT_MARKER, "-v"],
            "right-pw",
            std::time::Duration::from_secs(10),
        );
        assert_eq!(ok, Ok(true));
        let argv = std::fs::read_to_string(dir.path().join("argv")).expect("argv log");
        assert!(!argv.contains("right-pw"), "password in argv: {argv}");
    }

    /// What: Verify a wrong password costs exactly one authentication attempt (A.4).
    ///
    /// Inputs:
    /// - Fake sudo and a wrong password.
    ///
    /// Output:
    /// - `Ok(false)` and exactly one logged attempt (`bad`), with no EOF re-prompt read.
    ///
    /// Details:
    /// - Real sudo re-prompts after a failure; reading EOF there is a second PAM failure, so two
    ///   typos locked the account with faillock `deny=3`.
    #[test]
    fn check_password_via_stdin_wrong_password_is_one_attempt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = fake_sudo(dir.path());
        let ok = check_password_via_stdin(
            fake.to_str().expect("utf8 path"),
            &["-S", "-p", VALIDATION_PROMPT_MARKER, "-v"],
            "wrong-pw",
            std::time::Duration::from_secs(10),
        );
        assert_eq!(ok, Ok(false));
        let attempts = std::fs::read_to_string(dir.path().join("attempts")).expect("attempts log");
        assert_eq!(attempts.lines().collect::<Vec<_>>(), vec!["bad"]);
    }

    // -- Password pipe format ------------------------------------------------

    #[test]
    fn build_password_pipe_uses_printf_not_echo() {
        let result = build_password_pipe(PrivilegeTool::Sudo, "cmd");
        let cmd = result.expect("sudo pipe should return Some");
        assert!(cmd.starts_with("printf "), "should use printf, not echo");
        assert!(cmd.contains("%s\\n"), "should use %s\\n format");
    }

    /// What: Verify the pipe reads the password from the stdin-filled shell variable (A.2).
    ///
    /// Inputs:
    /// - Sudo password pipe and the stdin prelude.
    ///
    /// Output:
    /// - The pipe expands `"$__pacsea_pw"` and the prelude reads that variable from stdin.
    ///
    /// Details:
    /// - The password must never be part of a command string, which becomes world-readable argv.
    #[test]
    fn build_password_pipe_reads_password_from_shell_variable() {
        let cmd = build_password_pipe(PrivilegeTool::Sudo, "pacman -S foo")
            .expect("sudo pipe should return Some");
        assert!(cmd.starts_with(&format!("printf '%s\\n' \"${PASSWORD_SHELL_VAR}\" | ")));
        let full = with_password_prelude(&cmd);
        assert!(full.starts_with(PASSWORD_STDIN_PRELUDE));
        assert!(full.contains(&format!("IFS= read -r {PASSWORD_SHELL_VAR}; ")));
    }

    /// What: An inherited exported `__pacsea_pw` never carries the password to children.
    ///
    /// Inputs:
    /// - `bash -c` with `__pacsea_pw` already exported in its environment, running the
    ///   prelude and a child shell that prints the variable; the password on stdin.
    ///
    /// Output:
    /// - The child sees an empty variable.
    ///
    /// Details:
    /// - `read` keeps an existing export attribute, so the prelude must drop it first
    ///   (Sol review of A.2).
    #[test]
    fn password_prelude_drops_inherited_export() {
        use std::io::Write;
        let script = with_password_prelude(r#"bash -c 'echo "CHILD=[${__pacsea_pw-}]"'"#);
        let mut child = std::process::Command::new("bash")
            .args(["-c", &script])
            .env(PASSWORD_SHELL_VAR, "inherited")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn bash");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"secret-pw\n")
            .expect("write password");
        let output = child.wait_with_output().expect("wait bash");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout.trim(), "CHILD=[]", "child saw: {stdout}");
    }

    #[test]
    fn build_credential_warmup_uses_printf() {
        let result = build_credential_warmup(PrivilegeTool::Sudo);
        let cmd = result.expect("sudo warmup should return Some");
        assert!(cmd.starts_with("printf "), "warmup should use printf");
        assert!(cmd.contains("sudo -S -p '' -v"));
        assert!(cmd.contains("2>/dev/null"));
    }

    // -- Doas command builders -----------------------------------------------

    #[test]
    fn build_privilege_command_doas_format() {
        let cmd = build_privilege_command(PrivilegeTool::Doas, "pacman -Syu --noconfirm");
        assert_eq!(cmd, "doas pacman -Syu --noconfirm");
    }

    #[test]
    fn doas_password_pipe_returns_none() {
        assert!(build_password_pipe(PrivilegeTool::Doas, "cmd").is_none());
    }

    #[test]
    fn doas_credential_warmup_returns_none() {
        assert!(build_credential_warmup(PrivilegeTool::Doas).is_none());
    }

    #[test]
    fn doas_credential_invalidation_returns_none() {
        assert!(build_credential_invalidation(PrivilegeTool::Doas).is_none());
    }

    // -- Passwordless check --------------------------------------------------

    #[test]
    fn check_passwordless_test_override_true() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_SUDO_PASSWORDLESS", "1");
        }
        let result = PrivilegeTool::Sudo.check_passwordless();
        unsafe {
            std::env::remove_var("PACSEA_TEST_SUDO_PASSWORDLESS");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(true));
    }

    #[test]
    fn check_passwordless_test_override_false() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_SUDO_PASSWORDLESS", "0");
        }
        let result = PrivilegeTool::Sudo.check_passwordless();
        unsafe {
            std::env::remove_var("PACSEA_TEST_SUDO_PASSWORDLESS");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(false));
    }

    #[test]
    fn check_passwordless_doas_test_override() {
        let _guard = crate::global_test_mutex_lock();
        unsafe {
            std::env::set_var("PACSEA_INTEGRATION_TEST", "1");
            std::env::set_var("PACSEA_TEST_SUDO_PASSWORDLESS", "1");
        }
        let result = PrivilegeTool::Doas.check_passwordless();
        unsafe {
            std::env::remove_var("PACSEA_TEST_SUDO_PASSWORDLESS");
            std::env::remove_var("PACSEA_INTEGRATION_TEST");
        }
        assert_eq!(result, Ok(true));
    }

    // -- Validate password ---------------------------------------------------

    #[test]
    fn validate_password_doas_returns_unsupported() {
        let result = validate_password(PrivilegeTool::Doas, "any");
        let err = result.expect_err("doas should not support password validation");
        assert!(
            err.contains("does not support"),
            "unexpected error message: {err}"
        );
    }

    // -- Tool symmetry -------------------------------------------------------

    #[test]
    fn both_tools_produce_distinct_commands() {
        let sudo_cmd = build_privilege_command(PrivilegeTool::Sudo, "pacman -S foo");
        let doas_cmd = build_privilege_command(PrivilegeTool::Doas, "pacman -S foo");
        assert_ne!(sudo_cmd, doas_cmd, "sudo and doas commands must differ");
        assert!(sudo_cmd.starts_with("sudo "));
        assert!(doas_cmd.starts_with("doas "));
    }

    #[test]
    fn capabilities_are_complementary() {
        let sudo_caps = PrivilegeTool::Sudo.capabilities();
        let doas_caps = PrivilegeTool::Doas.capabilities();
        assert_ne!(
            sudo_caps.supports_stdin_password, doas_caps.supports_stdin_password,
            "sudo and doas should differ on stdin password support"
        );
    }

    // -- Fingerprint detection ------------------------------------------------

    #[test]
    fn detect_pam_fingerprint_sudo_does_not_panic() {
        // Returns true only if /etc/pam.d/sudo (or system-auth) has pam_fprintd.
        // In CI or most test machines this is false; we verify no panic.
        let _result = detect_pam_fingerprint(PrivilegeTool::Sudo);
    }

    #[test]
    fn detect_pam_fingerprint_doas_does_not_panic() {
        let _result = detect_pam_fingerprint(PrivilegeTool::Doas);
    }

    #[test]
    fn detect_fprintd_enrolled_does_not_panic() {
        let _result = detect_fprintd_enrolled();
    }

    #[test]
    fn is_fingerprint_available_does_not_panic() {
        let _result = is_fingerprint_available();
    }
}
