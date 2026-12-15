//! Executes generated mirror scripts in a real shell against harmless fake tools.
//!
//! Every tool the script may call resolves to a script in a scratch directory, `PATH`
//! contains nothing else, and the mirrorlist lives in that directory, so no real
//! package manager, ranking tool or system file is touched.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::{ScriptPaths, build_mirror_script};

/// Distinguishes scratch directories created by tests in the same process.
static NEXT_HOST: AtomicUsize = AtomicUsize::new(0);

/// Mirrorlist content before any refresh.
const OLD_MIRRORLIST: &str = "Server = https://old.example/$repo/os/$arch\n";

/// `rate-mirrors` fake that supports `--include-countries` and returns one mirror.
const RATE_MIRRORS_OK: &str = "if [ \"$1\" = --help ]; then echo '  --include-countries <INCLUDE_COUNTRIES>'; exit 0; fi\n\
echo \"rate-mirrors $*\" >> \"$CALL_LOG\"\n\
echo '# ranked by fake'\n\
echo 'Server = https://new.example/$repo/os/$arch'";

/// `reflector` fake that records its arguments and writes the `--save` target.
const REFLECTOR_OK: &str = "echo \"reflector $*\" >> \"$CALL_LOG\"\n\
while [ $# -gt 0 ]; do if [ \"$1\" = --save ]; then echo 'Server = https://reflector.example' > \"$2\"; fi; shift; done";

/// What: Scratch host with fake tools, an `os-release` and a mirrorlist.
///
/// Inputs:
/// - Built by [`FakeHost::new`].
///
/// Output:
/// - Runs scripts via [`FakeHost::run`] and exposes resulting files.
///
/// Details:
/// - The directory is removed on drop.
struct FakeHost {
    /// Scratch root directory.
    root: PathBuf,
}

/// What: Render a path the way a POSIX shell on this host accepts it.
///
/// Inputs:
/// - `path`: Native path.
///
/// Output:
/// - String with forward slashes.
///
/// Details:
/// - A no-op on Unix; keeps the helper usable from MSYS-style shells.
fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl FakeHost {
    /// What: Create a scratch host that reports `distro` in `os-release`.
    ///
    /// Inputs:
    /// - `distro`: Distribution name written to `os-release`.
    ///
    /// Output:
    /// - Host with fake `sudo` (runs its arguments) and `pacman` (reports packages installed).
    ///
    /// Details:
    /// - Scratch directory lives under the system temp directory.
    fn new(distro: &str) -> Self {
        let id = NEXT_HOST.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("pacsea-mirror-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("fakes")).expect("create fakes dir");
        std::fs::write(root.join("os-release"), format!("NAME=\"{distro}\"\n"))
            .expect("write os-release");
        std::fs::write(root.join("mirrorlist"), OLD_MIRRORLIST).expect("write mirrorlist");
        std::fs::write(root.join("calls.log"), "").expect("write call log");
        let host = Self { root };
        host.fake("sudo", "exec \"$@\"");
        host.fake("pacman", "exit 0");
        host
    }

    /// What: Install a fake executable.
    ///
    /// Inputs:
    /// - `name`: Command name.
    /// - `body`: `/bin/sh` script body.
    ///
    /// Output:
    /// - Writes `fakes/<name>`; made executable by [`FakeHost::run`].
    ///
    /// Details:
    /// - Fakes log to `$CALL_LOG` when they need to prove they ran.
    fn fake(&self, name: &str, body: &str) {
        std::fs::write(
            self.root.join("fakes").join(name),
            format!("#!/bin/sh\n{body}\n"),
        )
        .expect("write fake");
    }

    /// What: Run the generated script for `countries` and `count`.
    ///
    /// Inputs:
    /// - `countries`: Selection passed to the builder.
    /// - `count`: Requested mirror count.
    ///
    /// Output:
    /// - Exit code and combined stdout/stderr.
    ///
    /// Details:
    /// - `PATH` holds only the fakes and wrappers for coreutils the script needs.
    fn run(&self, countries: &str, count: u16) -> (i32, String) {
        let os_release = posix(&self.root.join("os-release"));
        let mirrorlist = posix(&self.root.join("mirrorlist"));
        let paths = ScriptPaths {
            os_release: &os_release,
            mirrorlist: &mirrorlist,
        };
        let script = build_mirror_script("sudo", countries, count, &paths);
        let setup = "chmod +x \"$FAKES\"/* && mkdir -p \"$TOOLS\" && \
for t in grep mktemp cp date rm cat; do printf '#!/bin/sh\\nexec \"%s\" \"$@\"\\n' \"$(command -v \"$t\")\" > \"$TOOLS/$t\"; done && \
chmod +x \"$TOOLS\"/* && \
PATH=\"$(cd \"$FAKES\" && pwd):$(cd \"$TOOLS\" && pwd)\" exec \"$BASH\" -c \"$MIRROR_SCRIPT\" </dev/null";
        let output = Command::new("bash")
            .arg("-c")
            .arg(setup)
            .env("FAKES", posix(&self.root.join("fakes")))
            .env("TOOLS", posix(&self.root.join("tools")))
            .env("CALL_LOG", posix(&self.root.join("calls.log")))
            .env("TMPDIR", posix(&self.root))
            .env("MIRROR_SCRIPT", &script)
            .output()
            .expect("run bash");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.code().unwrap_or(-1), text)
    }

    /// What: Read the scratch mirrorlist.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - Current file content.
    ///
    /// Details:
    /// - Used to prove failures leave the list untouched.
    fn mirrorlist(&self) -> String {
        std::fs::read_to_string(self.root.join("mirrorlist")).expect("read mirrorlist")
    }

    /// What: Read the fake tool call log.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - One line per logged fake invocation.
    ///
    /// Details:
    /// - Empty when no logging fake ran.
    fn calls(&self) -> String {
        std::fs::read_to_string(self.root.join("calls.log")).expect("read call log")
    }

    /// What: Collect mirrorlist backups created by the script.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - Contents of every `mirrorlist.backup.*` file.
    ///
    /// Details:
    /// - The timestamp suffix is not asserted.
    fn backups(&self) -> Vec<String> {
        std::fs::read_dir(&self.root)
            .expect("read scratch dir")
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("mirrorlist.backup.")
            })
            .map(|e| std::fs::read_to_string(e.path()).expect("read backup"))
            .collect()
    }

    /// What: Count leftover staged temp files.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - Number of `tmp.*` files `mktemp` left in the scratch root.
    ///
    /// Details:
    /// - Every exit path must remove the staged file.
    fn staged_leftovers(&self) -> usize {
        std::fs::read_dir(&self.root)
            .expect("read scratch dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("tmp."))
            .count()
    }
}

