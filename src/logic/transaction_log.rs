//! What a Pacsea run actually changed, read from libalpm's `pacman.log` (A.16).
//!
//! Requested items miss pulled dependencies, AUR helper transactions and full system
//! updates. libalpm writes a locale-independent action log, so Pacsea records where the log
//! ended when a package run was dispatched and parses the slice written until the run ended.
//!
//! The parsers in this module are pure; only [`TransactionWindow::capture`],
//! [`current_log_end`], [`read_delta`] and [`pacman_log_path`] touch the file system.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Largest log slice Pacsea reads for one run. A full system update writes a few hundred
/// KiB; anything larger is treated as unreadable instead of being loaded into memory.
const MAX_DELTA_BYTES: u64 = 16 * 1024 * 1024;

/// What: Package operation kinds that open a transaction window.
///
/// Inputs:
/// - Derived from the dispatched `ExecutorRequest`.
///
/// Output:
/// - Stored on the open window and the closed record.
///
/// Details:
/// - Restart-services, scans and custom commands never open a window, so they cannot
///   replace the record of the last package run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionKind {
    /// `ExecutorRequest::Install`.
    Install,
    /// `ExecutorRequest::Remove`.
    Remove,
    /// `ExecutorRequest::Update` (system update legs, repository apply commands).
    Update,
    /// `ExecutorRequest::Downgrade`.
    Downgrade,
}

/// What: Position of `pacman.log` when a package run was dispatched.
///
/// Inputs:
/// - Captured with one `stat` in the executor dispatch function.
///
/// Output:
/// - Start of the slice parsed when the run ends.
///
/// Details:
/// - `inode` detects log rotation between start and end; the slice is then unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionWindow {
    /// Log file that was measured.
    pub log_path: PathBuf,
    /// Inode of the log file at capture time (0 on platforms without inodes).
    pub inode: u64,
    /// File length at capture time; the run's lines start here.
    pub start_offset: u64,
}

impl TransactionWindow {
    /// What: Record where `log_path` currently ends.
    ///
    /// Inputs:
    /// - `log_path`: The pacman log file.
    ///
    /// Output:
    /// - `Some(window)` when the file can be stat'ed; `None` otherwise (no window, the
    ///   summary falls back to the requested items).
    ///
    /// Details:
    /// - One `stat`, no read; safe to call on the UI thread.
    #[must_use]
    pub fn capture(log_path: &Path) -> Option<Self> {
        let (inode, len) = stat_log(log_path)?;
        Some(Self {
            log_path: log_path.to_path_buf(),
            inode,
            start_offset: len,
        })
    }
}

/// What: Read the inode and length of a file.
///
/// Inputs:
/// - `path`: File to stat.
///
/// Output:
/// - `(inode, len)`, or `None` when the file cannot be stat'ed.
///
/// Details:
/// - The inode is 0 on non-Unix platforms, where rotation cannot be detected this way.
fn stat_log(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some((inode, meta.len()))
}

/// What: Current end of the log file named by a window.
///
/// Inputs:
/// - `window`: The open window.
///
/// Output:
/// - File length now, or `None` when the file cannot be stat'ed.
///
/// Details:
/// - Used as `end_offset` when the window closes; [`read_delta`] validates it.
#[must_use]
pub fn current_log_end(window: &TransactionWindow) -> Option<u64> {
    stat_log(&window.log_path).map(|(_, len)| len)
}

/// What: One recognized libalpm action line.
///
/// Inputs:
/// - Produced by [`parse_alpm_events`].
///
/// Output:
/// - Input for [`net_changes`] and transaction attribution.
///
/// Details:
/// - Names and versions were validated before the event was created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlpmEvent {
    /// `[ALPM] transaction started`.
    TransactionStarted,
    /// `[ALPM] transaction completed`.
    TransactionCompleted,
    /// `[ALPM] transaction failed`.
    TransactionFailed,
    /// `[ALPM] installed <name> (<version>)`.
    Installed {
        /// Package name.
        name: String,
        /// Installed version.
        version: String,
    },
    /// `[ALPM] removed <name> (<version>)`.
    Removed {
        /// Package name.
        name: String,
        /// Removed version.
        version: String,
    },
    /// `[ALPM] upgraded <name> (<from> -> <to>)`.
    Upgraded {
        /// Package name.
        name: String,
        /// Version before.
        from: String,
        /// Version after.
        to: String,
    },
    /// `[ALPM] downgraded <name> (<from> -> <to>)`.
    Downgraded {
        /// Package name.
        name: String,
        /// Version before.
        from: String,
        /// Version after.
        to: String,
    },
    /// `[ALPM] reinstalled <name> (<version>)`.
    Reinstalled {
        /// Package name.
        name: String,
        /// Reinstalled version.
        version: String,
    },
}

