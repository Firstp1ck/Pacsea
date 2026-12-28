use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::i18n;
use crate::state::{AppState, PackageItem};
use crate::theme::theme;

/// What: Render the confirmation modal listing packages slated for installation.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: `AppState` for translations
/// - `area`: Full screen area used to center the modal
/// - `items`: Packages selected for installation
///
/// Output:
/// - Draws the install confirmation dialog and informs users about scan shortcuts.
///
/// Details:
/// - Highlights the heading, truncates the list to fit the modal, and shows instructions for
///   confirming, cancelling, or initiating security scans.
#[allow(clippy::many_single_char_names)]
pub fn render_confirm_install(f: &mut Frame, app: &AppState, area: Rect, items: &[PackageItem]) {
    let th = theme();
    let w = area.width.saturating_sub(6).min(90);
    let h = area.height.saturating_sub(6).min(20);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = ratatui::prelude::Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_install.heading"),
        Style::default().fg(th.mauve).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    if items.is_empty() {
        lines.push(Line::from(Span::styled(
            i18n::t(app, "app.modals.confirm_install.none"),
            Style::default().fg(th.subtext1),
        )));
    } else {
        for p in items.iter().take((h as usize).saturating_sub(6)) {
            let p_name = &p.name;
            lines.push(Line::from(Span::styled(
                format!("- {p_name}"),
                Style::default().fg(th.text),
            )));
        }
        if items.len() + 6 > h as usize {
            lines.push(Line::from(Span::styled(
                i18n::t(app, "app.modals.confirm_install.list_ellipsis"),
                Style::default().fg(th.subtext1),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_install.confirm_hint"),
        Style::default().fg(th.subtext1),
    )));
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_install.scan_hint"),
        Style::default().fg(th.overlay1),
    )));
    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    i18n::t(app, "app.modals.confirm_install.title"),
                    Style::default().fg(th.mauve).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(th.mauve))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

/// What: Render the confirmation modal enumerating packages selected for removal.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: `AppState` for translations
/// - `area`: Full screen area used to center the modal
/// - `items`: Packages scheduled for removal
///
/// Output:
/// - Draws the removal confirmation dialog, including warnings for core packages.
///
/// Details:
/// - Emphasizes critical warnings when core packages are present, truncates long lists, and
///   instructs on confirm/cancel actions while matching the theme.
#[allow(clippy::many_single_char_names)]
pub fn render_confirm_remove(f: &mut Frame, app: &AppState, area: Rect, items: &[PackageItem]) {
    let th = theme();
    let w = area.width.saturating_sub(6).min(90);
    let h = area.height.saturating_sub(6).min(20);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = ratatui::prelude::Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_remove.heading"),
        Style::default().fg(th.red).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    // Warn explicitly if any core packages are present
    let has_core = items.iter().any(|p| match &p.source {
        crate::state::Source::Official { repo, .. } => repo.eq_ignore_ascii_case("core"),
        crate::state::Source::Aur => false,
    });
    if has_core {
        lines.push(Line::from(Span::styled(
            i18n::t(app, "app.modals.confirm_remove.warning_core"),
            Style::default().fg(th.red).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
    }
    if items.is_empty() {
        lines.push(Line::from(Span::styled(
            i18n::t(app, "app.modals.confirm_remove.none"),
            Style::default().fg(th.subtext1),
        )));
    } else {
        for p in items.iter().take((h as usize).saturating_sub(6)) {
            let p_name = &p.name;
            lines.push(Line::from(Span::styled(
                format!("- {p_name}"),
                Style::default().fg(th.text),
            )));
        }
        if items.len() + 6 > h as usize {
            lines.push(Line::from(Span::styled(
                i18n::t(app, "app.modals.confirm_install.list_ellipsis"),
                Style::default().fg(th.subtext1),
            )));
        }
    }
    lines.push(Line::from(""));
    // Add warning about removal and no backup
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_remove.warning_removal"),
        Style::default().fg(th.red).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_remove.confirm_hint"),
        Style::default().fg(th.subtext1),
    )));
    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    i18n::t(app, "app.modals.confirm_remove.title"),
                    Style::default().fg(th.red).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(th.red))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

