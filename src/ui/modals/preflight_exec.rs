use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::state::modal::PreflightHeaderChips;
use crate::state::{PackageItem, PreflightAction, PreflightTab};
use crate::theme::theme;
use crate::ui::helpers::{format_bytes, format_signed_bytes};
use crate::ui::modals::preflight_accent::preflight_modal_border_color;
use crate::ui::pi_scan::wrapped_line_count;

/// What: Calculate modal layout dimensions and split into sidebar and log columns.
///
/// Inputs:
/// - `area`: Full screen area used to center the modal
/// - `f`: Frame to render into (for clearing the modal area)
///
/// Output:
/// - Returns tuple of (`modal_rect`, `inner_rect`, `column_rects`) where `column_rects[0]` is sidebar and `column_rects[1]` is log panel.
///
/// Details:
/// - Centers modal with max width of 110, calculates inner area with 1px border, and splits into 30%/70% columns.
#[allow(clippy::many_single_char_names)]
fn calculate_modal_layout(area: Rect, f: &mut Frame) -> (Rect, Rect, Vec<Rect>) {
    let w = area.width.saturating_sub(4).min(110);
    let h = area.height.saturating_sub(4).min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);

    let inner = Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    };
    let cols = ratatui::layout::Layout::default()
        .direction(ratatui::layout::Direction::Horizontal)
        .constraints([
            ratatui::layout::Constraint::Percentage(30),
            ratatui::layout::Constraint::Percentage(70),
        ])
        .split(inner);

    (rect, inner, cols.to_vec())
}

/// What: Render tab header line showing available tabs with current tab highlighted.
///
/// Inputs:
/// - `tab`: Currently focused sidebar tab
///
/// Output:
/// - Returns a styled `Line` containing tab labels with the active tab in brackets.
///
/// Details:
/// - Displays all tabs (Summary, Deps, Files, Services, Sandbox) with the active tab wrapped in brackets.
fn render_tab_header(tab: PreflightTab) -> Line<'static> {
    let th = theme();
    let tab_labels = ["Summary", "Deps", "Files", "Services", "Sandbox"];
    let mut header = String::new();

    for (i, lbl) in tab_labels.iter().enumerate() {
        let is_active = matches!(
            (i, tab),
            (0, PreflightTab::Summary)
                | (1, PreflightTab::Deps)
                | (2, PreflightTab::Files)
                | (3, PreflightTab::Services)
                | (4, PreflightTab::Sandbox)
        );
        if i > 0 {
            header.push_str("  ");
        }
        if is_active {
            header.push('[');
            header.push_str(lbl);
            header.push(']');
        } else {
            header.push_str(lbl);
        }
    }

    Line::from(Span::styled(
        header,
        Style::default()
            .fg(th.overlay1)
            .add_modifier(Modifier::BOLD),
    ))
}

/// What: Format log panel footer with current state indicators.
///
/// Inputs:
/// - `verbose`: Whether verbose logging is enabled
/// - `abortable`: Whether abort is currently available
///
/// Output:
/// - Returns a formatted string describing current controls and their states.
///
/// Details:
/// - Shows verbose toggle state and abort availability status.
#[allow(dead_code)] // Temporarily unused while debugging scroll
fn format_log_footer(verbose: bool, abortable: bool) -> String {
    format!(
        "l: verbose={}  •  x: abort{}  •  q/Esc/Enter: close",
        if verbose { "ON" } else { "OFF" },
        if abortable { " (available)" } else { "" }
    )
}

