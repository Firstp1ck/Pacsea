//! Result-returning, dry-run-aware config patch foundation.
//!
//! What: Provides `patch_key` and atomic-write helpers that preserve comments
//! and unknown keys when changing one value in a Pacsea `*.conf` file.
//!
//! Used as the substrate for the integrated config editor described in
//! `dev/IMPROVEMENTS/IMPLEMENTATION_PLAN_tui_integrated_config_editing.md`.
//! Existing fire-and-forget `save_*` helpers in [`crate::theme::config::settings_save`]
//! continue to live alongside this module; new editor code paths should prefer
//! [`patch_key`] so failures are surfaced to the UI and dry-run is honored.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
use std::sync::atomic::AtomicBool;

/// Monotonic counter appended to temp filenames so rapid consecutive writes never collide.
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Maximum symlink hops followed when resolving an atomic-write destination.
const MAX_SYMLINK_DEPTH: usize = 40;

/// One-shot deterministic post-rename parent-sync failure seam for internal tests.
#[cfg(test)]
static FAIL_NEXT_PARENT_SYNC: AtomicBool = AtomicBool::new(false);

use crate::theme::config::skeletons::{
    KEYBINDS_SKELETON_CONTENT, REPOS_SKELETON_CONTENT, SETTINGS_SKELETON_CONTENT,
    THEME_SKELETON_CONTENT,
};
use crate::theme::paths::{
    config_dir, resolve_keybinds_config_path, resolve_repos_config_path,
    resolve_settings_config_path, resolve_theme_config_path,
};

/// Identifies which Pacsea config file a patch targets.
///
/// Used by [`patch_key`] and [`PatchRequest`] to resolve the on-disk location
/// and, when bootstrapping a missing/empty file, to seed it from the matching
/// skeleton.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigFile {
    /// `settings.conf` — user preferences (toggles, layout, mirrors, scans, …).
    Settings,
    /// `keybinds.conf` — keychord-to-action mappings.
    Keybinds,
    /// `theme.conf` — theme color overrides.
    Theme,
    /// `repos.conf` — additional repository recipes.
    Repos,
}

impl ConfigFile {
    /// What: Skeleton content used when bootstrapping a missing file.
    ///
    /// Inputs:
    /// - `self`: target file enum value.
    ///
    /// Output:
    /// - Static skeleton string.
    ///
    /// Details:
    /// - Mirrors the seeding behavior of the existing `save_*` helpers and the
    ///   `ensure_*` migration paths, so a fresh patch on a missing file produces
    ///   the same starting content the rest of the app expects.
    pub(crate) const fn skeleton(self) -> &'static str {
        match self {
            Self::Settings => SETTINGS_SKELETON_CONTENT,
            Self::Keybinds => KEYBINDS_SKELETON_CONTENT,
            Self::Theme => THEME_SKELETON_CONTENT,
            Self::Repos => REPOS_SKELETON_CONTENT,
        }
    }

    /// What: Default filename inside `~/.config/pacsea/`.
    ///
    /// Inputs:
    /// - `self`: target file enum value.
    ///
    /// Output:
    /// - Filename like `settings.conf`.
    ///
    /// Details:
    /// - Used as the leaf name when falling back to `XDG_CONFIG_HOME`/`HOME` if
    ///   the file does not yet exist on disk.
    const fn default_filename(self) -> &'static str {
        match self {
            Self::Settings => "settings.conf",
            Self::Keybinds => "keybinds.conf",
            Self::Theme => "theme.conf",
            Self::Repos => "repos.conf",
        }
    }

    /// What: Try the existing path resolver for this config file.
    ///
    /// Inputs:
    /// - `self`: target file enum value.
    ///
    /// Output:
    /// - `Some(PathBuf)` when an existing file (or canonical fallback) was located.
    /// - `None` when no resolver candidate matched.
    fn try_resolve(self) -> Option<PathBuf> {
        match self {
            Self::Settings => resolve_settings_config_path(),
            Self::Keybinds => resolve_keybinds_config_path(),
            Self::Theme => resolve_theme_config_path(),
            Self::Repos => resolve_repos_config_path(),
        }
    }
}

/// Description of a single key/value patch against one config file.
///
/// `aliases` enables forward migration: when a deprecated key is encountered on
/// disk it is rewritten to `key` while keeping the surrounding comments intact.
#[derive(Debug, Clone)]
pub struct PatchRequest<'a> {
    /// Which config file to update.
    pub file: ConfigFile,
    /// Canonical (output) key name. Will be used as the left-hand side when
    /// the line is rewritten or appended.
    pub key: &'a str,
    /// Alternate keys (already-deprecated names) that should also match an
    /// existing line. Use the same casing convention as the file; matching is
    /// done after normalization (lowercase, `[. - <space>]` -> `_`).
    pub aliases: &'a [&'a str],
    /// Value to write on the right-hand side. Caller is responsible for
    /// formatting (e.g. `"true"`/`"false"`, hex colors, `sort_mode` keys, …).
    pub value: &'a str,
    /// When `true`, compute the diff and target path but do not modify disk.
    pub dry_run: bool,
}

/// One key/value entry in an atomic settings-file transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsPatch<'a> {
    /// Canonical settings key.
    pub key: &'a str,
    /// Fully formatted value written after `=`.
    pub value: &'a str,
}