/// What: Render the confirmation modal for batch updates that may cause dependency conflicts.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: `AppState` for translations
/// - `area`: Full screen area used to center the modal
/// - `items`: Packages to update
///
/// Output:
/// - Draws the batch update warning dialog.
///
/// Details:
/// - Shows warning message about potential dependency conflicts and instructions for confirm/cancel.
#[allow(clippy::many_single_char_names)]
pub fn render_confirm_batch_update(
    f: &mut Frame,
    _app: &AppState,
    area: Rect,
    items: &[PackageItem],
) {
    let th = theme();
    let w = area.width.saturating_sub(6).min(90);
    let h = area.height.saturating_sub(6).min(20);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = ratatui::prelude::Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let mut lines = vec![
        Line::from(Span::styled(
            "Warning: Single package updates may break package, due to dependency conflicts.",
            Style::default().fg(th.red).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Do you want to continue?",
            Style::default().fg(th.text),
        )),
        Line::from(""),
    ];
    if !items.is_empty() {
        lines.push(Line::from(Span::styled(
            "Packages to update:",
            Style::default().fg(th.subtext1),
        )));
        for p in items.iter().take((h as usize).saturating_sub(8)) {
            let p_name = &p.name;
            lines.push(Line::from(Span::styled(
                format!("  - {p_name}"),
                Style::default().fg(th.text),
            )));
        }
        if items.len() + 8 > h as usize {
            lines.push(Line::from(Span::styled(
                "...",
                Style::default().fg(th.subtext1),
            )));
        }
        lines.push(Line::from(""));
    }
    lines.push(Line::from(Span::styled(
        "Press Enter to continue, Esc/q to cancel",
        Style::default().fg(th.subtext1),
    )));
    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    "Confirm Batch Update",
                    Style::default().fg(th.red).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(th.red))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

