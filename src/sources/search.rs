//! AUR search query execution and result parsing.

use crate::integrations::arch_toolkit::ToolkitContext;
use crate::integrations::arch_toolkit::aur::AurSearchReply;
use crate::state::PackageItem;

/// What: Fetch search results from AUR and return items along with any error messages.
///
/// Input:
/// - `query` raw query string to search
///
/// Output:
/// - Tuple `(items, errors)` where `items` are `PackageItem`s found and `errors` are human-readable messages for partial failures
///
/// Details:
/// - Constructs a standalone toolkit context for CLI/non-runtime callers; the TUI uses
///   [`fetch_all_with_context`] so workers share one configured client.
pub async fn fetch_all_with_errors(query: String) -> (Vec<PackageItem>, Vec<String>) {
    let context = match ToolkitContext::new() {
        Ok(context) => context,
        Err(error) => return (Vec::new(), vec![error.to_string()]),
    };
    fetch_all_with_context(&context, query).await.into_parts()
}

/// What: Fetch AUR search results with a caller-owned shared toolkit context.
///
/// Inputs:
/// - `context`: Runtime integration context.
/// - `query`: Raw query string.
///
/// Output:
/// - [`AurSearchReply`] with Pacsea package rows or a classified user-facing error.
///
/// Details:
/// - arch-toolkit owns bounded transport and parsing; Pacsea retains the 200-row cap and UI model.
pub async fn fetch_all_with_context(context: &ToolkitContext, query: String) -> AurSearchReply {
    crate::integrations::arch_toolkit::aur::search(context, &query).await
}

#[cfg(test)]
mod tests {
    /// What: Verify an invalid search query is rejected without returning rows.
    ///
    /// Inputs:
    /// - An empty query and a standalone toolkit context.
    ///
    /// Output:
    /// - No rows and one actionable nonfatal error.
    ///
    /// Details:
    /// - Validation occurs before any network request.
    #[tokio::test]
    async fn invalid_search_query_returns_nonfatal_error() {
        let context = crate::integrations::arch_toolkit::ToolkitContext::new()
            .expect("toolkit context should construct");
        let (items, errors) = super::fetch_all_with_context(&context, " \t\n ".to_string())
            .await
            .into_parts();
        assert!(items.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0],
            "AUR search query is empty; enter a package name and retry"
        );
    }
}
