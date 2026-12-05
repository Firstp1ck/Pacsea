//! AUR operations and model conversion through arch-toolkit.

use crate::state::types::AurComment;
use crate::state::{AurSearchStatus, PackageDetails, PackageItem, Source};

use super::ToolkitContext;

/// What: Result of one AUR search request.
///
/// Details:
/// - Separates "the AUR answered" from "the request never reached the AUR", which the
///   results title shows as an "AUR offline" chip (B.13).
#[derive(Debug)]
pub enum AurSearchReply {
    /// The query is outside the AUR RPC limits, so no request was made.
    NotQueried,
    /// The query was rejected locally before any request (actionable message).
    Invalid(String),
    /// The AUR answered with these rows (already capped and converted).
    Rows(Vec<PackageItem>),
    /// The AUR answered but rejected the query (message carries the server text).
    Rejected(String),
    /// The request failed before the AUR answered (actionable message).
    Unreachable(String),
}

impl AurSearchReply {
    /// What: Classify the reply for the AUR offline marker.
    ///
    /// Inputs:
    /// - `self`: Search reply.
    ///
    /// Output:
    /// - `Answered` for rows or an RPC rejection, `Unreachable` for a failed request, and
    ///   `NotQueried` when no request was made.
    ///
    /// Details:
    /// - An RPC rejection proves the AUR is reachable, so it clears the marker.
    #[must_use]
    pub const fn status(&self) -> AurSearchStatus {
        match self {
            Self::NotQueried | Self::Invalid(_) => AurSearchStatus::NotQueried,
            Self::Rows(_) | Self::Rejected(_) => AurSearchStatus::Answered,
            Self::Unreachable(_) => AurSearchStatus::Unreachable,
        }
    }

    /// What: Split the reply into rows and user-facing errors.
    ///
    /// Inputs:
    /// - `self`: Search reply.
    ///
    /// Output:
    /// - `(rows, errors)`: rows only for `Rows`, one error for `Invalid`, `Rejected` and
    ///   `Unreachable`, and neither for `NotQueried`.
    ///
    /// Details:
    /// - Matches the `(items, errors)` shape the search worker and CLI already consume.
    #[must_use]
    pub fn into_parts(self) -> (Vec<PackageItem>, Vec<String>) {
        match self {
            Self::NotQueried => (Vec::new(), Vec::new()),
            Self::Rows(items) => (items, Vec::new()),
            Self::Invalid(message) | Self::Rejected(message) | Self::Unreachable(message) => {
                (Vec::new(), vec![message])
            }
        }
    }
}

/// What: Search AUR through arch-toolkit while preserving Pacsea result policy.
///
/// Inputs:
/// - `context`: Shared configured toolkit clients.
/// - `query`: Raw user query.
///
/// Output:
/// - [`AurSearchReply`]: up to 200 Pacsea package rows, or an actionable error message
///   classified by whether the AUR answered.
///
/// Details:
/// - Empty queries are rejected before client access, empty package names are filtered, and
///   toolkit models do not cross this boundary.
/// - Queries the AUR RPC always rejects (see [`aur_accepts_query`]) return no AUR rows without
///   a request, so a short query shows official results only instead of an error (A.18).
pub async fn search(context: &ToolkitContext, query: &str) -> AurSearchReply {
    let query = query.trim();
    if query.is_empty() {
        return AurSearchReply::Invalid(
            "AUR search query is empty; enter a package name and retry".to_string(),
        );
    }
    if !aur_accepts_query(query) {
        tracing::debug!(
            bytes = query.len(),
            "skipping AUR search: query length outside the RPC limits"
        );
        return AurSearchReply::NotQueried;
    }
    match context.aur_client().aur().search(query).await {
        Ok(packages) => AurSearchReply::Rows(
            packages
                .into_iter()
                .take(200)
                .filter_map(package_item)
                .collect(),
        ),
        Err(error) => search_error_reply(&error, query),
    }
}

