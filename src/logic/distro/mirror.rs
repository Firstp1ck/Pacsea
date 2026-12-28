//! Distro-aware mirror refresh script builder.
//!
//! The generated script runs as one `bash -c` subshell. It exits non-zero whenever the
//! mirrorlist was not refreshed as requested, so callers can report failure and skip
//! persisting the selection.

use crate::install::shell_single_quote;

/// Selection value meaning "rank mirrors from every country".
const WORLDWIDE: &str = "Worldwide";

/// What: Filesystem locations the generated mirror script reads and writes.
///
/// Inputs:
/// - Constructed by [`ScriptPaths::system`] in production; tests point it at a scratch directory.
///
/// Output:
/// - Borrowed path strings interpolated into the script.
///
/// Details:
/// - Paths are rendered through [`shell_path`], so scratch paths with spaces stay safe.
struct ScriptPaths<'a> {
    /// File inspected to detect the running distribution.
    os_release: &'a str,
    /// Pacman mirrorlist that reflector and the Artix branch replace.
    mirrorlist: &'a str,
}

impl ScriptPaths<'static> {
    /// What: Return the real system locations.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - `/etc/os-release` and `/etc/pacman.d/mirrorlist`.
    ///
    /// Details:
    /// - Used by [`mirror_update_command`]; never by tests that execute the script.
    const fn system() -> Self {
        Self {
            os_release: "/etc/os-release",
            mirrorlist: "/etc/pacman.d/mirrorlist",
        }
    }
}

/// What: Country filter resolved for `rate-mirrors` on Artix.
///
/// Inputs:
/// - Produced by [`artix_countries`] from the comma-separated selection.
///
/// Output:
/// - Either no filter, a list of ISO codes, or a reason the refresh must be blocked.
///
/// Details:
/// - `rate-mirrors` filters by ISO 3166-1 alpha-2 codes, while settings store country names.
#[derive(Debug, PartialEq, Eq)]
enum ArtixCountries {
    /// Rank mirrors from every country.
    Worldwide,
    /// Comma-joined, deduplicated upper-case ISO codes, e.g. `DE,JP`.
    Codes(String),
    /// Entries that match neither a catalog code nor a catalog name.
    Unknown(Vec<String>),
    /// The selection contained no usable entries.
    Empty,
}

/// What: Build a shell snippet to refresh pacman mirrors depending on the detected distro.
///
/// Inputs:
/// - `countries`: Either "Worldwide" to auto-rank mirrors, or a comma-separated list of country
///   names (or ISO codes) used by the underlying tool
/// - `count`: Manjaro fasttrack size for "Worldwide", reflector `--latest` size, and the Artix
///   `rate-mirrors` retest count
///
/// Output:
/// - Shell command string suitable to run with `bash -c`; it exits non-zero when the refresh
///   was skipped, a required tool is missing, or any ranking step failed
///
/// Details:
/// - On Manjaro (detected via /etc/os-release), ensures pacman-mirrors exists, then:
///   - Worldwide: `pacman-mirrors --fasttrack {count}`
///   - Countries: `pacman-mirrors --method rank --country {countries_q}`
/// - On `EndeavourOS` / `CachyOS`, runs `eos-rankmirrors` / `cachyos-rate-mirrors` (installing
///   it when missing), then `reflector`. A helper failure is reported and still lets reflector
///   run, but the script exits non-zero.
/// - On `Artix`, resolves each country to its ISO code via
///   [`crate::logic::mirror_countries::COUNTRIES`] and filters with `--include-countries`
///   (rate-mirrors 0.33+). Unknown countries or an older rate-mirrors block the refresh with
///   guidance. Output is staged in a temp file and only published, after a timestamped backup,
///   when it contains at least one `Server` line.
/// - Otherwise, uses `reflector` with `--latest {count}`; a missing reflector is a failure.
/// - Country input is single-quoted once, so shell metacharacters cannot escape.
///
/// # Errors
///
/// Returns `Err` when the configured privilege tool cannot be resolved (see [`crate::logic::privilege::active_tool`]).
pub fn mirror_update_command(countries: &str, count: u16) -> Result<String, String> {
    let bin = crate::logic::privilege::active_tool()?.binary_name();
    Ok(build_mirror_script(
        bin,
        countries,
        count,
        &ScriptPaths::system(),
    ))
}