/// What: Render sidebar widget showing plan summary with header chips, tab header, and package list.
///
/// Inputs:
/// - `items`: Packages involved in the action
/// - `action`: Install, remove or downgrade; removals get no download chip
/// - `tab`: Currently focused sidebar tab
/// - `header_chips`: Header chip metrics to display
/// - `border_color`: Color for sidebar border
/// - `bg_color`: Background color for sidebar
///
/// Output:
/// - Returns a `Paragraph` widget ready to render.
///
/// Details:
/// - Displays header chips, tab navigation, and up to 10 package names in a bordered block.
fn render_sidebar(
    items: &[PackageItem],
    action: PreflightAction,
    tab: PreflightTab,
    header_chips: &PreflightHeaderChips,
    border_color: ratatui::style::Color,
    bg_color: ratatui::style::Color,
) -> Paragraph<'static> {
    let th = theme();
    let mut s_lines = vec![
        render_header_chips(header_chips, action),
        Line::from(""),
        Line::from(Span::styled(
            "─────────────────────────",
            Style::default().fg(th.overlay1),
        )),
        Line::from(""),
        render_tab_header(tab),
        Line::from(""),
    ];

    // Package list with better formatting
    if items.is_empty() {
        s_lines.push(Line::from(Span::styled(
            "No packages",
            Style::default().fg(th.subtext1),
        )));
    } else {
        s_lines.push(Line::from(Span::styled(
            "Packages:",
            Style::default()
                .fg(th.subtext1)
                .add_modifier(Modifier::BOLD),
        )));
        for p in items.iter().take(10) {
            let p_name = &p.name;
            s_lines.push(Line::from(Span::styled(
                format!("  • {p_name}"),
                Style::default().fg(th.text),
            )));
        }
        if items.len() > 10 {
            let remaining = items.len() - 10;
            s_lines.push(Line::from(Span::styled(
                format!("  ... and {remaining} more"),
                Style::default().fg(th.subtext1),
            )));
        }
    }

    Paragraph::new(s_lines)
        .style(Style::default().fg(th.text).bg(bg_color))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    " Plan ",
                    Style::default()
                        .fg(border_color)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border_color))
                .style(Style::default().bg(bg_color)),
        )
}

/// What: Render log panel widget showing execution logs with footer.
///
/// Inputs:
/// - `log_lines`: Buffered log output
/// - `verbose`: Whether verbose logging is enabled
/// - `footer`: Status line shown under the log once output exists (running hint or close hint)
/// - `title`: Title for the log panel block
/// - `border_color`: Color for log panel border
/// - `log_area_height`: Height of the log area in characters (full area including borders)
/// - `log_area_width`: Width of the log area in characters (full area including borders)
///
/// Output:
/// - Returns a `Paragraph` widget ready to render.
///
/// Details:
/// - Shows placeholder message if no logs, otherwise displays all log lines with auto-scroll to bottom.
/// - Calculates scroll offset to always show the most recent output at the bottom.
/// - Long lines wrap; visible lines are chosen by their wrapped height, newest last.
fn render_log_panel(
    log_lines: &[String],
    verbose: bool,
    footer: String,
    title: String,
    border_color: ratatui::style::Color,
    log_area_height: u16,
    log_area_width: u16,
) -> Paragraph<'static> {
    let th = theme();

    // Create block to get inner area (like archinstall-rs does)
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(th.base));

    if log_lines.is_empty() {
        return Paragraph::new(Line::from(Span::styled(
            format!("Waiting for output... [v={verbose}]"),
            Style::default().fg(th.subtext1),
        )))
        .style(Style::default().fg(th.text).bg(th.base))
        .block(block);
    }

    // Borders take one row/column on each side.
    let inner_height = usize::from(log_area_height.saturating_sub(2));
    let inner_width = usize::from(log_area_width.saturating_sub(2)).max(1);
    let footer_line = Line::from(Span::styled(footer, Style::default().fg(th.subtext0)));
    let mut rows_left = inner_height.saturating_sub(wrapped_line_count(&footer_line, inner_width));

    // Walk back from the newest line until the wrapped rows fill the panel, so the latest
    // output stays visible when long lines wrap (A.21).
    let mut visible_lines: Vec<Line> = Vec::new();
    for text in log_lines.iter().rev() {
        let line = Line::from(Span::styled(text.clone(), Style::default().fg(th.text)));
        let rows = wrapped_line_count(&line, inner_width);
        if rows > rows_left && !visible_lines.is_empty() {
            break;
        }
        rows_left = rows_left.saturating_sub(rows);
        visible_lines.push(line);
    }
    visible_lines.reverse();
    visible_lines.push(footer_line);

    // The newest line is always kept, even when it alone is taller than the panel; scroll to
    // the bottom so its end and the footer hint stay visible.
    let total_rows: usize = visible_lines
        .iter()
        .map(|line| wrapped_line_count(line, inner_width))
        .sum();
    let overflow = u16::try_from(total_rows.saturating_sub(inner_height)).unwrap_or(u16::MAX);

    Paragraph::new(visible_lines)
        .style(Style::default().fg(th.text).bg(th.base))
        .wrap(Wrap { trim: false })
        .scroll((overflow, 0))
        .block(block)
}