/// What: Classify a failed AUR search by whether the AUR answered.
///
/// Inputs:
/// - `error`: Toolkit error from the search request.
/// - `query`: Trimmed query that was sent, used to recognise arch-toolkit's rejection text.
///
/// Output:
/// - `Rejected` for an RPC rejection, `Invalid` for local input validation, otherwise
///   `Unreachable`; each carries the [`search_error_message`] text.
///
/// Details:
/// - Rate limits and unreadable responses count as unreachable: no AUR rows can be shown.
/// - Only an [`is_aur_rpc_rejection`] error counts as an answer; an undecodable body (for
///   example a captive portal's HTML page) is unreachable (B.13).
fn search_error_reply(error: &arch_toolkit::Error, query: &str) -> AurSearchReply {
    let rejected = is_search_rejection(error, query);
    let message = search_error_message(error, rejected);
    if rejected {
        return AurSearchReply::Rejected(message);
    }
    match error {
        arch_toolkit::Error::InvalidInput(_)
        | arch_toolkit::Error::EmptyInput { .. }
        | arch_toolkit::Error::InvalidSearchQuery { .. }
        | arch_toolkit::Error::InputTooLong { .. }
        | arch_toolkit::Error::InvalidPackageName { .. } => AurSearchReply::Invalid(message),
        _ => AurSearchReply::Unreachable(message),
    }
}

/// Shortest query, in characters, the AUR RPC search accepts ("Query arg too small").
const AUR_MIN_QUERY_CHARS: usize = 2;

/// Longest query, in bytes, the AUR RPC search accepts.
const AUR_MAX_QUERY_BYTES: usize = 256;

/// What: Whether the AUR RPC search accepts a query of this length.
///
/// Inputs:
/// - `query`: Trimmed, non-empty query.
///
/// Output:
/// - `true` when the query has at least 2 characters and at most 256 bytes.
///
/// Details:
/// - The RPC rejects anything outside these limits, so sending it only produces an error.
fn aur_accepts_query(query: &str) -> bool {
    query.chars().count() >= AUR_MIN_QUERY_CHARS && query.len() <= AUR_MAX_QUERY_BYTES
}

/// What: Build the user-facing message for a failed AUR request.
///
/// Inputs:
/// - `operation`: Message prefix naming the failed operation (for example
///   `AUR package details unavailable for paru`).
/// - `error`: Toolkit error.
/// - `rejected`: Whether `error` is the AUR RPC refusing the request (see
///   [`is_aur_rpc_rejection`]).
///
/// Output:
/// - `"{operation}: {server text}"` for an AUR RPC rejection, otherwise
///   `"{operation}: {error}; check the network and retry"`.
///
/// Details:
/// - Since arch-toolkit 0.4.0 an RPC rejection (for example "Too many package results.") arrives
///   as `Error::Parse` carrying the server's message; telling the user to check the network
///   would be wrong there. Every other error, including an undecodable body, keeps the
///   network hint (D2).
fn aur_error_message(operation: &str, error: &arch_toolkit::Error, rejected: bool) -> String {
    match error {
        arch_toolkit::Error::Parse(message) if rejected => {
            format!("{operation}: {message}")
        }
        _ => format!("{operation}: {error}; check the network and retry"),
    }
}

