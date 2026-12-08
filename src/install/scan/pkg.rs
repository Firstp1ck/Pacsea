/*!
What: Package scan command builder

Input:
- Package name to scan

Output:
- Vector of shell commands for scanning an AUR package

Details:
- Handles repository fetching, makepkg, and all scan stages
*/

#[cfg(not(target_os = "windows"))]
use super::{common, summary};

#[cfg(not(target_os = "windows"))]
/// What: Assemble the shell command sequence used to scan an AUR package in a temporary workspace.
///
/// Input:
/// - `pkg`: AUR package name to clone and analyse.
///
/// Output:
/// - Ordered vector of shell fragments executed sequentially in a spawned terminal.
///
/// Details:
/// - Handles repository fetching, `makepkg -o`, optional scanners, and summary reporting.
/// - Ensures each step logs progress and tolerates partial failures where possible.
/// - Note: Kept for backward compatibility; new code should use `build_scan_cmds_for_pkg_without_sleuth`.
#[allow(dead_code)] // Kept for backward compatibility
pub fn build_scan_cmds_for_pkg(pkg: &str) -> Vec<String> {
    // All commands are joined with " && " and run in a single bash -lc invocation in a terminal.
    // Keep each step resilient so later steps still run where possible.
    let mut cmds: Vec<String> = Vec::new();

    add_setup_commands(&mut cmds, pkg);
    add_fetch_commands(&mut cmds, pkg);
    add_makepkg_commands(&mut cmds, pkg);
    add_all_scans(&mut cmds);
    add_summary_commands(&mut cmds, pkg);

    cmds
}

/// What: Assemble the shell command sequence for scanning (excluding aur-sleuth).
///
/// Input:
/// - `pkg`: AUR package name to clone and analyse.
///
/// Output:
/// - Ordered vector of shell fragments executed sequentially via PTY.
///
/// Details:
/// - Handles repository fetching, `makepkg -o`, optional scanners (excluding sleuth), and summary reporting.
/// - Used for integrated process execution (aur-sleuth runs separately in terminal).
#[cfg(not(target_os = "windows"))]
pub fn build_scan_cmds_for_pkg_without_sleuth(pkg: &str) -> Vec<String> {
    // All commands are joined with " && " and run in a single bash -lc invocation via PTY.
    // Keep each step resilient so later steps still run where possible.
    let mut cmds: Vec<String> = Vec::new();

    add_setup_commands(&mut cmds, pkg);
    add_fetch_commands(&mut cmds, pkg);
    add_makepkg_commands(&mut cmds, pkg);
    add_scans_without_sleuth(&mut cmds);
    add_summary_commands_without_sleuth(&mut cmds, pkg);

    cmds
}

/// What: Add setup commands (working directory, logging) to command vector.
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
/// - `pkg`: Package name.
///
/// Output:
/// - Appends setup commands to the vector.
#[cfg(not(target_os = "windows"))]
fn add_setup_commands(cmds: &mut Vec<String>, pkg: &str) {
    // 0) Create and enter working directory; remember it for later messages
    cmds.push(format!("pkg='{pkg}'"));
    cmds.push("echo \"[PACSEA] scan_start pkg='$pkg' ts=$(date -Ins) shell=$SHELL term=$TERM display=$DISPLAY\"".to_string());
    cmds.push("work=$(mktemp -d -t pacsea_scan_XXXXXXXX)".to_string());
    cmds.push("echo \"Pacsea: scanning AUR package '$pkg'\"".to_string());
    cmds.push("echo \"Working directory: $work\"".to_string());
    // The EXIT trap must not wait for a keypress: the scan runs in a PTY whose input Pacsea
    // never feeds, so a hold `read` would keep the operation in progress forever (#178).
    // bash is the PTY session leader, so its exit sends SIGHUP to `tee`; the trap closes
    // stdout and waits for `tee` to copy the last lines, bounded by a 5 s watchdog in case a
    // leaked child still holds the pipe.
    cmds.push("cd \"$work\" && { export PACSEA_DEBUG_LOG=\"$(pwd)/.pacsea_debug.log\"; exec > >(tee -a \"$PACSEA_DEBUG_LOG\") 2>&1; pacsea_tee_pid=$!; exec 9>>\"$PACSEA_DEBUG_LOG\"; export BASH_XTRACEFD=9; set -x; echo \"Pacsea debug: $(date) start scan for '$pkg' in $PWD\"; trap 'code=$?; echo; echo \"Pacsea debug: exit code=$code\"; echo \"Log: $PACSEA_DEBUG_LOG\"; exec >&- 2>&-; { sleep 5; kill \"$pacsea_tee_pid\"; } & pacsea_tee_watchdog=$!; wait \"$pacsea_tee_pid\"; kill \"$pacsea_tee_watchdog\"' EXIT; }".to_string());
    cmds.push("if command -v git >/dev/null 2>&1 || pacman -Qi git >/dev/null 2>&1; then :; else echo 'git not found. Cannot clone AUR repo.'; false; fi".to_string());
}