/// What: Result of parsing a `pacman.log` slice.
///
/// Inputs:
/// - Produced by [`parse_alpm_events`].
///
/// Output:
/// - Recognized events, `[PACMAN] Running` invocations, and a count of rejected lines.
///
/// Details:
/// - `rejected_lines` counts only recognized action lines that failed validation; hook,
///   warning, scriptlet and other lines are ignored and never counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedEvents {
    /// Recognized action events in log order.
    pub events: Vec<AlpmEvent>,
    /// `[PACMAN] Running '<argv>'` arguments in log order.
    pub invocations: Vec<String>,
    /// Recognized action lines whose name or version failed validation.
    pub rejected_lines: usize,
}

/// What: Net effect of a run on one package.
///
/// Inputs:
/// - Produced by [`net_changes`].
///
/// Output:
/// - `before`/`after` versions; `None` means absent.
///
/// Details:
/// - `before` comes from the package's first event in the slice, `after` from its last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageChange {
    /// Package name.
    pub name: String,
    /// Version before the run, `None` when the package was not installed.
    pub before: Option<String>,
    /// Version after the run, `None` when the package is no longer installed.
    pub after: Option<String>,
}

/// What: Everything a closed window's log slice says about the run.
///
/// Inputs:
/// - Produced by [`read_delta`].
///
/// Output:
/// - Parsed events and their net package changes.
///
/// Details:
/// - `changes` is derived from `parsed.events`; both are kept for later waves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransactionDelta {
    /// Parsed log slice.
    pub parsed: ParsedEvents,
    /// Net per-package changes.
    pub changes: Vec<PackageChange>,
}

impl TransactionDelta {
    /// What: Names of packages installed after the run (added, upgraded, downgraded or reinstalled).
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Package names with an `after` version, in first-event order.
    ///
    /// Details:
    /// - Packages removed in this run are left out.
    #[must_use]
    pub fn present_packages(&self) -> Vec<String> {
        self.changes
            .iter()
            .filter(|c| c.after.is_some())
            .map(|c| c.name.clone())
            .collect()
    }
}

/// What: Why a log slice could not be used.
///
/// Inputs:
/// - Returned by [`read_delta`].
///
/// Output:
/// - Callers fall back to the requested items and mark coverage as partial.
///
/// Details:
/// - Every variant fails closed: no partial slice is ever parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaUnavailable {
    /// No window was captured (log missing at dispatch).
    NoWindow,
    /// The log file was replaced (rotation) since the window opened.
    InodeChanged,
    /// The log is shorter than the window start or the requested end (truncation or rotation).
    Shrunk,
    /// The slice is larger than Pacsea reads for one run.
    TooLarge,
    /// The log could not be opened or read.
    Unreadable(String),
}

/// What: Check a package name against `^[a-z\d@._+-]+$`.
///
/// Inputs:
/// - `name`: Candidate package name.
///
/// Output:
/// - `true` when the name is non-empty and uses only allowed characters.
///
/// Details:
/// - Same character class as the security rules in `CLAUDE.md`.
#[must_use]
pub fn is_valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '@' | '.' | '_' | '+' | '-')
        })
}

/// What: Check a version against `^[A-Za-z0-9._+:~-]+$`.
///
/// Inputs:
/// - `version`: Candidate version string (epochs like `1:2.3-1` allowed).
///
/// Output:
/// - `true` when the version is non-empty and uses only allowed characters.
///
/// Details:
/// - Rejects whitespace, quotes and shell metacharacters.
#[must_use]
pub fn is_valid_version(version: &str) -> bool {
    !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | ':' | '~' | '-'))
}

