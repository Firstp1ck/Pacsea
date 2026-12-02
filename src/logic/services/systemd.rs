//! Systemd querying and parsing functions.

use std::collections::{BTreeMap, BTreeSet};

use super::command::run_command;

/// What: Fetch the set of currently active systemd services.
///
/// Inputs:
/// - None.
///
/// Output:
/// - `BTreeSet` containing unit names (e.g., `sshd.service`). Errors when the
///   `systemctl` command fails.
///
/// Details:
/// - Runs `systemctl list-units --type=service --no-legend --state=active`.
pub(super) fn fetch_active_units() -> Result<BTreeSet<String>, String> {
    let output = run_command(
        "systemctl",
        &[
            "list-units",
            "--type=service",
            "--no-legend",
            "--state=active",
        ],
        "systemctl list-units --type=service",
    )?;
    Ok(parse_active_units(&output))
}

/// What: Fetch the set of currently running systemd services.
///
/// Inputs:
/// - None.
///
/// Output:
/// - Unit names in the `running` sub-state; errors when `systemctl` fails.
///
/// Details:
/// - Runs `systemctl list-units --type=service --no-legend --plain --state=running`.
/// - Used after a transaction: `active (exited)` oneshot units are not offered for restart.
pub(super) fn fetch_running_units() -> Result<BTreeSet<String>, String> {
    let output = run_command(
        "systemctl",
        &[
            "list-units",
            "--type=service",
            "--no-legend",
            "--plain",
            "--state=running",
        ],
        "systemctl list-units --type=service --state=running",
    )?;
    Ok(parse_active_units(&output))
}