impl Drop for FakeHost {
    /// What: Remove the scratch directory.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - Best-effort cleanup.
    ///
    /// Details:
    /// - Errors are ignored so a failing test still reports its own assertion.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
/// What: A missing reflector fails the refresh instead of reporting success.
///
/// Inputs:
/// - Plain Arch host without reflector.
///
/// Output:
/// - Exit status 1 with install guidance; mirrorlist untouched.
///
/// Details:
/// - Previously exited 0 after printing a skip notice.
fn missing_reflector_fails_with_guidance() {
    let host = FakeHost::new("Arch Linux");
    let (code, out) = host.run("Worldwide", 7);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("reflector is not installed"), "{out}");
    assert!(out.contains("sudo pacman -S reflector"), "{out}");
    assert_eq!(host.mirrorlist(), OLD_MIRRORLIST);
}

#[test]
/// What: Reflector runs with the requested count and succeeds.
///
/// Inputs:
/// - Plain Arch host with a working reflector; countries `Germany, Japan`; count `7`.
///
/// Output:
/// - Exit 0, `--latest 7`, the stored country names, and a refreshed mirrorlist.
///
/// Details:
/// - Reflector keeps receiving names as stored in settings.
fn reflector_success_uses_count_and_countries() {
    let host = FakeHost::new("Arch Linux");
    host.fake("reflector", REFLECTOR_OK);
    let (code, out) = host.run("Germany, Japan", 7);
    assert_eq!(code, 0, "{out}");
    let calls = host.calls();
    assert!(calls.contains("--country Germany, Japan"), "{calls}");
    assert!(calls.contains("--latest 7 "), "{calls}");
    assert!(host.mirrorlist().contains("reflector.example"));
}

#[test]
/// What: A failing reflector run fails the refresh.
///
/// Inputs:
/// - Plain Arch host whose reflector exits 2.
///
/// Output:
/// - Exit status 1 with a remedy.
///
/// Details:
/// - Previously `|| echo` turned this into success.
fn failing_reflector_fails_refresh() {
    let host = FakeHost::new("Arch Linux");
    host.fake("reflector", "exit 2");
    let (code, out) = host.run("Worldwide", 5);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("reflector could not refresh"), "{out}");
}