/// What: Split one log line into its source tag and message.
///
/// Inputs:
/// - `line`: Raw line such as `[2024-01-01T10:00:00+0100] [ALPM] installed foo (1-1)`.
///
/// Output:
/// - `(tag, message)` like `("ALPM", "installed foo (1-1)")`, or `None` for other shapes.
///
/// Details:
/// - The timestamp bracket is required; lines without it are ignored.
fn split_log_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix('[')?;
    let (_, rest) = rest.split_once("] ")?;
    let rest = rest.strip_prefix('[')?;
    let (tag, message) = rest.split_once("] ")?;
    Some((tag, message))
}

/// Outcome of looking at one `[ALPM]` message.
enum AlpmLine {
    /// A recognized, valid action.
    Event(AlpmEvent),
    /// A recognized action keyword whose operands failed parsing or validation.
    Rejected,
    /// Not an action line (hooks, warnings, anything else).
    Ignored,
}

/// What: Parse `<name> (<version>)` operands.
///
/// Inputs:
/// - `rest`: Text after the action keyword.
///
/// Output:
/// - Validated `(name, version)`, or `None`.
///
/// Details:
/// - Used by `installed`, `removed` and `reinstalled`.
fn parse_single_version(rest: &str) -> Option<(String, String)> {
    let (name, tail) = rest.split_once(" (")?;
    let version = tail.strip_suffix(')')?;
    (is_valid_package_name(name) && is_valid_version(version))
        .then(|| (name.to_string(), version.to_string()))
}

/// What: Parse `<name> (<from> -> <to>)` operands.
///
/// Inputs:
/// - `rest`: Text after the action keyword.
///
/// Output:
/// - Validated `(name, from, to)`, or `None`.
///
/// Details:
/// - Used by `upgraded` and `downgraded`.
fn parse_version_pair(rest: &str) -> Option<(String, String, String)> {
    let (name, tail) = rest.split_once(" (")?;
    let inner = tail.strip_suffix(')')?;
    let (from, to) = inner.split_once(" -> ")?;
    (is_valid_package_name(name) && is_valid_version(from) && is_valid_version(to))
        .then(|| (name.to_string(), from.to_string(), to.to_string()))
}

/// What: Classify one `[ALPM]` message.
///
/// Inputs:
/// - `message`: Text after the `[ALPM] ` tag.
///
/// Output:
/// - An event, a rejection, or `Ignored`.
///
/// Details:
/// - Only the action keywords listed in the plan are recognized.
fn classify_alpm_message(message: &str) -> AlpmLine {
    match message {
        "transaction started" => return AlpmLine::Event(AlpmEvent::TransactionStarted),
        "transaction completed" => return AlpmLine::Event(AlpmEvent::TransactionCompleted),
        "transaction failed" => return AlpmLine::Event(AlpmEvent::TransactionFailed),
        _ => {}
    }
    let Some((keyword, rest)) = message.split_once(' ') else {
        return AlpmLine::Ignored;
    };
    let event =
        match keyword {
            "installed" => parse_single_version(rest)
                .map(|(name, version)| AlpmEvent::Installed { name, version }),
            "removed" => parse_single_version(rest)
                .map(|(name, version)| AlpmEvent::Removed { name, version }),
            "reinstalled" => parse_single_version(rest)
                .map(|(name, version)| AlpmEvent::Reinstalled { name, version }),
            "upgraded" => parse_version_pair(rest).map(|(name, from, to)| AlpmEvent::Upgraded {
                name,
                from,
                to,
            }),
            "downgraded" => parse_version_pair(rest)
                .map(|(name, from, to)| AlpmEvent::Downgraded { name, from, to }),
            _ => return AlpmLine::Ignored,
        };
    event.map_or(AlpmLine::Rejected, AlpmLine::Event)
}

