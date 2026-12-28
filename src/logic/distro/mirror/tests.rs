//! Tests for the mirror refresh script builder.

use super::*;

/// Small synthetic catalog for conversion tests, independent of the shipped list.
const CATALOG: &[(&str, &str)] = &[
    ("DE", "Germany"),
    ("JP", "Japan"),
    ("NO", "Norway"),
    ("US", "United States"),
];

/// What: Resolve the privilege tool binary used by `mirror_update_command`.
///
/// Inputs:
/// - None.
///
/// Output:
/// - Binary name such as `sudo`.
///
/// Details:
/// - Panics when no privilege tool is configured, which would invalidate the string tests.
fn privilege_bin() -> &'static str {
    crate::logic::privilege::active_tool()
        .expect("privilege tool")
        .binary_name()
}

#[test]
/// What: Ensure the Worldwide variant embeds the Manjaro fasttrack workflow.
///
/// Inputs:
/// - `countries`: `"Worldwide"`; `count`: `8`.
///
/// Output:
/// - Command contains the Manjaro guard and `pacman-mirrors --fasttrack 8`.
///
/// Details:
/// - Manjaro commands must stay unchanged.
fn mirror_update_worldwide_includes_fasttrack_path() {
    let cmd = mirror_update_command("Worldwide", 8).expect("mirror command");
    assert!(cmd.contains("grep -q 'Manjaro' /etc/os-release"));
    assert!(cmd.contains("pacman-mirrors --fasttrack 8"));
}

#[test]
/// What: Verify region-specific invocation propagates the country list to pacman-mirrors and reflector.
///
/// Inputs:
/// - `countries`: `"Germany,France"`; `count`: `5`.
///
/// Output:
/// - Quoted country list reaches Manjaro ranking and the `EndeavourOS` reflector call.
///
/// Details:
/// - Reflector keeps receiving the names as stored in settings.
fn mirror_update_regional_propagates_country_argument() {
    let bin = privilege_bin();
    let cmd = mirror_update_command("Germany, France", 5).expect("mirror command");
    assert!(cmd.contains("pacman-mirrors --method rank --country 'Germany,France'"));
    assert!(cmd.contains("grep -q 'EndeavourOS' /etc/os-release"));
    assert!(
        cmd.contains(&format!(
            "{bin} reflector --verbose --country 'Germany,France'"
        )),
        "expected '{bin} reflector ...' in: {cmd}"
    );
}

#[test]
/// What: Ensure reflector ranks the requested number of mirrors instead of a fixed 20.
///
/// Inputs:
/// - Worldwide with `count` `8`, and a country selection with `count` `42`.
///
/// Output:
/// - `--latest` carries the requested count and `--latest 20` is absent.
///
/// Details:
/// - Regression test: reflector previously ignored the count setting.
fn mirror_update_reflector_uses_requested_count() {
    let worldwide = mirror_update_command("Worldwide", 8).expect("mirror command");
    assert!(worldwide.contains("--latest 8 "), "{worldwide}");
    assert!(!worldwide.contains("--latest 20"));
    let regional = mirror_update_command("Germany", 42).expect("mirror command");
    assert!(regional.contains("--latest 42 "), "{regional}");
}

#[test]
/// What: Confirm `EndeavourOS` and `CachyOS` branches keep their helper invocations.
///
/// Inputs:
/// - `countries`: `"Worldwide"`; `count`: `3`.
///
/// Output:
/// - Both helpers run through the privilege tool and missing reflector is reported as an error.
///
/// Details:
/// - The old "skipping mirror update" notice reported success; the new text is an error.
fn mirror_update_includes_distro_specific_helpers() {
    let bin = privilege_bin();
    let cmd = mirror_update_command("Worldwide", 3).expect("mirror command");
    assert!(cmd.contains(&format!("{bin} eos-rankmirrors")), "{cmd}");
    assert!(
        cmd.contains(&format!("{bin} cachyos-rate-mirrors")),
        "{cmd}"
    );
    assert!(cmd.contains("Error: reflector is not installed"));
    assert!(!cmd.contains("skipping mirror update"));
    assert!(cmd.ends_with("exit \"$mirror_rc\")"));
}

#[test]
/// What: Ensure the Artix worldwide variant ranks without any country filter.
///
/// Inputs:
/// - `countries`: `"Worldwide"`; `count`: `10`.
///
/// Output:
/// - rate-mirrors runs for `artix` with the retest count and no country options.
///
/// Details:
/// - Worldwide must not require a rate-mirrors version with `--include-countries`.
fn mirror_update_worldwide_includes_artix_path() {
    let cmd = mirror_update_command("Worldwide", 10).expect("mirror command");
    assert!(cmd.contains("grep -q 'Artix' /etc/os-release"));
    assert!(cmd.contains("--top-mirrors-number-to-retest=10"));
    assert!(cmd.contains("--allow-root"));
    assert!(cmd.contains(" artix > \"$mirror_stage\""));
    assert!(!cmd.contains("--include-countries"));
    assert!(!cmd.contains("--entry-country"));
}

#[test]
/// What: Verify Artix accepts several countries and filters them by ISO code.
///
/// Inputs:
/// - `countries`: `"Germany, Japan"`; `count`: `5`.
///
/// Output:
/// - `--include-countries='DE,JP'`, a version probe, and no single-country restriction.
///
/// Details:
/// - `--entry-country` only picks the starting point and does not filter, so it is not used.
fn mirror_update_artix_filters_multiple_countries_by_iso_code() {
    let cmd = mirror_update_command("Germany, Japan", 5).expect("mirror command");
    assert!(cmd.contains("--include-countries='DE,JP'"), "{cmd}");
    assert!(cmd.contains("grep -q -- '--include-countries'"));
    assert!(!cmd.contains("--entry-country"));
    assert!(!cmd.contains("Only one country is allowed"));
    assert!(cmd.contains("--top-mirrors-number-to-retest=5"));
}

