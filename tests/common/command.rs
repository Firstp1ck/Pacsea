//! Bounded subprocess execution for fixtures using real executable boundaries.

use std::io::{Read, Seek, Write};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Reaps a fixture command and its Unix process group even when an assertion unwinds.
struct CommandGuard(Child);

impl Drop for CommandGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(self.0.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What: Run one fixture command with bounded execution and file-backed standard streams.
///
/// Inputs:
/// - `command`: Executable, arguments and isolated environment chosen by the caller.
/// - `input`: Complete standard input for the fixture command.
///
/// Output:
/// - Exit status, stdout and stderr, or an assertion on launch failure or a ten-second timeout.
///
/// Details:
/// - File-backed streams avoid pipe deadlocks; the guard kills descendants during cleanup.
/// - Each command owns a new process group on Unix.
pub fn run(command: &mut Command, input: &[u8]) -> Output {
    let mut stdin = tempfile::tempfile().expect("fixture stdin");
    stdin.write_all(input).expect("fixture input");
    stdin.rewind().expect("rewind input");
    let mut stdout = tempfile::tempfile().expect("fixture stdout");
    let mut stderr = tempfile::tempfile().expect("fixture stderr");
    command
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(stdout.try_clone().expect("stdout handle")))
        .stderr(Stdio::from(stderr.try_clone().expect("stderr handle")));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = CommandGuard(command.spawn().expect("fixture command must start"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait().expect("fixture command status") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "fixture command timed out: {command:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(child);
    stdout.rewind().expect("rewind stdout");
    stderr.rewind().expect("rewind stderr");
    let mut output = Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stdout
        .read_to_end(&mut output.stdout)
        .expect("fixture output");
    stderr
        .read_to_end(&mut output.stderr)
        .expect("fixture errors");
    output
}
