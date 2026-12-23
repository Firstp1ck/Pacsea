//! Update flag dispatch through the compiled CLI.

#![cfg(not(target_os = "windows"))]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What: Verify update flag dispatch through the real binary without mutating packages.
///
/// Inputs:
/// - `flag`: The short or long update flag.
///
/// Output:
/// - Asserts successful official and AUR update previews.
///
/// Details:
/// - Uses a private configuration and empty PATH; bounds execution to 30 seconds.
fn verify_update_flag(flag: &str) {
    let binary_path = Path::new(env!("CARGO_BIN_EXE_pacsea"));
    assert!(
        binary_path.is_file(),
        "pacsea binary missing: {}",
        binary_path.display()
    );
    let root = tempfile::tempdir().expect("private update test directory");
    let mut child = Command::new(binary_path)
        .args(["--dry-run", flag, "--config-dir"])
        .arg(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("execute pacsea");
    let started = Instant::now();
    while child.try_wait().expect("poll pacsea").is_none() {
        if started.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let output = child.wait_with_output().expect("collect timed-out pacsea");
            panic!("pacsea {flag} timed out: {output:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output().expect("collect pacsea output");
    assert!(output.status.success(), "pacsea {flag} failed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("[DRY RUN]"),
        "missing dry-run preview: {stdout}"
    );
    assert!(
        stdout.contains("pacman -Syu --noconfirm"),
        "missing official update: {stdout}"
    );
    assert!(
        stdout.contains("-Sua --noconfirm"),
        "missing AUR update: {stdout}"
    );
}

/// What: Verify the short update flag reaches the update handler.
///
/// Inputs:
/// - The real CLI with `--dry-run -u`.
///
/// Output:
/// - Successful official and AUR update previews.
///
/// Details:
/// - Runs without host commands, credentials, or package changes.
#[test]
fn test_update_short_flag_triggers_update() {
    verify_update_flag("-u");
}

/// What: Verify the long update flag reaches the update handler.
///
/// Inputs:
/// - The real CLI with `--dry-run --update`.
///
/// Output:
/// - Successful official and AUR update previews.
///
/// Details:
/// - Runs without host commands, credentials, or package changes.
#[test]
fn test_update_long_flag_triggers_update() {
    verify_update_flag("--update");
}