/// What: Parse a `pacman.log` slice into action events and pacman invocations.
///
/// Inputs:
/// - `log`: Text of the slice.
///
/// Output:
/// - [`ParsedEvents`] with events, invocations and the rejected-line count.
///
/// Details:
/// - Action lines: `[ALPM]` installed/removed/upgraded/downgraded/reinstalled and
///   transaction started/completed/failed.
/// - Invocation lines: `[PACMAN] Running '<argv>'`.
/// - Hooks, warnings, `[ALPM-SCRIPTLET]` output, other `[PACMAN]` lines and unrecognized
///   lines are ignored and never counted as rejected.
#[must_use]
pub fn parse_alpm_events(log: &str) -> ParsedEvents {
    let mut parsed = ParsedEvents::default();
    for line in log.lines() {
        let Some((tag, message)) = split_log_line(line.trim_end_matches('\r')) else {
            continue;
        };
        match tag {
            "ALPM" => match classify_alpm_message(message) {
                AlpmLine::Event(event) => parsed.events.push(event),
                AlpmLine::Rejected => parsed.rejected_lines += 1,
                AlpmLine::Ignored => {}
            },
            "PACMAN" => {
                if let Some(argv) = message
                    .strip_prefix("Running '")
                    .and_then(|r| r.strip_suffix('\''))
                {
                    parsed.invocations.push(argv.to_string());
                }
            }
            _ => {}
        }
    }
    parsed
}

/// What: Before/after versions implied by one event.
///
/// Inputs:
/// - `event`: A package action event.
///
/// Output:
/// - `Some((name, before, after))` for package events; `None` for transaction markers.
///
/// Details:
/// - `before`/`after` are `None` when the package is absent on that side.
fn event_endpoints(event: &AlpmEvent) -> Option<(&str, Option<&str>, Option<&str>)> {
    match event {
        AlpmEvent::Installed { name, version } => Some((name, None, Some(version))),
        AlpmEvent::Removed { name, version } => Some((name, Some(version), None)),
        AlpmEvent::Reinstalled { name, version } => Some((name, Some(version), Some(version))),
        AlpmEvent::Upgraded { name, from, to } | AlpmEvent::Downgraded { name, from, to } => {
            Some((name, Some(from), Some(to)))
        }
        AlpmEvent::TransactionStarted
        | AlpmEvent::TransactionCompleted
        | AlpmEvent::TransactionFailed => None,
    }
}

/// What: Collapse events into one net change per package.
///
/// Inputs:
/// - `events`: Events in log order (possibly several transactions).
///
/// Output:
/// - One [`PackageChange`] per package, in order of first appearance.
///
/// Details:
/// - `before` comes from the first event of the package, `after` from the last, so an
///   upgrade followed by a downgrade, or an install followed by a removal, collapse.
#[must_use]
pub fn net_changes(events: &[AlpmEvent]) -> Vec<PackageChange> {
    let mut changes: Vec<PackageChange> = Vec::new();
    for (name, before, after) in events.iter().filter_map(event_endpoints) {
        if let Some(existing) = changes.iter_mut().find(|c| c.name == name) {
            existing.after = after.map(ToString::to_string);
        } else {
            changes.push(PackageChange {
                name: name.to_string(),
                before: before.map(ToString::to_string),
                after: after.map(ToString::to_string),
            });
        }
    }
    changes
}

/// What: Read and parse the log slice of a closed window.
///
/// Inputs:
/// - `window`: Window captured at dispatch.
/// - `end_offset`: Log length when the window closed.
///
/// Output:
/// - The parsed [`TransactionDelta`], or why it is unavailable.
///
/// Details:
/// - Fails closed when the inode changed, the file is shorter than either offset, the slice
///   is larger than 16 MiB, or the file cannot be read.
///
/// # Errors
///
/// Returns [`DeltaUnavailable`] in the cases listed above.
pub fn read_delta(
    window: &TransactionWindow,
    end_offset: u64,
) -> Result<TransactionDelta, DeltaUnavailable> {
    let mut file = std::fs::File::open(&window.log_path)
        .map_err(|e| DeltaUnavailable::Unreadable(e.to_string()))?;
    let meta = file
        .metadata()
        .map_err(|e| DeltaUnavailable::Unreadable(e.to_string()))?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    if inode != window.inode {
        return Err(DeltaUnavailable::InodeChanged);
    }
    if end_offset < window.start_offset || meta.len() < end_offset {
        return Err(DeltaUnavailable::Shrunk);
    }
    let len = end_offset - window.start_offset;
    if len > MAX_DELTA_BYTES {
        return Err(DeltaUnavailable::TooLarge);
    }
    file.seek(SeekFrom::Start(window.start_offset))
        .map_err(|e| DeltaUnavailable::Unreadable(e.to_string()))?;
    let mut buf = Vec::new();
    file.take(len)
        .read_to_end(&mut buf)
        .map_err(|e| DeltaUnavailable::Unreadable(e.to_string()))?;
    let parsed = parse_alpm_events(&String::from_utf8_lossy(&buf));
    let changes = net_changes(&parsed.events);
    Ok(TransactionDelta { parsed, changes })
}

