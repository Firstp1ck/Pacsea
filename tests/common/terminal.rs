//! Isolated terminal argument recorder for Unix tests.
use std::{
    ffi::OsString,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Owns the fake terminal and restores its environment on drop.
pub struct TerminalFixture {
    /// Keeps the private executable directory alive.
    dir: tempfile::TempDir,
    /// Original environment values.
    original: Vec<(&'static str, Option<OsString>)>,
    /// Atomically published argument file.
    output: PathBuf,
}
impl TerminalFixture {
    /// What: Create an isolated terminal recorder.
    ///
    /// Inputs: `term_name` is the executable to simulate.
    ///
    /// Output: A fixture which owns the environment and temporary files.
    ///
    /// Details: Callers must serialize environment changes.
    pub fn new(term_name: &str) -> Self {
        let dir = tempfile::tempdir().expect("create terminal fixture directory");
        let output = dir.path().join("output");
        for (name, script) in [
            (
                term_name,
                "#!/bin/sh\n: > \"$PACSEA_TEST_OUT.tmp\"\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> \"$PACSEA_TEST_OUT.tmp\"; done\n/bin/mv \"$PACSEA_TEST_OUT.tmp\" \"$PACSEA_TEST_OUT\"\n",
            ),
            ("sudo", "#!/bin/sh\nexit 0\n"),
            (
                "pacman",
                "#!/bin/sh\ncase \"$1\" in -Qq|-Qqn|-Qm) exit 0;; *) exit 1;; esac\n",
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, script).expect("write fixture executable");
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                .expect("set fixture permissions");
        }
        let original = ["PATH", "PACSEA_TEST_OUT", "PACSEA_TEST_HEADLESS"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        unsafe {
            std::env::set_var("PATH", dir.path());
            std::env::set_var("PACSEA_TEST_OUT", &output);
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        }
        Self {
            dir,
            original,
            output,
        }
    }
    /// What: Read recorded terminal arguments after publication.
    ///
    /// Inputs: This fixture.
    ///
    /// Output: Newline-separated arguments.
    ///
    /// Details: Waits up to three seconds for the atomic rename.
    pub fn read_args(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Ok(body) = std::fs::read_to_string(&self.output) {
                return body;
            }
            assert!(
                Instant::now() < deadline,
                "terminal did not publish arguments"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for TerminalFixture {
    /// Restore the original environment before removing the private directory.
    fn drop(&mut self) {
        let _ = &self.dir;
        for (key, value) in &self.original {
            unsafe {
                if let Some(value) = value {
                    std::env::set_var(key, value);
                } else {
                    std::env::remove_var(key);
                }
            }
        }
    }
}
