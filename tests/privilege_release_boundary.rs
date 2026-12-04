//! Verify optimized library builds cannot enable authentication overrides by location.
#![cfg(unix)]

use std::process::Command;

/// What: Reject test overrides in optimized production code, even inside a `deps` directory.
///
/// Inputs:
/// - A copy of this integration executable with test override variables enabled.
///
/// Output:
/// - Assertions cover context detection, tool discovery, passwordless checks and auth mode.
///
/// Details:
/// - Integration tests link the normal library, without `cfg(test)`. Debug builds retain
///   development hooks; optimized builds must use actual settings and inert PATH stubs.
/// - The child never invokes real privilege tools or changes system package state.
#[test]
fn executable_location_cannot_enable_release_auth_overrides() {
    use pacsea::logic::privilege::{AuthMode, PrivilegeTool, is_integration_test};
    use std::os::unix::fs::PermissionsExt;

    if std::env::var_os("PACSEA_BOUNDARY_CHILD").is_some() {
        let debug_hooks = cfg!(debug_assertions);
        assert_eq!(is_integration_test(), debug_hooks);
        assert_eq!(PrivilegeTool::Sudo.is_available(), !debug_hooks);
        assert_eq!(PrivilegeTool::Sudo.check_passwordless(), Ok(debug_hooks));
        let expected = if debug_hooks {
            AuthMode::Interactive
        } else {
            AuthMode::Prompt
        };
        assert_eq!(
            pacsea::logic::password::resolve_auth_mode(&pacsea::theme::Settings::default()),
            expected
        );
        return;
    }

    let root = tempfile::tempdir().expect("boundary fixture");
    let deps = root.path().join("deps");
    std::fs::create_dir(&deps).expect("fixture deps directory");
    let executable = deps.join("privilege-boundary");
    std::fs::copy(
        std::env::current_exe().expect("current test executable"),
        &executable,
    )
    .expect("copy test executable");
    let sudo = root.path().join("sudo");
    std::fs::write(&sudo, "#!/bin/sh\nexit 1\n").expect("inert privilege tool");
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755))
        .expect("stub permissions");
    let output = Command::new(executable)
        .args([
            "--exact",
            "executable_location_cannot_enable_release_auth_overrides",
            "--test-threads=1",
        ])
        .env_clear()
        .env("HOME", root.path())
        .env("TMPDIR", root.path())
        .env("PATH", root.path())
        .env("PACSEA_BOUNDARY_CHILD", "1")
        .env("PACSEA_INTEGRATION_TEST", "1")
        .env("PACSEA_TEST_PRIVILEGE_AVAILABLE", "none")
        .env("PACSEA_TEST_SUDO_PASSWORDLESS", "1")
        .env("PACSEA_TEST_AUTH_MODE", "interactive")
        .output()
        .expect("run relocated integration test");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