/// What: Whether a toolkit error is the AUR RPC refusing the request.
///
/// Inputs:
/// - `error`: Toolkit error from an AUR request.
/// - `operation`: arch-toolkit's operation label (`"AUR search"` or `"AUR info"`).
/// - `subject`: arch-toolkit's subject text for that request (`"query '<q>'"` or
///   `"packages [<names>]"`).
///
/// Output:
/// - `true` only for `Error::Parse` whose text starts with the rejection sentence arch-toolkit
///   builds for exactly this request.
///
/// Details:
/// - arch-toolkit 0.4.0 also uses `Error::Parse` for bodies that are not JSON or lack the
///   `results` array; those did not come from a working AUR RPC, so they return `false`.
/// - The variant has no structured field for this, so the check matches the message that
///   `rpc_results` in arch-toolkit builds for the `type: "error"` envelope. It anchors on the
///   full `"{operation} for {subject} was rejected by the AUR RPC: "` prefix because the query
///   is user text: a query containing the rejection words must not turn a malformed-body
///   error into an AUR answer (Sol round 2).
fn is_aur_rpc_rejection(error: &arch_toolkit::Error, operation: &str, subject: &str) -> bool {
    let prefix = format!("{operation} for {subject} was rejected by the AUR RPC: ");
    matches!(error, arch_toolkit::Error::Parse(message) if message.starts_with(&prefix))
}

/// What: Whether a failed AUR search is the RPC refusing this query.
///
/// Inputs:
/// - `error`: Toolkit error from the search request.
/// - `query`: Trimmed query that was sent.
///
/// Output:
/// - [`is_aur_rpc_rejection`] for arch-toolkit's search operation and subject.
///
/// Details:
/// - Mirrors `rpc_results(&json, "AUR search", &format!("query '{query}'"))` in arch-toolkit.
fn is_search_rejection(error: &arch_toolkit::Error, query: &str) -> bool {
    is_aur_rpc_rejection(error, "AUR search", &format!("query '{query}'"))
}

/// What: Build the user-facing message for a failed AUR search.
///
/// Inputs:
/// - `error`: Toolkit error.
/// - `rejected`: Whether `error` is the RPC refusing the query ([`is_search_rejection`]).
///
/// Output:
/// - [`aur_error_message`] text; RPC rejections additionally suggest a more specific query.
///
/// Details:
/// - The usual rejection for searches is "Too many package results." for short queries.
fn search_error_message(error: &arch_toolkit::Error, rejected: bool) -> String {
    let message = aur_error_message("AUR search unavailable", error, rejected);
    if rejected {
        format!("{message}; use a longer or more specific query")
    } else {
        message
    }
}

/// What: Fetch one AUR package detail record through arch-toolkit.
///
/// Inputs:
/// - `context`: Shared configured toolkit clients.
/// - `item`: Existing Pacsea row used for fallback fields.
///
/// Output:
/// - Pacsea package details or an actionable error message.
///
/// Details:
/// - Missing toolkit fields retain the row's version and description.
pub async fn details(
    context: &ToolkitContext,
    item: PackageItem,
) -> Result<PackageDetails, String> {
    let records = context
        .aur_client()
        .aur()
        .info(&[item.name.as_str()])
        .await
        .map_err(|error| {
            let rejected =
                is_aur_rpc_rejection(&error, "AUR info", &format!("packages [{}]", item.name));
            aur_error_message(
                &format!("AUR package details unavailable for {}", item.name),
                &error,
                rejected,
            )
        })?;
    let Some(details) = records.into_iter().next() else {
        return Err(format!(
            "AUR returned no details for {}; verify that the package still exists",
            item.name
        ));
    };
    Ok(package_details(details, &item))
}

/// What: Fetch AUR comments through arch-toolkit.
///
/// Inputs:
/// - `context`: Shared configured toolkit clients.
/// - `package_name`: Valid AUR package name.
///
/// Output:
/// - Pacsea comment values or an actionable error message.
///
/// Details:
/// - arch-toolkit enforces a streamed 10 MiB response ceiling before parsing.
pub async fn comments(
    context: &ToolkitContext,
    package_name: &str,
) -> Result<Vec<AurComment>, String> {
    context
        .aur_client()
        .aur()
        .comments(package_name)
        .await
        .map(|comments| comments.into_iter().map(comment).collect())
        .map_err(|error| {
            format!(
                "failed to fetch comments for {package_name}: {error}; check the network and retry"
            )
        })
}