/// What: Footer hint for the progress window's log panel.
///
/// Inputs:
/// - `app`: Application state (executor status, keymap, translations).
///
/// Output:
/// - The running hint while the operation is in progress, else the close hint.
///
/// Details:
/// - The running hint names the first `keybind_show_operation` chord that shows the window
///   again after Esc hides it (B.4); with the key unbound it keeps the plain running text.
fn footer_text(app: &crate::state::AppState) -> String {
    if !app.operation_in_progress() {
        return crate::i18n::t(app, "app.modals.preflight_exec.footer_done");
    }
    app.keymap.show_operation.first().map_or_else(
        || crate::i18n::t(app, "app.modals.preflight_exec.footer_running"),
        |chord| {
            crate::i18n::t_fmt1(
                app,
                "app.modals.preflight_exec.footer_running_with_key",
                chord.label(),
            )
        },
    )
}

/// What: Render header chips as a compact horizontal line of metrics.
///
/// Inputs:
/// - `chips`: Header chip data containing counts and sizes.
///
/// Output:
/// - Returns a `Line` containing styled chip spans separated by spaces.
fn render_header_chips(chips: &PreflightHeaderChips, action: PreflightAction) -> Line<'static> {
    let th = theme();
    let mut spans = Vec::new();

    // Package count chip
    let package_count = chips.package_count;
    let aur_count = chips.aur_count;
    let pkg_text = if aur_count > 0 {
        format!("{package_count} ({aur_count} AUR)")
    } else {
        format!("{package_count}")
    };
    spans.push(Span::styled(
        format!("Packages: {pkg_text}"),
        Style::default()
            .fg(th.sapphire)
            .add_modifier(Modifier::BOLD),
    ));

    // A removal downloads nothing (A.22).
    if !matches!(action, PreflightAction::Remove) {
        spans.push(Span::styled("  •  ", Style::default().fg(th.overlay1)));
        spans.push(Span::styled(
            format!("DL: {}", format_bytes(chips.download_bytes)),
            Style::default().fg(th.sapphire),
        ));
    }

    // Install delta chip (always shown)
    spans.push(Span::styled("  •  ", Style::default().fg(th.overlay1)));
    let delta_color = match chips.install_delta_bytes.cmp(&0) {
        std::cmp::Ordering::Greater => th.green,
        std::cmp::Ordering::Less => th.red,
        std::cmp::Ordering::Equal => th.overlay1, // Neutral color for zero
    };
    spans.push(Span::styled(
        format!("Size: {}", format_signed_bytes(chips.install_delta_bytes)),
        Style::default().fg(delta_color),
    ));

    // Risk score chip (always shown)
    spans.push(Span::styled("  •  ", Style::default().fg(th.overlay1)));
    let risk_label = match chips.risk_level {
        crate::state::modal::RiskLevel::Low => "Low",
        crate::state::modal::RiskLevel::Medium => "Medium",
        crate::state::modal::RiskLevel::High => "High",
    };
    let risk_color = match chips.risk_level {
        crate::state::modal::RiskLevel::Low => th.green,
        crate::state::modal::RiskLevel::Medium => th.yellow,
        crate::state::modal::RiskLevel::High => th.red,
    };
    spans.push(Span::styled(
        format!("Risk: {} ({})", risk_label, chips.risk_score),
        Style::default().fg(risk_color).add_modifier(Modifier::BOLD),
    ));

    Line::from(spans)
}

