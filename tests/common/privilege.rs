//! Isolated privilege commands and real settings for integration tests in every profile.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Serializes fixture-owned PATH and configuration changes within this test binary.
static FIXTURE_LOCK: Mutex<()> = Mutex::new(());

use pacsea::logic::privilege::AuthMode;

/// What: Scope deterministic authentication configuration and inert privilege tools.
///
/// Inputs:
/// - Authentication mode and the desired passwordless probe result.
///
/// Output:
/// - Restores PATH and the config directory when dropped.
///
/// Details:
/// - Uses ordinary settings and executable discovery, including in optimized builds.
/// - The PATH contains only fixture programs, preventing real package/privilege commands.
pub struct PrivilegeFixture {
    /// Owns tool scripts and settings until after restoration.
    root: tempfile::TempDir,
    /// Result of the inert noninteractive authentication probe.
    passwordless: bool,
    /// Previous executable search path.
    original_path: Option<OsString>,
    /// Previous username.
    original_user: Option<OsString>,
    /// Previous terminal setup mode.
    original_headless: Option<OsString>,
    /// Previous effective configuration root.
    original_config: PathBuf,
    /// Serializes process-wide environment and settings changes.
    _lock: MutexGuard<'static, ()>,
}

impl PrivilegeFixture {
    /// What: Install an inert command double in the isolated tool directory.
    /// Inputs: A fixed executable name and a POSIX script body.
    /// Output: An executable scoped to this fixture.
    /// Details: Tests use literal bodies and never inherit host tool fallback.
    pub fn write_command(&self, name: &str, body: &str) {
        assert!(!name.contains('/'));
        let path = self.root.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write inert command");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                .expect("inert command permissions");
        }
    }

    /// What: Configure a password accepted by the inert sudo validator.
    ///
    /// Inputs: A fixture password, never a host credential.
    ///
    /// Output: Only sudo's validation and cache-invalidation calls can succeed.
    ///
    /// Details: Reads stdin literally and refuses every mutating command.
    pub fn accept_password(&self, password: &str) {
        let password = pacsea::install::shell_single_quote(password);
        let status = u8::from(!self.passwordless);
        std::fs::write(
            self.root.path().join("sudo"),
            format!(
                "#!/bin/sh\ncase \"$*\" in '-n true') exit {status};; '-k'|'-v'|'true') exit 0;; esac\n\
                 if [ \"$#\" -eq 4 ] && [ \"$1\" = '-S' ] && [ \"$2\" = '-p' ] && [ \"$4\" = '-v' ]; then\n\
                 IFS= read -r supplied\n[ \"$supplied\" = {password} ]\nexit $?\nfi\nexit 91\n"
            ),
        )
        .expect("fixture password validator");
    }

    /// What: Create real settings and inert sudo/doas programs for one integration scenario.
    ///
    /// Inputs:
    /// - `mode`: Configured authentication mode.
    /// - `passwordless`: Whether the fake noninteractive probe succeeds.
    ///
    /// Output:
    /// - A guard holding isolated config/PATH state.
    ///
    /// Details:
    /// - Scripts return failure for all calls except credential validation and `true`.
    /// - No test-only production override variables are needed.
    pub fn new(mode: AuthMode, passwordless: bool) -> Self {
        let lock = FIXTURE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let root = tempfile::tempdir().expect("privilege fixture");
        let config = root.path().join("config");
        std::fs::create_dir(&config).expect("fixture config");
        std::fs::write(
            config.join("settings.conf"),
            format!(
                "privilege_tool = sudo\nauth_mode = {}\nuse_passwordless_sudo = false\n",
                mode.as_config_key()
            ),
        )
        .expect("fixture settings");
        for tool in ["sudo", "doas"] {
            let path = root.path().join(tool);
            let status = u8::from(!passwordless);
            std::fs::write(&path, format!(
                "#!/bin/sh\ncase \"$*\" in '-n true') exit {status};; '-v'|'true') exit 0;; *) exit 91;; esac\n"
            )).expect("inert privilege tool");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                    .expect("fixture permissions");
            }
        }
        let original_user = std::env::var_os("USER");
        let original_path = std::env::var_os("PATH");
        let original_config = pacsea::theme::config_dir();
        let original_headless = std::env::var_os("PACSEA_TEST_HEADLESS");
        unsafe {
            std::env::set_var("USER", "fixture-user");
            std::env::set_var("PATH", root.path());
            std::env::set_var("PACSEA_TEST_HEADLESS", "1");
        }
        pacsea::theme::set_config_dir_override(Some(config));
        let fixture = Self {
            root,
            passwordless,
            original_path,
            original_user,
            original_config,
            original_headless,
            _lock: lock,
        };
        fixture.accept_password("fixture-password");
        fixture.write_command(
            "pacman",
            "case \"$1\" in -Qq|-Qqn|-Qm) exit 0;; *) exit 1;; esac",
        );
        fixture
    }
}

impl Drop for PrivilegeFixture {
    /// What: Restore the settings root and executable search path.
    ///
    /// Inputs:
    /// - Captured process state.
    ///
    /// Output:
    /// - Process-wide fixture changes are undone.
    ///
    /// Details:
    /// - The global lock is held until after restoration, including during unwinding.
    fn drop(&mut self) {
        pacsea::theme::set_config_dir_override(Some(self.original_config.clone()));
        unsafe {
            if let Some(user) = &self.original_user {
                std::env::set_var("USER", user);
            } else {
                std::env::remove_var("USER");
            }
            if let Some(value) = &self.original_headless {
                std::env::set_var("PACSEA_TEST_HEADLESS", value);
            } else {
                std::env::remove_var("PACSEA_TEST_HEADLESS");
            }
            if let Some(path) = &self.original_path {
                std::env::set_var("PATH", path);
            } else {
                std::env::remove_var("PATH");
            }
        }
    }
}
