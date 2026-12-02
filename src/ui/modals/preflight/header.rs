use ratatui::{
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::i18n;
use crate::state::modal::PreflightHeaderChips;
use crate::state::{AppState, PreflightTab};
use crate::theme::theme;

use super::helpers::render_header_chips;

/// What: Represents the completion and loading status of a tab.
///
/// Inputs: None (struct definition).
///
/// Output: None (struct definition).
///
/// Details: Used to track whether a tab is complete and/or loading.
struct TabStatus {
    /// Whether the tab data is complete.
    complete: bool,
    /// Whether the tab is currently loading.
    loading: bool,
}

/// What: Calculate completion status for the summary tab.
///
/// Inputs:
/// - `summary`: Summary data option.
/// - `summary_loading`: Whether summary is currently loading.
///
/// Output: Returns `TabStatus` with completion and loading flags.
///
/// Details: Summary is complete if data exists.
const fn calculate_summary_status(
    summary: Option<&crate::state::modal::PreflightSummaryData>,
    summary_loading: bool,
) -> TabStatus {
    TabStatus {
        complete: summary.is_some(),
        loading: summary_loading,
    }
}

/// What: Calculate completion status for the dependencies tab.
///
/// Inputs:
/// - `app`: Application state (for loading flags).
///
/// Output: Returns `TabStatus` with completion and loading flags.
///
/// Details: Dependencies are complete once no resolution is requested or running. A
/// finished resolution may legitimately leave some packages without rows (no dependencies),
/// so the row count is not a completeness signal.
const fn calculate_deps_status(app: &AppState) -> TabStatus {
    let loading =
        app.preflight_deps_resolving || app.deps_resolving || app.preflight_deps_items.is_some();

    TabStatus {
        complete: !loading,
        loading,
    }
}

/// What: Calculate completion status for the files tab.
///
/// Inputs:
/// - `app`: Application state (for loading flags).
/// - `item_names`: Set of all package names.
/// - `file_info`: File information array.
///
/// Output: Returns `TabStatus` with completion and loading flags.
///
/// Details: Files are complete when not loading and all packages have file info.
fn calculate_files_status(
    app: &AppState,
    item_names: &std::collections::HashSet<String>,
    file_info: &[crate::state::modal::PackageFileInfo],
) -> TabStatus {
    let loading =
        app.preflight_files_resolving || app.files_resolving || app.preflight_files_items.is_some();

    if loading {
        return TabStatus {
            complete: false,
            loading: true,
        };
    }

    let file_info_names: std::collections::HashSet<String> =
        file_info.iter().map(|f| f.name.clone()).collect();

    let complete = (!item_names.is_empty() && file_info_names.len() == item_names.len())
        || (item_names.is_empty() && !app.install_list_files.is_empty());

    TabStatus {
        complete,
        loading: false,
    }
}

/// What: Calculate completion status for the services tab.
///
/// Inputs:
/// - `app`: Application state (for loading flags).
/// - `services_loaded`: Whether services are loaded.
///
/// Output: Returns `TabStatus` with completion and loading flags.
///
/// Details: Services are complete if marked as loaded or if install list has services.
const fn calculate_services_status(app: &AppState, services_loaded: bool) -> TabStatus {
    let loading = app.preflight_services_resolving || app.services_resolving;
    let complete = services_loaded || (!loading && !app.install_list_services.is_empty());

    TabStatus { complete, loading }
}

/// What: Calculate completion status for the sandbox tab.
///
/// Inputs:
/// - `app`: Application state (for loading flags).
/// - `aur_items`: Set of AUR package names.
/// - `sandbox_info`: Sandbox information array.
/// - `sandbox_loaded`: Whether sandbox is loaded.
///
/// Output: Returns `TabStatus` with completion and loading flags.
///
/// Details: Sandbox is complete when not loading and all AUR packages have sandbox info.
fn calculate_sandbox_status(
    app: &AppState,
    aur_items: &std::collections::HashSet<String>,
    sandbox_info: &[crate::logic::sandbox::SandboxInfo],
    sandbox_loaded: bool,
) -> TabStatus {
    let loading = app.preflight_sandbox_resolving || app.sandbox_resolving;

    if loading {
        return TabStatus {
            complete: false,
            loading: true,
        };
    }

    let sandbox_info_names: std::collections::HashSet<String> = sandbox_info
        .iter()
        .map(|s| s.package_name.clone())
        .collect();

    let complete = sandbox_loaded
        || (aur_items.is_empty() || sandbox_info_names.len() == aur_items.len())
        || (aur_items.is_empty() && !app.install_list_sandbox.is_empty());

    TabStatus {
        complete,
        loading: false,
    }
}

/// What: Get status icon and color for a tab based on its status.
///
/// Inputs:
/// - `status`: Tab status (complete/loading).
/// - `th`: Theme reference.
///
/// Output: Returns tuple of (icon string, color).
///
/// Details: Returns loading icon if loading, checkmark if complete, empty otherwise.
const fn get_status_icon(
    status: &TabStatus,
    th: &crate::theme::Theme,
) -> (&'static str, ratatui::style::Color) {
    if status.loading {
        ("⟳ ", th.sapphire)
    } else if status.complete {
        ("✓ ", th.green)
    } else {
        ("", th.overlay1)
    }
}

/// What: Build completion order vector from tab statuses.
///
/// Inputs:
/// - `statuses`: Array of tab statuses.
///
/// Output: Returns vector of tab indices in completion order.
///
/// Details: Only includes tabs that are complete and not loading.
fn build_completion_order(statuses: &[TabStatus]) -> Vec<usize> {
    statuses
        .iter()
        .enumerate()
        .filter_map(|(i, status)| {
            if status.complete && !status.loading {
                Some(i)
            } else {
                None
            }
        })
        .collect()
}

/// What: Get completion highlight color based on position in completion order.
///
/// Inputs:
/// - `order_idx`: Position in completion order (0 = first, 1 = second, etc.).
/// - `th`: Theme reference.
///
/// Output: Returns color for the highlight.
///
/// Details: Uses different colors for different completion positions.
const fn get_completion_highlight_color(
    order_idx: usize,
    th: &crate::theme::Theme,
) -> ratatui::style::Color {
    match order_idx {
        0 => th.green,    // First completed
        1 => th.sapphire, // Second completed
        2 => th.mauve,    // Third completed
        _ => th.overlay1, // Others
    }
}

/// What: Check if a tab index matches the current active tab.
///
/// Inputs:
/// - `tab_idx`: Index of the tab (0-4).
/// - `current_tab`: Currently active tab enum.
///
/// Output: Returns true if the tab is active.
///
/// Details: Maps tab indices to `PreflightTab` enum variants.
const fn is_tab_active(tab_idx: usize, current_tab: PreflightTab) -> bool {
    matches!(
        (tab_idx, current_tab),
        (0, PreflightTab::Summary)
            | (1, PreflightTab::Deps)
            | (2, PreflightTab::Files)
            | (3, PreflightTab::Services)
            | (4, PreflightTab::Sandbox)
    )
}

/// What: Calculate the color for a tab based on its state.
///
/// Inputs:
/// - `is_active`: Whether the tab is currently active.
/// - `tab_idx`: Index of the tab.
/// - `completion_order`: Vector of completed tab indices in order.
/// - `th`: Theme reference.
///
/// Output: Returns the color for the tab.
///
/// Details: Active tabs use mauve, completed tabs use highlight colors, others use overlay1.
fn calculate_tab_color(
    is_active: bool,
    tab_idx: usize,
    completion_order: &[usize],
    th: &crate::theme::Theme,
) -> ratatui::style::Color {
    if is_active {
        return th.mauve;
    }

    completion_order
        .iter()
        .position(|&x| x == tab_idx)
        .map_or(th.overlay1, |order_idx| {
            get_completion_highlight_color(order_idx, th)
        })
}

/// What: Calculate the width of a tab for rectangle storage.
///
/// Inputs:
/// - `label`: Tab label text.
/// - `status_icon`: Status icon string.
/// - `is_active`: Whether the tab is active.
///
/// Output: Returns the width in characters as u16.
///
/// Details: Active tabs include brackets, adding 2 characters to the width.
fn calculate_tab_width(label: &str, status_icon: &str, is_active: bool) -> u16 {
    let base_width = label.len() + status_icon.len();
    if is_active {
        u16::try_from(base_width + 2).unwrap_or(u16::MAX) // +2 for brackets
    } else {
        u16::try_from(base_width).unwrap_or(u16::MAX)
    }
}

/// What: Create status icon span if icon exists.
///
/// Inputs:
/// - `status_icon`: Status icon string (must be static).
/// - `status_color`: Color for the icon.
///
/// Output: Returns optional span for the status icon.
///
/// Details: Returns None if icon is empty, otherwise returns styled span.
fn create_status_icon_span(
    status_icon: &'static str,
    status_color: ratatui::style::Color,
) -> Option<Span<'static>> {
    if status_icon.is_empty() {
        return None;
    }

    Some(Span::styled(
        status_icon,
        Style::default()
            .fg(status_color)
            .add_modifier(Modifier::BOLD),
    ))
}