/// What: Add repository fetching commands to command vector.
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
/// - `_pkg`: Package name (unused, shell variable $pkg is set earlier).
///
/// Output:
/// - Appends fetch commands to the vector.
///
/// Details:
/// - `_pkg` parameter is kept for API consistency but unused in Rust code.
/// - The shell variable `$pkg` is set in `add_setup_commands()` earlier in the command chain.
/// - The underscore prefix suppresses Rust/clippy warnings for intentionally unused parameters.
#[cfg(not(target_os = "windows"))]
fn add_fetch_commands(cmds: &mut Vec<String>, _pkg: &str) {
    // Note: _pkg is unused in Rust code; shell variable $pkg is used in command strings.
    // Parameter kept for API consistency with other command builder functions.
    // 1) Fetch PKGBUILD via AUR helper first; fallback to git clone
    cmds.push("echo 'Fetching PKGBUILD via AUR helper (-G)…'".to_string());
    cmds.push("echo \"[PACSEA] phase=fetch_helper ts=$(date -Ins)\"".to_string());
    cmds.push("(if command -v paru >/dev/null 2>&1; then paru -G \"$pkg\"; elif command -v yay >/dev/null 2>&1; then yay -G \"$pkg\"; else echo 'No AUR helper (paru/yay) found for -G'; false; fi) || (echo 'Falling back to git clone…'; git clone --depth 1 \"https://aur.archlinux.org/${pkg}.git\" || { echo 'Clone failed'; false; })".to_string());
    cmds.push("if [ -f \"$pkg/PKGBUILD\" ]; then cd \"$pkg\"; else f=$(find \"$pkg\" -maxdepth 3 -type f -name PKGBUILD 2>/dev/null | head -n1); if [ -n \"$f\" ]; then cd \"$(dirname \"$f\")\"; elif [ -d \"$pkg\" ]; then cd \"$pkg\"; fi; fi".to_string());
    cmds.push("echo \"PKGBUILD path: $(pwd)/PKGBUILD\"".to_string());
}

