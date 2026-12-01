use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::i18n;
use crate::state::AppState;
use crate::theme::theme;

/// What: Kind of alert, which picks the title, colour and body layout.
///
/// Details:
/// - Detected from the message text by [`detect_message_type`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlertKind {
    /// Help text (large, scrollable).
    Help,
    /// Theme or settings parse error.
    Config,
    /// Clipboard copy result.
    Clipboard,
    /// Faillock account lockout.
    AccountLocked,
    /// List of package configuration directories.
    ConfigDirs,
    /// Network or connection failure.
    Network,
    /// Any other error.
    Error,
}

/// What: Whether a line looks like `package: /path`, as in configuration directory lists.
///
/// Inputs:
/// - `line`: One message line.
///
/// Output:
/// - `true` when a colon is followed by an absolute, home or `.config` path.
///
/// Details:
/// - Language-agnostic: paths look the same in every locale.
fn is_config_dir_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.find(':').is_some_and(|colon_pos| {
        let after_colon = trimmed[colon_pos + 1..].trim();
        after_colon.starts_with('/')
            || after_colon.starts_with("~/")
            || after_colon.contains("/.config/")
            || after_colon.contains("\\.config\\")
    })
}

/// What: Whether the message describes a network or connection failure.
///
/// Inputs:
/// - `lower`: Lower-cased message text.
///
/// Output:
/// - `true` for messages that mention the network, connections, DNS or timeouts.
///
/// Details:
/// - Network errors in Pacsea end with "check the network and retry" or name the failure.
fn is_network_message(lower: &str) -> bool {
    [
        "network",
        "connection",
        "connect",
        "timed out",
        "timeout",
        "dns",
        "resolve host",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// What: Detect the type of alert message based on content.
///
/// Inputs:
/// - `message`: The alert message text.
///
/// Output:
/// - The [`AlertKind`] to render.
///
/// Details:
/// - Checks are ordered: help, configuration, clipboard, account lockout, configuration
///   directories, network. Anything else is a generic error; it used to be labelled
///   "Connection issue" whatever it said (A.19).
#[must_use]
fn detect_message_type(message: &str) -> AlertKind {
    let lower = message.to_lowercase();
    if message.contains("Help") || message.contains("Tab Help") {
        return AlertKind::Help;
    }
    let is_config = message.contains("Unknown key")
        || message.contains("Missing required keys")
        || message.contains("Missing '='")
        || message.contains("Missing key before '='")
        || message.contains("Duplicate key")
        || message.contains("Invalid color")
        || lower.contains("theme configuration");
    if is_config {
        return AlertKind::Config;
    }
    if ["clipboard", "wl-copy", "xclip", "wl-clipboard"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return AlertKind::Clipboard;
    }
    if lower.contains("account") && (lower.contains("locked") || lower.contains("lockout")) {
        return AlertKind::AccountLocked;
    }
    if message.lines().any(is_config_dir_line) {
        return AlertKind::ConfigDirs;
    }
    if is_network_message(&lower) {
        return AlertKind::Network;
    }
    AlertKind::Error
}

/// What: Get header text and box title for alert based on message type.
///
/// Inputs:
/// - `app`: Application state for i18n.
/// - `kind`: Detected alert kind.
///
/// Output:
/// - Tuple of (`header_text`, `box_title`).
///
/// Details:
/// - Returns appropriate i18n strings based on message type.
#[must_use]
fn get_alert_labels(app: &AppState, kind: AlertKind) -> (String, String) {
    let (header_key, title_key) = match kind {
        AlertKind::Help => {
            return (
                i18n::t(app, "app.modals.help.heading"),
                format!(" {} ", i18n::t(app, "app.modals.help.title")),
            );
        }
        AlertKind::Config => (
            "app.modals.alert.header_configuration_error",
            "app.modals.alert.title_configuration_error",
        ),
        AlertKind::Clipboard => (
            "app.modals.alert.header_clipboard_copy",
            "app.modals.alert.title_clipboard_copy",
        ),
        AlertKind::AccountLocked => (
            "app.modals.alert.header_account_locked",
            "app.modals.alert.title_account_locked",
        ),
        AlertKind::ConfigDirs => (
            "app.modals.alert.header_config_directories",
            "app.modals.alert.title_config_directories",
        ),
        AlertKind::Network => (
            "app.modals.alert.header_connection_issue",
            "app.modals.alert.title_connection_issue",
        ),
        AlertKind::Error => (
            "app.modals.alert.header_error",
            "app.modals.alert.title_error",
        ),
    };
    (i18n::t(app, header_key), i18n::t(app, title_key))
}

/// What: Format account locked message with command highlighting.
///
/// Inputs:
/// - `message`: The message text.
/// - `th`: Theme for styling.
///
/// Output:
/// - Vector of formatted lines.
///
/// Details:
/// - Highlights commands in backticks with mauve color and bold.
fn format_account_locked_message(message: &str, th: &crate::theme::Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let message_lines: Vec<&str> = message.lines().collect();
    for (i, line) in message_lines.iter().enumerate() {
        if i > 0 {
            lines.push(Line::from(""));
        }
        // Highlight commands in backticks
        let parts: Vec<&str> = line.split('`').collect();
        let mut spans = Vec::new();
        for (idx, part) in parts.iter().enumerate() {
            if idx % 2 == 0 {
                // Regular text
                spans.push(Span::styled(
                    (*part).to_string(),
                    Style::default().fg(th.text),
                ));
            } else {
                // Command in backticks - highlight it
                spans.push(Span::styled(
                    format!("`{part}`"),
                    Style::default().fg(th.mauve).add_modifier(Modifier::BOLD),
                ));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// What: Build the body lines of a non-help alert.
///
/// Inputs:
/// - `kind`: Detected alert kind.
/// - `header_text`: Localized header for the kind.
/// - `header_color`: Colour for the header line.
/// - `message`: Alert message text.
/// - `th`: Theme for styling.
///
/// Output:
/// - Header (unless the kind is an account lockout), a blank line and the message lines.
///
/// Details:
/// - Every message line is its own `Line`: a `\n` inside one span renders as nothing, which
///   glued "db.lck)." to the next sentence (A.19).
fn alert_body_lines(
    kind: AlertKind,
    header_text: String,
    header_color: ratatui::style::Color,
    message: &str,
    th: &crate::theme::Theme,
) -> Vec<Line<'static>> {
    if kind == AlertKind::AccountLocked {
        return format_account_locked_message(message, th);
    }
    let mut lines = vec![
        Line::from(Span::styled(
            header_text,
            Style::default()
                .fg(header_color)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    lines.extend(
        message
            .lines()
            .map(|line| Line::from(Span::styled(line.to_string(), Style::default().fg(th.text)))),
    );
    lines
}

/// What: Count the rows `lines` occupy when wrapped to `inner_width` columns.
///
/// Inputs:
/// - `lines`: Lines to render.
/// - `inner_width`: Usable width inside the borders.
///
/// Output:
/// - Number of terminal rows (an empty line counts as one).
///
/// Details:
/// - Approximates word wrap by display width; it can under-count by a row for long words,
///   which only costs a little scrolling room.
fn wrapped_row_count(lines: &[Line<'_>], inner_width: u16) -> u16 {
    let width = usize::from(inner_width.max(1));
    let rows: usize = lines
        .iter()
        .map(|line| line.width().div_ceil(width).max(1))
        .sum();
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// What: Render the alert modal with contextual styling for help/config/network messages.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: Mutable application state (help scroll used for large help dialogs)
/// - `area`: Full screen area used to center the modal
/// - `message`: Alert message text to display
///
/// Output:
/// - Draws a centered alert box and adjusts styling/size based on the message content.
///
/// Details:
/// - Picks the title from the detected [`AlertKind`]; unclassified errors get a generic
///   "Error" title instead of "Connection issue" (A.19).
/// - Non-help alerts grow to fit their wrapped text (at least 7 rows, at most the screen) so
///   the close hint stays visible.
#[allow(clippy::many_single_char_names)]
pub fn render_alert(f: &mut Frame, app: &AppState, area: Rect, message: &str) {
    let th = theme();
    let kind = detect_message_type(message);
    let is_help = kind == AlertKind::Help;
    let w = area
        .width
        .saturating_sub(10)
        .min(if is_help { 90 } else { 80 });
    let (header_text, box_title) = get_alert_labels(app, kind);
    let header_color = if matches!(
        kind,
        AlertKind::Help | AlertKind::Config | AlertKind::ConfigDirs
    ) {
        th.mauve
    } else {
        th.red
    };

    let mut lines: Vec<Line<'static>> = if is_help {
        message
            .lines()
            .map(|line| Line::from(Span::styled(line.to_string(), Style::default().fg(th.text))))
            .collect()
    } else {
        alert_body_lines(kind, header_text, header_color, message, &th)
    };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.common.close_hint"),
        Style::default().fg(th.subtext1),
    )));

    let h = if is_help {
        area.height.saturating_sub(6).min(28)
    } else {
        wrapped_row_count(&lines, w.saturating_sub(2))
            .saturating_add(2)
            .max(7)
            .min(area.height)
    };
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);

    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .scroll((if is_help { app.help_scroll } else { 0 }, 0))
        .block(
            Block::default()
                .title(Span::styled(
                    box_title,
                    Style::default()
                        .fg(header_color)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(header_color))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

#[cfg(test)]
mod tests {
    use super::{AlertKind, detect_message_type, render_alert};
    use crate::state::AppState;
    use ratatui::{Terminal, backend::TestBackend};

    /// What: Render an alert into an 100x30 buffer and return its rows.
    ///
    /// Inputs:
    /// - `message`: Alert message.
    ///
    /// Output:
    /// - One string per screen row.
    ///
    /// Details:
    /// - Loads en-US so titles are the user-visible strings.
    fn render_rows(message: &str) -> Vec<String> {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|f| render_alert(f, &app, f.area(), message))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    #[test]
    /// What: A database-lock alert is not titled "Connection issue" and keeps its line break.
    ///
    /// Inputs:
    /// - The two-line stale db-lock message from the guardrail.
    ///
    /// Output:
    /// - Title "Error"; "db.lck)." ends a row instead of running into the next sentence;
    ///   the close hint is visible.
    ///
    /// Details:
    /// - Regression test for A.19.
    fn db_lock_alert_has_error_title_and_line_break() {
        let message = "Error: The pacman database is locked (/var/lib/pacman/db.lck).\n\
                       No package manager process appears to be running. If this persists, \
                       remove the stale lock with: sudo rm /var/lib/pacman/db.lck";
        let screen = render_rows(message).join("\n");
        assert!(!screen.contains("Connection issue"), "{screen}");
        assert!(screen.contains(" Error "), "{screen}");
        assert!(!screen.contains("db.lck).No"), "{screen}");
        assert!(screen.contains("Press Enter or Esc to close"), "{screen}");
    }

    #[test]
    /// What: Network failures keep the "Connection issue" title.
    ///
    /// Inputs:
    /// - A message ending in "check the network and retry", and a plain error.
    ///
    /// Output:
    /// - `Network` for the first, `Error` for the second.
    ///
    /// Details:
    /// - Guards the A.19 split between network and other errors.
    fn network_messages_keep_connection_title() {
        assert_eq!(
            detect_message_type("News feed unavailable: timed out; check the network and retry"),
            AlertKind::Network
        );
        assert_eq!(
            detect_message_type("Failed to queue AUR vote request: channel closed"),
            AlertKind::Error
        );
    }
}