/// What: Assemble the full distro-dispatching mirror refresh script.
///
/// Inputs:
/// - `bin`: Privilege tool binary (`sudo`, `doas`, ...).
/// - `countries`: Raw selection from settings or the modal.
/// - `count`: Requested mirror count.
/// - `paths`: Locations of `os-release` and the mirrorlist.
///
/// Output:
/// - One subshell that exits with `$mirror_rc`, or earlier with status 1 on blocking errors.
///
/// Details:
/// - Each branch helper returns statements terminated by `; ` so they can be concatenated.
fn build_mirror_script(bin: &str, countries: &str, count: u16, paths: &ScriptPaths<'_>) -> String {
    let worldwide = countries == WORLDWIDE;
    let os = shell_path(paths.os_release);
    let mirrorlist = shell_path(paths.mirrorlist);
    // Reflector splits on commas without trimming. Keep spaces within country names.
    let filter = countries
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    let countries_q = shell_single_quote(&filter);
    let reflector_filter = (!worldwide).then_some(countries_q.as_str());
    let reflector = reflector_step(bin, reflector_filter, count, &mirrorlist);
    let manjaro = manjaro_step(bin, &countries_q, worldwide, count);
    let eos = helper_step(bin, "eos-rankmirrors");
    let cachyos = helper_step(bin, "cachyos-rate-mirrors");
    let selection = artix_countries(countries, crate::logic::mirror_countries::COUNTRIES);
    let artix = artix_step(bin, &selection, count, &mirrorlist);
    format!(
        "(mirror_rc=0; \
  if grep -q 'Manjaro' {os} 2>/dev/null; then {manjaro}\
  elif grep -q 'EndeavourOS' {os} 2>/dev/null; then {eos}{reflector}\
  elif grep -q 'CachyOS' {os} 2>/dev/null; then {cachyos}{reflector}\
  elif grep -q 'Artix' {os} 2>/dev/null; then {artix}\
  else {reflector}\
  fi; exit \"$mirror_rc\")"
    )
}

/// What: Render a path for the shell, quoting only when needed.
///
/// Inputs:
/// - `path`: Absolute path.
///
/// Output:
/// - The path unchanged when it only uses `[A-Za-z0-9/._-]`, otherwise single-quoted.
///
/// Details:
/// - Keeps the production script readable (`/etc/pacman.d/mirrorlist`) while staying safe for
///   arbitrary scratch paths.
fn shell_path(path: &str) -> String {
    let plain = !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
    if plain {
        path.to_string()
    } else {
        shell_single_quote(path)
    }
}

/// What: Manjaro branch using `pacman-mirrors`.
///
/// Inputs:
/// - `bin`: Privilege tool binary.
/// - `countries_q`: Already single-quoted country selection.
/// - `worldwide`: Whether to use fasttrack instead of country ranking.
/// - `count`: Fasttrack mirror count.
///
/// Output:
/// - Statements that record a non-zero `mirror_rc` when install or ranking fails.
///
/// Details:
/// - Commands are unchanged from the previous behaviour; only the failure message is new.
fn manjaro_step(bin: &str, countries_q: &str, worldwide: bool, count: u16) -> String {
    let action = if worldwide {
        format!("{bin} pacman-mirrors --fasttrack {count}")
    } else {
        format!("{bin} pacman-mirrors --method rank --country {countries_q}")
    };
    format!(
        "((command -v pacman-mirrors >/dev/null 2>&1) || pacman -Qi pacman-mirrors >/dev/null 2>&1 || {bin} pacman -S --needed --noconfirm pacman-mirrors) && \
    {action} || {{ mirror_rc=$?; echo 'Error: pacman-mirrors could not refresh the mirrorlist. Check the output above and your network connection, then retry.'; }}; "
    )
}

/// What: Run a distro-specific ranking helper and record its outcome.
///
/// Inputs:
/// - `bin`: Privilege tool binary.
/// - `helper`: Static helper name (`eos-rankmirrors` or `cachyos-rate-mirrors`).
///
/// Output:
/// - Statements that install the helper when missing, run it, and set `mirror_rc=1` with a
///   remedy on failure.
///
/// Details:
/// - Does not exit: the following reflector step refreshes a different mirrorlist and still runs.
fn helper_step(bin: &str, helper: &str) -> String {
    format!(
        "if (command -v {helper} >/dev/null 2>&1) || pacman -Qi {helper} >/dev/null 2>&1 || {bin} pacman -S --needed --noconfirm {helper}; then \
      {bin} {helper} || {{ mirror_rc=1; echo 'Error: {helper} failed. Run {bin} {helper} manually to see why, then retry.'; }}; \
    else mirror_rc=1; echo 'Error: {helper} is not installed and could not be installed. Install it with {bin} pacman -S {helper}, then retry.'; fi; "
    )
}