/// What: Add makepkg commands to command vector.
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
/// - `_pkg`: Package name (unused, shell variable $pkg is set earlier).
///
/// Output:
/// - Appends makepkg commands to the vector.
///
/// Details:
/// - Handles PKGBUILD location fallbacks and helper cache population.
/// - `_pkg` parameter is kept for API consistency but unused in Rust code.
/// - The shell variable `$pkg` is set in `add_setup_commands()` earlier in the command chain.
/// - The underscore prefix suppresses Rust/clippy warnings for intentionally unused parameters.
#[cfg(not(target_os = "windows"))]
fn add_makepkg_commands(cmds: &mut Vec<String>, _pkg: &str) {
    // Note: _pkg is unused in Rust code; shell variable $pkg is used in command strings.
    // Parameter kept for API consistency with other command builder functions.
    // 2) Download sources only
    cmds.push("echo 'Running makepkg -o (download sources only)…'".to_string());
    cmds.push("echo \"[PACSEA] phase=makepkg_download ts=$(date -Ins)\"".to_string());
    // Do not abort the whole chain if makepkg fails (e.g., missing base-devel). Continue scanning.
    cmds.push("({ \
        if [ ! -f PKGBUILD ]; then \
            echo 'PKGBUILD not found; fallback: re-clone via git…'; \
            cd .. || true; \
            rm -rf \"$pkg\" 2>/dev/null || true; \
            git clone --depth 1 \"https://aur.archlinux.org/${pkg}.git\" || true; \
            if [ -f \"$pkg/PKGBUILD\" ]; then \
                cd \"$pkg\"; \
            else \
                f=$(find \"$pkg\" -maxdepth 3 -type f -name PKGBUILD 2>/dev/null | head -n1); \
                if [ -n \"$f\" ]; then cd \"$(dirname \"$f\")\" || true; else echo 'PKGBUILD still missing after git fallback'; fi; \
            fi; \
        fi; \
        if [ ! -f PKGBUILD ]; then \
            echo 'Trying helper -S to populate cache and copy build files…'; \
            cdir=''; \
            if command -v paru >/dev/null 2>&1; then \
                echo 'Detecting paru buildDir…'; \
                bdir=$(paru -Pg 2>/dev/null | grep -m1 -o '\"buildDir\": *\"[^\"]*\"' | cut -d '\"' -f4); \
                bdir=${bdir:-\"$HOME/.cache/paru\"}; \
                echo \"Paru buildDir: $bdir\"; \
                echo 'Cleaning existing cached package directory…'; \
                find \"$bdir\" -maxdepth 5 -type d -name \"$pkg\" -exec rm -rf {} + 2>/dev/null || true; \
                echo 'Populating paru cache with -S (auto-abort, 20s timeout)…'; \
                timeout 20s bash -lc 'yes n | paru -S --aur \"$pkg\"' >/dev/null 2>&1 || true; \
                cdir=$(find \"$bdir\" -maxdepth 6 -type f -name PKGBUILD -path \"*/$pkg/*\" 2>/dev/null | head -n1); \
                if [ -z \"$cdir\" ]; then cdir=$(find \"$bdir\" -maxdepth 6 -type f -name PKGBUILD 2>/dev/null | head -n1); fi; \
            elif command -v yay >/dev/null 2>&1; then \
                echo 'Detecting yay buildDir…'; \
                bdir=$(yay -Pg 2>/dev/null | grep -m1 -o '\"buildDir\": *\"[^\"]*\"' | cut -d '\"' -f4); \
                bdir=${bdir:-\"$HOME/.cache/yay\"}; \
                echo \"Yay buildDir: $bdir\"; \
                echo 'Cleaning existing cached package directory…'; \
                find \"$bdir\" -maxdepth 5 -type d -name \"$pkg\" -exec rm -rf {} + 2>/dev/null || true; \
                echo 'Populating yay cache with -S (auto-abort, 20s timeout)…'; \
                timeout 20s bash -lc 'yes n | yay -S --aur --noconfirm \"$pkg\"' >/dev/null 2>&1 || true; \
                cdir=$(find \"$bdir\" -maxdepth 6 -type f -name PKGBUILD -path \"*/$pkg/*\" 2>/dev/null | head -n1); \
                if [ -z \"$cdir\" ]; then cdir=$(find \"$bdir\" -maxdepth 6 -type f -name PKGBUILD 2>/dev/null | head -n1); fi; \
            fi; \
            if [ -n \"$cdir\" ]; then \
                cd \"$(dirname \"$cdir\")\" || true; \
            else \
                echo 'Could not locate PKGBUILD in helper cache.'; \
            fi; \
        fi; \
        echo \"PKGBUILD path: $(pwd)/PKGBUILD\"; \
        if [ -f PKGBUILD ]; then \
            makepkg -o --noconfirm && echo 'makepkg -o: sources downloaded.'; \
        else \
            echo 'Skipping makepkg -o: PKGBUILD still missing.'; \
        fi; \
    }) || echo 'makepkg -o failed or partially completed; continuing'".to_string());
}