/// What: Fetch one AUR PKGBUILD through arch-toolkit.
///
/// Inputs:
/// - `context`: Shared configured toolkit clients.
/// - `package_name`: Valid AUR package name.
///
/// Output:
/// - Bounded PKGBUILD text or an actionable error message.
///
/// Details:
/// - The text is returned for display and static analysis only and is never executed here.
pub async fn pkgbuild(context: &ToolkitContext, package_name: &str) -> Result<String, String> {
    context
        .aur_client()
        .aur()
        .pkgbuild(package_name)
        .await
        .map_err(|error| {
            format!(
                "failed to fetch PKGBUILD for {package_name}: {error}; check the network and retry"
            )
        })
}

/// What: Convert one toolkit AUR search row into Pacsea state.
///
/// Inputs:
/// - `package`: Toolkit package row.
///
/// Output:
/// - `Some(PackageItem)` for a named package, otherwise `None`.
///
/// Details:
/// - Preserves popularity, out-of-date, and orphan status used by sorting and badges.
fn package_item(package: arch_toolkit::AurPackage) -> Option<PackageItem> {
    if package.name.is_empty() {
        return None;
    }
    Some(PackageItem {
        name: package.name,
        version: package.version,
        description: package.description,
        source: Source::Aur,
        popularity: package.popularity,
        out_of_date: package.out_of_date,
        orphaned: package.orphaned,
    })
}

/// What: Convert toolkit AUR details into Pacsea state.
///
/// Inputs:
/// - `details`: Toolkit detail record.
/// - `fallback`: Existing Pacsea search row.
///
/// Output:
/// - Pacsea package details preserving existing defaults.
///
/// Details:
/// - AUR has no download/install sizes or reverse dependency fields in this API.
fn package_details(
    details: arch_toolkit::AurPackageDetails,
    fallback: &PackageItem,
) -> PackageDetails {
    PackageDetails {
        repository: "AUR".to_string(),
        name: if details.name.is_empty() {
            fallback.name.clone()
        } else {
            details.name
        },
        version: if details.version.is_empty() {
            fallback.version.clone()
        } else {
            details.version
        },
        description: if details.description.is_empty() {
            fallback.description.clone()
        } else {
            details.description
        },
        architecture: "any".to_string(),
        url: details.url,
        licenses: details.licenses,
        groups: details.groups,
        provides: details.provides,
        depends: details.depends,
        opt_depends: details.opt_depends,
        required_by: Vec::new(),
        optional_for: Vec::new(),
        conflicts: details.conflicts,
        replaces: details.replaces,
        download_size: None,
        install_size: None,
        owner: details.maintainer.unwrap_or_default(),
        build_date: crate::util::ts_to_date(details.last_modified),
        popularity: details.popularity,
        out_of_date: details.out_of_date,
        orphaned: details.orphaned,
    }
}

/// What: Convert a toolkit AUR comment into Pacsea state.
///
/// Inputs:
/// - `comment`: Toolkit comment value.
///
/// Output:
/// - Equivalent Pacsea comment value.
///
/// Details:
/// - Stable IDs, timestamps, links, formatting, and pinned ordering are preserved.
fn comment(comment: arch_toolkit::AurComment) -> AurComment {
    AurComment {
        id: comment.id,
        author: comment.author,
        date: comment.date,
        date_timestamp: comment.date_timestamp,
        date_url: comment.date_url,
        content: comment.content,
        pinned: comment.pinned,
    }
}

#[cfg(test)]
mod tests {
    use crate::state::{PackageItem, Source};