/// Successful outcome of a [`patch_key`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOutcome {
    /// Disk already held the requested value; no I/O performed.
    NoChange {
        /// Resolved absolute path that was inspected.
        path: PathBuf,
    },
    /// Value was written atomically.
    Written {
        /// Resolved absolute path that was updated.
        path: PathBuf,
    },
    /// Dry-run mode: this is the content that would have been written.
    DryRun {
        /// Resolved absolute path that would have been updated.
        path: PathBuf,
        /// Full content that would have replaced the file.
        proposed: String,
    },
}

/// Failure modes of [`patch_key`].
#[derive(Debug)]
pub enum ConfigWriteError {
    /// Filesystem I/O failure during read, temp write, or atomic rename.
    Io {
        /// Path involved in the failed I/O operation (target or temp file).
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// Validation rejected the request before any I/O. The string explains
    /// which constraint failed (e.g. "key must be non-empty").
    Invalid(String),
}

impl std::fmt::Display for ConfigWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "I/O error on {}: {source}", path.display())
            }
            Self::Invalid(msg) => write!(f, "invalid patch request: {msg}"),
        }
    }
}

impl std::error::Error for ConfigWriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Invalid(_) => None,
        }
    }
}

/// What: Normalize a config key the same way the rest of Pacsea does.
///
/// Inputs:
/// - `key`: Raw key string from the config file or a request.
///
/// Output:
/// - Lowercased, underscore-normalized owned string.
///
/// Details:
/// - Mirrors the inline normalization used in `settings_save` and
///   `settings_ensure` so behavior stays identical across modules.
fn normalize_key(key: &str) -> String {
    key.trim().to_lowercase().replace(['.', '-', ' '], "_")
}

/// What: Resolve a target path, falling back to `XDG_CONFIG_HOME`/`HOME` when
/// no candidate file exists yet.
///
/// Inputs:
/// - `file`: The target config file kind.
///
/// Output:
/// - Resolved absolute path. Falls back to `config_dir()` (which itself
///   defaults to a sensible XDG path) when no resolver candidate matches.
///
/// Details:
/// - Matches the fallback logic used by existing fire-and-forget helpers so the
///   patch API and the `save_*` functions write to the same file.
fn resolve_path(file: ConfigFile) -> PathBuf {
    file.try_resolve()
        .or_else(|| crate::theme::paths::default_config_file_path(file.default_filename()))
        .unwrap_or_else(|| config_dir().join(file.default_filename()))
}

/// What: Resolve the active path for a Pacsea config file.
///
/// Inputs:
/// - `file`: Target config file kind.
///
/// Output:
/// - Absolute path the patch layer will read/write for this file.
///
/// Details:
/// - Uses the same resolution logic as [`patch_key`], including existing-file
///   discovery (split files and legacy fallbacks) and default path fallback.
#[must_use]
pub fn resolved_config_path(file: ConfigFile) -> PathBuf {
    resolve_path(file)
}

/// What: Convert an optional file snapshot into editable lines, seeding from
/// the skeleton only when the file was missing (`None`) or empty (`Some("")`).
///
/// Inputs:
/// - `snapshot`: File content read from disk, or `None` when the file was not found.
/// - `file`: Config file kind, used to pick the skeleton when seeding.
///
/// Output:
/// - Editable line buffer derived from `snapshot` or the matching skeleton.
///
/// Details:
/// - Callers obtain `snapshot` via [`read_optional_snapshot`] so non-`NotFound`
///   read errors fail fast instead of being mistaken for a missing file.
fn lines_from_snapshot(snapshot: Option<&str>, file: ConfigFile) -> Vec<String> {
    match snapshot {
        Some(content) if !content.is_empty() => content.lines().map(ToString::to_string).collect(),
        _ => file.skeleton().lines().map(ToString::to_string).collect(),
    }
}

/// Read an exact optional file snapshot while distinguishing missing files from I/O failures.
fn read_optional_snapshot(path: &Path) -> Result<Option<String>, ConfigWriteError> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigWriteError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Commit settings content only while the exact source snapshot still matches disk.
fn commit_settings_snapshot(
    path: &Path,
    expected: Option<&str>,
    content: &str,
) -> Result<(), ConfigWriteError> {
    let current = read_optional_snapshot(path)?;
    if current.as_deref() != expected {
        return Err(ConfigWriteError::Invalid(
            "settings changed while applying the budget transaction; retry the adjustment"
                .to_string(),
        ));
    }
    atomic_write(path, content)
}

/// What: Replace an existing line for `primary` (or any alias) with the desired
/// `key = value` pair, in place.
///
/// Inputs:
/// - `lines`: Mutable line buffer, modified in place.
/// - `primary`: Canonical key name (used both for matching and for the rewritten line).
/// - `aliases`: Already-normalized alias list to also match.
/// - `value`: Value to serialize.
///
/// Output:
/// - `true` if at least one line was rewritten; `false` if the key was not found.
fn replace_in_place(lines: &mut [String], primary: &str, aliases: &[String], value: &str) -> bool {
    let primary_norm = normalize_key(primary);
    let mut replaced = false;
    for line in lines.iter_mut() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        let Some(eq) = trimmed.find('=') else {
            continue;
        };
        let key = normalize_key(&trimmed[..eq]);
        if key == primary_norm || aliases.iter().any(|a| a == &key) {
            *line = format!("{primary} = {value}");
            replaced = true;
        }
    }
    replaced
}

