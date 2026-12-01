//! Faillock status checking and configuration parsing.

use std::process::Command;
use std::time::{Duration, SystemTime};

/// Path of the `pam_faillock` configuration file.
const FAILLOCK_CONF_PATH: &str = "/etc/security/faillock.conf";

/// `faillock.conf(5)` default for `deny`.
const DEFAULT_DENY: u32 = 3;

/// `faillock.conf(5)` default for `fail_interval`, in seconds.
const DEFAULT_FAIL_INTERVAL_SECS: u64 = 900;

/// `faillock.conf(5)` default for `unlock_time`, in seconds.
const DEFAULT_UNLOCK_TIME_SECS: u64 = 600;

/// What: Faillock status information for a user.
///
/// Inputs: None (constructed from faillock command output).
///
/// Output: Status information about failed login attempts.
///
/// Details:
/// - `attempts_used` counts only failures inside the `fail_interval` window,
///   as `pam_faillock` does.
/// - `unlock_time_secs` is `None` when the lock lasts until an admin reset.
#[derive(Debug, Clone)]
pub struct FaillockStatus {
    /// Number of failed attempts inside the current `fail_interval` window.
    pub attempts_used: u32,
    /// Maximum number of failed attempts before lockout.
    pub max_attempts: u32,
    /// Whether the account is currently locked.
    pub is_locked: bool,
    /// Lock length in seconds (`unlock_time`); `None` means locked until reset.
    pub unlock_time_secs: Option<u64>,
    /// Timestamp of the most recent counted failed attempt (if any).
    pub last_failed_timestamp: Option<SystemTime>,
}

impl FaillockStatus {
    /// What: Number of failed password attempts left before faillock locks the account.
    ///
    /// Inputs:
    /// - `self`: Status returned by [`check_faillock_status`].
    ///
    /// Output:
    /// - `Some(n)` with the attempts left, or `None` when lockout is disabled.
    ///
    /// Details:
    /// - `max_attempts == 0` mirrors `deny = 0`, which disables `pam_faillock`
    ///   lockout, so there is no attempt budget to report.
    #[must_use]
    pub const fn remaining_attempts(&self) -> Option<u32> {
        if self.max_attempts == 0 {
            return None;
        }
        Some(self.max_attempts.saturating_sub(self.attempts_used))
    }

    /// What: Instant at which the current lock ends.
    ///
    /// Inputs:
    /// - `self`: Status returned by [`check_faillock_status`].
    ///
    /// Output:
    /// - `Some(instant)` while a timed lock is active; `None` when unlocked,
    ///   when the lock lasts until reset, or when no failure timestamp exists.
    ///
    /// Details:
    /// - `pam_faillock` unlocks `unlock_time` seconds after the latest failure.
    #[must_use]
    pub fn lockout_until(&self) -> Option<SystemTime> {
        if !self.is_locked {
            return None;
        }
        let unlock = Duration::from_secs(self.unlock_time_secs?);
        self.last_failed_timestamp?.checked_add(unlock)
    }
}

/// Highest number of attempts left at which the password prompt warns before typing (B.9).
const PROMPT_WARNING_MAX_ATTEMPTS_LEFT: u32 = 2;

/// What: Pre-typing warning shown in the password prompt when a faillock lock is close.
///
/// Inputs: None (built by [`password_prompt_warning`]).
///
/// Output: Attempts left and the lock length that follows them.
///
/// Details:
/// - `unlock_time_secs` is `None` when the lock lasts until an admin reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaillockAttemptWarning {
    /// Failed attempts left before `pam_faillock` locks the account (at least 1).
    pub attempts_left: u32,
    /// Lock length in seconds (`unlock_time`); `None` means locked until reset.
    pub unlock_time_secs: Option<u64>,
}

/// What: Decide whether the password prompt should warn about an upcoming lock.
///
/// Inputs:
/// - `status`: Status returned by [`check_faillock_status`].
///
/// Output:
/// - `Some(warning)` when 1 or 2 attempts are left; `None` otherwise.
///
/// Details:
/// - No warning when lockout is disabled (`deny = 0`), when the account is already
///   locked (callers show the lockout alert instead), or when more attempts remain.
#[must_use]
pub fn password_prompt_warning(status: &FaillockStatus) -> Option<FaillockAttemptWarning> {
    if status.is_locked {
        return None;
    }
    let attempts_left = status.remaining_attempts()?;
    if attempts_left == 0 || attempts_left > PROMPT_WARNING_MAX_ATTEMPTS_LEFT {
        return None;
    }
    Some(FaillockAttemptWarning {
        attempts_left,
        unlock_time_secs: status.unlock_time_secs,
    })
}