    /// What: Queries outside the AUR RPC length limits give no AUR rows and no error.
    ///
    /// Inputs:
    /// - One-character queries (`r`, a multi-byte `é`) and a 257-byte query.
    ///
    /// Output:
    /// - `Ok` with no rows for each, without a network request.
    ///
    /// Details:
    /// - Regression test for A.18: a one-character query used to report the RPC's
    ///   "Query arg too small" as a connection problem.
    #[tokio::test]
    async fn search_skips_queries_the_aur_rejects() {
        let context = super::super::ToolkitContext::new().expect("toolkit context");
        for query in ["r", "é", &"a".repeat(257)] {
            let rows = super::search(&context, query).await;
            assert!(
                matches!(rows, super::AurSearchReply::NotQueried),
                "{query:?}: {rows:?}"
            );
        }
        assert!(super::aur_accepts_query("ab"));
        assert!(super::aur_accepts_query(&"a".repeat(256)));
    }

    /// What: AUR RPC rejections show the server text instead of a network hint.
    ///
    /// Inputs:
    /// - `Error::Parse` with arch-toolkit's rejection text for "Too many package results.".
    /// - `Error::RateLimited` as an example of every other variant.
    ///
    /// Output:
    /// - The rejection keeps the server text without "check the network"; the other variant
    ///   keeps "check the network"; the details message keeps the prefix the event loop matches.
    ///
    /// Details:
    /// - `app/runtime/event_loop.rs` suppresses the alert by matching
    ///   `"AUR package details unavailable for"`.
    #[test]
    fn aur_error_message_uses_server_text_for_rpc_rejection() {
        let rejection = arch_toolkit::Error::Parse(
            "AUR search for query 'py' was rejected by the AUR RPC: Too many package results."
                .to_string(),
        );
        let search =
            super::search_error_message(&rejection, super::is_search_rejection(&rejection, "py"));
        assert!(search.contains("Too many package results."), "{search}");
        assert!(!search.contains("check the network"), "{search}");
        assert!(
            search.ends_with("use a longer or more specific query"),
            "{search}"
        );

        let other = arch_toolkit::Error::RateLimited { retry_after: None };
        let search_other = super::search_error_message(&other, false);
        assert!(search_other.contains("check the network"), "{search_other}");
        assert!(
            !search_other.contains("more specific query"),
            "{search_other}"
        );

        assert_eq!(
            super::search_error_reply(&rejection, "py").status(),
            crate::state::AurSearchStatus::Answered
        );
        assert_eq!(
            super::search_error_reply(&other, "py").status(),
            crate::state::AurSearchStatus::Unreachable
        );

        let info_rejection = arch_toolkit::Error::Parse(
            "AUR info for packages [paru] was rejected by the AUR RPC: Rate limited".to_string(),
        );
        assert!(super::is_aur_rpc_rejection(
            &info_rejection,
            "AUR info",
            "packages [paru]"
        ));
        let details = super::aur_error_message(
            "AUR package details unavailable for paru",
            &info_rejection,
            true,
        );
        assert!(details.starts_with("AUR package details unavailable for paru"));
        assert!(!details.contains("check the network"), "{details}");
    }

    /// What: An undecodable or malformed AUR body counts as unreachable, not as an answer.
    ///
    /// Inputs:
    /// - arch-toolkit 0.4.0's `Error::Parse` text for a non-JSON body (for example a captive
    ///   portal's HTTP-200 HTML page) and for a JSON body without a `results` array.
    ///
    /// Output:
    /// - `Unreachable` status, a "check the network" hint and no "more specific query" hint.
    ///
    /// Details:
    /// - Regression test for B.13: every `Parse` error used to clear the "AUR offline" marker.
    #[test]
    fn search_error_reply_treats_undecodable_body_as_unreachable() {
        for text in [
            "failed to parse AUR search JSON for 'firefox': expected value at line 1 column 1",
            "AUR search for query 'firefox' returned an invalid AUR RPC response: missing or \
             non-array \"results\"",
        ] {
            let error = arch_toolkit::Error::Parse(text.to_string());
            let reply = super::search_error_reply(&error, "firefox");
            assert_eq!(
                reply.status(),
                crate::state::AurSearchStatus::Unreachable,
                "{text}"
            );
            let message = super::search_error_message(&error, false);
            assert!(message.contains("check the network"), "{message}");
            assert!(!message.contains("more specific query"), "{message}");
        }
    }