/// What: Add all scan commands to command vector.
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
///
/// Output:
/// - Appends all scan commands to the vector.
/// - Note: Kept for backward compatibility; new code should use `add_scans_without_sleuth`.
#[cfg(not(target_os = "windows"))]
#[allow(dead_code)] // Kept for backward compatibility
fn add_all_scans(cmds: &mut Vec<String>) {
    common::add_pattern_exports(cmds);
    common::add_clamav_scan(cmds);
    common::add_trivy_scan(cmds);
    common::add_semgrep_scan(cmds);
    common::add_sleuth_scan(cmds);
    common::add_shellcheck_scan(cmds);
    common::add_shellcheck_risk_eval(cmds);
    common::add_custom_pattern_scan(cmds);
    common::add_virustotal_scan(cmds);
}

/// What: Add scan commands to command vector (excluding aur-sleuth).
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
///
/// Output:
/// - Appends scan commands (excluding sleuth) to the vector.
///
/// Details:
/// - Used for integrated process execution (aur-sleuth runs separately in terminal).
#[cfg(not(target_os = "windows"))]
pub fn add_scans_without_sleuth(cmds: &mut Vec<String>) {
    common::add_pattern_exports(cmds);
    common::add_clamav_scan(cmds);
    common::add_trivy_scan(cmds);
    common::add_semgrep_scan(cmds);
    // Skip sleuth - runs in separate terminal
    common::add_shellcheck_scan(cmds);
    common::add_shellcheck_risk_eval(cmds);
    common::add_custom_pattern_scan(cmds);
    common::add_virustotal_scan(cmds);
}

/// What: Add summary commands to command vector.
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
/// - `_pkg`: Package name (unused, shell variable $pkg is set earlier).
///
/// Output:
/// - Appends summary commands to the vector.
/// - Note: Kept for backward compatibility; new code should use `add_summary_commands_without_sleuth`.
///
/// Details:
/// - `_pkg` parameter is kept for API consistency but unused in Rust code.
/// - The shell variable `$pkg` is set in `add_setup_commands()` earlier in the command chain.
/// - The underscore prefix suppresses Rust/clippy warnings for intentionally unused parameters.
#[cfg(not(target_os = "windows"))]
#[allow(dead_code)] // Kept for backward compatibility
fn add_summary_commands(cmds: &mut Vec<String>, _pkg: &str) {
    // Note: _pkg is unused in Rust code; shell variable $pkg is used in command strings.
    // Parameter kept for API consistency with other command builder functions.
    // Final note with working directory for manual inspection
    cmds.push("echo".to_string());
    cmds.push("echo '--- Summary ---'".to_string());
    cmds.push("echo -e '\\033[1;36m[📊] Summary\\033[0m'".to_string());
    summary::add_overall_risk_calc(cmds);
    summary::add_clamav_summary(cmds);
    summary::add_trivy_summary(cmds);
    summary::add_semgrep_summary(cmds);
    summary::add_shellcheck_summary(cmds);
    summary::add_shellcheck_risk_summary(cmds);
    summary::add_sleuth_summary(cmds);
    summary::add_custom_and_vt_summary(cmds);
    cmds.push("echo".to_string());
    cmds.push("echo \"Pacsea: scan finished. Working directory preserved: $work\"".to_string());
    cmds.push("echo -e \"\\033[1;32m[✔] Pacsea: scan finished.\\033[0m Working directory preserved: $work\"".to_string());
}

