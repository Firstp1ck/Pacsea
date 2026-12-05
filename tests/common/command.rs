//! Bounded subprocess execution for fixtures using real executable boundaries.

use pacsea::pi_agent::process::{PiProcess, TerminationOutcome};
use std::io::{Read, Seek, Write};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// Reaps a fixture command and its Unix process group even when an assertion unwinds.
struct CommandGuard(PiProcess);

impl Drop for CommandGuard {
    fn drop(&mut self) {
        #[cfg(not(unix))]
        {
            let _ = self.0.child.kill();
            let _ = self.0.child.wait();
        }

        let _ = self
            .0
            .terminate_group(Duration::ZERO, Duration::from_secs(1));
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
/// - File-backed streams avoid pipe deadlocks; the production process-group teardown kills descendants before reaping.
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
    let mut child = CommandGuard(PiProcess {
        child: command.spawn().expect("fixture command must start"),
        extension_sha256: pacsea::pi_agent::process::embedded_extension_sha256(),
        tool_contract_version: pacsea::pi_agent::TOOL_CONTRACT_VERSION,
    });
    let outcome = child
        .0
        .terminate_group(Duration::from_secs(10), Duration::from_secs(11))
        .expect("bounded fixture command teardown");
    let TerminationOutcome::Exited(status) = outcome else {
        panic!("fixture command timed out: {command:?}");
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