    /// What: A query that contains the rejection words cannot fake an AUR answer.
    ///
    /// Inputs:
    /// - Query `x' was rejected by the AUR RPC: y` and arch-toolkit 0.4.0's non-JSON and
    ///   missing-`results` texts for that query.
    ///
    /// Output:
    /// - `Unreachable` for both; the genuine rejection for the same query stays `Answered`.
    ///
    /// Details:
    /// - Sol round 2 on B.13: the rejection check searched the whole message, which embeds
    ///   the user's query.
    #[test]
    fn search_query_text_cannot_fake_rpc_rejection() {
        let query = "x' was rejected by the AUR RPC: y";
        for text in [
            format!("failed to parse AUR search JSON for '{query}': expected value"),
            format!(
                "AUR search for query '{query}' returned an invalid AUR RPC response: missing \
                 or non-array \"results\""
            ),
        ] {
            let error = arch_toolkit::Error::Parse(text.clone());
            assert_eq!(
                super::search_error_reply(&error, query).status(),
                crate::state::AurSearchStatus::Unreachable,
                "{text}"
            );
        }
        let genuine = arch_toolkit::Error::Parse(format!(
            "AUR search for query '{query}' was rejected by the AUR RPC: Too many package results."
        ));
        assert_eq!(
            super::search_error_reply(&genuine, query).status(),
            crate::state::AurSearchStatus::Answered
        );
    }

    /// What: Verify toolkit AUR search rows preserve Pacsea status fields.
    ///
    /// Inputs:
    /// - One fully populated toolkit package row.
    ///
    /// Output:
    /// - Equivalent Pacsea AUR row.
    ///
    /// Details:
    /// - Protects the UI sorting and status badge contract during conversion.
    #[test]
    fn converts_aur_search_row() {
        let package = arch_toolkit::AurPackage::new("paru")
            .with_version("2.0")
            .with_description("helper")
            .with_popularity(Some(3.5))
            .with_out_of_date(Some(42))
            .with_orphaned(true);
        let item = super::package_item(package).expect("named row should convert");
        assert_eq!(item.name, "paru");
        assert!(matches!(item.source, Source::Aur));
        assert_eq!(item.popularity, Some(3.5));
        assert_eq!(item.out_of_date, Some(42));
        assert!(item.orphaned);
    }

