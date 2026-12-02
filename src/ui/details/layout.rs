use ratatui::prelude::Rect;

use crate::state::{AppState, Focus};
use crate::theme::KeyChord;

/// What: Calculate the number of rows required for the footer/keybinds section.
///
/// Inputs:
/// - `app`: Application state with keymap, focus, and footer visibility flags
/// - `bottom_container`: Rect available for the details pane and footer
///
/// Output:
/// - Row count (including padding) reserved for footer content when rendered.
///
/// Details:
/// - With the footer shown, counts the word-wrapped rows of the exact lines the footer
///   renders at the width of `bottom_container` (at least the 3-line baseline).
pub fn calculate_footer_height(app: &AppState, bottom_container: Rect) -> u16 {
    // Reserve footer height: two GLOBALS lines, the focused pane, and optional Normal Mode help.
    let baseline_lines: u16 = 3;
    let footer_w = usize::from(bottom_container.width.saturating_sub(2).max(1));

    if app.show_keybinds_footer {
        // Count the rows the wrapped footer really needs; a fixed baseline cut off the
        // focused pane's line when the GLOBALS lines wrapped (A.23).
        let rows: usize = super::footer::footer_lines(app, &crate::theme::theme())
            .iter()
            .map(|line| crate::ui::pi_scan::wrapped_line_count(line, footer_w))
            .sum();
        return u16::try_from(rows)
            .unwrap_or(u16::MAX)
            .max(baseline_lines)
            .saturating_add(2);
    }
    normal_mode_rows(app, bottom_container).saturating_add(2)
}

/// What: Rows taken by the Search Normal Mode help line while the keybind footer is hidden.
///
/// Inputs:
/// - `app`: Application state with keymap, focus, and mode flags
/// - `bottom_container`: Rect available for the details pane and footer
///
/// Output:
/// - Row count for the help line, or `0` outside Search Normal Mode.
///
/// Details:
/// - Keeps the previous reservation for the hidden-footer case unchanged.
fn normal_mode_rows(app: &AppState, bottom_container: Rect) -> u16 {
    if !(matches!(app.focus, Focus::Search) && app.search_normal_mode) {
        return 0;
    }
    let km = &app.keymap;
    let toggle_label = km
        .search_normal_toggle
        .first()
        .map_or_else(|| "Esc".to_string(), KeyChord::label);
    let insert_label = km
        .search_normal_insert
        .first()
        .map_or_else(|| "i".to_string(), KeyChord::label);
    let clear_label = km
        .search_normal_clear
        .first()
        .map_or_else(|| "Shift+Del".to_string(), KeyChord::label);
    let line = format!(
        "Normal Mode (Focused Search Window):  [{toggle_label}/{insert_label}] Insert Mode, [j / k] move, [Ctrl+d / Ctrl+u] page, [{clear_label}] Clear input"
    );
    let width = bottom_container.width.saturating_sub(2).max(1);
    u16::try_from(line.len())
        .unwrap_or(u16::MAX)
        .div_ceil(width)
        .max(1)
}

/// What: Compute layout rectangles for package details, PKGBUILD, comments, and optional footer.
///
/// Inputs:
/// - `app`: Application state controlling PKGBUILD and comments visibility and footer toggle
/// - `bottom_container`: Rect covering the full details section (including footer space)
/// - `footer_height`: Height previously reserved for the footer
///
/// Output:
/// - Tuple of `(content_container, details_area, pkgb_area_opt, comments_area_opt, show_keybinds)` describing splits.
///
/// Details:
/// - Reserves footer space only when toggled on and space allows
/// - When only PKGBUILD visible: Package info 50%, PKGBUILD 50%
/// - When only comments visible: Package info 50%, Comments 50%
/// - When both visible: Package info 50%, remaining 50% split vertically between PKGBUILD and Comments (25% each)
pub fn calculate_layout_areas(
    app: &AppState,
    bottom_container: Rect,
    footer_height: u16,
) -> (Rect, Rect, Option<Rect>, Option<Rect>, bool) {
    use ratatui::layout::{Constraint, Direction, Layout};

    // Minimum height for Package Info content (including borders: 2 lines)
    const MIN_PACKAGE_INFO_H: u16 = 3; // 1 visible line + 2 borders

    // Keybinds vanish first: only show if there's enough space for Package Info + Keybinds
    // Package Info needs at least MIN_PACKAGE_INFO_H, so keybinds only show if:
    // bottom_container.height >= MIN_PACKAGE_INFO_H + footer_height
    let show_keybinds =
        app.show_keybinds_footer && bottom_container.height >= MIN_PACKAGE_INFO_H + footer_height;

    let help_h: u16 = if show_keybinds { footer_height } else { 0 };
    let content_container = Rect {
        x: bottom_container.x,
        y: bottom_container.y,
        width: bottom_container.width,
        height: bottom_container.height.saturating_sub(help_h),
    };

    let (details_area, pkgb_area_opt, comments_area_opt) =
        match (app.pkgb_visible, app.comments_visible) {
            (true, true) => {
                // Both visible: Package info 50%, PKGBUILD 25%, Comments 25%
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Percentage(50),
                        Constraint::Percentage(25),
                        Constraint::Percentage(25),
                    ])
                    .split(content_container);
                (split[0], Some(split[1]), Some(split[2]))
            }
            (true, false) => {
                // Only PKGBUILD visible: Package info 50%, PKGBUILD 50%
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .split(content_container);
                (split[0], Some(split[1]), None)
            }
            (false, true) => {
                // Only comments visible: Package info 50%, Comments 50%
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .split(content_container);
                (split[0], None, Some(split[1]))
            }
            (false, false) => {
                // Neither visible: Package info takes full width
                (content_container, None, None)
            }
        };

    (
        content_container,
        details_area,
        pkgb_area_opt,
        comments_area_opt,
        show_keybinds,
    )
}