/// What: Join lines back into a single string, ensuring non-empty content has a
/// trailing newline.
///
/// Inputs:
/// - `lines`: Final ordered list of lines.
/// - `fallback_key`: When `lines` is empty, this key/value pair seeds a
///   one-line file.
/// - `fallback_value`: See `fallback_key`.
///
/// Output:
/// - Full file content as `String`.
fn lines_to_content(lines: &[String], fallback_key: &str, fallback_value: &str) -> String {
    if lines.is_empty() {
        return format!("{fallback_key} = {fallback_value}\n");
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// What: Resolve symlinks on the destination path so atomic renames update the
/// underlying target file without replacing a user's symlink.
///
/// Inputs:
/// - `path`: Requested destination path (regular file, missing path, or symlink).
///
/// Output:
/// - `Ok((target, is_symlink))`: Final path to atomically replace and whether at
///   least one symlink hop was followed.
/// - `Err(ConfigWriteError::Io)` on symlink loops or metadata/readlink errors.
///
/// Details:
/// - Follows both live and dangling symlink chains up to `MAX_SYMLINK_DEPTH` (40 hops),
///   checking the resolved target after the 40th hop and rejecting a 41st link.
/// - Keeping `is_symlink` lets callers avoid creating arbitrary external parent
///   directories for a broken symlink while still creating missing config dirs
///   for direct paths.
fn resolve_write_target(path: &Path) -> Result<(PathBuf, bool), ConfigWriteError> {
    let mut current = path.to_path_buf();
    let mut followed_symlink = false;
    for hops in 0..=MAX_SYMLINK_DEPTH {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if hops == MAX_SYMLINK_DEPTH {
                    return Err(ConfigWriteError::Io {
                        path: path.to_path_buf(),
                        source: std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "too many levels of symbolic links",
                        ),
                    });
                }
                followed_symlink = true;
                let link_target =
                    fs::read_link(&current).map_err(|source| ConfigWriteError::Io {
                        path: current.clone(),
                        source,
                    })?;
                current = if link_target.is_absolute() {
                    link_target
                } else {
                    let parent = current
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."));
                    parent.join(link_target)
                };
            }
            Ok(_) => return Ok((current, followed_symlink)),
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                return Ok((current, followed_symlink));
            }
            Err(source) => {
                return Err(ConfigWriteError::Io {
                    path: current,
                    source,
                });
            }
        }
    }
    Err(ConfigWriteError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "too many levels of symbolic links",
        ),
    })
}

/// What: Verify that an existing target file allows write access before atomic replacement.
///
/// Inputs:
/// - `target`: Resolved destination path.
///
/// Output:
/// - `Ok(())` when `target` does not exist yet or can be opened for writing without truncating.
/// - `Err(ConfigWriteError::Io)` when an existing target denies write access (for example mode `0o400`).
///
/// Details:
/// - On Unix, `rename` checks parent-directory permissions rather than the target file's mode,
///   so probing with `OpenOptions::new().write(true)` preserves read-only file rejection.
fn ensure_existing_target_writable(target: &Path) -> Result<(), ConfigWriteError> {
    match fs::OpenOptions::new().write(true).open(target) {
        Ok(_) => Ok(()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(ConfigWriteError::Io {
            path: target.to_path_buf(),
            source,
        }),
    }
}

/// Filesystem identity of a temp file created before atomic rename.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TempFileIdentity {
    /// Device hosting the inode.
    dev: u64,
    /// Inode number within `dev`.
    ino: u64,
}

/// Placeholder temp-file identity on non-Unix targets.
#[cfg(not(unix))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TempFileIdentity;

/// What: Atomically replace `path` with `content`.
///
/// Inputs:
/// - `path`: Target path. Parent directory is created on demand for direct paths.
/// - `content`: Bytes to write.
///
/// Output:
/// - `Ok(())` on success.
/// - `ConfigWriteError::Io` describing the failed step.
///
/// # Errors
/// - [`ConfigWriteError::Io`] when symlink resolution, target write-permission checks,
///   reading the prior snapshot, creating or syncing the sibling temp file, renaming it
///   into place, or syncing the parent directory fails.
/// - [`ConfigWriteError::Invalid`] when post-rename parent-directory sync fails and
///   rollback status is reported.
///
/// Details:
/// - Resolves symlink chains first so symlinked config files stay symlinks and the
///   sibling temp file is created on the target's filesystem.
/// - Probes existing target writeability before replacement so read-only (`0o400`) files
///   are rejected rather than silently overwritten via directory rename.
/// - Writes to a sibling temp file with `create_new(true)` (refuses to follow a
///   symlink) and `rename`s into place so partially-written files never become
///   visible. On Unix, the temp file is created with mode `0o600` and explicitly
///   `fchmod`-ed to `0o600` so restrictive umasks cannot leave it unreadable.
/// - On Unix, the parent directory is synced after rename so success includes the directory-entry
///   durability boundary required before dependent runtime actions may proceed.
pub fn atomic_write(path: &Path, content: &str) -> Result<(), ConfigWriteError> {
    let (target, followed_symlink) = resolve_write_target(path)?;
    ensure_existing_target_writable(&target)?;
    let create_parent = !followed_symlink;
    #[cfg(unix)]
    let result =
        atomic_write_with_parent_sync(&target, content, create_parent, sync_parent_directory);
    #[cfg(not(unix))]
    let result =
        replace_file_without_parent_sync(&target, content.as_bytes(), create_parent).map(|_| ());
    result
}

/// Check whether `path` still refers to the exact file inode and bytes we just renamed into place.
#[cfg(unix)]
fn target_still_matches_written_file(
    path: &Path,
    expected_id: TempFileIdentity,
    expected_bytes: &[u8],
) -> bool {
    use std::os::unix::fs::MetadataExt;
    let inode_matches = fs::symlink_metadata(path).is_ok_and(|meta| {
        !meta.file_type().is_symlink()
            && meta.dev() == expected_id.dev
            && meta.ino() == expected_id.ino
    });
    inode_matches && fs::read(path).ok().as_deref() == Some(expected_bytes)
}