/// What: Create tab label span based on active state.
///
/// Inputs:
/// - `label`: Tab label text.
/// - `is_active`: Whether the tab is active.
/// - `is_completed`: Whether the tab is completed.
/// - `tab_color`: Color for the label.
///
/// Output: Returns styled span for the tab label.
///
/// Details: Active tabs have brackets and bold, completed tabs have bold modifier.
fn create_tab_label_span(
    label: &str,
    is_active: bool,
    is_completed: bool,
    tab_color: ratatui::style::Color,
) -> Span<'static> {
    let text = if is_active {
        format!("[{label}]")
    } else {
        label.to_string()
    };

    let modifier = if is_active || is_completed {
        Modifier::BOLD
    } else {
        Modifier::empty()
    };

    Span::styled(text, Style::default().fg(tab_color).add_modifier(modifier))
}

/// What: Render spans for a single tab and store its rectangle.
///
/// Inputs:
/// - `tab_idx`: Index of the tab.
/// - `label`: Tab label text.
/// - `status`: Tab status (complete/loading).
/// - `is_active`: Whether the tab is active.
/// - `completion_order`: Vector of completed tab indices in order.
/// - `tab_x`: Current X position for the tab.
/// - `tab_y`: Y position for the tab.
/// - `th`: Theme reference.
/// - `tab_rects`: Mutable reference to tab rectangles array.
///
/// Output: Returns tuple of (spans for this tab, new `tab_x` position).
///
/// Details: Builds status icon and label spans, stores rectangle for mouse clicks.
#[allow(clippy::too_many_arguments)]
fn render_single_tab(
    tab_idx: usize,
    label: &str,
    status: &TabStatus,
    is_active: bool,
    completion_order: &[usize],
    tab_x: u16,
    tab_y: u16,
    th: &crate::theme::Theme,
    tab_rects: &mut [Option<(u16, u16, u16, u16)>; 5],
) -> (Vec<Span<'static>>, u16) {
    let (status_icon, status_color) = get_status_icon(status, th);
    let tab_color = calculate_tab_color(is_active, tab_idx, completion_order, th);
    let tab_width = calculate_tab_width(label, status_icon, is_active);

    // Store rectangle for this tab
    tab_rects[tab_idx] = Some((tab_x, tab_y, tab_width, 1));
    let new_tab_x = tab_x + tab_width;

    let mut spans = Vec::new();

    // Add status icon if present
    if let Some(icon_span) = create_status_icon_span(status_icon, status_color) {
        spans.push(icon_span);
    }

    // Add tab label
    let is_completed = completion_order.contains(&tab_idx);
    spans.push(create_tab_label_span(
        label,
        is_active,
        is_completed,
        tab_color,
    ));

    (spans, new_tab_x)
}