/// What: Render the confirmation modal for continuing AUR update after pacman failed.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: Application state
/// - `area`: Full screen area used to center the modal
/// - `message`: Message explaining the situation
///
/// Output:
/// - Draws the confirmation dialog asking if user wants to continue with AUR update
///
/// Details:
/// - Shows a warning message about pacman failure
/// - Prompts user to continue with AUR update or cancel
/// - Uses similar styling to other confirmation modals
#[allow(clippy::many_single_char_names)]
pub fn render_confirm_aur_update(f: &mut Frame, app: &AppState, area: Rect, message: &str) {
    let th = theme();
    let w = area.width.saturating_sub(6).min(90);
    let h = area.height.saturating_sub(6).min(20);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect {
        x,
        y,
        width: w,
        height: h,
    };

    f.render_widget(Clear, rect);

    let lines: Vec<Line> = message
        .lines()
        .map(|l| Line::from(Span::styled(l, Style::default().fg(th.text))))
        .collect();

    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .title(Span::styled(
                i18n::t(app, "app.modals.confirm_aur_update.title"),
                Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(Style::default().fg(th.yellow))
            .style(Style::default().bg(th.mantle)),
    );

    f.render_widget(paragraph, rect);
}

/// What: Placement and scroll state of the `-Sy` retry dialog for one frame.
///
/// Details:
/// - Computed by [`sync_retry_layout`] from the wrapped text, so rendering and scroll clamping
///   agree on the same row counts.
struct SyncRetryLayout {
    /// Dialog rectangle including borders.
    rect: Rect,
    /// Rows reserved at the bottom of the inner area for the hint and keys.
    footer_rows: u16,
    /// Explanation offset clamped to the last full page.
    scroll: u16,
    /// Whether the explanation overflows and the scroll hint fits above the keys.
    show_hint: bool,
}

/// What: Size the `-Sy` retry dialog from its wrapped content.
///
/// Inputs:
/// - `area`: Full screen area.
/// - `body`: Explanation lines.
/// - `keys`: Key choices line.
/// - `hint`: Scroll hint line, used only when the explanation overflows.
/// - `scroll`: Requested explanation offset in wrapped rows.
///
/// Output:
/// - [`SyncRetryLayout`] with the centered rectangle, footer height and clamped scroll.
///
/// Details:
/// - The dialog grows to fit the whole text, up to the screen height minus one row above and
///   below; beyond that the explanation scrolls and the footer gains the scroll hint.
fn sync_retry_layout(
    area: Rect,
    body: &[Line<'static>],
    keys: &Line<'static>,
    hint: &Line<'static>,
    scroll: u16,
) -> SyncRetryLayout {
    let width = area.width.saturating_sub(6).min(90);
    let inner_width = usize::from(width.saturating_sub(2).max(1));
    let body_rows: usize = body
        .iter()
        .map(|line| crate::ui::pi_scan::wrapped_line_count(line, inner_width))
        .sum();
    let keys_rows = crate::ui::pi_scan::wrapped_line_count(keys, inner_width);
    let max_height = usize::from(area.height.saturating_sub(2));
    let fitted_height = body_rows + keys_rows + 2;
    let overflows = fitted_height > max_height;
    let inner_rows = max_height.saturating_sub(2);
    let hint_rows = crate::ui::pi_scan::wrapped_line_count(hint, inner_width);
    // On very short terminals the keys win over the hint, and the explanation keeps one row
    // whenever the keys leave one, so scrolling can still reach the partial-upgrade warning.
    let show_hint = overflows && inner_rows > keys_rows + hint_rows;
    let (height, footer_rows) = if !overflows {
        (fitted_height, keys_rows)
    } else if show_hint {
        (max_height, keys_rows + hint_rows)
    } else if inner_rows > keys_rows {
        (max_height, keys_rows)
    } else {
        (max_height, inner_rows)
    };
    let viewport = height.saturating_sub(footer_rows + 2);
    let max_scroll = u16::try_from(body_rows.saturating_sub(viewport)).unwrap_or(u16::MAX);
    let height = u16::try_from(height).unwrap_or(area.height);
    SyncRetryLayout {
        rect: Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        },
        footer_rows: u16::try_from(footer_rows).unwrap_or(u16::MAX),
        scroll: scroll.min(max_scroll),
        show_hint,
    }
}

/// What: Render the choice offered after `pacman -S` failed on a stale sync database (A.6).
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: Application state for the title, keys and hint translations
/// - `area`: Full screen area used to center the modal
/// - `message`: Explanation built by `install::sync_retry::sync_retry_message`
/// - `scroll`: Requested explanation offset in wrapped rows
///
/// Output:
/// - Draws the dialog and returns the scroll offset clamped to the content, for the caller to
///   store so repeated scroll keys do not run past the end.
///
/// Details:
/// - Red border: the `-Sy` option is a partial upgrade, so the dialog must not look routine.
/// - The keys sit in a footer outside the scrolled explanation, so they are always visible;
///   when the explanation overflows, a scroll hint above the keys shows that the warning may
///   be further down.
pub fn render_confirm_sync_retry(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    message: &str,
    scroll: u16,
) -> u16 {
    let th = theme();
    let body: Vec<Line<'static>> = message
        .lines()
        .map(|l| Line::from(Span::styled(l.to_string(), Style::default().fg(th.text))))
        .collect();
    let keys = Line::from(Span::styled(
        i18n::t(app, "app.modals.sync_retry.keys"),
        Style::default()
            .fg(th.subtext1)
            .add_modifier(Modifier::BOLD),
    ));
    let hint = Line::from(Span::styled(
        i18n::t(app, "app.modals.sync_retry.scroll_hint"),
        Style::default().fg(th.overlay1),
    ));
    let layout = sync_retry_layout(area, &body, &keys, &hint, scroll);

    f.render_widget(Clear, layout.rect);
    let block = Block::default()
        .title(Span::styled(
            i18n::t(app, "app.modals.sync_retry.title"),
            Style::default().fg(th.red).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(th.red))
        .style(Style::default().bg(th.mantle));
    let inner = block.inner(layout.rect);
    f.render_widget(block, layout.rect);

    let footer_height = layout.footer_rows.min(inner.height);
    let body_height = inner.height - footer_height;
    let body_area = Rect {
        height: body_height,
        ..inner
    };
    let footer_area = Rect {
        y: inner.y + body_height,
        height: footer_height,
        ..inner
    };
    f.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: true })
            .scroll((layout.scroll, 0)),
        body_area,
    );
    let footer = if layout.show_hint {
        vec![hint, keys]
    } else {
        vec![keys]
    };
    f.render_widget(
        Paragraph::new(footer).wrap(Wrap { trim: true }),
        footer_area,
    );
    layout.scroll
}