/// What: Parse `systemctl list-units` output for active service names.
///
/// Inputs:
/// - `systemctl_output`: Raw stdout captured from the `systemctl` command.
///
/// Output:
/// - Sorted set of service names (`BTreeSet<String>`).
///
/// Details:
/// - Splits by whitespace and captures the first field on each line, ignoring
///   empty lines.
pub(super) fn parse_active_units(systemctl_output: &str) -> BTreeSet<String> {
    systemctl_output
        .lines()
        .filter_map(|line| {
            let unit = line.split_whitespace().next()?;
            if unit.ends_with(".service") {
                Some(unit.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// What: Fetch `ExecStart` binary paths for active systemd services.
///
/// Inputs:
/// - `active_units`: Set of active unit names.
///
/// Output:
/// - Map from unit name to vector of binary paths used by that service.
///
/// Details:
/// - One `systemctl show -p Id -p ExecStart -- <units>` call; units are separate
///   arguments, never a shell string.
/// - Shared by preflight and the post-transaction restart detection (A.16).
/// - A failed call yields an empty map (the binary heuristic is best effort).
pub(super) fn fetch_active_service_binaries(
    active_units: &BTreeSet<String>,
) -> BTreeMap<String, Vec<String>> {
    if active_units.is_empty() {
        return BTreeMap::new();
    }
    let mut args = vec!["show", "-p", "Id", "-p", "ExecStart", "--"];
    args.extend(active_units.iter().map(String::as_str));
    match run_command("systemctl", &args, "systemctl show -p Id -p ExecStart") {
        Ok(output) => parse_show_execstart(&output),
        Err(err) => {
            tracing::debug!("Failed to get ExecStart for active units: {}", err);
            BTreeMap::new()
        }
    }
}

/// What: Split `systemctl show` output for several units into per-unit property maps.
///
/// Inputs:
/// - `output`: Stdout of `systemctl show -p … -- <units>`.
///
/// Output:
/// - One map per unit block (`Key` → `Value`), in output order.
///
/// Details:
/// - Blocks are separated by blank lines. Repeated keys keep the values joined by newlines.
#[must_use]
pub(super) fn parse_show_blocks(output: &str) -> Vec<BTreeMap<String, String>> {
    let mut blocks = Vec::new();
    let mut current: BTreeMap<String, String> = BTreeMap::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            current
                .entry(key.to_string())
                .and_modify(|v| {
                    v.push('\n');
                    v.push_str(value);
                })
                .or_insert_with(|| value.to_string());
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// What: Map units to their `ExecStart` binaries from batched `systemctl show` output.
///
/// Inputs:
/// - `output`: Stdout of `systemctl show -p Id -p ExecStart -- <units>`.
///
/// Output:
/// - Unit → binary paths; units without a parsable `ExecStart` are left out.
///
/// Details:
/// - Uses [`parse_execstart_paths`] on each block.
#[must_use]
pub(super) fn parse_show_execstart(output: &str) -> BTreeMap<String, Vec<String>> {
    output
        .split("\n\n")
        .filter_map(|block| {
            let unit = block
                .lines()
                .find_map(|line| line.strip_prefix("Id="))?
                .trim()
                .to_string();
            let binaries = parse_execstart_paths(block);
            (!unit.is_empty() && !binaries.is_empty()).then_some((unit, binaries))
        })
        .collect()
}

/// What: Extract the executable from one `ExecStart*` value.
///
/// Inputs:
/// - `value`: Text after `ExecStart=`.
///
/// Output:
/// - Executable paths in the value.
///
/// Details:
/// - systemd prints a structured value `{ path=/usr/bin/x ; argv[]=/usr/bin/x -a ; … }`
///   (several commands as several `{ … }` groups); the `path=` field is the binary.
/// - A plain `/usr/bin/x --args` value (unit-file syntax) uses its first token, without
///   systemd's `-`, `@`, `+`, `!` prefixes.
fn execstart_value_paths(value: &str) -> Vec<String> {
    let value = value.trim();
    if value.starts_with('{') {
        return value
            .split('{')
            .filter_map(|group| {
                let path = group
                    .split(';')
                    .find_map(|field| field.trim().strip_prefix("path="))?
                    .trim();
                (!path.is_empty()).then(|| path.to_string())
            })
            .collect();
    }
    let first = value
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_start_matches(['-', '@', '+', '!', ':'])
        .trim_matches('"')
        .trim_matches('\'');
    if first.is_empty() {
        Vec::new()
    } else {
        vec![first.to_string()]
    }
}

/// What: Parse `ExecStart` paths from `systemctl show` output.
///
/// Inputs:
/// - `systemctl_output`: Raw stdout from `systemctl show -p ExecStart` (or unit-file lines).
///
/// Output:
/// - Vector of binary paths extracted from `ExecStart`, `ExecStartPre` and `ExecStartPost`.
///
/// Details:
/// - Reads the `path=` field of systemd's structured `{ path=… ; argv[]=… }` value; the
///   old parser took the first token and returned `{` (A.16).
/// - Falls back to the first token for plain `ExecStart=/usr/bin/x --args` lines.
pub(super) fn parse_execstart_paths(systemctl_output: &str) -> Vec<String> {
    systemctl_output
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            matches!(key, "ExecStart" | "ExecStartPre" | "ExecStartPost").then_some(value)
        })
        .flat_map(execstart_value_paths)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// What: Confirm parsing of active units handles typical `systemctl` output.
    ///
    /// Inputs:
    /// - Representative `systemctl list-units` snippet with multiple columns.
    ///
    /// Output:
    /// - Validates only `.service` units are captured in a sorted set.
    ///
    /// Details:
    /// - Ensures secondary tokens (loaded/active/running) do not impact parsing.
    fn parse_active_units_extracts_first_column() {
        let output = "\
sshd.service                loaded active running OpenSSH Daemon
cups.service                loaded active running CUPS Scheduler
dbus.socket                 loaded active running D-Bus Socket
";
        let active = parse_active_units(output);
        let expected: BTreeSet<String> = ["sshd.service", "cups.service"]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(active, expected);
    }

    #[test]
    /// What: `ExecStart` in systemd's structured `show` format yields the `path=` field.
    ///
    /// Inputs:
    /// - Upstream-shaped `systemctl show -p ExecStart` output for sshd, plus a two-command
    ///   value and a plain unit-file line.
    ///
    /// Output:
    /// - `/usr/bin/sshd`, both commands of the second value, and the plain path.
    ///
    /// Details:
    /// - Regression test: the old parser returned `{`.
    fn parse_execstart_paths_reads_structured_value() {
        let output = "ExecStart={ path=/usr/bin/sshd ; argv[]=/usr/bin/sshd -D ; ignore_errors=no ; start_time=[n/a] ; stop_time=[n/a] ; pid=0 ; code=(null) ; status=0/0 }\n";
        assert_eq!(parse_execstart_paths(output), vec!["/usr/bin/sshd"]);
        let two = "ExecStartPre={ path=/usr/bin/true ; argv[]=/usr/bin/true ; ignore_errors=yes } ; { path=/usr/lib/foo/prep ; argv[]=/usr/lib/foo/prep ; ignore_errors=no }\n";
        assert_eq!(
            parse_execstart_paths(two),
            vec!["/usr/bin/true", "/usr/lib/foo/prep"]
        );
        assert_eq!(
            parse_execstart_paths("ExecStart=-/usr/bin/foo --bar\n"),
            vec!["/usr/bin/foo"]
        );
    }

    #[test]
    /// What: Batched `systemctl show` output maps each unit to its binaries.
    ///
    /// Inputs:
    /// - Two unit blocks, one without `ExecStart`.
    ///
    /// Output:
    /// - Only the unit with a binary is in the map.
    ///
    /// Details:
    /// - Blocks are separated by blank lines.
    fn parse_show_execstart_batches_units() {
        let output = "Id=custom.service\nExecStart={ path=/opt/custom/bin/customd ; argv[]=/opt/custom/bin/customd ; ignore_errors=no }\n\nId=empty.service\nExecStart=\n";
        let map = parse_show_execstart(output);
        assert_eq!(map.len(), 1);
        assert_eq!(map["custom.service"], vec!["/opt/custom/bin/customd"]);
    }
}