/// Replace one file and restore its exact prior snapshot if post-rename parent sync fails.
#[cfg(unix)]
fn atomic_write_with_parent_sync<F>(
    path: &Path,
    content: &str,
    create_parent: bool,
    mut sync_parent: F,
) -> Result<(), ConfigWriteError>
where
    F: FnMut(&Path) -> Result<(), ConfigWriteError>,
{
    let previous = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(ConfigWriteError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let written_id = replace_file_without_parent_sync(path, content.as_bytes(), create_parent)?;
    let Err(commit_error) = sync_parent(path) else {
        return Ok(());
    };
    if !target_still_matches_written_file(path, written_id, content.as_bytes()) {
        return Err(ConfigWriteError::Invalid(format!(
            "parent-directory sync failed after settings rename: {commit_error}; rollback skipped because another write already updated the file"
        )));
    }
    let rollback =
        restore_file_snapshot(path, previous.as_deref(), create_parent, &mut sync_parent);
    Err(ConfigWriteError::Invalid(format!(
        "parent-directory sync failed after settings rename: {commit_error}; {}",
        rollback.map_or_else(
            |error| format!("rollback also failed: {error}"),
            |()| "rollback restored the exact prior settings snapshot and synced its parent"
                .to_string(),
        )
    )))
}

/// Atomically restore an existing snapshot, or restore absence for a newly-created target.
#[cfg(unix)]
fn restore_file_snapshot<F>(
    path: &Path,
    previous: Option<&[u8]>,
    create_parent: bool,
    sync_parent: &mut F,
) -> Result<(), ConfigWriteError>
where
    F: FnMut(&Path) -> Result<(), ConfigWriteError>,
{
    if let Some(bytes) = previous {
        replace_file_without_parent_sync(path, bytes, create_parent)?;
    } else {
        fs::remove_file(path).map_err(|source| ConfigWriteError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    sync_parent(path)
}

/// Write and rename one sibling temp file without claiming parent-directory durability.
fn replace_file_without_parent_sync(
    path: &Path,
    content: &[u8],
    create_parent: bool,
) -> Result<TempFileIdentity, ConfigWriteError> {
    if create_parent
        && let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir).map_err(|source| ConfigWriteError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
    }
    let tmp = make_temp_path(path);
    let identity = write_temp_file(&tmp, content)?;
    fs::rename(&tmp, path).map_err(|source| {
        let _ = fs::remove_file(&tmp);
        ConfigWriteError::Io {
            path: path.to_path_buf(),
            source,
        }
    })?;
    Ok(identity)
}

/// Sync the renamed target's parent directory on Unix.
#[cfg(unix)]
fn sync_parent_directory(target: &Path) -> Result<(), ConfigWriteError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(test)]
    if FAIL_NEXT_PARENT_SYNC.swap(false, Ordering::SeqCst) {
        return Err(ConfigWriteError::Io {
            path: parent.to_path_buf(),
            source: std::io::Error::other("injected post-rename parent sync failure"),
        });
    }
    let directory = fs::File::open(parent).map_err(|source| ConfigWriteError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    directory.sync_all().map_err(|source| ConfigWriteError::Io {
        path: parent.to_path_buf(),
        source,
    })
}

/// Arm one deterministic post-rename parent-directory sync failure.
#[cfg(test)]
pub fn fail_next_parent_directory_sync_after_rename() {
    FAIL_NEXT_PARENT_SYNC.store(true, Ordering::SeqCst);
}

/// What: Build a unique temp path adjacent to `target`.
///
/// Inputs:
/// - `target`: Final destination file.
///
/// Output:
/// - Path in the same directory using PID, nanosecond timestamp, and counter as suffix.
///
/// Details:
/// - Same-directory placement guarantees that `rename` is atomic on the same
///   filesystem, which is the universal case for `~/.config/pacsea/`.
fn make_temp_path(target: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let leaf = target.file_name().map_or_else(
        || "pacsea.conf".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    dir.join(format!(".{leaf}.tmp.{pid}.{nanos}.{seq}"))
}

/// Write content, enforce mode `0o600` on Unix, sync to disk, and capture temp-file identity.
fn write_and_sync_temp_handle(
    file: &mut fs::File,
    content: &[u8],
) -> std::io::Result<TempFileIdentity> {
    use std::io::Write;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(content)?;
        file.sync_all()?;
        let meta = file.metadata()?;
        Ok(TempFileIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        file.write_all(content)?;
        file.sync_all()?;
        Ok(TempFileIdentity)
    }
}

/// What: Write `content` to a fresh temp file with restrictive permissions.
///
/// Inputs:
/// - `tmp`: Temp file path; must not yet exist.
/// - `content`: Bytes to write.
///
/// Output:
/// - `Ok(TempFileIdentity)` on success or `ConfigWriteError::Io` describing the failure.
///
/// Details:
/// - Uses `create_new(true)` so a pre-existing temp file or symlink causes the
///   call to fail rather than overwrite something unexpected.
/// - On Unix, explicitly applies mode `0o600` via `File::set_permissions` (`fchmod`)
///   so restrictive process umasks (such as `0400`) cannot leave the renamed config unreadable.
/// - Calls `sync_all` to flush data and metadata before the rename so a crash
///   cannot leave a zero-length file, removing `tmp` if any step fails.
fn write_temp_file(tmp: &Path, content: &[u8]) -> Result<TempFileIdentity, ConfigWriteError> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(tmp).map_err(|source| ConfigWriteError::Io {
        path: tmp.to_path_buf(),
        source,
    })?;
    match write_and_sync_temp_handle(&mut f, content) {
        Ok(identity) => Ok(identity),
        Err(source) => {
            drop(f);
            let _ = fs::remove_file(tmp);
            Err(ConfigWriteError::Io {
                path: tmp.to_path_buf(),
                source,
            })
        }
    }
}

/// What: Apply a single key/value patch to a Pacsea config file.
///
/// Inputs:
/// - `req`: [`PatchRequest`] describing target file, key (with aliases), value,
///   and dry-run flag.
///
/// Output:
/// - [`PatchOutcome::NoChange`] when the file already holds the requested value.
/// - [`PatchOutcome::Written`] when the file was updated atomically.
/// - [`PatchOutcome::DryRun`] when `req.dry_run` is `true` and a change would
///   have been made.
///
/// # Errors
/// - [`ConfigWriteError::Invalid`] when `req.key` is empty after trimming.
/// - [`ConfigWriteError::Io`] when reading the existing file or performing the
///   atomic temp-file write/rename fails.
///
/// Details:
/// - Comments and unrelated keys are preserved: only the matched line is
///   rewritten in place. When no existing line matches, the canonical
///   `key = value` pair is appended.
/// - Aliases are migrated in the same pass: an alias line on disk is rewritten
///   with the primary key.
/// - File is bootstrapped from the matching skeleton when missing or empty.
/// - Writes go through [`atomic_write`] (temp file + rename, mode `0o600` on
///   Unix), so a partially-written file is never visible.
pub fn patch_key(req: &PatchRequest<'_>) -> Result<PatchOutcome, ConfigWriteError> {
    if req.key.trim().is_empty() {
        return Err(ConfigWriteError::Invalid(
            "patch key must not be empty".into(),
        ));
    }
    let path = resolve_path(req.file);
    let alias_norms: Vec<String> = req
        .aliases
        .iter()
        .map(|a| normalize_key(a))
        .filter(|a| !a.is_empty())
        .collect();
    let snapshot = read_optional_snapshot(&path)?;
    let mut lines = lines_from_snapshot(snapshot.as_deref(), req.file);
    let replaced = replace_in_place(&mut lines, req.key, &alias_norms, req.value);
    if !replaced {
        lines.push(format!("{} = {}", req.key, req.value));
    }
    let new_content = lines_to_content(&lines, req.key, req.value);

    // Compare against current on-disk state to short-circuit no-op writes.
    if snapshot.as_deref() == Some(new_content.as_str()) {
        return Ok(PatchOutcome::NoChange { path });
    }

    if req.dry_run {
        return Ok(PatchOutcome::DryRun {
            path,
            proposed: new_content,
        });
    }
    atomic_write(&path, &new_content)?;
    Ok(PatchOutcome::Written { path })
}

/// What: Apply multiple settings values through one atomic file replacement.
///
/// Inputs:
/// - `patches`: Canonical key/value entries that must commit together.
/// - `dry_run`: Whether to return proposed content without touching disk.
///
/// Output:
/// - One outcome for the complete transaction.
///
/// Details:
/// - The settings file is read once, every requested key is replaced or appended in memory,
///   and one same-directory atomic rename commits all values. Comments and unrelated keys remain.
///
/// # Errors
/// - Rejects empty/duplicate keys or returns the same I/O failures as [`patch_key`].
pub fn patch_settings_keys_atomic(
    patches: &[SettingsPatch<'_>],
    dry_run: bool,
) -> Result<PatchOutcome, ConfigWriteError> {
    if patches.is_empty() {
        return Err(ConfigWriteError::Invalid(
            "settings transaction must contain at least one key".to_string(),
        ));
    }
    let mut normalized = std::collections::BTreeSet::new();
    for patch in patches {
        let key = normalize_key(patch.key);
        if key.is_empty() {
            return Err(ConfigWriteError::Invalid(
                "settings transaction key must not be empty".to_string(),
            ));
        }
        if !normalized.insert(key) {
            return Err(ConfigWriteError::Invalid(format!(
                "settings transaction repeats key {}",
                patch.key
            )));
        }
    }
    let path = resolve_path(ConfigFile::Settings);
    let snapshot = read_optional_snapshot(&path)?;
    let mut lines = lines_from_snapshot(snapshot.as_deref(), ConfigFile::Settings);
    for patch in patches {
        if !replace_in_place(&mut lines, patch.key, &[], patch.value) {
            lines.push(format!("{} = {}", patch.key, patch.value));
        }
    }
    let first = patches.first().ok_or_else(|| {
        ConfigWriteError::Invalid("settings transaction unexpectedly became empty".to_string())
    })?;
    let content = lines_to_content(&lines, first.key, first.value);
    if snapshot.as_deref() == Some(content.as_str()) {
        return Ok(PatchOutcome::NoChange { path });
    }
    if dry_run {
        return Ok(PatchOutcome::DryRun {
            path,
            proposed: content,
        });
    }
    commit_settings_snapshot(&path, snapshot.as_deref(), &content)?;
    Ok(PatchOutcome::Written { path })
}

/// What: Atomically replace the entire content of a config file.
///
/// Inputs:
/// - `file`: Target [`ConfigFile`].
/// - `content`: Full new content.
/// - `dry_run`: When `true`, do not modify disk.
///
/// Output:
/// - [`PatchOutcome`] mirroring [`patch_key`] semantics.
///
/// # Errors
/// - [`ConfigWriteError::Io`] when the atomic temp-file write or rename fails.
///
/// Details:
/// - Used by callers that have already produced a fully serialized buffer
///   (e.g. theme pre-commit validation that writes to a temp path, validates,
///   then commits).
pub fn write_full_content(
    file: ConfigFile,
    content: &str,
    dry_run: bool,
) -> Result<PatchOutcome, ConfigWriteError> {
    let path = resolve_path(file);
    let current = read_optional_snapshot(&path)?;
    if current.as_deref() == Some(content) {
        return Ok(PatchOutcome::NoChange { path });
    }
    if dry_run {
        return Ok(PatchOutcome::DryRun {
            path,
            proposed: content.to_string(),
        });
    }
    atomic_write(&path, content)?;
    Ok(PatchOutcome::Written { path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// What: RAII guard that points HOME/XDG to a temp dir and restores them.
    ///
    /// Details:
    /// - Mirrors the helper inside `theme/config/tests.rs` but lives here so
    ///   patch tests can be self-contained.
    struct EnvGuard {
        base: PathBuf,
        cfg_dir: PathBuf,
        orig_home: Option<std::ffi::OsString>,
        orig_xdg: Option<std::ffi::OsString>,
        /// Home-resolution flag restored on drop.
        orig_home_config: bool,
        /// Explicitly displaced config root restored on drop.
        original_override: Option<std::path::PathBuf>,
    }

    impl EnvGuard {
        fn new(tag: &str) -> Self {
            let orig_home = std::env::var_os("HOME");
            let orig_xdg = std::env::var_os("XDG_CONFIG_HOME");
            let base = std::env::temp_dir().join(format!(
                "pacsea_patch_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("time")
                    .as_nanos()
            ));
            let cfg_dir = base.join(".config").join("pacsea");
            fs::create_dir_all(&cfg_dir).expect("create cfg dir");
            let orig_home_config = crate::theme::home_config_enabled();
            let original_override = crate::theme::config_dir_override();
            crate::theme::set_config_dir_override(None);
            unsafe {
                std::env::set_var("HOME", base.display().to_string());
                std::env::remove_var("XDG_CONFIG_HOME");
            }
            crate::theme::set_home_config_enabled(true);
            Self {
                base,
                cfg_dir,
                orig_home,
                orig_xdg,
                orig_home_config,
                original_override,
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            crate::theme::set_config_dir_override(self.original_override.take());
            crate::theme::set_home_config_enabled(self.orig_home_config);
            unsafe {
                if let Some(v) = self.orig_home.as_ref() {
                    std::env::set_var("HOME", v);
                } else {
                    std::env::remove_var("HOME");
                }
                if let Some(v) = self.orig_xdg.as_ref() {
                    std::env::set_var("XDG_CONFIG_HOME", v);
                } else {
                    std::env::remove_var("XDG_CONFIG_HOME");
                }
            }
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn patch_dry_run_does_not_touch_disk() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("dry_run");
        let path = env.cfg_dir.join("settings.conf");
        fs::write(&path, "sort_mode = best_matches\n").expect("write");

        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &["results_sort"],
            value: "alphabetical",
            dry_run: true,
        };
        let outcome = patch_key(&req).expect("patch ok");
        match outcome {
            PatchOutcome::DryRun { path: p, proposed } => {
                assert_eq!(p, path);
                assert!(
                    proposed.contains("sort_mode = alphabetical"),
                    "proposed should contain new value, got: {proposed}"
                );
            }
            other => panic!("expected DryRun, got {other:?}"),
        }
        let actual = fs::read_to_string(&path).expect("read after dry-run");
        assert_eq!(
            actual, "sort_mode = best_matches\n",
            "dry-run must not modify disk"
        );
        drop(env);
    }

    #[test]
    fn patch_writes_and_preserves_comments() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("preserve");
        let path = env.cfg_dir.join("settings.conf");
        let original = "# header comment\n\
             # describes sort_mode\n\
             sort_mode = best_matches\n\
             # below is unrelated\n\
             show_install_pane = true\n";
        fs::write(&path, original).expect("write");

        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &[],
            value: "alphabetical",
            dry_run: false,
        };
        let outcome = patch_key(&req).expect("patch ok");
        assert!(matches!(outcome, PatchOutcome::Written { .. }));

        let after = fs::read_to_string(&path).expect("read after");
        assert!(after.contains("# header comment"));
        assert!(after.contains("# describes sort_mode"));
        assert!(after.contains("sort_mode = alphabetical"));
        assert!(after.contains("show_install_pane = true"));
        assert!(!after.contains("sort_mode = best_matches"));
        drop(env);
    }

    #[test]
    fn patch_no_change_when_value_matches() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("nochange");
        let path = env.cfg_dir.join("settings.conf");
        fs::write(&path, "sort_mode = alphabetical\n").expect("write");

        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &[],
            value: "alphabetical",
            dry_run: false,
        };
        let outcome = patch_key(&req).expect("patch ok");
        assert!(matches!(outcome, PatchOutcome::NoChange { .. }));
        drop(env);
    }

    #[test]
    fn patch_migrates_alias_to_primary_key() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("alias");
        let path = env.cfg_dir.join("settings.conf");
        fs::write(&path, "results_sort = best_matches\n").expect("write");

        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &["results_sort"],
            value: "alphabetical",
            dry_run: false,
        };
        let outcome = patch_key(&req).expect("patch ok");
        assert!(matches!(outcome, PatchOutcome::Written { .. }));

        let after = fs::read_to_string(&path).expect("read after");
        assert!(
            after.contains("sort_mode = alphabetical"),
            "alias should migrate to primary key, got: {after}"
        );
        assert!(
            !after.contains("results_sort = best_matches"),
            "alias line should be replaced, got: {after}"
        );
        drop(env);
    }

    #[test]
    fn patch_appends_when_key_missing() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("append");
        let path = env.cfg_dir.join("settings.conf");
        fs::write(&path, "show_install_pane = true\n").expect("write");

        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &[],
            value: "alphabetical",
            dry_run: false,
        };
        let outcome = patch_key(&req).expect("patch ok");
        assert!(matches!(outcome, PatchOutcome::Written { .. }));

        let after = fs::read_to_string(&path).expect("read after");
        assert!(after.contains("show_install_pane = true"));
        assert!(after.contains("sort_mode = alphabetical"));
        drop(env);
    }

    #[test]
    fn patch_seeds_skeleton_when_file_missing() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("seed");
        let path = env.cfg_dir.join("settings.conf");
        assert!(!path.exists());

        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &[],
            value: "alphabetical",
            dry_run: false,
        };
        let outcome = patch_key(&req).expect("patch ok");
        assert!(matches!(outcome, PatchOutcome::Written { .. }));
        let after = fs::read_to_string(&path).expect("read after");
        // Skeleton text should be present (header sentinel comment)
        assert!(
            after.contains("Pacsea settings"),
            "should bootstrap from skeleton, got: {after}"
        );
        assert!(after.contains("sort_mode = alphabetical"));
        drop(env);
    }

    #[test]
    fn atomic_settings_transaction_updates_all_keys_and_preserves_others() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("multi_settings");
        let path = env.cfg_dir.join("settings.conf");
        fs::write(
            &path,
            "# budgets\npi_scan_background_starts_per_hour = 5\npi_scan_background_token_cap_24h = 500000\npi_scan_background_cost_cap_24h = 1.25\npi_scan_enabled = true\n",
        )
        .expect("write");

        let outcome = patch_settings_keys_atomic(
            &[
                SettingsPatch {
                    key: "pi_scan_background_starts_per_hour",
                    value: "10",
                },
                SettingsPatch {
                    key: "pi_scan_background_token_cap_24h",
                    value: "1000000",
                },
                SettingsPatch {
                    key: "pi_scan_background_cost_cap_24h",
                    value: "0.00",
                },
            ],
            false,
        )
        .expect("transaction");

        assert!(matches!(outcome, PatchOutcome::Written { .. }));
        let after = fs::read_to_string(path).expect("read");
        assert!(after.contains("# budgets"));
        assert!(after.contains("pi_scan_background_starts_per_hour = 10"));
        assert!(after.contains("pi_scan_background_token_cap_24h = 1000000"));
        assert!(after.contains("pi_scan_background_cost_cap_24h = 0.00"));
        assert!(after.contains("pi_scan_enabled = true"));
        drop(env);
    }

    #[test]
    fn atomic_settings_transaction_rejects_snapshot_drift_without_writing() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("multi_settings_drift");
        let path = env.cfg_dir.join("settings.conf");
        let original = "pi_scan_background_starts_per_hour = 5\nunrelated = before\n";
        let drifted = "pi_scan_background_starts_per_hour = 5\nunrelated = concurrent\n";
        let proposed = "pi_scan_background_starts_per_hour = 10\nunrelated = before\n";
        fs::write(&path, original).expect("original");
        let snapshot = read_optional_snapshot(&path).expect("snapshot");
        fs::write(&path, drifted).expect("concurrent edit");

        let error = commit_settings_snapshot(&path, snapshot.as_deref(), proposed)
            .expect_err("drift must reject");

        assert!(matches!(error, ConfigWriteError::Invalid(_)));
        assert_eq!(fs::read_to_string(&path).expect("read"), drifted);
        drop(env);
    }

    #[test]
    fn atomic_settings_transaction_dry_run_and_invalid_input_do_not_mutate() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("multi_settings_dry");
        let path = env.cfg_dir.join("settings.conf");
        let original = "pi_scan_background_starts_per_hour = 5\n";
        fs::write(&path, original).expect("write");
        let patches = [SettingsPatch {
            key: "pi_scan_background_starts_per_hour",
            value: "10",
        }];

        assert!(matches!(
            patch_settings_keys_atomic(&patches, true).expect("dry transaction"),
            PatchOutcome::DryRun { .. }
        ));
        assert!(patch_settings_keys_atomic(&[], false).is_err());
        assert_eq!(fs::read_to_string(path).expect("read"), original);
        drop(env);
    }

    #[test]
    fn patch_rejects_empty_key() {
        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "  ",
            aliases: &[],
            value: "x",
            dry_run: true,
        };
        let err = patch_key(&req).expect_err("should reject empty key");
        assert!(matches!(err, ConfigWriteError::Invalid(_)));
    }

    #[test]
    #[cfg(unix)]
    fn parent_directory_sync_surfaces_open_failure() {
        let temp = tempfile::tempdir().expect("temp");
        let missing_target = temp.path().join("missing-parent/settings.conf");

        let error = sync_parent_directory(&missing_target).expect_err("missing parent must fail");
        assert!(
            matches!(error, ConfigWriteError::Io { path, .. } if path == temp.path().join("missing-parent"))
        );
    }

    #[test]
    #[cfg(unix)]
    fn post_rename_sync_failure_restores_exact_prior_snapshot() {
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("sync_rollback");
        let path = env.cfg_dir.join("settings.conf");
        let original = b"# exact prior bytes\npi_scan_background_starts_per_hour = 5\n";
        fs::write(&path, original).expect("seed prior snapshot");
        fail_next_parent_directory_sync_after_rename();

        let error = atomic_write(
            &path,
            "# changed\npi_scan_background_starts_per_hour = 10\n",
        )
        .expect_err("injected post-rename sync failure must reject");

        assert!(
            error
                .to_string()
                .contains("rollback restored the exact prior settings snapshot")
        );
        assert_eq!(fs::read(&path).expect("restored bytes"), original);
        drop(env);
    }

    #[test]
    #[cfg(unix)]
    fn atomic_write_uses_restrictive_mode() {
        use std::os::unix::fs::PermissionsExt;
        let _g = crate::theme::test_mutex().lock().expect("mutex");
        let env = EnvGuard::new("mode");
        let path = env.cfg_dir.join("settings.conf");
        let req = PatchRequest {
            file: ConfigFile::Settings,
            key: "sort_mode",
            aliases: &[],
            value: "alphabetical",
            dry_run: false,
        };
        patch_key(&req).expect("patch ok");
        let mode = fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "atomic write should leave file mode 0o600"
        );
        drop(env);
    }

    #[test]
    #[cfg(unix)]
    fn atomic_write_preserves_dangling_symlink_and_rejects_symlink_loop() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let temp = tempfile::tempdir().expect("temp dir");
        let target = temp.path().join("real_target.conf");
        let link = temp.path().join("link.conf");
        symlink(&target, &link).expect("dangling symlink");

        atomic_write(&link, "sort_mode = alphabetical\n").expect("write through dangling symlink");
        assert!(
            fs::symlink_metadata(&link)
                .expect("link meta")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&target).expect("read target"),
            "sort_mode = alphabetical\n"
        );
        assert_eq!(
            fs::metadata(&target)
                .expect("target meta")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let loop_a = temp.path().join("loop_a.conf");
        let loop_b = temp.path().join("loop_b.conf");
        symlink(&loop_b, &loop_a).expect("loop a");
        symlink(&loop_a, &loop_b).expect("loop b");
        let err = atomic_write(&loop_a, "x = 1\n").expect_err("symlink loop must fail");
        assert!(matches!(err, ConfigWriteError::Io { .. }));
        assert!(
            fs::symlink_metadata(&loop_a)
                .expect("loop_a meta")
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    #[cfg(unix)]
    fn atomic_write_allows_40_symlink_hops_and_rejects_41() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("temp dir");
        let target = temp.path().join("target.conf");
        fs::write(&target, "before = 1\n").expect("seed target");

        let mut prev = target.clone();
        for hop in 1..=MAX_SYMLINK_DEPTH {
            let link = temp.path().join(format!("link_{hop:02}"));
            symlink(&prev, &link).expect("create chain link");
            prev = link;
        }
        let link_40 = prev;

        atomic_write(&link_40, "after = 2\n").expect("40-hop symlink chain must succeed");
        assert!(
            fs::symlink_metadata(&link_40)
                .expect("link 40 meta")
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).expect("read"), "after = 2\n");

        let link_41 = temp.path().join("link_41");
        symlink(&link_40, &link_41).expect("create 41st hop");
        let err = atomic_write(&link_41, "too_deep = 3\n").expect_err("41 hops must fail");
        assert!(matches!(err, ConfigWriteError::Io { .. }));
        assert!(
            fs::symlink_metadata(&link_41)
                .expect("link 41 meta")
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).expect("read"), "after = 2\n");
    }

    #[test]
    #[cfg(unix)]
    fn post_rename_sync_failure_skips_rollback_after_intervening_write() {
        let temp = tempfile::tempdir().expect("temp dir");

        // Case 1: existing file replaced by another writer before parent sync returns Err.
        let existing_path = temp.path().join("existing.conf");
        fs::write(&existing_path, "prior = 1\n").expect("seed prior");
        let err = atomic_write_with_parent_sync(&existing_path, "first = 2\n", true, |target| {
            let sibling = target.with_extension("other");
            fs::write(&sibling, "newer = 3\n").expect("write newer");
            fs::rename(&sibling, target).expect("intervening rename");
            Err(ConfigWriteError::Io {
                path: temp.path().to_path_buf(),
                source: std::io::Error::other("injected parent sync failure"),
            })
        })
        .expect_err("sync failure must return error");
        assert!(
            err.to_string().contains("rollback skipped"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read_to_string(&existing_path).expect("newer write must survive"),
            "newer = 3\n"
        );

        // Case 2: newly created file replaced by another writer must not be deleted by rollback.
        let created_path = temp.path().join("created.conf");
        let err = atomic_write_with_parent_sync(&created_path, "first = 2\n", true, |target| {
            let sibling = target.with_extension("other");
            fs::write(&sibling, "newer = 3\n").expect("write newer");
            fs::rename(&sibling, target).expect("intervening rename");
            Err(ConfigWriteError::Io {
                path: temp.path().to_path_buf(),
                source: std::io::Error::other("injected parent sync failure"),
            })
        })
        .expect_err("sync failure must return error");
        assert!(
            err.to_string().contains("rollback skipped"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read_to_string(&created_path).expect("newer write must not be deleted"),
            "newer = 3\n"
        );
    }
}