/// What: Render the confirmation modal for AUR vote/unvote actions.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: Application state
/// - `area`: Full screen area used to center the modal
/// - `action`: Pending vote action (`Vote` or `Unvote`)
/// - `message`: Confirmation text including package/effect and dry-run hint
///
/// Output:
/// - Draws the confirmation dialog requesting explicit user confirmation.
///
/// Details:
/// - Uses distinct title/cue colors for vote vs unvote to avoid ambiguous prompts.
#[allow(clippy::many_single_char_names)]
pub fn render_confirm_aur_vote(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    action: crate::sources::VoteAction,
    message: &str,
) {
    let th = theme();
    let w = area.width.saturating_sub(6).min(90);
    let h = area.height.saturating_sub(6).min(20);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect {
        x,
        y,
        width: w,
        height: h,
    };

    f.render_widget(Clear, rect);

    let lines: Vec<Line> = message
        .lines()
        .map(|line| Line::from(Span::styled(line, Style::default().fg(th.text))))
        .collect();

    let (title, accent) = match action {
        crate::sources::VoteAction::Vote => (
            i18n::t(app, "app.modals.confirm_aur_vote.title_vote"),
            th.yellow,
        ),
        crate::sources::VoteAction::Unvote => (
            i18n::t(app, "app.modals.confirm_aur_vote.title_unvote"),
            th.red,
        ),
    };
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .title(Span::styled(
                title,
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(th.mantle)),
    );

    f.render_widget(paragraph, rect);
}