/// What: Refresh the Arch mirrorlist with reflector.
///
/// Inputs:
/// - `bin`: Privilege tool binary.
/// - `country_filter`: Already single-quoted `--country` value, or `None` for worldwide.
/// - `count`: Value for `--latest`.
/// - `mirrorlist`: Shell-rendered mirrorlist path.
///
/// Output:
/// - Statements that set `mirror_rc=1` with a remedy when reflector is missing or fails.
///
/// Details:
/// - A missing reflector previously printed a notice and reported success; it is now a failure.
fn reflector_step(bin: &str, country_filter: Option<&str>, count: u16, mirrorlist: &str) -> String {
    let country = country_filter.map_or_else(String::new, |q| format!(" --country {q}"));
    format!(
        "if command -v reflector >/dev/null 2>&1; then \
      {bin} reflector --verbose{country} --protocol https --sort rate --latest {count} --download-timeout 6 --save {mirrorlist} || {{ mirror_rc=1; echo 'Error: reflector could not refresh the mirrorlist. Check the output above, your network connection and the selected countries, then retry.'; }}; \
    else mirror_rc=1; echo 'Error: reflector is not installed, so the mirrorlist was not refreshed. Install it with {bin} pacman -S reflector, or turn off the mirror update.'; fi; "
    )
}

/// What: Resolve the selection into `rate-mirrors` ISO country codes.
///
/// Inputs:
/// - `countries`: Comma-separated names or ISO codes, or exactly `Worldwide`.
/// - `catalog`: `(ISO code, name)` pairs.
///
/// Output:
/// - [`ArtixCountries`] describing the filter or why it cannot be built.
///
/// Details:
/// - An exact code match wins over a name match; both compare ASCII case-insensitively.
/// - Entries are trimmed, empty entries ignored, and duplicate codes kept once in first-seen order.
fn artix_countries(countries: &str, catalog: &[(&str, &str)]) -> ArtixCountries {
    if countries == WORLDWIDE {
        return ArtixCountries::Worldwide;
    }
    let mut codes: Vec<String> = Vec::new();
    let mut unknown = Vec::new();
    for entry in countries
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        match iso_code_for(entry, catalog) {
            Some(code) if !codes.contains(&code) => codes.push(code),
            Some(_) => {}
            None => unknown.push(entry.to_string()),
        }
    }
    if !unknown.is_empty() {
        ArtixCountries::Unknown(unknown)
    } else if codes.is_empty() {
        ArtixCountries::Empty
    } else {
        ArtixCountries::Codes(codes.join(","))
    }
}

/// What: Look up one selection entry in the country catalog.
///
/// Inputs:
/// - `entry`: Trimmed country name or code.
/// - `catalog`: `(ISO code, name)` pairs.
///
/// Output:
/// - Upper-case ISO code, or `None` when the entry is not in the catalog.
///
/// Details:
/// - Codes are checked before names so a code never resolves to a different country.
fn iso_code_for(entry: &str, catalog: &[(&str, &str)]) -> Option<String> {
    catalog
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(entry))
        .or_else(|| {
            catalog
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case(entry))
        })
        .map(|(code, _)| code.to_ascii_uppercase())
}

/// Installs `rate-mirrors` from the AUR after confirmation; exits the subshell when impossible.
const ARTIX_INSTALL_RATE_MIRRORS: &str = "if ! (pacman -Qi rate-mirrors >/dev/null 2>&1 || command -v rate-mirrors >/dev/null 2>&1); then \
      if ! (pacman -Qi paru >/dev/null 2>&1 || command -v paru >/dev/null 2>&1) && ! (pacman -Qi yay >/dev/null 2>&1 || command -v yay >/dev/null 2>&1); then \
        echo 'Error: rate-mirrors is not installed and no AUR helper (yay/paru) found.'; \
        echo 'Please install yay or paru first, or install rate-mirrors manually.'; \
        exit 1; \
      fi; \
      echo 'rate-mirrors is not installed.'; \
      read -rp 'Do you want to install rate-mirrors from AUR? (y/n): ' install_choice; \
      if [ \"$install_choice\" != \"y\" ] && [ \"$install_choice\" != \"Y\" ]; then \
        echo 'Mirror update cancelled.'; \
        exit 1; \
      fi; \
      if pacman -Qi paru >/dev/null 2>&1 || command -v paru >/dev/null 2>&1; then \
        paru -S --needed --noconfirm rate-mirrors || exit 1; \
      elif pacman -Qi yay >/dev/null 2>&1 || command -v yay >/dev/null 2>&1; then \
        yay -S --needed --noconfirm rate-mirrors || exit 1; \
      fi; \
    fi; ";