    /// What: Verify empty toolkit detail fields retain Pacsea search-row fallbacks.
    ///
    /// Inputs:
    /// - Empty toolkit detail record and populated fallback row.
    ///
    /// Output:
    /// - Pacsea details with fallback name, version, and description.
    ///
    /// Details:
    /// - Matches the pre-migration missing-field behavior.
    #[test]
    fn aur_details_keep_search_fallbacks() {
        let fallback = PackageItem {
            name: "paru".to_string(),
            version: "2.0".to_string(),
            description: "helper".to_string(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        let converted =
            super::package_details(arch_toolkit::AurPackageDetails::default(), &fallback);
        assert_eq!(converted.name, "paru");
        assert_eq!(converted.version, "2.0");
        assert_eq!(converted.description, "helper");
        assert_eq!(converted.repository, "AUR");
    }

    /// What: Verify populated AUR details and status survive conversion.
    ///
    /// Inputs:
    /// - Typed toolkit records for maintained and orphaned packages.
    ///
    /// Output:
    /// - Pacsea details retain metadata and status.
    ///
    /// Details:
    /// - Exercises the production converter for both ownership states.
    #[test]
    fn converts_aur_details_and_status() {
        let fallback = PackageItem {
            name: "fallback".into(),
            version: "old".into(),
            description: "old".into(),
            source: Source::Aur,
            popularity: None,
            out_of_date: None,
            orphaned: false,
        };
        let mut details = arch_toolkit::AurPackageDetails::default();
        details.name = "ripgrep-git".into();
        details.version = "1.2.3".into();
        details.description = "cool".into();
        details.url = "https://aur.example/ripgrep".into();
        details.popularity = Some(std::f64::consts::PI);
        details.maintainer = Some("someuser".into());
        details.out_of_date = Some(1_704_067_200);
        let converted = super::package_details(details, &fallback);
        assert_eq!(converted.repository, "AUR");
        assert_eq!(converted.name, "ripgrep-git");
        assert_eq!(converted.version, "1.2.3");
        assert_eq!(converted.description, "cool");
        assert_eq!(converted.architecture, "any");
        assert_eq!(converted.url, "https://aur.example/ripgrep");
        assert_eq!(converted.popularity, Some(std::f64::consts::PI));
        assert_eq!(converted.owner, "someuser");
        assert_eq!(converted.out_of_date, Some(1_704_067_200));
        assert!(!converted.orphaned);
        let orphan = arch_toolkit::AurPackageDetails {
            orphaned: true,
            out_of_date: Some(1_704_067_200),
            ..Default::default()
        };
        let converted = super::package_details(orphan, &fallback);
        assert!(converted.orphaned);
        assert_eq!(converted.out_of_date, Some(1_704_067_200));
        assert_eq!(converted.owner, "");
    }

    /// Fixed AUR names for [`aur_selection_latency_probe`], so runs on `main` and on the branch
    /// request the same packages. Taken from the AUR RPC `python-django` name search on
    /// 2026-11-30 (`python-` alone is rejected with "Too many package results.").
    const PROBE_NAMES: [&str; 60] = [
        "python-django-admin-logs",
        "python-django-auditlog",
        "python-django-auth-ldap",
        "python-django-axes",
        "python-django-bootstrap4",
        "python-django-braces",
        "python-django-cachalot",
        "python-django-cacheops",
        "python-django-celery-beat",
        "python-django-celery-beat-git",
        "python-django-celery-results",
        "python-django-channels",
        "python-django-channels-redis",
        "python-django-choices-field",
        "python-django-cleanup",
        "python-django-cms",
        "python-django-colorfield",
        "python-django-compression-middleware",
        "python-django-constance",
        "python-django-cors-headers",
        "python-django-crontab",
        "python-django-dbbackup-git",
        "python-django-debug-toolbar-git",
        "python-django-docs",
        "python-django-dynamic-preferences",
        "python-django-easy-thumbnails",
        "python-django-etesync-journal",
        "python-django-extra-views",
        "python-django-fake-model",
        "python-django-formtools",
        "python-django-geojson",
        "python-django-graphiql-debug-toolbar",
        "python-django-haystack-git",
        "python-django-hosts-git",
        "python-django-html-utils",
        "python-django-htmx",
        "python-django-huey",
        "python-django-icons",
        "python-django-import-export-git",
        "python-django-ipware",
        "python-django-js-asset",
        "python-django-js-asset-git",
        "python-django-jsonfield",
        "python-django-leaflet",
        "python-django-location-field",
        "python-django-lts",
        "python-django-markdownify-git",
        "python-django-markdownx-git",
        "python-django-markupfield",
        "python-django-measurement",
        "python-django-model-utils",
        "python-django-modeladmin-reorder",
        "python-django-modelcluster",
        "python-django-mptt",
        "python-django-multiselectfield",
        "python-django-oauth-toolkit",
        "python-django-oscar",
        "python-django-otp",
        "python-django-paypal",
        "python-django-pglocks",
    ];

    /// What: Return the value at percentile `pct` of sorted latencies.
    ///
    /// Inputs:
    /// - `sorted`: Latencies in ascending order.
    /// - `pct`: Percentile in `0..=100`.
    ///
    /// Output:
    /// - Nearest-rank percentile, or zero for an empty slice.
    ///
    /// Details:
    /// - Probe-only helper; precision beyond nearest rank is not needed for a manual comparison.
    fn percentile(sorted: &[std::time::Duration], pct: usize) -> std::time::Duration {
        if sorted.is_empty() {
            return std::time::Duration::ZERO;
        }
        let rank = (pct * sorted.len()).div_ceil(100).clamp(1, sorted.len());
        sorted[rank - 1]
    }

    /// What: Print p50, p95 and total for one probe phase.
    ///
    /// Inputs:
    /// - `label`: Phase name.
    /// - `samples`: Per-request or per-round latencies.
    /// - `total`: Wall time of the phase.
    ///
    /// Output:
    /// - One line on stdout.
    ///
    /// Details:
    /// - Run with `--nocapture` to see it.
    fn report_latency(
        label: &str,
        mut samples: Vec<std::time::Duration>,
        total: std::time::Duration,
    ) {
        samples.sort_unstable();
        println!(
            "{label}: n={} p50={:?} p95={:?} total={total:?}",
            samples.len(),
            percentile(&samples, 50),
            percentile(&samples, 95)
        );
    }

    /// What: Live AUR latency probe for package selection and a details burst (wave 11 P12).
    ///
    /// Inputs:
    /// - Live AUR network access; [`PROBE_NAMES`].
    ///
    /// Output:
    /// - Prints p50/p95/total for (a) five selection rounds of details + comments + PKGBUILD and
    ///   (b) a sequential 60-request details burst. Asserts nothing.
    ///
    /// Details:
    /// - Ignored: it needs the network and its numbers depend on AUR load. Run the same commit's
    ///   test on `main` (0.3.0) and on the branch within one hour, by exact name:
    ///   `cargo test aur_selection_latency_probe -- --ignored --nocapture --test-threads=1`.
    /// - Each phase uses a fresh `ToolkitContext`, and every round uses a different name, so no
    ///   response is served from a cache.
    #[tokio::test]
    #[ignore = "live AUR latency probe; run manually with --ignored --nocapture"]
    async fn aur_selection_latency_probe() {
        let selection_context = super::ToolkitContext::new().expect("toolkit context");
        let selection_start = std::time::Instant::now();
        let mut rounds = Vec::new();
        for name in PROBE_NAMES.iter().take(5) {
            let round_start = std::time::Instant::now();
            let item = PackageItem {
                name: (*name).to_string(),
                version: String::new(),
                description: String::new(),
                source: Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            };
            let details = super::details(&selection_context, item).await;
            let comments = super::comments(&selection_context, name).await;
            let pkgbuild = super::pkgbuild(&selection_context, name).await;
            println!(
                "selection {name}: details_ok={} comments_ok={} pkgbuild_ok={}",
                details.is_ok(),
                comments.is_ok(),
                pkgbuild.is_ok()
            );
            rounds.push(round_start.elapsed());
        }
        report_latency(
            "selection (details+comments+pkgbuild)",
            rounds,
            selection_start.elapsed(),
        );

        let burst_context = super::ToolkitContext::new().expect("toolkit context");
        let burst_start = std::time::Instant::now();
        let mut requests = Vec::new();
        let mut failures = 0_usize;
        for name in PROBE_NAMES {
            let request_start = std::time::Instant::now();
            let item = PackageItem {
                name: name.to_string(),
                version: String::new(),
                description: String::new(),
                source: Source::Aur,
                popularity: None,
                out_of_date: None,
                orphaned: false,
            };
            if super::details(&burst_context, item).await.is_err() {
                failures += 1;
            }
            requests.push(request_start.elapsed());
        }
        println!("details burst failures: {failures}");
        report_latency(
            "details burst (60 sequential)",
            requests,
            burst_start.elapsed(),
        );
    }
}