/// What: Refresh the cached faillock warning once each time a password prompt opens.
///
/// Inputs:
/// - `app`: Application state holding the modal and the cached warning.
/// - `read_status`: Reads the current faillock status (runs `faillock` in production).
///
/// Output:
/// - Updates `app.password_prompt_faillock_checked` and
///   `app.password_prompt_faillock_warning`.
///
/// Details:
/// - Reads at most once per opened prompt, so rendering never spawns `faillock`.
/// - Clears the cache when no password prompt is shown, so the next prompt reads afresh.
/// - A failed read leaves no warning: an unknown state shows nothing.
pub fn sync_password_prompt_warning(
    app: &mut crate::state::AppState,
    read_status: impl FnOnce() -> Result<FaillockStatus, String>,
) {
    if !matches!(app.modal, crate::state::Modal::PasswordPrompt { .. }) {
        app.password_prompt_faillock_checked = false;
        app.password_prompt_faillock_warning = None;
        return;
    }
    if app.password_prompt_faillock_checked {
        return;
    }
    app.password_prompt_faillock_checked = true;
    app.password_prompt_faillock_warning = read_status()
        .ok()
        .and_then(|status| password_prompt_warning(&status));
}

/// What: Faillock configuration values.
///
/// Inputs: None (parsed from `/etc/security/faillock.conf`).
///
/// Output: Configuration values for faillock behavior.
///
/// Details:
/// - Field meanings follow `faillock.conf(5)`; both durations are seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaillockConfig {
    /// Maximum number of failed attempts before lockout (`deny`; `0` disables).
    pub deny: u32,
    /// Window in seconds in which consecutive failures are counted (`fail_interval`).
    pub fail_interval_secs: u64,
    /// Lock length in seconds (`unlock_time`); `None` for `0`/`never` (until reset).
    pub unlock_time_secs: Option<u64>,
}

impl Default for FaillockConfig {
    /// What: `pam_faillock` defaults used when the config is missing or silent.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `deny = 3`, `fail_interval = 900`, `unlock_time = 600`.
    ///
    /// Details:
    /// - Values come from `faillock.conf(5)`.
    fn default() -> Self {
        Self {
            deny: DEFAULT_DENY,
            fail_interval_secs: DEFAULT_FAIL_INTERVAL_SECS,
            unlock_time_secs: Some(DEFAULT_UNLOCK_TIME_SECS),
        }
    }
}

/// What: Decide whether the recorded failure count triggers a lockout.
///
/// Inputs:
/// - `attempts`: Number of consecutive failed attempts recorded for the user.
/// - `deny`: Configured `deny` threshold (`0` disables lockout).
///
/// Output:
/// - `true` if the account should currently be considered locked.
///
/// Details:
/// - Mirrors `pam_faillock` semantics: `deny = 0` disables lockout entirely,
///   so the threshold comparison must be skipped in that case.
#[must_use]
const fn lockout_triggered(attempts: u32, deny: u32) -> bool {
    deny > 0 && attempts >= deny
}

/// What: Check faillock status for a user.
///
/// Inputs:
/// - `username`: Username to check faillock status for.
///
/// Output:
/// - `Ok(FaillockStatus)` with status information, or `Err(String)` on error.
///
/// # Errors
///
/// - Returns `Err` if the `faillock` command cannot be executed or exits unsuccessfully;
///   either way the failure count is unknown.
///
/// Details:
/// - Executes `faillock --user <username>` and evaluates the failures against
///   `/etc/security/faillock.conf` at the current time.
pub fn check_faillock_status(username: &str) -> Result<FaillockStatus, String> {
    let config = parse_faillock_config().unwrap_or_default();

    let output = Command::new("faillock")
        .args(["--user", username])
        .output()
        .map_err(|e| format!("Failed to execute faillock command: {e}"))?;
    status_from_faillock_output(
        &output,
        username,
        &config,
        SystemTime::now(),
        &jiff::tz::TimeZone::system(),
    )
}