#[test]
/// What: Confirm the Artix branch keeps the rate-mirrors installation checks.
///
/// Inputs:
/// - `countries`: `"Germany"`; `count`: `8`.
///
/// Output:
/// - Checks for rate-mirrors, yay and paru, plus the install prompt.
///
/// Details:
/// - Preserves the previous installation flow.
fn mirror_update_artix_includes_installation_checks() {
    let cmd = mirror_update_command("Germany", 8).expect("mirror command");
    for needle in [
        "pacman -Qi rate-mirrors",
        "pacman -Qi paru",
        "pacman -Qi yay",
        "command -v rate-mirrors",
        "command -v paru",
        "command -v yay",
        "Do you want to install rate-mirrors from AUR?",
        "Mirror update cancelled",
    ] {
        assert!(cmd.contains(needle), "missing {needle}");
    }
}

#[test]
/// What: Ensure shell metacharacters in the country selection cannot escape quoting.
///
/// Inputs:
/// - `countries`: A value embedding a single quote and a shell command.
///
/// Output:
/// - The embedded quote is escaped with the POSIX `'"'"'` idiom everywhere it appears.
///
/// Details:
/// - Covers reflector, pacman-mirrors and the Artix unknown-country message.
fn mirror_update_escapes_shell_metacharacters_in_countries() {
    let countries = "Germany'; rm -rf /tmp/pwn; echo '";
    let cmd = mirror_update_command(countries, 5).expect("mirror command");
    assert!(
        !cmd.contains("'Germany'; rm"),
        "raw single quote must not close the shell quoting: {cmd}"
    );
    assert!(cmd.contains("'Germany'\"'\"'; rm"), "{cmd}");
}

#[test]
/// What: Verify the Artix branch stages output and keeps a timestamped backup.
///
/// Inputs:
/// - `countries`: `"Germany"`; `count`: `5`.
///
/// Output:
/// - Backup copy, staged temp file, and no direct `tee` into the mirrorlist.
///
/// Details:
/// - `tee` truncated the mirrorlist before ranking finished.
fn mirror_update_artix_includes_backup_and_staging() {
    let bin = privilege_bin();
    let cmd = mirror_update_command("Germany", 5).expect("mirror command");
    assert!(cmd.contains("mirror_backup=/etc/pacman.d/mirrorlist.backup.$(date +%Y%m%d_%H%M%S)"));
    assert!(cmd.contains(&format!(
        "{bin} cp /etc/pacman.d/mirrorlist \"$mirror_backup\""
    )));
    assert!(cmd.contains("mirror_stage=$(mktemp)"));
    assert!(!cmd.contains("tee "));
}

#[test]
/// What: Convert names and codes to ISO codes, deduplicated in order.
///
/// Inputs:
/// - Mixed-case names, a lower-case code, blanks and a duplicate.
///
/// Output:
/// - `Codes("DE,JP,US")`.
///
/// Details:
/// - Settings store `Germany, Japan` with spaces, so entries are trimmed.
fn artix_countries_converts_names_and_codes() {
    assert_eq!(
        artix_countries(" germany , JAPAN,, us,Germany", CATALOG),
        ArtixCountries::Codes("DE,JP,US".to_string())
    );
}

#[test]
/// What: An exact code match wins over a name match.
///
/// Inputs:
/// - A catalog where one country's name equals another country's code.
///
/// Output:
/// - The entry resolves to the country owning that code.
///
/// Details:
/// - Mirrors the approved "exact code priority" rule of the picker.
fn artix_countries_prefers_exact_code() {
    let catalog = &[("AA", "BB"), ("BB", "Other")];
    assert_eq!(
        artix_countries("bb", catalog),
        ArtixCountries::Codes("BB".to_string())
    );
}

#[test]
/// What: Unknown, empty and worldwide selections are classified explicitly.
///
/// Inputs:
/// - `"Germany, Atlantis"`, `" , "`, and `"Worldwide"`.
///
/// Output:
/// - `Unknown(["Atlantis"])`, `Empty`, and `Worldwide`.
///
/// Details:
/// - A partly unknown selection is blocked rather than silently narrowed.
fn artix_countries_classifies_unknown_empty_and_worldwide() {
    assert_eq!(
        artix_countries("Germany, Atlantis", CATALOG),
        ArtixCountries::Unknown(vec!["Atlantis".to_string()])
    );
    assert_eq!(artix_countries(" , ", CATALOG), ArtixCountries::Empty);
    assert_eq!(
        artix_countries("Worldwide", CATALOG),
        ArtixCountries::Worldwide
    );
}

#[test]
/// What: Paths are left readable when safe and quoted otherwise.
///
/// Inputs:
/// - The system mirrorlist path and a path with a space and a quote.
///
/// Output:
/// - Plain path unchanged; unusual path single-quoted.
///
/// Details:
/// - Scratch paths in tests may contain characters the shell would split.
fn shell_path_quotes_only_when_needed() {
    assert_eq!(
        shell_path("/etc/pacman.d/mirrorlist"),
        "/etc/pacman.d/mirrorlist"
    );
    assert_eq!(shell_path("/tmp/a b'c"), "'/tmp/a b'\"'\"'c'");
}

#[cfg(unix)]
mod shell;