/// What: Extract package names and AUR items from package list.
///
/// Inputs:
/// - `items`: Package items to extract from.
///
/// Output: Returns tuple of (all item names, AUR item names).
///
/// Details: Separates all packages from AUR-only packages for different completion checks.
fn extract_package_sets(
    items: &[crate::state::PackageItem],
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let item_names: std::collections::HashSet<String> =
        items.iter().map(|i| i.name.clone()).collect();

    let aur_items: std::collections::HashSet<String> = items
        .iter()
        .filter(|p| matches!(p.source, crate::state::Source::Aur))
        .map(|i| i.name.clone())
        .collect();

    (item_names, aur_items)
}

/// What: Build tab labels array from i18n strings.
///
/// Inputs:
/// - `app`: Application state (for i18n).
///
/// Output: Returns array of 5 tab label strings.
///
/// Details: Creates localized tab labels for all preflight tabs.
fn build_tab_labels(app: &AppState) -> [String; 5] {
    [
        i18n::t(app, "app.modals.preflight.tabs.summary"),
        i18n::t(app, "app.modals.preflight.tabs.deps"),
        i18n::t(app, "app.modals.preflight.tabs.files"),
        i18n::t(app, "app.modals.preflight.tabs.services"),
        i18n::t(app, "app.modals.preflight.tabs.sandbox"),
    ]
}