/// What: Render the confirmation modal for reinstalling already installed packages.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: `AppState` for translations
/// - `area`: Full screen area used to center the modal
/// - `items`: Packages to reinstall
///
/// Output:
/// - Draws the reinstall confirmation dialog.
///
/// Details:
/// - Shows warning message about reinstalling packages and instructions for confirm/cancel.
#[allow(clippy::many_single_char_names)]
pub fn render_confirm_reinstall(f: &mut Frame, app: &AppState, area: Rect, items: &[PackageItem]) {
    let th = theme();
    // Calculate required height based on content
    // Structure: heading + empty + message + empty + packages/none + empty + hint
    // Base: heading(1) + empty(1) + message(1) + empty(1) + empty(1) + hint(1) = 6
    let base_lines = 6u16;
    let content_lines = if items.is_empty() {
        1u16 // "No packages" message
    } else {
        // packages (max 5 shown) + potentially "and more" line
        let package_count = items.len().min(5);
        u16::try_from(package_count + usize::from(items.len() > 5)).unwrap_or(6)
    };
    // Total content lines needed (borders take 2 lines, so add 2)
    let required_height = base_lines + content_lines + 2;
    let h = area
        .height
        .saturating_sub(4)
        .min(required_height.clamp(10, 18));
    let w = area.width.saturating_sub(6).min(65);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = ratatui::prelude::Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let mut lines = vec![
        Line::from(Span::styled(
            i18n::t(app, "app.modals.confirm_reinstall.heading"),
            Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            i18n::t(app, "app.modals.confirm_reinstall.message"),
            Style::default().fg(th.subtext1),
        )),
        Line::from(""),
    ];
    if items.is_empty() {
        lines.push(Line::from(Span::styled(
            i18n::t(app, "app.modals.confirm_reinstall.none"),
            Style::default().fg(th.subtext1),
        )));
    } else {
        // Show max 5 packages to keep dialog compact
        for p in items.iter().take(5) {
            let p_name = &p.name;
            lines.push(Line::from(Span::styled(
                format!("  • {p_name}"),
                Style::default().fg(th.text),
            )));
        }
        if items.len() > 5 {
            let remaining = items.len() - 5;
            lines.push(Line::from(Span::styled(
                i18n::t_fmt1(app, "app.modals.confirm_reinstall.and_more", remaining),
                Style::default().fg(th.subtext1),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.confirm_reinstall.confirm_hint"),
        Style::default()
            .fg(th.subtext1)
            .add_modifier(Modifier::BOLD),
    )));
    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    i18n::t(app, "app.modals.confirm_reinstall.title"),
                    Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(th.yellow))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

#[cfg(test)]
mod tests {
    use crate::state::AppState;
    use ratatui::{Terminal, backend::TestBackend};

    /// Realistic pacman error line for a package the mirror no longer has.
    const LONG_PACMAN_ERROR: &str = "error: failed retrieving file \
        'python-requests-2.32.3-1-any.pkg.tar.zst' from mirror.example.org : \
        The requested URL returned error: 404";

    /// What: App state with the shipped en-US translations.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `AppState` whose translations are the user-visible English strings.
    ///
    /// Details:
    /// - Render tests assert on rendered text, so they need the real locale.
    fn english_app() -> AppState {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app
    }

    /// What: Render the `-Sy` retry dialog and return the screen rows.
    ///
    /// Inputs:
    /// - `app`: State with translations.
    /// - `width`, `height`: Terminal size.
    /// - `scroll`: Requested explanation offset.
    ///
    /// Output:
    /// - One string per screen row and the clamped scroll offset the renderer returned.
    ///
    /// Details:
    /// - Uses the message the event loop builds for [`LONG_PACMAN_ERROR`].
    fn render_sync_retry_rows(
        app: &AppState,
        width: u16,
        height: u16,
        scroll: u16,
    ) -> (Vec<String>, u16) {
        let message = crate::install::sync_retry::sync_retry_message(app, LONG_PACMAN_ERROR);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut clamped = 0;
        terminal
            .draw(|f| {
                clamped = super::render_confirm_sync_retry(f, app, f.area(), &message, scroll);
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let rows = (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect();
        (rows, clamped)
    }

    /// What: Text inside the dialog border, rows joined by single spaces.
    ///
    /// Inputs:
    /// - `rows`: Rendered screen rows.
    ///
    /// Output:
    /// - Inner text with whitespace collapsed, so phrases split by wrapping still match.
    ///
    /// Details:
    /// - Only rows framed by the double vertical border (`║`) count.
    fn inner_text(rows: &[String]) -> String {
        rows.iter()
            .filter_map(|row| {
                let inner = row.trim().strip_prefix('║')?.strip_suffix('║')?;
                Some(inner.split_whitespace().collect::<Vec<_>>().join(" "))
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What: Last two rows inside the dialog border.
    ///
    /// Inputs:
    /// - `rows`: Rendered screen rows.
    ///
    /// Output:
    /// - Text of the two inner rows just above the bottom border, joined like [`inner_text`].
    ///
    /// Details:
    /// - The English keys line wraps to two rows at 80 columns; matching only these rows
    ///   proves the keys are the dialog's footer, not text that happened to fit.
    fn footer_text(rows: &[String]) -> String {
        let framed: Vec<String> = rows
            .iter()
            .filter(|row| row.trim().starts_with('║'))
            .cloned()
            .collect();
        inner_text(&framed[framed.len().saturating_sub(2)..])
    }

    /// What: At 80x20 the `-Sy` retry dialog shows its keys and the partial-upgrade warning.
    ///
    /// Inputs:
    /// - en-US dialog with a long realistic pacman 404 line on an 80x20 terminal.
    ///
    /// Output:
    /// - The keys are the last inner rows and the whole warning, including the recommendation,
    ///   is in the rendered buffer without scrolling.
    ///
    /// Details:
    /// - Regression test for A.6: the wrapped text used to clip the warning and the keys.
    #[test]
    fn sync_retry_dialog_keeps_keys_and_warning_at_80x20() {
        let app = english_app();
        let (rows, _) = render_sync_retry_rows(&app, 80, 20, 0);
        let screen = rows.join("\n");
        assert!(
            footer_text(&rows).contains("[r] Retry with -Sy"),
            "{screen}"
        );
        let text = inner_text(&rows);
        assert!(text.contains("partial upgrade"), "{screen}");
        assert!(text.contains("then install again."), "{screen}");
    }

    /// What: When the explanation overflows, the keys stay pinned and scrolling reveals the
    /// warning.
    ///
    /// Inputs:
    /// - en-US dialog on an 80x12 terminal at scroll 0 and at a scroll beyond the end.
    ///
    /// Output:
    /// - Both renders keep the keys in the last inner rows and show the scroll hint; the
    ///   over-scrolled request is clamped and that page shows the whole warning.
    ///
    /// Details:
    /// - Guards the footer split and the clamp the renderer hands back to the modal state.
    #[test]
    fn sync_retry_dialog_scrolls_explanation_under_pinned_keys() {
        let app = english_app();
        let (top, top_scroll) = render_sync_retry_rows(&app, 80, 12, 0);
        assert_eq!(top_scroll, 0);
        let (bottom, bottom_scroll) = render_sync_retry_rows(&app, 80, 12, u16::MAX);
        assert!(bottom_scroll > 0 && bottom_scroll < u16::MAX);
        for rows in [&top, &bottom] {
            let screen = rows.join("\n");
            assert!(footer_text(rows).contains("[r] Retry with -Sy"), "{screen}");
            assert!(
                inner_text(rows).contains("Scroll the explanation"),
                "{screen}"
            );
        }
        let bottom_text = inner_text(&bottom);
        assert!(bottom_text.contains("partial upgrade"), "{bottom_text}");
        assert!(bottom_text.contains("then install again."), "{bottom_text}");
    }

    /// What: On very short terminals the keys stay visible and the warning stays reachable.
    ///
    /// Inputs:
    /// - en-US dialog on 80x7 (three inner rows) and 80x5 (one inner row).
    ///
    /// Output:
    /// - 80x7: the keys fill the footer and scrolling the one remaining explanation row
    ///   reaches the whole partial-upgrade warning. 80x5: the keys win over the explanation.
    ///
    /// Details:
    /// - Sol round 2: the scroll hint used to take the last free row, leaving no explanation
    ///   row at 80x7 and hiding the keys entirely at 80x5.
    #[test]
    fn sync_retry_dialog_keeps_keys_and_warning_on_tiny_terminals() {
        let app = english_app();
        let (_, max_scroll) = render_sync_retry_rows(&app, 80, 7, u16::MAX);
        let mut explanation = Vec::new();
        for offset in 0..=max_scroll {
            let (rows, _) = render_sync_retry_rows(&app, 80, 7, offset);
            let screen = rows.join("\n");
            assert!(
                footer_text(&rows).contains("[r] Retry with -Sy"),
                "{screen}"
            );
            let framed: Vec<String> = rows
                .iter()
                .filter(|row| row.trim().starts_with('║'))
                .cloned()
                .collect();
            assert_eq!(framed.len(), 3, "{screen}");
            explanation.push(inner_text(&framed[..1]));
        }
        let explanation = explanation.join(" ");
        assert!(explanation.contains("partial upgrade"), "{explanation}");
        assert!(explanation.contains("then install again."), "{explanation}");

        let (rows, _) = render_sync_retry_rows(&app, 80, 5, 0);
        let screen = rows.join("\n");
        assert!(inner_text(&rows).contains("[u/Enter]"), "{screen}");
    }
}