#[allow(clippy::too_many_arguments)]
/// What: Render the preflight execution modal showing plan summary and live logs.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: Mutable application state
/// - `area`: Full screen area used to center the modal
/// - `items`: Packages involved in the action
/// - `action`: Install or remove action being executed
/// - `tab`: Currently focused sidebar tab
/// - `verbose`: Whether verbose logging is enabled
/// - `log_lines`: Buffered log output
/// - `header_chips`: Header chip metrics to display in sidebar
///
/// Output:
/// - Draws sidebar summary plus log panel, reflecting controls for verbosity and aborting.
///
/// Details:
/// - Splits the modal into sidebar/log columns, caps displayed log lines to viewport, and appends
///   footer instructions with dynamic state indicators.
pub fn render_preflight_exec(
    f: &mut Frame,
    app: &crate::state::AppState,
    area: Rect,
    items: &[PackageItem],
    action: PreflightAction,
    tab: PreflightTab,
    verbose: bool,
    log_lines: &[String],
    header_chips: &PreflightHeaderChips,
) {
    let th = theme();
    let (_rect, _inner, cols) = calculate_modal_layout(area, f);

    let border_color = preflight_modal_border_color(action, &th);
    let bg_color = th.crust;
    let title = match action {
        PreflightAction::Install => crate::i18n::t(app, "app.modals.preflight_exec.title_install"),
        PreflightAction::Remove => crate::i18n::t(app, "app.modals.preflight_exec.title_remove"),
        PreflightAction::Downgrade => {
            crate::i18n::t(app, "app.modals.preflight_exec.title_downgrade")
        }
        PreflightAction::RestartServices => {
            crate::i18n::t(app, "app.modals.preflight_exec.title_restart_services")
        }
    };

    let sidebar = render_sidebar(items, action, tab, header_chips, border_color, bg_color);
    f.render_widget(sidebar, cols[0]);

    let log_panel = render_log_panel(
        log_lines,
        verbose,
        footer_text(app),
        title,
        border_color,
        cols[1].height,
        cols[1].width,
    );
    f.render_widget(log_panel, cols[1]);
}

#[cfg(test)]
mod tests {
    use super::render_preflight_exec;
    use crate::state::modal::PreflightHeaderChips;
    use crate::state::{AppState, PreflightAction, PreflightTab};
    use ratatui::{Terminal, backend::TestBackend};

    /// What: Build an app with the English translations loaded.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Default `AppState` with en-US strings.
    ///
    /// Details:
    /// - Lets assertions match the user-visible footer text.
    fn english_app() -> AppState {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app
    }