/// What: A package run whose log window is still open.
///
/// Inputs:
/// - Created by `AppState::begin_transaction_window` when an Install, Remove, Update or
///   Downgrade request is dispatched (not in dry-run).
///
/// Output:
/// - Closed into a [`TransactionRecord`] with [`OpenTransaction::close`].
///
/// Details:
/// - Stays open across the two legs of a system update (official, then AUR).
#[derive(Debug, Clone)]
pub struct OpenTransaction {
    /// Session-unique id of this run.
    pub id: u64,
    /// Log position at dispatch; `None` when the log could not be stat'ed.
    pub window: Option<TransactionWindow>,
    /// Kind of the first dispatched request.
    pub kind: TransactionKind,
    /// Package names the user requested (all legs).
    pub requested: Vec<String>,
    /// Preflight Restart/Defer choices confirmed for this run (`unit`, decision).
    pub service_decisions: Vec<(String, crate::state::modal::ServiceRestartDecision)>,
}

/// What: Closed record of the last Pacsea package run (memory only).
///
/// Inputs:
/// - Produced by [`OpenTransaction::close`].
///
/// Output:
/// - Read by the post-summary worker and the restart-services preselection.
///
/// Details:
/// - `delta.parsed.invocations` holds the `[PACMAN] Running` lines for later ownership checks.
#[derive(Debug, Clone)]
pub struct TransactionRecord {
    /// Session-unique id of this run.
    pub id: u64,
    /// Log position at dispatch.
    pub window: Option<TransactionWindow>,
    /// Log length at close, when it could be read.
    pub end_offset: Option<u64>,
    /// Kind of the first dispatched request.
    pub kind: TransactionKind,
    /// Package names the user requested.
    pub requested: Vec<String>,
    /// Exit result of the last leg (`None` when unknown).
    pub success: Option<bool>,
    /// What the log says changed, or why that is unknown.
    pub delta: Result<TransactionDelta, DeltaUnavailable>,
    /// Preflight Restart/Defer choices confirmed for this run.
    pub service_decisions: Vec<(String, crate::state::modal::ServiceRestartDecision)>,
}

impl OpenTransaction {
    /// What: Close the window and read what the run changed.
    ///
    /// Inputs:
    /// - `success`: Exit result of the last leg.
    ///
    /// Output:
    /// - The closed [`TransactionRecord`].
    ///
    /// Details:
    /// - Reads the log slice once (bounded by 16 MiB); any problem is recorded as
    ///   [`DeltaUnavailable`], never as an empty change set.
    #[must_use]
    pub fn close(self, success: Option<bool>) -> TransactionRecord {
        let end_offset = self.window.as_ref().and_then(current_log_end);
        let delta = match (&self.window, end_offset) {
            (None, _) => Err(DeltaUnavailable::NoWindow),
            (Some(_), None) => Err(DeltaUnavailable::Unreadable(
                "log file not found at close".to_string(),
            )),
            (Some(window), Some(end)) => read_delta(window, end),
        };
        if let Err(reason) = &delta {
            tracing::warn!(?reason, id = self.id, "pacman.log delta unavailable");
        }
        TransactionRecord {
            id: self.id,
            window: self.window,
            end_offset,
            kind: self.kind,
            requested: self.requested,
            success,
            delta,
            service_decisions: self.service_decisions,
        }
    }
}

