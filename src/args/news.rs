//! Command-line news functionality.

use crate::args::{i18n, json};
use pacsea::theme;

/// What: Handle news flag by fetching Arch news and displaying to command line.
///
/// Inputs:
/// - `unread`: If true, list only unread news.
/// - `read`: If true, list only read news.
/// - `all_news`: If true, list all news (read and unread).
/// - `json_output`: When true, print a JSON envelope on stdout instead of human-readable text.
///
/// Output:
/// - Exits the process after displaying the news.
///
/// Details:
/// - Fetches Arch Linux news from RSS feed.
/// - Loads read news URLs from persisted file.
/// - Filters news based on the specified option (defaults to all if none specified).
/// - Prints news items with date, title, and URL (or a JSON envelope with `--json`).
/// - Outputs link to website at the end (omitted in JSON mode).
/// - Exits immediately after displaying (doesn't launch TUI).
#[allow(clippy::fn_params_excessive_bools)] // mirrors independent CLI flags
pub fn handle_news(unread: bool, read: bool, all_news: bool, json_output: bool) -> ! {
    use std::collections::HashSet;

    tracing::info!(
        unread = unread,
        read = read,
        all_news = all_news,
        "News mode requested from CLI"
    );

    let show_all = news_filter_is_all(unread, read, all_news);

    // Load read news URLs from persisted file
    let news_read_path = theme::lists_dir().join("news_read_urls.json");
    let read_urls: HashSet<String> = if let Ok(s) = std::fs::read_to_string(&news_read_path)
        && let Ok(set) = serde_json::from_str::<HashSet<String>>(&s)
    {
        set
    } else {
        HashSet::new()
    };

    // Fetch news (using tokio runtime for async)
    // Spawn a separate thread with its own runtime to avoid nested runtime issues
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let res = match rt {
            Ok(rt) => rt.block_on(pacsea::sources::fetch_arch_news(100, None)),
            Err(e) => Err::<Vec<pacsea::state::NewsItem>, _>(format!("rt: {e}").into()),
        };
        let _ = tx.send(res);
    });
    let news_items = match rx.recv() {
        Ok(Ok(items)) => items,
        Ok(Err(e)) => {
            eprintln!("{}", i18n::t_fmt1("app.cli.news.fetch_error", &e));
            tracing::error!(error = %e, "Failed to fetch news");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("{}", i18n::t_fmt1("app.cli.news.runtime_error", e));
            tracing::error!(error = %e, "Failed to receive news from thread");
            std::process::exit(1);
        }
    };

    let filtered_items = filter_news_items(&news_items, &read_urls, unread, show_all);

    if json_output {
        let items: Vec<serde_json::Value> = filtered_items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "date": item.date,
                    "title": item.title,
                    "url": item.url,
                    "read": read_urls.contains(&item.url),
                })
            })
            .collect();
        json::print_envelope(
            "news",
            &serde_json::json!({
                "filter": if show_all { "all" } else if unread { "unread" } else { "read" },
                "count": items.len(),
                "items": items,
            }),
        );
        tracing::info!(count = filtered_items.len(), "Displayed news items");
        std::process::exit(0);
    }

    // Print news items
    if filtered_items.is_empty() {
        println!("{}", i18n::t("app.cli.news.no_items"));
    } else {
        for item in &filtered_items {
            let status = if read_urls.contains(&item.url) {
                i18n::t("app.cli.news.status_read")
            } else {
                i18n::t("app.cli.news.status_unread")
            };
            println!("{} {} - {}", status, item.date, item.title);
            println!("{}", i18n::t_fmt1("app.cli.news.url_label", &item.url));
            println!();
        }
    }

    // Print link to website at the end
    println!("{}", i18n::t("app.cli.news.website_link"));

    tracing::info!(count = filtered_items.len(), "Displayed news items");
    std::process::exit(0);
}

/// What: Resolve CLI news flags, including the default-to-all behavior.
/// Inputs: Unread, read and all flags.
/// Output: Whether all items should be shown.
/// Details: Explicit all takes precedence over either read-state filter.
const fn news_filter_is_all(unread: bool, read: bool, all: bool) -> bool {
    all || (!unread && !read)
}

/// What: Select news by its persisted read state.
/// Inputs: Fetched items, read URLs, unread mode and the resolved all mode.
/// Output: References to matching items in their original order.
/// Details: When neither all nor unread is selected, read items are selected.
fn filter_news_items<'a>(
    items: &'a [pacsea::state::NewsItem],
    read_urls: &std::collections::HashSet<String>,
    unread: bool,
    show_all: bool,
) -> Vec<&'a pacsea::state::NewsItem> {
    items
        .iter()
        .filter(|item| show_all || read_urls.contains(&item.url) != unread)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{filter_news_items, news_filter_is_all};
    use std::collections::HashSet;

    #[test]
    /// What: Test news filtering logic for default-to-all behavior.
    ///
    /// Inputs:
    /// - No flags specified (all false).
    ///
    /// Output:
    /// - `show_all` should be `true` (defaults to all).
    ///
    /// Details:
    /// - Verifies default behavior when no option is specified.
    fn test_news_filtering_defaults_to_all() {
        assert!(news_filter_is_all(false, false, false));
        assert!(news_filter_is_all(true, true, true));
        assert!(!news_filter_is_all(true, false, false));
        assert!(!news_filter_is_all(false, true, false));
    }

    #[test]
    /// What: Test news filtering logic for unread filter.
    ///
    /// Inputs:
    /// - News items with some marked as read.
    ///
    /// Output:
    /// - Only unread items returned.
    ///
    /// Details:
    /// - Verifies unread filtering excludes read URLs.
    fn test_news_filtering_unread() {
        let read_urls: HashSet<String> =
            HashSet::from([("https://archlinux.org/news/item-1/").to_string()]);

        let news_items = [
            pacsea::state::NewsItem {
                date: "2025-01-01".to_string(),
                title: "Item 1".to_string(),
                url: "https://archlinux.org/news/item-1/".to_string(),
            },
            pacsea::state::NewsItem {
                date: "2025-01-02".to_string(),
                title: "Item 2".to_string(),
                url: "https://archlinux.org/news/item-2/".to_string(),
            },
        ];

        let filtered: Vec<&pacsea::state::NewsItem> =
            filter_news_items(&news_items, &read_urls, true, false);

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Item 2");
    }

    #[test]
    /// What: Test news filtering logic for read filter.
    ///
    /// Inputs:
    /// - News items with some marked as read.
    ///
    /// Output:
    /// - Only read items returned.
    ///
    /// Details:
    /// - Verifies read filtering includes only read URLs.
    fn test_news_filtering_read() {
        let read_urls: HashSet<String> =
            HashSet::from([("https://archlinux.org/news/item-1/").to_string()]);

        let news_items = [
            pacsea::state::NewsItem {
                date: "2025-01-01".to_string(),
                title: "Item 1".to_string(),
                url: "https://archlinux.org/news/item-1/".to_string(),
            },
            pacsea::state::NewsItem {
                date: "2025-01-02".to_string(),
                title: "Item 2".to_string(),
                url: "https://archlinux.org/news/item-2/".to_string(),
            },
        ];

        let filtered: Vec<&pacsea::state::NewsItem> =
            filter_news_items(&news_items, &read_urls, false, false);

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Item 1");
    }
}