#[test]
/// What: A failing `EndeavourOS` helper fails the refresh but reflector still runs.
///
/// Inputs:
/// - `EndeavourOS` host; `eos-rankmirrors` exits 1; reflector works.
///
/// Output:
/// - Exit status 1, helper guidance, and a reflector call.
///
/// Details:
/// - The helper and reflector refresh different mirrorlists.
fn failing_eos_helper_fails_refresh_after_reflector() {
    let host = FakeHost::new("EndeavourOS");
    host.fake("eos-rankmirrors", "exit 1");
    host.fake("reflector", REFLECTOR_OK);
    let (code, out) = host.run("Worldwide", 5);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("eos-rankmirrors failed"), "{out}");
    assert!(host.calls().contains("reflector "), "{out}");
}

#[test]
/// What: A `CachyOS` helper that is missing and cannot be installed fails the refresh.
///
/// Inputs:
/// - `CachyOS` host where `pacman` reports nothing installed and installs fail.
///
/// Output:
/// - Exit status 1 with install guidance.
///
/// Details:
/// - Reflector is also missing here; both problems are reported.
fn missing_cachyos_helper_fails_refresh() {
    let host = FakeHost::new("CachyOS");
    host.fake("pacman", "exit 1");
    let (code, out) = host.run("Worldwide", 5);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("cachyos-rate-mirrors is not installed"),
        "{out}"
    );
    assert!(out.contains("reflector is not installed"), "{out}");
}

#[test]
/// What: Artix ranks several countries by ISO code, publishes and keeps a backup.
///
/// Inputs:
/// - Artix host with a capable rate-mirrors; countries `Germany, Japan`.
///
/// Output:
/// - Exit 0, `--include-countries=DE,JP`, new mirrorlist, backup of the old one, no temp leftovers.
///
/// Details:
/// - Strict multi-country support replaces the old single-country restriction.
fn artix_multi_country_publishes_with_backup() {
    let host = FakeHost::new("Artix Linux");
    host.fake("rate-mirrors", RATE_MIRRORS_OK);
    let (code, out) = host.run("Germany, Japan", 9);
    assert_eq!(code, 0, "{out}");
    let calls = host.calls();
    assert!(calls.contains("--include-countries=DE,JP "), "{calls}");
    assert!(
        calls.contains("--top-mirrors-number-to-retest=9"),
        "{calls}"
    );
    assert!(!calls.contains("--entry-country"), "{calls}");
    assert!(host.mirrorlist().contains("new.example"));
    assert_eq!(host.backups(), vec![OLD_MIRRORLIST.to_string()]);
    assert_eq!(host.staged_leftovers(), 0);
}

#[test]
/// What: Artix worldwide ranks without a filter or version probe.
///
/// Inputs:
/// - Artix host whose rate-mirrors does not list `--include-countries`.
///
/// Output:
/// - Exit 0 and no country option.
///
/// Details:
/// - Old rate-mirrors versions keep working for Worldwide.
fn artix_worldwide_needs_no_country_support() {
    let host = FakeHost::new("Artix Linux");
    host.fake(
        "rate-mirrors",
        "if [ \"$1\" = --help ]; then exit 0; fi\n\
echo \"rate-mirrors $*\" >> \"$CALL_LOG\"\n\
echo 'Server = https://new.example/$repo/os/$arch'",
    );
    let (code, out) = host.run("Worldwide", 4);
    assert_eq!(code, 0, "{out}");
    assert!(!host.calls().contains("--include-countries"));
    assert!(host.mirrorlist().contains("new.example"));
}

#[test]
/// What: Artix blocks country filtering on a rate-mirrors without `--include-countries`.
///
/// Inputs:
/// - Artix host whose rate-mirrors help lacks the option; country `Germany`.
///
/// Output:
/// - Exit 1 with upgrade guidance; ranking never ran; mirrorlist untouched; no backup.
///
/// Details:
/// - Falling back to `--entry-country` would silently rank other countries.
fn artix_old_rate_mirrors_is_blocked() {
    let host = FakeHost::new("Artix Linux");
    host.fake(
        "rate-mirrors",
        "if [ \"$1\" = --help ]; then echo '  --entry-country <ENTRY_COUNTRY>'; exit 0; fi\n\
echo \"rate-mirrors $*\" >> \"$CALL_LOG\"",
    );
    let (code, out) = host.run("Germany", 5);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("needs 0.33 or newer"), "{out}");
    assert_eq!(host.calls(), "");
    assert_eq!(host.mirrorlist(), OLD_MIRRORLIST);
    assert_eq!(host.backups(), Vec::<String>::new());
}