/// Blocks country filtering when the installed `rate-mirrors` predates `--include-countries`.
const ARTIX_REQUIRE_INCLUDE_COUNTRIES: &str = "if ! rate-mirrors --help 2>/dev/null | grep -q -- '--include-countries'; then \
      echo 'Error: this rate-mirrors version cannot limit mirrors to the selected countries (needs 0.33 or newer).'; \
      echo 'Update rate-mirrors, or choose Worldwide.'; \
      exit 1; \
    fi; ";

/// What: Artix branch using `rate-mirrors`.
///
/// Inputs:
/// - `bin`: Privilege tool binary.
/// - `selection`: Resolved country filter.
/// - `count`: `--top-mirrors-number-to-retest` value.
/// - `mirrorlist`: Shell-rendered mirrorlist path.
///
/// Output:
/// - Statements that refresh the mirrorlist or exit the subshell with status 1 and guidance.
///
/// Details:
/// - Invalid selections are rejected before any install prompt or system change.
/// - The version probe only runs when a country filter is needed.
fn artix_step(bin: &str, selection: &ArtixCountries, count: u16, mirrorlist: &str) -> String {
    match selection {
        ArtixCountries::Unknown(entries) => {
            let listed = shell_single_quote(&entries.join(", "));
            format!(
                "printf '%s %s\\n' 'Error: Artix mirror update does not recognise these countries:' {listed}; \
    echo 'Pick countries from the list, use two-letter ISO codes such as DE, or choose Worldwide.'; \
    exit 1; "
            )
        }
        ArtixCountries::Empty => {
            "echo 'Error: no country was selected for the Artix mirror update.'; \
    echo 'Select at least one country, or choose Worldwide.'; \
    exit 1; "
                .to_string()
        }
        ArtixCountries::Worldwide => format!(
            "{ARTIX_INSTALL_RATE_MIRRORS}{}",
            artix_rank_and_publish(bin, None, count, mirrorlist)
        ),
        ArtixCountries::Codes(codes) => format!(
            "{ARTIX_INSTALL_RATE_MIRRORS}{ARTIX_REQUIRE_INCLUDE_COUNTRIES}{}",
            artix_rank_and_publish(bin, Some(codes), count, mirrorlist)
        ),
    }
}

/// What: Rank Artix mirrors into a staged file, then back up and publish it.
///
/// Inputs:
/// - `bin`: Privilege tool binary.
/// - `codes`: Comma-joined ISO codes for `--include-countries`, or `None` for worldwide.
/// - `count`: `--top-mirrors-number-to-retest` value.
/// - `mirrorlist`: Shell-rendered mirrorlist path.
///
/// Output:
/// - Statements that leave the mirrorlist untouched unless ranking succeeded with at least one
///   `Server` line; a timestamped backup is kept next to it.
///
/// Details:
/// - Replaces the old `rate-mirrors | tee mirrorlist`, which truncated the list before ranking
///   finished and reported only `tee`'s status.
fn artix_rank_and_publish(bin: &str, codes: Option<&str>, count: u16, mirrorlist: &str) -> String {
    let include = codes.map_or_else(String::new, |c| {
        format!(" --include-countries={}", shell_single_quote(c))
    });
    format!(
        "mirror_stage=$(mktemp) || {{ echo 'Error: could not create a temporary file, so the mirrorlist was left unchanged.'; exit 1; }}; \
    if rate-mirrors --protocol=https --allow-root{include} --country-neighbors-per-country=3 --top-mirrors-number-to-retest={count} --max-jumps=10 artix > \"$mirror_stage\" && grep -q '^Server' \"$mirror_stage\"; then :; else \
      rm -f \"$mirror_stage\"; \
      echo 'Error: rate-mirrors failed or found no mirrors, so the mirrorlist was left unchanged.'; \
      echo 'Check your network connection, add more countries or choose Worldwide, then retry.'; \
      exit 1; \
    fi; \
    mirror_backup={mirrorlist}.backup.$(date +%Y%m%d_%H%M%S); \
    if ! {bin} cp {mirrorlist} \"$mirror_backup\"; then \
      rm -f \"$mirror_stage\"; \
      echo 'Error: could not back up the mirrorlist, so it was left unchanged. Check permissions and free space, then retry.'; \
      exit 1; \
    fi; \
    if ! {bin} cp \"$mirror_stage\" {mirrorlist}; then \
      rm -f \"$mirror_stage\"; \
      printf '%s %s\\n' 'Error: could not write the new mirrorlist. Restore the previous list from' \"$mirror_backup\"; \
      exit 1; \
    fi; \
    rm -f \"$mirror_stage\"; \
    printf '%s %s\\n' 'Artix mirrorlist updated. Previous list saved as' \"$mirror_backup\"; "
    )
}

#[cfg(test)]
mod tests;
