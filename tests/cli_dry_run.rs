//! Binary-level regression tests for `--dry-run` on CLI package mutation paths.
//!
//! Every external program the CLI could launch (privilege tools, pacman, AUR helpers,
//! mirror tools, shells) is shadowed by an inert stub that only records its invocation.
//! `PATH` contains nothing but the stub directory, so no real host tool can run and no
//! host package state can change. A non-dry-run positive control proves the stubs do
//! detect command execution.

#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// Programs shadowed by recording stubs.
const STUBBED_PROGRAMS: &[&str] = &[
    "sudo",
    "doas",
    "run0",
    "pkexec",
    "pacman",
    "paru",
    "yay",
    "makepkg",
    "reflector",
    "rate-mirrors",
    "pacman-mirrors",
    "eos-rankmirrors",
    "cachyos-rate-mirrors",
    "bash",
    "sh",
    "stdbuf",
    "pgrep",
    "fprintd-list",
    "checkupdates",
];

/// Upper bound for a single CLI run; dry-run must finish well within it.
const RUN_TIMEOUT: Duration = Duration::from_secs(30);

/// Isolated environment (stubs, config dir, HOME) for one CLI invocation.
struct Harness {
    /// Owns the temporary tree; removed on drop.
    root: TempDir,
    /// Directory holding the recording stubs; the only `PATH` entry.
    stub_dir: PathBuf,
    /// File every stub appends its invocation to.
    log: PathBuf,
    /// Directory passed via `--config-dir`.
    config_dir: PathBuf,
    /// Directory used as `HOME`.
    home: PathBuf,
}