/// What: Add summary commands to command vector (excluding aur-sleuth summary).
///
/// Input:
/// - `cmds`: Mutable reference to command vector.
/// - `_pkg`: Package name (unused, shell variable $pkg is set earlier).
///
/// Output:
/// - Appends summary commands (excluding sleuth) to the vector.
///
/// Details:
/// - Used for integrated process execution (aur-sleuth runs separately in terminal).
/// - `_pkg` parameter is kept for API consistency but unused in Rust code.
/// - The shell variable `$pkg` is set in `add_setup_commands()` earlier in the command chain.
/// - The underscore prefix suppresses Rust/clippy warnings for intentionally unused parameters.
#[cfg(not(target_os = "windows"))]
pub fn add_summary_commands_without_sleuth(cmds: &mut Vec<String>, _pkg: &str) {
    // Note: _pkg is unused in Rust code; shell variable $pkg is used in command strings.
    // Parameter kept for API consistency with other command builder functions.
    // Final note with working directory for manual inspection
    cmds.push("echo".to_string());
    cmds.push("echo '--- Summary ---'".to_string());
    cmds.push("echo -e '\\033[1;36m[📊] Summary\\033[0m'".to_string());
    summary::add_overall_risk_calc(cmds);
    summary::add_clamav_summary(cmds);
    summary::add_trivy_summary(cmds);
    summary::add_semgrep_summary(cmds);
    summary::add_shellcheck_summary(cmds);
    summary::add_shellcheck_risk_summary(cmds);
    // Skip sleuth summary - runs in separate terminal
    summary::add_custom_and_vt_summary(cmds);
    cmds.push("echo".to_string());
    cmds.push("echo \"Pacsea: scan finished. Working directory preserved: $work\"".to_string());
    cmds.push("echo -e \"\\033[1;32m[✔] Pacsea: scan finished.\\033[0m Working directory preserved: $work\"".to_string());
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use super::*;

    #[test]
    /// What: Ensure scan command generation for AUR packages exports expected steps and annotations.
    ///
    /// Inputs:
    /// - Package name `foobar` supplied to `build_scan_cmds_for_pkg`.
    ///
    /// Output:
    /// - Command list includes environment exports, git clone, makepkg fetch, optional scan sections, and summary note.
    ///
    /// Details:
    /// - Joins the command list to assert presence of key substrings, catching regressions in the scripted pipeline.
    fn build_scan_cmds_for_pkg_has_core_steps() {
        let cmds = build_scan_cmds_for_pkg("foobar");
        let joined = cmds.join("\n");

        assert!(
            joined.contains("pkg='foobar'"),
            "should export pkg variable with provided name"
        );
        assert!(
            joined.contains("git clone --depth 1 \"https://aur.archlinux.org/${pkg}.git\""),
            "should clone the AUR repo using the pkg variable"
        );
        assert!(
            joined.contains("makepkg -o --noconfirm"),
            "should attempt to download sources with makepkg -o"
        );
        assert!(
            joined.contains("--- ClamAV scan (optional) ---"),
            "should include ClamAV scan section"
        );
        assert!(
            joined.contains("--- Trivy filesystem scan (optional) ---"),
            "should include Trivy FS scan section"
        );
        assert!(
            joined.contains("--- Semgrep static analysis (optional) ---"),
            "should include Semgrep scan section"
        );
        assert!(
            joined.contains("--- VirusTotal hash lookups (requires VT_API_KEY env var) ---"),
            "should include VirusTotal lookup section"
        );
        assert!(
            joined.contains("echo '--- Summary ---'"),
            "should include final summary section"
        );
        assert!(
            joined.contains("Pacsea: scan finished. Working directory preserved: $work"),
            "should print final working directory note"
        );
    }

    #[test]
    /// What: Ensure the integrated scan's exit trap never waits for a keypress.
    ///
    /// Inputs:
    /// - Scan command built by `build_scan_cmds_for_pkg_without_sleuth("foobar")`.
    ///
    /// Output:
    /// - No hold prompt or single-key `read` appears in the generated script.
    ///
    /// Details:
    /// - The integrated scan runs in a PTY whose input Pacsea never feeds, so a hold
    ///   prompt keeps the operation "in progress" forever (issue #178).
    fn integrated_scan_cmds_have_no_keypress_hold() {
        let joined = build_scan_cmds_for_pkg_without_sleuth("foobar").join(" && ");

        assert!(
            !joined.contains("Press any key to close"),
            "integrated scan must not prompt for a keypress: {joined}"
        );
        assert!(
            !joined.contains("read -rn1"),
            "integrated scan must not block on a single-key read: {joined}"
        );
        assert!(
            joined.contains("Pacsea debug: exit code=$code"),
            "exit trap should still report the exit code"
        );
    }

    #[test]
    /// What: Run the scan setup and exit trap in bash with an input that never delivers a key.
    ///
    /// Inputs:
    /// - Setup commands for package `foobar`, followed by `true`, run by `bash -c` with a
    ///   private `TMPDIR` and a stdin pipe that stays open but never receives data.
    ///
    /// Output:
    /// - bash exits on its own within the deadline with status 0.
    ///
    /// Details:
    /// - Mirrors the PTY executor (`bash -c`, unfed input) to reproduce issue #178, where the
    ///   exit trap's `read` waited forever. The child is killed if the deadline passes.
    fn scan_exit_trap_finishes_without_keypress() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let tmp = tempfile::tempdir().expect("create temp dir");
        let mut cmds = Vec::new();
        add_setup_commands(&mut cmds, "foobar");
        cmds.push("true".to_string());
        let script = cmds.join(" && ");

        let mut child = Command::new("bash")
            .arg("-c")
            .arg(&script)
            .env("TMPDIR", tmp.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn bash");
        // Holding the pipe open is what keeps a blocking `read` from seeing EOF.
        let held_stdin = child.stdin.take().expect("child stdin");

        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().expect("poll bash") {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        drop(held_stdin);

        let status = status.expect("scan script blocked in its exit trap waiting for a key");
        assert!(status.success(), "scan setup should exit 0, got {status}");
    }

    #[test]
    /// What: Ensure the exit trap's last lines and exit status reach the PTY executor.
    ///
    /// Inputs:
    /// - Setup commands for package `foobar`, followed by `(exit 3)`, run through the real PTY
    ///   executor with a private `TMPDIR` and a `tee` shim that starts 0.3 s late.
    ///
    /// Output:
    /// - The executor receives "Pacsea debug: exit code=3" and the "Log:" line, and reports
    ///   the run as failed.
    ///
    /// Details:
    /// - bash is the PTY session leader, so its exit sends SIGHUP to `tee`. Unless bash waits
    ///   for `tee`, the lines `tee` has not copied yet are lost. The slow shim makes that
    ///   race deterministic instead of load-dependent.
    fn scan_exit_trap_output_survives_slow_tee() {
        use crate::install::ExecutorOutput;
        use crate::install::utils::shell_single_quote;
        use std::os::unix::fs::OpenOptionsExt;

        let tmp = tempfile::tempdir().expect("create temp dir");
        let shim_dir = tmp.path().join("bin");
        std::fs::create_dir(&shim_dir).expect("create shim dir");
        let mut shim = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(shim_dir.join("tee"))
            .expect("create tee shim");
        std::io::Write::write_all(
            &mut shim,
            b"#!/bin/sh\nsleep 0.3\nPATH=\"$SHIM_REAL_PATH\"\nexec tee \"$@\"\n",
        )
        .expect("write tee shim");
        drop(shim);

        let mut cmds = vec![
            format!(
                "export TMPDIR={}",
                shell_single_quote(&tmp.path().to_string_lossy())
            ),
            "export SHIM_REAL_PATH=\"$PATH\"".to_string(),
            format!(
                "export PATH={}:\"$PATH\"",
                shell_single_quote(&shim_dir.to_string_lossy())
            ),
        ];
        add_setup_commands(&mut cmds, "foobar");
        cmds.push("(exit 3)".to_string());
        let script = cmds.join(" && ");

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        crate::app::runtime::workers::executor::execute_command_pty(&script, None, tx);
        let mut lines = Vec::new();
        let mut success = None;
        while let Ok(out) = rx.try_recv() {
            match out {
                ExecutorOutput::Line(l) | ExecutorOutput::ReplaceLastLine(l) => lines.push(l),
                ExecutorOutput::Finished { success: ok, .. } => success = Some(ok),
                ExecutorOutput::Error(e) => lines.push(format!("ERROR: {e}")),
            }
        }

        assert!(
            lines
                .iter()
                .any(|l| l.contains("Pacsea debug: exit code=3")),
            "exit code line lost: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("Log: ")),
            "log path line lost: {lines:?}"
        );
        assert_eq!(success, Some(false), "failing scan must stay failed");
    }
}