/// What: Calculate completion status for all tabs.
///
/// Inputs:
/// - `app`: Application state.
/// - `item_names`: All package names.
/// - `aur_items`: AUR package names.
/// - `summary`: Summary data.
/// - `file_info`: File info.
/// - `services_loaded`: Services loaded flag.
/// - `sandbox_info`: Sandbox info.
/// - `sandbox_loaded`: Sandbox loaded flag.
///
/// Output: Returns array of tab statuses.
///
/// Details: Centralizes all status calculation logic.
#[allow(clippy::too_many_arguments)]
fn calculate_all_tab_statuses(
    app: &AppState,
    item_names: &std::collections::HashSet<String>,
    aur_items: &std::collections::HashSet<String>,
    summary: Option<&crate::state::modal::PreflightSummaryData>,
    file_info: &[crate::state::modal::PackageFileInfo],
    services_loaded: bool,
    sandbox_info: &[crate::logic::sandbox::SandboxInfo],
    sandbox_loaded: bool,
) -> [TabStatus; 5] {
    [
        calculate_summary_status(summary, app.preflight_summary_resolving),
        calculate_deps_status(app),
        calculate_files_status(app, item_names, file_info),
        calculate_services_status(app, services_loaded),
        calculate_sandbox_status(app, aur_items, sandbox_info, sandbox_loaded),
    ]
}

/// What: Build tab header spans and calculate tab rectangles.
///
/// Inputs:
/// - `tab_labels`: Array of tab label strings.
/// - `statuses`: Array of tab statuses.
/// - `current_tab`: Currently active tab.
/// - `completion_order`: Order of completed tabs.
/// - `content_rect`: Content area rectangle.
/// - `th`: Theme reference.
/// - `tab_rects`: Mutable reference to store tab rectangles.
///
/// Output: Returns vector of spans for the tab header.
///
/// Details: Handles all tab rendering and rectangle calculation.
fn build_tab_header_spans(
    tab_labels: &[String; 5],
    statuses: &[TabStatus; 5],
    current_tab: PreflightTab,
    completion_order: &[usize],
    content_rect: Rect,
    th: &crate::theme::Theme,
    tab_rects: &mut [Option<(u16, u16, u16, u16)>; 5],
) -> Vec<Span<'static>> {
    let tab_y = content_rect.y + 2; // +1 for top border + 1 for chips line
    let mut tab_x = content_rect.x + 1; // +1 for left border
    let mut tab_spans = Vec::new();

    for (i, lbl) in tab_labels.iter().enumerate() {
        if i > 0 {
            tab_spans.push(Span::raw("  "));
            tab_x += 2; // Account for spacing
        }

        let is_active = is_tab_active(i, current_tab);
        let status = &statuses[i];
        let (spans, new_tab_x) = render_single_tab(
            i,
            lbl,
            status,
            is_active,
            completion_order,
            tab_x,
            tab_y,
            th,
            tab_rects,
        );

        tab_spans.extend(spans);
        tab_x = new_tab_x;
    }

    tab_spans
}

/// What: Calculate and store content area rectangle.
///
/// Inputs:
/// - `app`: Application state to store rectangle in.
/// - `content_rect`: Original content rectangle.
///
/// Output: None (stores in app state).
///
/// Details: Calculates content area after header (3 lines: chips + tabs + empty).
#[allow(clippy::missing_const_for_fn)]
fn store_content_rect(app: &mut AppState, content_rect: Rect) {
    app.preflight_content_rect = Some((
        content_rect.x + 1,                    // +1 for left border
        content_rect.y + 4,                    // +1 for top border + 3 for header lines
        content_rect.width.saturating_sub(2),  // -2 for borders
        content_rect.height.saturating_sub(4), // -1 for top border - 3 for header lines
    ));
}