#[test]
/// What: Artix never overwrites the mirrorlist when ranking returns no servers.
///
/// Inputs:
/// - Artix host whose rate-mirrors exits 0 with only comments.
///
/// Output:
/// - Exit 1; mirrorlist untouched; no backup; staged file removed.
///
/// Details:
/// - Guards against publishing an empty list.
fn artix_empty_ranking_keeps_mirrorlist() {
    let host = FakeHost::new("Artix Linux");
    host.fake(
        "rate-mirrors",
        "if [ \"$1\" = --help ]; then echo '--include-countries'; exit 0; fi\necho '# nothing'",
    );
    let (code, out) = host.run("Japan", 5);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("left unchanged"), "{out}");
    assert_eq!(host.mirrorlist(), OLD_MIRRORLIST);
    assert_eq!(host.backups(), Vec::<String>::new());
    assert_eq!(host.staged_leftovers(), 0);
}

#[test]
/// What: Artix never overwrites the mirrorlist when rate-mirrors fails mid-way.
///
/// Inputs:
/// - Artix host whose rate-mirrors prints a server line and then exits 1.
///
/// Output:
/// - Exit 1; mirrorlist untouched.
///
/// Details:
/// - The old `| tee` pipeline truncated the list and reported `tee`'s success.
fn artix_failed_ranking_keeps_mirrorlist() {
    let host = FakeHost::new("Artix Linux");
    host.fake(
        "rate-mirrors",
        "if [ \"$1\" = --help ]; then echo '--include-countries'; exit 0; fi\n\
echo 'Server = https://partial.example'\nexit 1",
    );
    let (code, out) = host.run("Worldwide", 5);
    assert_eq!(code, 1, "{out}");
    assert_eq!(host.mirrorlist(), OLD_MIRRORLIST);
    assert_eq!(host.staged_leftovers(), 0);
}

#[test]
/// What: Artix blocks unknown countries before installing or ranking anything.
///
/// Inputs:
/// - Artix host; selection `Germany, Atlantis`.
///
/// Output:
/// - Exit 1 naming `Atlantis`; no tool invoked; mirrorlist untouched.
///
/// Details:
/// - Partial selections are not silently narrowed.
fn artix_unknown_country_is_blocked() {
    let host = FakeHost::new("Artix Linux");
    host.fake("rate-mirrors", RATE_MIRRORS_OK);
    let (code, out) = host.run("Germany, Atlantis", 5);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("Atlantis"), "{out}");
    assert_eq!(host.calls(), "");
    assert_eq!(host.mirrorlist(), OLD_MIRRORLIST);
}

#[test]
/// What: Manjaro keeps its commands and propagates their status.
///
/// Inputs:
/// - Manjaro host; pacman-mirrors succeeds, then fails.
///
/// Output:
/// - Exit 0 with `--fasttrack 6`, then a non-zero exit with guidance.
///
/// Details:
/// - Manjaro behaviour is intentionally unchanged apart from the message.
fn manjaro_status_is_propagated() {
    let host = FakeHost::new("Manjaro Linux");
    host.fake(
        "pacman-mirrors",
        "echo \"pacman-mirrors $*\" >> \"$CALL_LOG\"",
    );
    let (code, out) = host.run("Worldwide", 6);
    assert_eq!(code, 0, "{out}");
    assert!(host.calls().contains("pacman-mirrors --fasttrack 6"));

    host.fake("pacman-mirrors", "exit 3");
    let (code, out) = host.run("Germany", 6);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("pacman-mirrors could not refresh"), "{out}");
}

#[test]
/// What: Shell metacharacters in an Artix country cannot execute.
///
/// Inputs:
/// - Artix host; selection containing a quote and a command that would create a file.
///
/// Output:
/// - Exit 1 as an unknown country and no marker file created.
///
/// Details:
/// - Exercises quoting through a real shell rather than by string inspection.
fn artix_injection_attempt_does_not_execute() {
    let host = FakeHost::new("Artix Linux");
    let marker = posix(&host.root.join("pwned"));
    let (code, out) = host.run(&format!("x'; echo hi > '{marker}"), 5);
    assert_eq!(code, 1, "{out}");
    assert!(!host.root.join("pwned").exists(), "{out}");
}