/// What: Parse the `pacman-conf LogFile` answer.
///
/// Inputs:
/// - `output`: Stdout of `pacman-conf LogFile`.
///
/// Output:
/// - The configured absolute path, or `None` for empty/relative/unsafe output.
///
/// Details:
/// - Paths containing `..` are rejected.
#[must_use]
pub fn parse_log_file_conf(output: &str) -> Option<PathBuf> {
    let line = output.lines().next()?.trim();
    (line.starts_with('/') && !line.split('/').any(|part| part == ".."))
        .then(|| PathBuf::from(line))
}

#[cfg(test)]
thread_local! {
    /// Log path used by tests instead of the real `pacman.log`.
    static TEST_LOG_PATH: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// What: Point [`pacman_log_path`] at a test file for the current thread.
///
/// Inputs:
/// - `path`: Fixture log, or `None` to make the log unavailable.
///
/// Output:
/// - None.
///
/// Details:
/// - Test-only; release builds always use the configured log.
#[cfg(test)]
pub fn set_test_log_path(path: Option<PathBuf>) {
    TEST_LOG_PATH.with(|p| *p.borrow_mut() = path);
}

/// What: Path of the pacman log.
///
/// Inputs: None.
///
/// Output:
/// - `Some(path)` from `pacman-conf LogFile`, falling back to `/var/log/pacman.log`.
///
/// Details:
/// - `pacman-conf` runs once per process; the answer is cached.
/// - In tests the path comes from [`set_test_log_path`] (default: none), so no test reads
///   the host's log.
#[must_use]
pub fn pacman_log_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        TEST_LOG_PATH.with(|p| p.borrow().clone())
    }
    #[cfg(not(test))]
    {
        /// Default libalpm log location when `pacman-conf LogFile` is unavailable.
        const DEFAULT_PACMAN_LOG: &str = "/var/log/pacman.log";
        /// Cached answer of `pacman-conf LogFile`.
        static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        Some(
            LOG_PATH
                .get_or_init(|| {
                    crate::util::command::run_capture("pacman-conf", &["LogFile"])
                        .ok()
                        .and_then(|out| parse_log_file_conf(&out))
                        .unwrap_or_else(|| PathBuf::from(DEFAULT_PACMAN_LOG))
                })
                .clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A paru run with two transactions (official repo deps, then the built AUR package),
    /// hooks, warnings and scriptlet output in between.
    const PARU_RUN: &str = "\
[2024-05-01T10:00:00+0200] [PACMAN] Running 'pacman -S --asdeps -- libfoo'
[2024-05-01T10:00:01+0200] [ALPM] transaction started
[2024-05-01T10:00:01+0200] [ALPM] installed libfoo (1:2.3-1)
[2024-05-01T10:00:01+0200] [ALPM] upgraded openssl (3.0.1-1 -> 3.0.2-1)
[2024-05-01T10:00:01+0200] [ALPM-SCRIPTLET] ==> Updating module dependencies...
[2024-05-01T10:00:01+0200] [ALPM] warning: /etc/foo.conf installed as /etc/foo.conf.pacnew
[2024-05-01T10:00:02+0200] [ALPM] transaction completed
[2024-05-01T10:00:02+0200] [ALPM] running '30-systemd-daemon-reload.hook'...
[2024-05-01T10:00:03+0200] [PACMAN] synchronizing package lists
[2024-05-01T10:01:00+0200] [PACMAN] Running 'pacman -U /home/u/.cache/paru/clone/foo/foo-1.0-1-x86_64.pkg.tar.zst'
[2024-05-01T10:01:00+0200] [ALPM] transaction started
[2024-05-01T10:01:00+0200] [ALPM] installed foo (1.0-1)
[2024-05-01T10:01:00+0200] [ALPM] transaction completed
";

    #[test]
    /// What: A paru run with two transactions collapses into one change set.
    ///
    /// Inputs: [`PARU_RUN`].
    ///
    /// Output: Three changes, two invocations, nothing rejected.
    ///
    /// Details: Hook, warning, scriptlet and other `[PACMAN]` lines are not counted.
    fn paru_multi_transaction_run() {
        let parsed = parse_alpm_events(PARU_RUN);
        assert_eq!(parsed.rejected_lines, 0);
        assert_eq!(parsed.invocations.len(), 2);
        assert_eq!(parsed.invocations[0], "pacman -S --asdeps -- libfoo");
        let changes = net_changes(&parsed.events);
        assert_eq!(
            changes,
            vec![
                PackageChange {
                    name: "libfoo".into(),
                    before: None,
                    after: Some("1:2.3-1".into())
                },
                PackageChange {
                    name: "openssl".into(),
                    before: Some("3.0.1-1".into()),
                    after: Some("3.0.2-1".into())
                },
                PackageChange {
                    name: "foo".into(),
                    before: None,
                    after: Some("1.0-1".into())
                },
            ]
        );
        let starts = parsed
            .events
            .iter()
            .filter(|e| **e == AlpmEvent::TransactionStarted)
            .count();
        assert_eq!(starts, 2);
    }

    #[test]
    /// What: Upgrade then downgrade of one package nets to the original version.
    ///
    /// Inputs: Two transactions on `bar`.
    ///
    /// Output: `before` from the first, `after` from the last event.
    ///
    /// Details: Several transactions in one run collapse.
    fn upgrade_then_downgrade_collapses() {
        let log = "\
[t] [ALPM] upgraded bar (1.0-1 -> 2.0-1)
[t] [ALPM] downgraded bar (2.0-1 -> 1.0-1)
";
        let changes = net_changes(&parse_alpm_events(log).events);
        assert_eq!(
            changes,
            vec![PackageChange {
                name: "bar".into(),
                before: Some("1.0-1".into()),
                after: Some("1.0-1".into())
            }]
        );
    }

    #[test]
    /// What: Install then remove nets to absent on both sides.
    ///
    /// Inputs: `installed baz` then `removed baz`.
    ///
    /// Output: One change with `before` and `after` both `None`; not a present package.
    ///
    /// Details: Restart-services must not offer units of a package that is gone.
    fn install_then_remove_is_absent() {
        let log = "\
[t] [ALPM] installed baz (1-1)
[t] [ALPM] removed baz (1-1)
";
        let delta = TransactionDelta {
            changes: net_changes(&parse_alpm_events(log).events),
            ..TransactionDelta::default()
        };
        assert_eq!(delta.changes.len(), 1);
        assert_eq!(delta.changes[0].before, None);
        assert_eq!(delta.changes[0].after, None);
        assert_eq!(delta.present_packages(), Vec::<String>::new());
    }

    #[test]
    /// What: Malformed action lines are rejected, other lines ignored.
    ///
    /// Inputs: Bad name, bad version, missing parenthesis, unknown keyword, no tag.
    ///
    /// Output: Three rejected lines, no events.
    ///
    /// Details: Validation uses the name and version character classes from the plan.
    fn malformed_lines_are_rejected() {
        let log = "\
[t] [ALPM] installed Foo$ (1-1)
[t] [ALPM] upgraded bar (1-1 -> 2 1)
[t] [ALPM] removed baz 1-1
[t] [ALPM] frobnicated qux (1-1)
not a log line
[t] [ALPM-SCRIPTLET] installed fake (1-1)
";
        let parsed = parse_alpm_events(log);
        assert_eq!(parsed.events, Vec::new());
        assert_eq!(parsed.rejected_lines, 3);
    }

    #[test]
    /// What: Name and version validators follow the plan's character classes.
    ///
    /// Inputs: Valid and invalid examples.
    ///
    /// Output: Expected booleans.
    ///
    /// Details: Epoch versions are valid; uppercase names and spaces are not.
    fn validators() {
        assert!(is_valid_package_name("lib32-gcc-libs"));
        assert!(is_valid_package_name("gtk+3@x"));
        assert!(!is_valid_package_name("Foo"));
        assert!(!is_valid_package_name(""));
        assert!(is_valid_version("1:2.3~rc1-1"));
        assert!(!is_valid_version("1.0 -1"));
        assert!(!is_valid_version("1'"));
    }

    /// What: Write `content` to a new file in a fresh temp dir.
    ///
    /// Inputs: `content`.
    ///
    /// Output: `(dir guard, file path)`.
    ///
    /// Details: The directory is removed when the guard drops.
    fn temp_log(content: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pacman.log");
        std::fs::write(&path, content).expect("write");
        (dir, path)
    }

    #[test]
    /// What: `read_delta` parses only what was appended after the window opened.
    ///
    /// Inputs: Log with an old line, window, then an appended transaction.
    ///
    /// Output: Only the appended package is in the delta.
    ///
    /// Details: Uses a temp file, never the host log.
    fn read_delta_reads_appended_slice() {
        let (_dir, path) = temp_log("[t] [ALPM] installed old (1-1)\n");
        let window = TransactionWindow::capture(&path).expect("window");
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open");
        f.write_all(b"[t] [ALPM] installed new (2-1)\n")
            .expect("append");
        let end = current_log_end(&window).expect("end");
        let delta = read_delta(&window, end).expect("delta");
        assert_eq!(delta.present_packages(), vec!["new".to_string()]);
    }

    #[test]
    /// What: Rotation (new inode) fails closed.
    ///
    /// Inputs: Window on one file, then the file replaced by another.
    ///
    /// Output: `InodeChanged`.
    ///
    /// Details: The replacement keeps a large size so only the inode check can catch it.
    fn read_delta_rotation_fails_closed() {
        let (dir, path) = temp_log("[t] [ALPM] installed old (1-1)\n");
        let window = TransactionWindow::capture(&path).expect("window");
        let other = dir.path().join("rotated");
        std::fs::write(&other, "x".repeat(200)).expect("write");
        std::fs::rename(&other, &path).expect("rename");
        assert_eq!(
            read_delta(&window, 200),
            Err(DeltaUnavailable::InodeChanged)
        );
    }

    #[test]
    /// What: Truncation fails closed.
    ///
    /// Inputs: Window on a file that is then truncated in place.
    ///
    /// Output: `Shrunk`.
    ///
    /// Details: Same inode, shorter file.
    fn read_delta_truncation_fails_closed() {
        let (_dir, path) = temp_log("[t] [ALPM] installed old (1-1)\n");
        let window = TransactionWindow::capture(&path).expect("window");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_len(3)
            .expect("truncate");
        let end = current_log_end(&window).expect("end");
        assert_eq!(read_delta(&window, end), Err(DeltaUnavailable::Shrunk));
    }

    #[test]
    /// What: An end offset past EOF fails closed.
    ///
    /// Inputs: Window, end offset larger than the file.
    ///
    /// Output: `Shrunk`.
    ///
    /// Details: Never reads a partial slice.
    fn read_delta_offset_past_eof() {
        let (_dir, path) = temp_log("[t] [ALPM] installed old (1-1)\n");
        let window = TransactionWindow::capture(&path).expect("window");
        assert_eq!(
            read_delta(&window, window.start_offset + 500),
            Err(DeltaUnavailable::Shrunk)
        );
    }

    #[test]
    /// What: A missing file is unreadable.
    ///
    /// Inputs: Window naming a deleted file.
    ///
    /// Output: `Unreadable`.
    ///
    /// Details: Error text is kept for the log only.
    fn read_delta_missing_file() {
        let (dir, path) = temp_log("x\n");
        let window = TransactionWindow::capture(&path).expect("window");
        drop(dir);
        assert!(matches!(
            read_delta(&window, 2),
            Err(DeltaUnavailable::Unreadable(_))
        ));
    }

    #[test]
    /// What: `pacman-conf LogFile` output parsing.
    ///
    /// Inputs: Absolute, relative, traversal and empty answers.
    ///
    /// Output: Only the absolute, traversal-free path is accepted.
    ///
    /// Details: The caller falls back to `/var/log/pacman.log`.
    fn log_file_conf_parsing() {
        assert_eq!(
            parse_log_file_conf("/var/log/pacman.log\n"),
            Some(PathBuf::from("/var/log/pacman.log"))
        );
        assert_eq!(parse_log_file_conf("pacman.log"), None);
        assert_eq!(parse_log_file_conf("/var/../etc/x"), None);
        assert_eq!(parse_log_file_conf(""), None);
    }
}