/// What: Turn the result of `faillock --user <username>` into a status.
///
/// Inputs:
/// - `output`: Captured exit status, stdout and stderr of the command.
/// - `username`: User whose section is read.
/// - `config`: Parsed faillock configuration.
/// - `now`: Current time.
/// - `zone`: Local time zone used by faillock timestamps.
///
/// Output:
/// - `Ok(FaillockStatus)` evaluated from the reported failures.
///
/// # Errors
///
/// - Returns `Err` naming the exit status and stderr when `faillock` exited unsuccessfully
///   (for example no permission to read the tally): the failure count is unknown.
///
/// Details:
/// - Split from [`check_faillock_status`] so the mapping is testable without running
///   `faillock` on the host.
/// - An unknown state must not look like zero failures: with a low `deny` that would
///   invent an "attempts left" count (B.9). Lockout callers treat `Err` as not locked,
///   which is what zero failures meant to them before.
fn status_from_faillock_output(
    output: &std::process::Output,
    username: &str,
    config: &FaillockConfig,
    now: SystemTime,
    zone: &jiff::tz::TimeZone,
) -> Result<FaillockStatus, String> {
    if !output.status.success() {
        return Err(format!(
            "faillock --user {username} exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let output_str = String::from_utf8_lossy(&output.stdout);
    let failures = parse_failure_timestamps(&output_str, username, zone);
    Ok(evaluate_faillock_status(&failures, config, now))
}

/// What: Extract the valid failure timestamps for one user from `faillock` output.
///
/// Inputs:
/// - `output`: Stdout of `faillock --user <username>`.
/// - `username`: User whose section is read.
/// - `zone`: Local time zone used by faillock timestamps.
///
/// Output:
/// - Timestamps of every record marked valid (`V`) in the user's section.
///
/// Details:
/// - Skips the `When Type Source Valid` header and lines that do not start
///   with a date; unparsable timestamps are dropped.
fn parse_failure_timestamps(
    output: &str,
    username: &str,
    zone: &jiff::tz::TimeZone,
) -> Vec<SystemTime> {
    let mut failures = Vec::new();
    let mut in_user_section = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(name) = trimmed.strip_suffix(':') {
            in_user_section = name == username;
            continue;
        }
        let is_valid_record = (trimmed.contains(" V") || trimmed.ends_with('V'))
            && trimmed.chars().take(4).all(|c| c.is_ascii_digit());
        if !in_user_section || !is_valid_record {
            continue;
        }
        if let Some(timestamp) = trimmed
            .get(0..19)
            .and_then(|value| parse_faillock_timestamp(value, zone))
        {
            failures.push(timestamp);
        }
    }
    failures
}

/// What: Evaluate failure records against the faillock configuration.
///
/// Inputs:
/// - `failures`: Timestamps of valid failure records.
/// - `config`: Parsed faillock configuration.
/// - `now`: Current time.
///
/// Output:
/// - The resulting [`FaillockStatus`].
///
/// Details:
/// - Lock state follows `pam_faillock`'s `check_tally`: failures within
///   `fail_interval` of the *latest* failure count toward `deny`, and a timed lock
///   ends `unlock_time` seconds after that latest failure (never for `0`/`never`).
/// - While unlocked, `attempts_used` counts failures within `fail_interval` of
///   `now`, because the next failure makes `pam_faillock` drop older records.
#[must_use]
fn evaluate_faillock_status(
    failures: &[SystemTime],
    config: &FaillockConfig,
    now: SystemTime,
) -> FaillockStatus {
    let window = Duration::from_secs(config.fail_interval_secs);
    let count_within = |anchor: SystemTime| {
        let n = failures
            .iter()
            .filter(|failure| {
                anchor
                    .duration_since(**failure)
                    .map_or(true, |age| age < window)
            })
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    };
    let latest = failures.iter().max().copied();
    let lock_count = latest.map_or(0, count_within);
    let is_locked = lockout_triggered(lock_count, config.deny)
        && match (config.unlock_time_secs, latest) {
            (Some(unlock), Some(last)) => last
                .checked_add(Duration::from_secs(unlock))
                .is_none_or(|until| now <= until),
            _ => true,
        };
    let attempts_used = if is_locked {
        lock_count
    } else {
        count_within(now)
    };
    FaillockStatus {
        attempts_used,
        max_attempts: config.deny,
        is_locked,
        unlock_time_secs: config.unlock_time_secs,
        last_failed_timestamp: latest,
    }
}

/// What: Convert a faillock wall-clock timestamp to a system instant.
///
/// Inputs:
/// - `value`: Timestamp in the persisted faillock format `YYYY-MM-DD HH:MM:SS`.
/// - `zone`: Local time zone used by faillock.
///
/// Output:
/// - A nonnegative system timestamp, or `None` for invalid or out-of-range input.
///
/// Details:
/// - Keeps the existing UTC fallback for ambiguous and nonexistent local times.
fn parse_faillock_timestamp(value: &str, zone: &jiff::tz::TimeZone) -> Option<SystemTime> {
    let dt = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", value).ok()?;
    let timestamp = zone
        .to_ambiguous_timestamp(dt)
        .unambiguous()
        .or_else(|_| {
            dt.to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .map(|utc| utc.timestamp())
        })
        .ok()?;
    let seconds = u64::try_from(timestamp.as_second()).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// What: Parse faillock configuration from `/etc/security/faillock.conf`.
///
/// Inputs: None (reads from system config file).
///
/// Output:
/// - `Ok(FaillockConfig)` with parsed values, or `Err(String)` on error.
///
/// # Errors
///
/// - Never in practice: an unreadable file yields the `pam_faillock` defaults.
///
/// Details:
/// - Delegates parsing to [`parse_faillock_config_str`].
pub fn parse_faillock_config() -> Result<FaillockConfig, String> {
    let Ok(contents) = std::fs::read_to_string(FAILLOCK_CONF_PATH) else {
        return Ok(FaillockConfig::default());
    };
    Ok(parse_faillock_config_str(&contents))
}

/// What: Parse `faillock.conf` contents.
///
/// Inputs:
/// - `contents`: Text of a `faillock.conf(5)` file.
///
/// Output:
/// - Parsed configuration, with defaults for missing or invalid keys.
///
/// Details:
/// - Reads `deny`, `fail_interval` and `unlock_time` (all seconds).
/// - `unlock_time = 0` or `unlock_time = never` means locked until reset.
/// - Ignores full-line and inline `#` comments and unknown keys.
#[must_use]
pub fn parse_faillock_config_str(contents: &str) -> FaillockConfig {
    let mut config = FaillockConfig::default();
    for line in contents.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "deny" => {
                if let Ok(deny) = value.parse() {
                    config.deny = deny;
                }
            }
            "fail_interval" => {
                if let Ok(secs) = value.parse() {
                    config.fail_interval_secs = secs;
                }
            }
            "unlock_time" => {
                if value == "never" {
                    config.unlock_time_secs = None;
                } else if let Ok(secs) = value.parse::<u64>() {
                    config.unlock_time_secs = (secs > 0).then_some(secs);
                }
            }
            _ => {}
        }
    }
    config
}

/// What: Check if user is locked out and return lockout message if so.
///
/// Inputs:
/// - `username`: Username to check.
/// - `app`: Application state for translations.
///
/// Output:
/// - `Some(message)` if user is locked out, `None` otherwise.
///
/// Details:
/// - Shows the remaining lock time when the lock is timed, otherwise the
///   reset instructions only.
/// - Returns `None` if not locked or if check fails.
#[must_use]
pub fn get_lockout_message_if_locked(
    username: &str,
    app: &crate::state::AppState,
) -> Option<String> {
    let status = check_faillock_status(username).ok()?;
    if !status.is_locked {
        return None;
    }
    let remaining = status
        .lockout_until()
        .and_then(|until| remaining_lockout_minutes(until, SystemTime::now()));
    Some(remaining.map_or_else(
        || crate::i18n::t_fmt1(app, "app.modals.alert.account_locked", username),
        |minutes| {
            crate::i18n::t_fmt(
                app,
                "app.modals.alert.account_locked_with_time",
                &[&username as &dyn std::fmt::Display, &minutes],
            )
        },
    ))
}

/// What: Whole minutes left until a lock ends, rounded up.
///
/// Inputs:
/// - `lockout_until`: Instant at which the lock ends.
/// - `now`: Current time.
///
/// Output:
/// - `Some(minutes)` (at least 1) while the lock is active, `None` once it ended.
///
/// Details:
/// - Rounds up so the display never shows `0 min` for an active lock.
#[must_use]
pub fn remaining_lockout_minutes(lockout_until: SystemTime, now: SystemTime) -> Option<u32> {
    let remaining = lockout_until.duration_since(now).ok()?.as_secs();
    if remaining == 0 {
        return None;
    }
    Some(u32::try_from(remaining.div_ceil(60)).unwrap_or(u32::MAX))
}

/// What: Check faillock status and calculate lockout information for display.
///
/// Inputs:
/// - `username`: Username to check.
///
/// Output:
/// - Tuple of `(is_locked, lockout_until, remaining_minutes)`.
///
/// Details:
/// - A lock without an end (`unlock_time = 0`/`never`, or no timestamp)
///   returns `(true, None, None)`.
#[must_use]
pub fn get_lockout_info(username: &str) -> (bool, Option<SystemTime>, Option<u32>) {
    let Ok(status) = check_faillock_status(username) else {
        return (false, None, None);
    };
    if !status.is_locked {
        return (false, None, None);
    }
    let until = status.lockout_until();
    let remaining = until.and_then(|until| remaining_lockout_minutes(until, SystemTime::now()));
    (true, until, remaining)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What: Preserve faillock's local timestamp and UTC fallback behavior.
    ///
    /// Inputs: Fixed offsets and New York DST gap/fold dates from 2024.
    /// Output: Exact system instants, or no timestamp for invalid input.
    /// Details: Uses explicit zones and expected UTC dates, independent of host configuration.
    #[test]
    fn faillock_timestamp_preserves_local_time_and_dst_fallback() {
        let zone = jiff::tz::TimeZone::fixed(jiff::tz::Offset::constant(2));
        let expected = "2024-03-01T10:34:56Z"
            .parse::<jiff::Timestamp>()
            .expect("instant");
        assert_eq!(
            parse_faillock_timestamp("2024-03-01 12:34:56", &zone),
            Some(expected.try_into().expect("system timestamp"))
        );
        let ny = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").expect("fixed DST rules");
        for (input, expected) in [
            ("2024-03-10 02:30:00", "2024-03-10T02:30:00Z"),
            ("2024-11-03 01:30:00", "2024-11-03T01:30:00Z"),
            ("2024-07-01 12:00:00", "2024-07-01T16:00:00Z"),
        ] {
            let expected = expected.parse::<jiff::Timestamp>().expect("instant");
            assert_eq!(
                parse_faillock_timestamp(input, &ny),
                Some(expected.try_into().expect("system timestamp"))
            );
        }
        assert_eq!(parse_faillock_timestamp("invalid", &zone), None);
        assert_eq!(parse_faillock_timestamp("1969-01-01 00:00:00", &zone), None);
    }

    #[test]
    /// What: Config parsing reads `unlock_time` and treats durations as seconds.
    ///
    /// Inputs:
    /// - A config with only `fail_interval = 900`, and one with every key set.
    ///
    /// Output:
    /// - The `unlock_time` default of 600 s, and the explicit values.
    ///
    /// Details:
    /// - Regression test for A.5: the old parser ignored `unlock_time` and
    ///   used `fail_interval` (minutes) as the lock length.
    fn parse_config_reads_unlock_time_in_seconds() {
        let config = parse_faillock_config_str("fail_interval = 900\n");
        assert_eq!(
            config,
            FaillockConfig {
                deny: 3,
                fail_interval_secs: 900,
                unlock_time_secs: Some(600),
            }
        );
        let config = parse_faillock_config_str(
            "# comment\ndeny = 5 # inline\nfail_interval=120\nunlock_time = 30\neven_deny_root\n",
        );
        assert_eq!(
            config,
            FaillockConfig {
                deny: 5,
                fail_interval_secs: 120,
                unlock_time_secs: Some(30),
            }
        );
    }

    #[test]
    /// What: `unlock_time = 0` and `never` mean locked until reset.
    ///
    /// Inputs:
    /// - Configs with `unlock_time = 0`, `never`, and a commented-out value.
    ///
    /// Output:
    /// - `None` for the first two, the 600 s default for the commented one.
    ///
    /// Details:
    /// - Matches `faillock.conf(5)`.
    fn parse_config_unlock_time_never() {
        assert_eq!(
            parse_faillock_config_str("unlock_time = 0").unlock_time_secs,
            None
        );
        assert_eq!(
            parse_faillock_config_str("unlock_time = never").unlock_time_secs,
            None
        );
        assert_eq!(
            parse_faillock_config_str("# unlock_time = 0").unlock_time_secs,
            Some(600)
        );
    }

    /// What: Build failure timestamps a number of seconds before `now`.
    ///
    /// Inputs:
    /// - `now`: Reference time.
    /// - `ages`: Seconds before `now` for each failure.
    ///
    /// Output:
    /// - One timestamp per age.
    ///
    /// Details:
    /// - Keeps the status tests independent of the host clock.
    fn failures_ago(now: SystemTime, ages: &[u64]) -> Vec<SystemTime> {
        ages.iter()
            .map(|age| now - Duration::from_secs(*age))
            .collect()
    }

    #[test]
    /// What: The lock ends `unlock_time` seconds after the last failure.
    ///
    /// Inputs:
    /// - Three failures, the latest 60 s ago, with the default config.
    /// - The same failures with the latest 601 s ago.
    ///
    /// Output:
    /// - Locked with 9 minutes left, then unlocked.
    ///
    /// Details:
    /// - Reproduces the A.5 report: the old code showed a 15-minute lock and
    ///   kept counting down after `sudo` already worked again.
    fn lock_uses_unlock_time_from_last_failure() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let config = FaillockConfig::default();

        let status = evaluate_faillock_status(&failures_ago(now, &[80, 70, 60]), &config, now);
        assert!(status.is_locked);
        let until = status.lockout_until().expect("timed lock");
        assert_eq!(until, now + Duration::from_secs(540));
        assert_eq!(remaining_lockout_minutes(until, now), Some(9));

        let status = evaluate_faillock_status(&failures_ago(now, &[621, 611, 601]), &config, now);
        assert!(!status.is_locked);
        assert_eq!(status.lockout_until(), None);
    }

    #[test]
    /// What: Only failures inside `fail_interval` count toward `deny`.
    ///
    /// Inputs:
    /// - Two old failures (1000 s ago) and one recent failure, default config.
    ///
    /// Output:
    /// - One attempt used, not locked.
    ///
    /// Details:
    /// - `pam_faillock` ignores failures older than `fail_interval` (900 s).
    fn failures_outside_fail_interval_do_not_count() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let status = evaluate_faillock_status(
            &failures_ago(now, &[1000, 1000, 10]),
            &FaillockConfig::default(),
            now,
        );
        assert_eq!(status.attempts_used, 1);
        assert_eq!(status.remaining_attempts(), Some(2));
        assert!(!status.is_locked);
    }

    #[test]
    /// What: The lock count is anchored to the latest failure, like `pam_faillock`.
    ///
    /// Inputs:
    /// - Failures at 0 s, 400 s and 800 s; evaluated at 901 s with defaults.
    ///
    /// Output:
    /// - Still locked until 1400 s (latest failure + `unlock_time`).
    ///
    /// Details:
    /// - Regression test for the Sol review of A.5: counting relative to `now`
    ///   dropped the first failure and reported the account unlocked.
    fn lock_window_anchored_to_latest_failure() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let status = evaluate_faillock_status(
            &failures_ago(now, &[901, 501, 101]),
            &FaillockConfig::default(),
            now,
        );
        assert!(status.is_locked);
        assert_eq!(status.lockout_until(), Some(now + Duration::from_secs(499)));
        assert_eq!(status.remaining_attempts(), Some(0));
    }

    #[test]
    /// What: `unlock_time = never` keeps the account locked with no end time.
    ///
    /// Inputs:
    /// - Three failures 800 s and 5000 s ago with `unlock_time` set to `None`.
    ///
    /// Output:
    /// - Locked, with no `lockout_until`.
    ///
    /// Details:
    /// - The UI then shows the reset instructions without a countdown.
    fn never_unlock_has_no_end_time() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let config = FaillockConfig {
            unlock_time_secs: None,
            ..FaillockConfig::default()
        };
        for age in [800, 5000] {
            let status = evaluate_faillock_status(&failures_ago(now, &[age; 3]), &config, now);
            assert!(status.is_locked, "age {age}");
            assert_eq!(status.lockout_until(), None);
        }
    }

    #[test]
    /// What: Remaining minutes round up and stop at the lock end.
    ///
    /// Inputs:
    /// - Lock ends 61 s, 60 s, 0 s and -5 s from `now`.
    ///
    /// Output:
    /// - `Some(2)`, `Some(1)`, `None`, `None`.
    ///
    /// Details:
    /// - An active lock never displays as `0 min`.
    fn remaining_minutes_round_up() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert_eq!(
            remaining_lockout_minutes(now + Duration::from_secs(61), now),
            Some(2)
        );
        assert_eq!(
            remaining_lockout_minutes(now + Duration::from_secs(60), now),
            Some(1)
        );
        assert_eq!(remaining_lockout_minutes(now, now), None);
        assert_eq!(
            remaining_lockout_minutes(now - Duration::from_secs(5), now),
            None
        );
    }

    #[test]
    /// What: Parse failure records for one user from `faillock` output.
    ///
    /// Inputs:
    /// - Output with two users, a header line, a valid and an invalid record.
    ///
    /// Output:
    /// - Only the valid record of the requested user.
    ///
    /// Details:
    /// - Uses UTC so the expected instant is host-independent.
    fn parse_failure_timestamps_reads_only_valid_user_records() {
        let output = "alice:\nWhen                Type  Source                                           Valid\n2024-03-01 12:00:00 TTY   /dev/pts/1                                           V\n2024-03-01 12:00:05 TTY   /dev/pts/1                                           I\nbob:\nWhen                Type  Source                                           Valid\n2024-03-01 13:00:00 TTY   /dev/pts/2                                           V\n";
        let failures = parse_failure_timestamps(output, "alice", &jiff::tz::TimeZone::UTC);
        let expected: SystemTime = "2024-03-01T12:00:00Z"
            .parse::<jiff::Timestamp>()
            .expect("instant")
            .try_into()
            .expect("system timestamp");
        assert_eq!(failures, vec![expected]);
    }

    #[test]
    /// What: Test faillock status checking handles errors gracefully.
    ///
    /// Inputs:
    /// - Username that may or may not have faillock entries.
    ///
    /// Output:
    /// - Returns status without panicking.
    ///
    /// Details:
    /// - Verifies the function handles various error cases.
    fn test_check_faillock_status_handles_errors() {
        let username = std::env::var("USER").unwrap_or_else(|_| "testuser".to_string());
        let result = check_faillock_status(&username);
        // Should return Ok or handle errors gracefully
        if let Ok(status) = result {
            // `max_attempts` may legitimately be 0 (`deny = 0` disables lockout).
            assert!(status.unlock_time_secs.is_none_or(|secs| secs > 0));
        } else {
            // Error is acceptable (e.g., faillock not configured)
        }
    }

    #[test]
    /// What: Test faillock status structure.
    ///
    /// Inputs:
    /// - Username.
    ///
    /// Output:
    /// - Returns status with all fields populated.
    ///
    /// Details:
    /// - Verifies that the status struct contains all expected fields.
    fn test_faillock_status_structure() {
        let username = std::env::var("USER").unwrap_or_else(|_| "testuser".to_string());
        if let Ok(status) = check_faillock_status(&username) {
            // Verify all fields are present
            let _ = status.attempts_used;
            let _ = status.max_attempts;
            let _ = status.is_locked;
            let _ = status.unlock_time_secs;
            // Just verify the struct can be accessed
        }
    }

    #[test]
    /// What: `deny = 0` never triggers a lockout.
    ///
    /// Inputs:
    /// - Zero and non-zero failure counts with `deny = 0`.
    ///
    /// Output:
    /// - `lockout_triggered` returns `false` for every count.
    ///
    /// Details:
    /// - Regression test for #169: `pam_faillock` treats `deny = 0` as disabled.
    fn deny_zero_disables_lockout() {
        assert!(!lockout_triggered(0, 0));
        assert!(!lockout_triggered(5, 0));
    }

    #[test]
    /// What: A positive `deny` still locks at the threshold.
    ///
    /// Inputs:
    /// - Failure counts below, at, and above `deny = 3`.
    ///
    /// Output:
    /// - `false` below the threshold, `true` at or above it.
    ///
    /// Details:
    /// - Guards the normal lockout path against the `deny = 0` change.
    fn deny_threshold_still_works() {
        assert!(!lockout_triggered(2, 3));
        assert!(lockout_triggered(3, 3));
        assert!(lockout_triggered(4, 3));
    }

    /// What: Build a `FaillockStatus` for attempt-budget tests.
    ///
    /// Inputs:
    /// - `attempts_used`: Recorded failures.
    /// - `max_attempts`: Configured `deny` value.
    ///
    /// Output:
    /// - An unlocked status with no timestamp.
    ///
    /// Details:
    /// - Avoids reading the host's faillock state in unit tests.
    const fn status_with(attempts_used: u32, max_attempts: u32) -> FaillockStatus {
        FaillockStatus {
            attempts_used,
            max_attempts,
            is_locked: false,
            unlock_time_secs: Some(600),
            last_failed_timestamp: None,
        }
    }

    #[test]
    /// What: `deny = 0` reports no attempt budget.
    ///
    /// Inputs:
    /// - Status with `max_attempts = 0` and zero or more failures.
    ///
    /// Output:
    /// - `remaining_attempts` returns `None`.
    ///
    /// Details:
    /// - Without this, the password prompt says "0 attempts remaining" on
    ///   systems that disabled lockout.
    fn remaining_attempts_none_when_lockout_disabled() {
        assert_eq!(status_with(0, 0).remaining_attempts(), None);
        assert_eq!(status_with(2, 0).remaining_attempts(), None);
    }

    #[test]
    /// What: A positive `deny` reports the attempts left.
    ///
    /// Inputs:
    /// - Status with `max_attempts = 3` and 1 or 5 failures.
    ///
    /// Output:
    /// - `Some(2)` for 1 failure, `Some(0)` once the budget is spent.
    ///
    /// Details:
    /// - Saturates instead of underflowing past the threshold.
    fn remaining_attempts_counts_down_when_lockout_enabled() {
        assert_eq!(status_with(1, 3).remaining_attempts(), Some(2));
        assert_eq!(status_with(5, 3).remaining_attempts(), Some(0));
    }

    #[test]
    /// What: The password prompt warns only when 1 or 2 attempts are left.
    ///
    /// Inputs:
    /// - `deny = 3` statuses with 0, 1, 2 and 3 failures; `deny = 0`; a locked status.
    ///
    /// Output:
    /// - A warning for 2 and 1 attempts left carrying `unlock_time`; none otherwise.
    ///
    /// Details:
    /// - B.9: a fresh account (3 left), disabled lockout and an active lock show nothing.
    fn password_prompt_warning_only_when_lock_is_close() {
        assert_eq!(password_prompt_warning(&status_with(0, 3)), None);
        assert_eq!(
            password_prompt_warning(&status_with(1, 3)),
            Some(FaillockAttemptWarning {
                attempts_left: 2,
                unlock_time_secs: Some(600),
            })
        );
        assert_eq!(
            password_prompt_warning(&status_with(2, 3)).map(|w| w.attempts_left),
            Some(1)
        );
        assert_eq!(password_prompt_warning(&status_with(3, 3)), None);
        assert_eq!(password_prompt_warning(&status_with(2, 0)), None);
        let mut locked = status_with(3, 3);
        locked.is_locked = true;
        assert_eq!(password_prompt_warning(&locked), None);
    }

    #[test]
    /// What: The prompt warning is read once per opened prompt and reset after it closes.
    ///
    /// Inputs:
    /// - No modal, then a password prompt synced twice, then a failed read, then no modal.
    ///
    /// Output:
    /// - One read per opening; an unknown state leaves no warning; closing clears the cache.
    ///
    /// Details:
    /// - Uses an injected reader so the host's faillock state is never read.
    fn sync_password_prompt_warning_reads_once_per_prompt() {
        let mut app = crate::state::AppState::default();
        let mut reads = 0;
        sync_password_prompt_warning(&mut app, || {
            reads += 1;
            Ok(status_with(1, 3))
        });
        assert_eq!(reads, 0);

        app.modal = crate::state::Modal::PasswordPrompt {
            purpose: crate::state::modal::PasswordPurpose::Install,
            items: Vec::new(),
            input: crate::state::SecureString::default(),
            cursor: 0,
            error: None,
        };
        for _ in 0..2 {
            sync_password_prompt_warning(&mut app, || {
                reads += 1;
                Ok(status_with(1, 3))
            });
        }
        assert_eq!(reads, 1);
        assert_eq!(
            app.password_prompt_faillock_warning
                .map(|w| w.attempts_left),
            Some(2)
        );

        let prompt = std::mem::take(&mut app.modal);
        sync_password_prompt_warning(&mut app, || Err("faillock missing".to_string()));
        assert!(!app.password_prompt_faillock_checked);
        assert_eq!(app.password_prompt_faillock_warning, None);

        app.modal = prompt;
        sync_password_prompt_warning(&mut app, || Err("faillock missing".to_string()));
        assert!(app.password_prompt_faillock_checked);
        assert_eq!(app.password_prompt_faillock_warning, None);
    }

    /// What: Captured `faillock` output with the given exit code.
    ///
    /// Inputs:
    /// - `code`: Process exit code.
    /// - `stdout`, `stderr`: Captured streams.
    ///
    /// Output:
    /// - `std::process::Output` as `Command::output` would return it.
    ///
    /// Details:
    /// - Unix wait status encodes the exit code in the second byte.
    #[cfg(unix)]
    fn faillock_output(code: i32, stdout: &str, stderr: &str) -> std::process::Output {
        use std::os::unix::process::ExitStatusExt;
        std::process::Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    /// What: Open a password prompt and sync its faillock warning from captured output.
    ///
    /// Inputs:
    /// - `output`: Captured `faillock` result.
    /// - `deny`: Configured `deny` threshold.
    ///
    /// Output:
    /// - The cached prompt warning after one sync.
    ///
    /// Details:
    /// - Feeds the production output mapping through the injected reader, so the host's
    ///   `faillock` is never run.
    #[cfg(unix)]
    fn prompt_warning_from_output(
        output: &std::process::Output,
        deny: u32,
    ) -> Option<FaillockAttemptWarning> {
        let config = FaillockConfig {
            deny,
            ..FaillockConfig::default()
        };
        let mut app = crate::state::AppState {
            modal: crate::state::Modal::PasswordPrompt {
                purpose: crate::state::modal::PasswordPurpose::Install,
                items: Vec::new(),
                input: crate::state::SecureString::default(),
                cursor: 0,
                error: None,
            },
            ..crate::state::AppState::default()
        };
        sync_password_prompt_warning(&mut app, || {
            status_from_faillock_output(
                output,
                "alice",
                &config,
                SystemTime::now(),
                &jiff::tz::TimeZone::UTC,
            )
        });
        assert!(app.password_prompt_faillock_checked);
        app.password_prompt_faillock_warning
    }

    #[cfg(unix)]
    #[test]
    /// What: A failed `faillock` command is an unknown state and shows no prompt warning.
    ///
    /// Inputs:
    /// - Exit code 1 with a permission error, with `deny = 1` and `deny = 2`; then a
    ///   successful run with no failures and `deny = 2`.
    ///
    /// Output:
    /// - The failed run maps to `Err` and leaves no warning; the successful run still warns
    ///   that 2 attempts are left.
    ///
    /// Details:
    /// - Regression test for B.9: a failed command used to count as zero failures, so a low
    ///   `deny` showed an invented "1/2 attempts left".
    fn failed_faillock_command_hides_prompt_warning() {
        let failed = faillock_output(
            1,
            "",
            "faillock: Error accessing tally file: Permission denied",
        );
        for deny in [1, 2] {
            assert_eq!(
                prompt_warning_from_output(&failed, deny),
                None,
                "deny = {deny}"
            );
        }

        assert!(
            status_from_faillock_output(
                &failed,
                "alice",
                &FaillockConfig::default(),
                SystemTime::now(),
                &jiff::tz::TimeZone::UTC,
            )
            .is_err()
        );
        let clean = faillock_output(0, "alice:\nWhen                Type  Source   Valid\n", "");
        assert_eq!(
            prompt_warning_from_output(&clean, 2).map(|warning| warning.attempts_left),
            Some(2)
        );
    }
}