/// What: Context data for rendering tab header.
///
/// Inputs: None (struct definition).
///
/// Output: None (struct definition).
///
/// Details: Groups all data needed for tab header rendering to reduce parameter count.
pub struct TabHeaderContext<'a> {
    /// Application state.
    pub app: &'a mut AppState,
    /// Content rectangle for rendering.
    pub content_rect: Rect,
    /// Currently active preflight tab.
    pub current_tab: PreflightTab,
    /// Header chip metrics.
    pub header_chips: &'a PreflightHeaderChips,
    /// Preflight action (install, remove, downgrade).
    pub action: crate::state::PreflightAction,
    /// Package items being analyzed.
    pub items: &'a [crate::state::PackageItem],
    /// Preflight summary data, if available.
    pub summary: Option<&'a crate::state::modal::PreflightSummaryData>,
    /// File information.
    pub file_info: &'a [crate::state::modal::PackageFileInfo],
    /// Whether service information has been loaded.
    pub services_loaded: bool,
    /// Sandbox analysis information.
    pub sandbox_info: &'a [crate::logic::sandbox::SandboxInfo],
    /// Whether sandbox information has been loaded.
    pub sandbox_loaded: bool,
}

/// What: Render tab header with progress indicators and calculate tab rectangles.
///
/// Inputs:
/// - `ctx`: Context containing all data needed for rendering.
///
/// Output:
/// - Returns a tuple of `(Line, Line)` containing the header chips and tab header lines.
///
/// Details:
/// - Calculates completion status for each tab and displays progress indicators.
/// - Checks if data is complete for ALL packages, not just if any data exists.
/// - Stores tab rectangles in `app.preflight_tab_rects` for mouse click detection.
/// - Stores content area rectangle in `app.preflight_content_rect`.
pub fn render_tab_header(ctx: &mut TabHeaderContext<'_>) -> (Line<'static>, Line<'static>) {
    let th = theme();

    // Extract data preparation
    let (item_names, aur_items) = extract_package_sets(ctx.items);

    // Build tab labels
    let tab_labels = build_tab_labels(ctx.app);

    // Extract status calculation
    let statuses = calculate_all_tab_statuses(
        ctx.app,
        &item_names,
        &aur_items,
        ctx.summary,
        ctx.file_info,
        ctx.services_loaded,
        ctx.sandbox_info,
        ctx.sandbox_loaded,
    );

    // Track completion order (for highlighting)
    let completion_order = build_completion_order(&statuses);

    // Initialize tab rectangles
    ctx.app.preflight_tab_rects = [None; 5];

    // Extract tab rendering loop
    let tab_spans = build_tab_header_spans(
        &tab_labels,
        &statuses,
        ctx.current_tab,
        &completion_order,
        ctx.content_rect,
        &th,
        &mut ctx.app.preflight_tab_rects,
    );

    // Extract rectangle storage
    store_content_rect(ctx.app, ctx.content_rect);

    let header_chips_line = render_header_chips(ctx.app, ctx.header_chips, ctx.action);
    let tab_header_line = Line::from(tab_spans);

    (header_chips_line, tab_header_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What: The Deps tab is complete once no resolution is requested or running.
    ///
    /// Inputs:
    /// - Default app state; then each loading signal set on its own.
    ///
    /// Output:
    /// - Complete and not loading with no signal; loading and not complete with any signal.
    ///
    /// Details:
    /// - Regression: the tab was marked incomplete when some packages had no dependency rows,
    ///   which is a valid finished answer for a package without dependencies.
    #[test]
    fn deps_status_follows_loading_signals_only() {
        let app = AppState::default();
        let status = calculate_deps_status(&app);
        assert!(status.complete && !status.loading);

        for signal in 0..3 {
            let mut app = AppState::default();
            match signal {
                0 => app.preflight_deps_resolving = true,
                1 => app.deps_resolving = true,
                _ => {
                    app.preflight_deps_items =
                        Some((Vec::new(), crate::state::modal::PreflightAction::Install));
                }
            }
            let status = calculate_deps_status(&app);
            assert!(
                status.loading && !status.complete,
                "signal {signal} should mark the tab as loading"
            );
        }
    }
}