impl Harness {
    /// What: Create an isolated environment with recording stubs for all mutating tools.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - A ready `Harness`.
    ///
    /// Details:
    /// - Stubs are `/bin/sh` scripts that append `<name> <args>` to the log and exit 0,
    ///   so a run that reaches a mutation step would "succeed" and leave evidence.
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("pacsea-cli-dry-run-")
            .tempdir()
            .expect("create temp root");
        let stub_dir = root.path().join("bin");
        let config_dir = root.path().join("config");
        let home = root.path().join("home");
        for dir in [&stub_dir, &config_dir, &home] {
            std::fs::create_dir_all(dir).expect("create harness dir");
        }
        let log = root.path().join("calls.log");
        for name in STUBBED_PROGRAMS {
            write_stub(&stub_dir.join(name));
        }
        Self {
            root,
            stub_dir,
            log,
            config_dir,
            home,
        }
    }

    /// What: Write a package list file inside the harness.
    ///
    /// Inputs:
    /// - `name`: File name.
    /// - `contents`: File contents.
    ///
    /// Output:
    /// - Absolute path of the written file.
    ///
    /// Details:
    /// - Used for `-I` / `-R` inputs.
    fn write_list(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.root.path().join(name);
        std::fs::write(&path, contents).expect("write package list");
        path
    }

    /// What: Run the real `pacsea` binary with the given arguments and stdin.
    ///
    /// Inputs:
    /// - `args`: CLI arguments (after `--config-dir`).
    /// - `stdin`: Bytes fed to stdin, e.g. `"y\n"` to accept any confirmation.
    ///
    /// Output:
    /// - The process output.
    ///
    /// Details:
    /// - Clears the environment, sets `PATH` to the stub dir only and `HOME` to a temp dir.
    /// - Panics if the process does not exit within [`RUN_TIMEOUT`] (it is killed first).
    fn run(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pacsea"))
            .arg("--config-dir")
            .arg(&self.config_dir)
            .args(args)
            .env_clear()
            .env("PATH", &self.stub_dir)
            .env("HOME", &self.home)
            .env("LANG", "C")
            .env("PACSEA_STUB_LOG", &self.log)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn pacsea binary");
        if let Some(mut input) = child.stdin.take() {
            // The child may exit without reading stdin; a broken pipe is fine.
            let _ = input.write_all(stdin.as_bytes());
        }
        let started = Instant::now();
        loop {
            if child.try_wait().expect("poll child").is_some() {
                break;
            }
            if started.elapsed() > RUN_TIMEOUT {
                let _ = child.kill();
                let output = child.wait_with_output().expect("collect killed child");
                panic!(
                    "pacsea {args:?} did not exit within {RUN_TIMEOUT:?}\nstdout:\n{}\nstderr:\n{}\ncalls:\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                    self.calls().join("\n"),
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        child.wait_with_output().expect("collect child output")
    }

    /// What: Read the recorded stub invocations.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - One entry per recorded call; empty when nothing was launched.
    ///
    /// Details:
    /// - A missing log file means no stub ran.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .map(|s| s.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
}

/// What: Write one executable recording stub.
///
/// Inputs:
/// - `path`: Destination path; the file name is what the stub records.
///
/// Output:
/// - None (panics on I/O failure).
///
/// Details:
/// - Uses only shell builtins so it works with an otherwise empty `PATH`.
fn write_stub(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script =
        "#!/bin/sh\nprintf '%s %s\\n' \"${0##*/}\" \"$*\" >> \"$PACSEA_STUB_LOG\"\nexit 0\n";
    std::fs::write(path, script).expect("write stub");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod stub");
}

/// What: Assert a dry-run invocation previewed its work and launched nothing.
///
/// Inputs:
/// - `harness`: Harness the command ran in.
/// - `args`: Arguments used (for messages).
/// - `output`: Process output.
///
/// Output:
/// - None (panics on violation).
///
/// Details:
/// - Requires exit code 0, a dry-run marker in the output, no confirmation prompt, and
///   zero recorded stub calls.
fn assert_inert_preview(harness: &Harness, args: &[&str], output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let calls = harness.calls();
    assert!(
        calls.is_empty(),
        "dry-run {args:?} launched external commands: {calls:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        output.status.success(),
        "dry-run {args:?} exited with {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("[DRY RUN]"),
        "dry-run {args:?} printed no preview\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !combined.contains("[y/N]") && !combined.contains("[Y/n]"),
        "dry-run {args:?} asked for confirmation\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

/// What: `--dry-run -i` previews the install without launching pacman, helpers, or sudo/doas.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Package names must appear in the preview.
#[test]
fn dry_run_install_launches_nothing() {
    let harness = Harness::new();
    let args = ["--dry-run", "-i", "foo,bar"];
    let output = harness.run(&args, "y\n");
    assert_inert_preview(&harness, &args, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("foo") && stdout.contains("bar"), "{stdout}");
}

/// What: `--dry-run -I FILE` previews the install from a parsed file and launches nothing.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Comment lines must be ignored, as in normal mode.
#[test]
fn dry_run_install_from_file_launches_nothing() {
    let harness = Harness::new();
    let list = harness.write_list("install.txt", "# comment\nfoo\nbar # trailing\n");
    let list = list.to_str().expect("utf-8 path");
    let args = ["--dry-run", "-I", list];
    let output = harness.run(&args, "y\n");
    assert_inert_preview(&harness, &args, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("foo") && stdout.contains("bar"), "{stdout}");
    assert!(!stdout.contains("comment"), "{stdout}");
}

/// What: `--dry-run -r` previews removal without prompting or launching sudo/doas pacman.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Stdin offers "y" so a regressed build would confirm and run the stub.
#[test]
fn dry_run_remove_launches_nothing() {
    let harness = Harness::new();
    let args = ["--dry-run", "-r", "foo", "bar"];
    let output = harness.run(&args, "y\n");
    assert_inert_preview(&harness, &args, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("-Rns") && stdout.contains("foo"),
        "{stdout}"
    );
}

/// What: `--dry-run -R FILE` previews removal from a parsed file and launches nothing.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Reproduces the reported bug (`-R packages.txt` invoked `doas/sudo pacman -Rns`).
#[test]
fn dry_run_remove_from_file_launches_nothing() {
    let harness = Harness::new();
    let list = harness.write_list("packages.txt", "# keep out\nfoo\nbar\n");
    let list = list.to_str().expect("utf-8 path");
    let args = ["--dry-run", "-R", list];
    let output = harness.run(&args, "y\n");
    assert_inert_preview(&harness, &args, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("foo") && stdout.contains("bar"), "{stdout}");
}

/// What: `--dry-run -R` still rejects an empty package file without launching anything.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - File validation is preserved in dry-run mode (exit code 1).
#[test]
fn dry_run_remove_from_empty_file_still_fails_validation() {
    let harness = Harness::new();
    let list = harness.write_list("empty.txt", "# only comments\n\n");
    let list = list.to_str().expect("utf-8 path");
    let output = harness.run(&["--dry-run", "-R", list], "y\n");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(harness.calls().is_empty(), "{:?}", harness.calls());
}

/// What: `--dry-run -u` previews the system update without credentials or commands.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Must not prompt for a password nor run pacman/AUR helper updates.
#[test]
fn dry_run_update_launches_nothing() {
    let harness = Harness::new();
    let args = ["--dry-run", "-u"];
    let output = harness.run(&args, "secret\ny\n");
    assert_inert_preview(&harness, &args, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("-Syu"), "{stdout}");
}

/// What: `--dry-run --update --mirrors` previews the mirror refresh and update, launching nothing.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Must not run the mirror script, credential warm-up, or update commands.
#[test]
fn dry_run_update_with_mirrors_launches_nothing() {
    let harness = Harness::new();
    let args = ["--dry-run", "--update", "--mirrors"];
    let output = harness.run(&args, "secret\ny\n");
    assert_inert_preview(&harness, &args, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.to_lowercase().contains("mirror"), "{stdout}");
}

/// What: Positive control: a normal `-r` run is detected by the stubs.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on failure).
///
/// Details:
/// - Proves the harness would catch a dry-run regression: without `--dry-run`, confirming
///   with "y" reaches the (stubbed) `sudo`/`doas pacman -Rns`.
#[test]
fn non_dry_run_remove_is_detected_by_stubs() {
    let harness = Harness::new();
    let output = harness.run(&["-r", "foo"], "y\n");
    let calls = harness.calls();
    assert!(
        calls.iter().any(|c| c.contains("pacman -Rns foo")),
        "expected a recorded pacman -Rns call, got {calls:?}\n{output:?}"
    );
}

/// What: CLI transaction previews work when external tools are absent.
///
/// Inputs:
/// - None.
///
/// Output:
/// - None (panics on a failed or mutating preview).
///
/// Details:
/// - An empty PATH directory prevents hidden reliance on host package tools.
#[test]
fn dry_run_without_external_tools_succeeds() {
    for args in [
        vec!["--dry-run", "-i", "foo"],
        vec!["--dry-run", "-r", "foo"],
        vec!["--dry-run", "--update", "--mirrors"],
    ] {
        let harness = Harness::new();
        for entry in std::fs::read_dir(&harness.stub_dir).expect("read stubs") {
            std::fs::remove_file(entry.expect("stub entry").path()).expect("remove stub");
        }
        let output = harness.run(&args, "");
        assert_inert_preview(&harness, &args, &output);
    }
}