    /// What: Render the progress modal with one log line and return the screen text.
    ///
    /// Inputs:
    /// - `app`: Application state controlling the executor status.
    ///
    /// Output:
    /// - The rendered buffer as one string.
    ///
    /// Details:
    /// - Uses `abortable: false`, as most callers open the modal.
    fn render_screen(app: &AppState) -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                render_preflight_exec(
                    f,
                    app,
                    area,
                    &[],
                    PreflightAction::Install,
                    PreflightTab::Summary,
                    false,
                    &[":: Resolving dependencies...".to_string()],
                    &PreflightHeaderChips::default(),
                );
            })
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    }

    #[test]
    /// What: The close hint appears only after the operation ends.
    ///
    /// Inputs:
    /// - Executor running, then finished, with output already in the log.
    ///
    /// Output:
    /// - Running: the running hint and no close hint. Finished: the close hint.
    ///
    /// Details:
    /// - Regression test for A.17: "[Press q/Esc/Enter to close]" used to show
    ///   while pacman was still resolving dependencies.
    fn close_hint_only_after_operation_finishes() {
        let mut app = english_app();
        app.executor_running = true;
        let running = render_screen(&app);
        assert!(!running.contains("Press q/Esc/Enter to close"), "{running}");
        assert!(running.contains("Esc hides this window"), "{running}");

        app.executor_running = false;
        let done = render_screen(&app);
        assert!(done.contains("Press q/Esc/Enter to close"), "{done}");
    }

    #[test]
    /// What: The running footer names the key that shows the hidden window again.
    ///
    /// Inputs:
    /// - Executor running; default keymap (Ctrl+O), then `keybind_show_operation` unbound.
    ///
    /// Output:
    /// - Bound: "Running… Esc hides this window (Ctrl+O shows it again); the operation keeps
    ///   going." Unbound: the plain running text without a key.
    ///
    /// Details:
    /// - B.4 follow-up: the footer said Esc hides the window but not how to get it back.
    /// - Checks the footer text itself: the log panel is narrower than the text, so on screen
    ///   it wraps over two rows (covered by `close_hint_only_after_operation_finishes`).
    fn running_footer_names_show_operation_key() {
        let mut app = english_app();
        app.keymap = crate::theme::KeyMap::default();
        app.executor_running = true;
        assert_eq!(
            super::footer_text(&app),
            "Running… Esc hides this window (Ctrl+O shows it again); the operation keeps going."
        );

        app.keymap.show_operation.clear();
        assert_eq!(
            super::footer_text(&app),
            "Running… Esc hides this window; the operation keeps going."
        );
    }

    #[test]
    /// What: A long log line wraps instead of being cut at the panel edge.
    ///
    /// Inputs:
    /// - A conflict message longer than the log panel is wide, ending in "are in conflict".
    ///
    /// Output:
    /// - The end of the message is on screen.
    ///
    /// Details:
    /// - Regression test for A.21: the message was truncated, hiding the important part.
    fn long_log_line_wraps() {
        let app = english_app();
        let long = format!(
            ":: {} and pipewire-pulse-1.4.9-1 are in conflict",
            "pulseaudio-17.0-3".repeat(6)
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                render_preflight_exec(
                    f,
                    &app,
                    area,
                    &[],
                    PreflightAction::Install,
                    PreflightTab::Summary,
                    false,
                    std::slice::from_ref(&long),
                    &PreflightHeaderChips::default(),
                );
            })
            .expect("draw");
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(screen.contains("are in conflict"), "{screen}");
    }

    #[test]
    /// What: A log line taller than the panel still shows its end and the footer hint.
    ///
    /// Inputs:
    /// - One log line of about 4,000 characters at 100x30.
    ///
    /// Output:
    /// - The line's last word and the close hint are on screen.
    ///
    /// Details:
    /// - Regression test for the Sol review of A.21: the paragraph was not scrolled, so the
    ///   end of an oversized line and the footer fell below the panel.
    fn oversized_log_line_keeps_end_and_footer() {
        let app = english_app();
        let long = format!("{} END-MARKER", "pkgname-1.0-1 ".repeat(290));
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                render_preflight_exec(
                    f,
                    &app,
                    area,
                    &[],
                    PreflightAction::Install,
                    PreflightTab::Summary,
                    false,
                    std::slice::from_ref(&long),
                    &PreflightHeaderChips::default(),
                );
            })
            .expect("draw");
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        let hint = crate::i18n::t(&app, "app.modals.preflight_exec.footer_done");
        assert!(screen.contains("END-MARKER"), "{screen}");
        assert!(screen.contains(hint.trim()), "{screen}");
    }
}
