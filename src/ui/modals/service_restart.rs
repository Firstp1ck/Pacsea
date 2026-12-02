//! Rendering of the post-transaction service restart dialog (A.16 wave 1).

use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::i18n;
use crate::logic::services::restart::{CriticalReason, ServiceCandidate, ServiceClass};
use crate::state::AppState;
use crate::theme::theme;

/// What: Locale text for why a Critical unit can interrupt the user.
///
/// Inputs:
/// - `app`: Application state (translations).
/// - `reason`: Critical reason.
///
/// Output:
/// - Translated interruption text.
///
/// Details:
/// - Shown on the second confirmation screen.
fn reason_text(app: &AppState, reason: CriticalReason) -> String {
    let key = match reason {
        CriticalReason::GraphicalSession => "app.modals.service_restart.reason_graphical",
        CriticalReason::RemoteSession => "app.modals.service_restart.reason_ssh",
        CriticalReason::Network => "app.modals.service_restart.reason_network",
        CriticalReason::Session => "app.modals.service_restart.reason_session",
        CriticalReason::Unknown => "app.modals.service_restart.reason_unknown",
    };
    i18n::t(app, key)
}

/// What: One selectable row of the restart list.
///
/// Inputs:
/// - `app`: Application state (translations).
/// - `candidate`: Row data.
/// - `selected`: Whether the row is checked.
/// - `focused`: Whether the cursor is on the row.
///
/// Output:
/// - Styled line: checkbox, unit, causing package, and a class tag.
///
/// Details:
/// - Excluded rows have no checkbox and are dimmed.
fn candidate_line(
    app: &AppState,
    candidate: &ServiceCandidate,
    selected: bool,
    focused: bool,
) -> Line<'static> {
    let th = theme();
    let (mark, tag, color) = match candidate.class {
        ServiceClass::Normal => (if selected { "[x]" } else { "[ ]" }, None, th.text),
        ServiceClass::Critical(_) => (
            if selected { "[x]" } else { "[ ]" },
            Some(i18n::t(app, "app.modals.service_restart.critical_tag")),
            th.yellow,
        ),
        ServiceClass::Excluded(_) => (
            "   ",
            Some(i18n::t(app, "app.modals.service_restart.excluded_tag")),
            th.overlay1,
        ),
    };
    let mut style = Style::default().fg(color);
    if focused {
        style = style.bg(th.surface1).add_modifier(Modifier::BOLD);
    }
    let pointer = if focused { "›" } else { " " };
    let mut spans = vec![
        Span::styled(format!("{pointer} {mark} {}", candidate.unit), style),
        Span::styled(
            format!("  ({})", candidate.package),
            Style::default().fg(th.subtext1),
        ),
    ];
    if let Some(tag) = tag {
        spans.push(Span::styled(
            format!("  [{tag}]"),
            Style::default().fg(color),
        ));
    }
    Line::from(spans)
}

/// What: Content of one dialog screen, split so only the rows scroll.
///
/// Inputs:
/// - Built by [`list_screen`] or [`confirm_screen`].
///
/// Output:
/// - Drawn by [`render_service_restart`].
///
/// Details:
/// - `header` and `footer` are always shown; `rows` are windowed around `anchor`.
struct Screen {
    /// Lines above the rows (hint or warning).
    header: Vec<Line<'static>>,
    /// One line per unit.
    rows: Vec<Line<'static>>,
    /// Lines below the rows (key hint on the confirmation screen).
    footer: Vec<Line<'static>>,
    /// Which row the window must show.
    anchor: Anchor,
}

/// What: How the visible window of rows is chosen.
///
/// Inputs:
/// - Set per screen.
///
/// Output:
/// - Read by [`visible_range`].
///
/// Details:
/// - The list follows its cursor; the confirmation screen scrolls by offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    /// Keep this row visible (list cursor).
    Cursor(usize),
    /// Start at this row when possible (confirmation scroll offset).
    Top(usize),
}

/// What: The list screen.
///
/// Inputs:
/// - `app`, `candidates`, `selected`, `cursor`: Dialog state.
///
/// Output:
/// - Hint and blank line as header, one row per candidate, anchored at the cursor.
///
/// Details:
/// - The rows scroll so the cursor is always visible.
fn list_screen(
    app: &AppState,
    candidates: &[ServiceCandidate],
    selected: &[bool],
    cursor: usize,
) -> Screen {
    let th = theme();
    let header = vec![
        Line::from(Span::styled(
            i18n::t(app, "app.modals.service_restart.hint"),
            Style::default().fg(th.subtext1),
        )),
        Line::from(""),
    ];
    let rows = candidates
        .iter()
        .enumerate()
        .map(|(i, c)| {
            candidate_line(
                app,
                c,
                selected.get(i).copied().unwrap_or(false),
                i == cursor,
            )
        })
        .collect();
    Screen {
        header,
        rows,
        footer: Vec::new(),
        anchor: Anchor::Cursor(cursor),
    }
}

/// What: The second confirmation screen.
///
/// Inputs:
/// - `app`, `candidates`, `selected`: Dialog state.
/// - `scroll`: First Critical unit to show.
///
/// Output:
/// - Warning as header, each selected Critical unit with its interruption as rows, and
///   the key hint as footer.
///
/// Details:
/// - Shown only when a Critical unit is selected. The footer is always visible, and the
///   rows scroll, so no unit is cut off without an indicator.
fn confirm_screen(
    app: &AppState,
    candidates: &[ServiceCandidate],
    selected: &[bool],
    scroll: usize,
) -> Screen {
    let th = theme();
    let header = vec![
        Line::from(Span::styled(
            i18n::t(app, "app.modals.service_restart.confirm_critical"),
            Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    let rows = candidates
        .iter()
        .zip(selected)
        .filter(|(_, s)| **s)
        .filter_map(|(candidate, _)| match candidate.class {
            ServiceClass::Critical(reason) => Some(Line::from(vec![
                Span::styled(
                    format!("  • {}", candidate.unit),
                    Style::default().fg(th.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(": {}", reason_text(app, reason)),
                    Style::default().fg(th.text),
                ),
            ])),
            _ => None,
        })
        .collect();
    let footer = vec![
        Line::from(""),
        Line::from(Span::styled(
            i18n::t(app, "app.modals.service_restart.confirm_hint"),
            Style::default()
                .fg(th.subtext1)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    Screen {
        header,
        rows,
        footer,
        anchor: Anchor::Top(scroll),
    }
}

/// What: Number of terminal rows a line takes when word-wrapped.
///
/// Inputs:
/// - `line`: Styled line.
/// - `width`: Available columns.
///
/// Output:
/// - At least 1.
///
/// Details:
/// - Greedy word wrap on spaces with long words broken, like ratatui's `Wrap`; a close
///   estimate is enough because each section is drawn in its own area.
fn wrapped_height(line: &Line<'_>, width: usize) -> usize {
    use unicode_width::UnicodeWidthStr;
    if width == 0 {
        return 1;
    }
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let mut rows = 1;
    let mut col = 0;
    for word in text.split(' ') {
        let word_width = word.width();
        let needed = if col == 0 {
            word_width
        } else {
            col + 1 + word_width
        };
        if needed <= width {
            col = needed;
            continue;
        }
        if col > 0 {
            rows += 1;
        }
        let mut rest = word_width;
        while rest > width {
            rows += 1;
            rest -= width;
        }
        col = rest;
    }
    rows
}

/// What: Rows that fit in `capacity` terminal rows around the anchor.
///
/// Inputs:
/// - `heights`: Wrapped height of each row.
/// - `capacity`: Terminal rows available.
/// - `anchor`: Row to keep visible, or preferred first row.
///
/// Output:
/// - `(first, end)`: half-open range of rows to draw (never empty when rows exist).
///
/// Details:
/// - `Cursor` fills upwards from the cursor first, so moving down scrolls one row at a
///   time; `Top` fills downwards from the offset, then upwards when the end is reached.
fn visible_range(heights: &[usize], capacity: usize, anchor: Anchor) -> (usize, usize) {
    let count = heights.len();
    if count == 0 {
        return (0, 0);
    }
    let (start, upwards_first) = match anchor {
        Anchor::Cursor(i) => (i.min(count - 1), true),
        Anchor::Top(i) => (i.min(count - 1), false),
    };
    let (mut first, mut end) = (start, start + 1);
    let mut used = heights[start];
    let grow_up = |first: &mut usize, used: &mut usize| {
        while *first > 0 && *used + heights[*first - 1] <= capacity {
            *first -= 1;
            *used += heights[*first];
        }
    };
    if upwards_first {
        grow_up(&mut first, &mut used);
    }
    while end < count && used + heights[end] <= capacity {
        used += heights[end];
        end += 1;
    }
    grow_up(&mut first, &mut used);
    (first, end)
}

/// What: "↑/↓ N more" indicator line.
///
/// Inputs:
/// - `app`: Translations.
/// - `key`: Locale key with one `{}` placeholder.
/// - `hidden`: Rows hidden on that side.
///
/// Output:
/// - The indicator, or an empty line when nothing is hidden.
///
/// Details:
/// - The empty line keeps the row area stable while scrolling.
fn more_line(app: &AppState, key: &str, hidden: usize) -> Line<'static> {
    if hidden == 0 {
        return Line::from("");
    }
    Line::from(Span::styled(
        i18n::t_fmt1(app, key, hidden),
        Style::default().fg(theme().subtext1),
    ))
}

/// What: Total wrapped height of some lines.
///
/// Inputs:
/// - `lines`: Lines.
/// - `width`: Available columns.
///
/// Output:
/// - Sum of [`wrapped_height`].
///
/// Details:
/// - Used to size the header, rows and footer areas.
fn lines_height(lines: &[Line<'_>], width: usize) -> usize {
    lines.iter().map(|l| wrapped_height(l, width)).sum()
}

/// What: Dialog state needed to draw `Modal::ServiceRestart`.
///
/// Inputs:
/// - Borrowed from the modal fields.
///
/// Output:
/// - Passed to [`render_service_restart`].
///
/// Details:
/// - Groups the fields so the render function keeps a short signature.
pub struct RestartView<'a> {
    /// Rows offered.
    pub candidates: &'a [ServiceCandidate],
    /// Selection flag per row.
    pub selected: &'a [bool],
    /// Highlighted row on the list screen.
    pub cursor: usize,
    /// Whether the critical confirmation screen is shown.
    pub confirm_critical: bool,
    /// First Critical unit shown on the confirmation screen.
    pub confirm_scroll: usize,
}

/// What: Draw one wrapped section of the dialog.
///
/// Inputs:
/// - `f`: Frame.
/// - `lines`: Section content.
/// - `area`: Section area.
///
/// Output:
/// - Draws a wrapped paragraph.
///
/// Details:
/// - Shared by header, rows and footer.
fn draw_section(f: &mut Frame, lines: Vec<Line<'static>>, area: Rect) {
    let th = theme();
    let widget = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: false });
    f.render_widget(widget, area);
}

/// What: Render `Modal::ServiceRestart`.
///
/// Inputs:
/// - `f`: Frame.
/// - `app`: Application state (translations).
/// - `area`: Full screen area.
/// - `view`: Dialog state.
///
/// Output:
/// - Draws the list, or the critical confirmation screen.
///
/// Details:
/// - Each row names the package that caused it, so heuristic matches are explainable.
/// - Header and footer always stay visible; when the rows do not fit they scroll (the list
///   follows the cursor, the confirmation follows `confirm_scroll`) and "↑/↓ N more"
///   lines report the hidden rows, so no unit is ever cut off silently.
pub fn render_service_restart(f: &mut Frame, app: &AppState, area: Rect, view: &RestartView<'_>) {
    let th = theme();
    let screen = if view.confirm_critical {
        confirm_screen(app, view.candidates, view.selected, view.confirm_scroll)
    } else {
        list_screen(app, view.candidates, view.selected, view.cursor)
    };
    let w = area.width.saturating_sub(8).min(80);
    let inner_width = usize::from(w.saturating_sub(2));
    let header_h = lines_height(&screen.header, inner_width);
    let footer_h = lines_height(&screen.footer, inner_width);
    let heights: Vec<usize> = screen
        .rows
        .iter()
        .map(|l| wrapped_height(l, inner_width))
        .collect();
    let rows_h: usize = heights.iter().sum();
    let wanted = u16::try_from(header_h + rows_h + footer_h + 2).unwrap_or(u16::MAX);
    let h = area.height.saturating_sub(2).min(wanted.max(8));
    let rect = Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let border = if view.confirm_critical {
        th.yellow
    } else {
        th.mauve
    };
    let block = Block::default()
        .title(Span::styled(
            i18n::t(app, "app.modals.service_restart.title"),
            Style::default().fg(border).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(th.mantle));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let to_u16 = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    let footer_h = to_u16(footer_h).min(inner.height);
    let header_h = to_u16(header_h).min(inner.height.saturating_sub(footer_h));
    let body_h = inner.height.saturating_sub(header_h + footer_h);
    let header_area = Rect {
        height: header_h,
        ..inner
    };
    let body_area = Rect {
        y: inner.y + header_h,
        height: body_h,
        ..inner
    };
    let footer_area = Rect {
        y: inner.y + header_h + body_h,
        height: footer_h,
        ..inner
    };
    draw_section(f, screen.header, header_area);
    draw_section(f, screen.footer, footer_area);

    let capacity = usize::from(body_h);
    let body = if rows_h <= capacity {
        screen.rows
    } else {
        // Two lines are kept for the indicators; at least one row is always drawn.
        let (first, end) =
            visible_range(&heights, capacity.saturating_sub(2).max(1), screen.anchor);
        let mut lines = vec![more_line(
            app,
            "app.modals.service_restart.more_above",
            first,
        )];
        lines.extend(screen.rows.into_iter().skip(first).take(end - first));
        lines.push(more_line(
            app,
            "app.modals.service_restart.more_below",
            heights.len() - end,
        ));
        lines
    };
    draw_section(f, body, body_area);
}

#[cfg(test)]
mod tests {
    use super::{RestartView, render_service_restart};
    use crate::logic::services::restart::{
        CriticalReason, ExcludedReason, ServiceCandidate, ServiceClass,
    };
    use crate::state::AppState;
    use ratatui::{Terminal, backend::TestBackend};

    /// What: Rows used by the render tests.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - A Normal, a Critical (sshd) and an Excluded unit.
    ///
    /// Details:
    /// - Mirrors the order discovery produces.
    pub(in crate::ui::modals) fn sample_candidates() -> Vec<ServiceCandidate> {
        vec![
            ServiceCandidate {
                unit: "nginx.service".into(),
                package: "nginx".into(),
                class: ServiceClass::Normal,
                preselected: true,
            },
            ServiceCandidate {
                unit: "sshd.service".into(),
                package: "openssh".into(),
                class: ServiceClass::Critical(CriticalReason::RemoteSession),
                preselected: false,
            },
            ServiceCandidate {
                unit: "user@1000.service".into(),
                package: "systemd".into(),
                class: ServiceClass::Excluded(ExcludedReason::CoreSystem),
                preselected: false,
            },
        ]
    }

    /// What: Render the dialog and return its text.
    ///
    /// Inputs:
    /// - `selected`, `confirm_critical`: Dialog state.
    ///
    /// Output:
    /// - Screen text, one line per row.
    ///
    /// Details:
    /// - 100x16 test backend with English strings.
    pub(in crate::ui::modals) fn render_text(selected: &[bool], confirm_critical: bool) -> String {
        render_view(
            (100, 16),
            &RestartView {
                candidates: &sample_candidates(),
                selected,
                cursor: 0,
                confirm_critical,
                confirm_scroll: 0,
            },
        )
    }

    /// What: Render any dialog state at a given terminal size.
    ///
    /// Inputs:
    /// - `size`: `(width, height)` of the test backend.
    /// - `view`: Dialog state.
    ///
    /// Output:
    /// - Screen text, one line per row.
    ///
    /// Details:
    /// - English strings.
    fn render_view(size: (u16, u16), view: &RestartView<'_>) -> String {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        let mut terminal = Terminal::new(TestBackend::new(size.0, size.1)).expect("terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                render_service_restart(f, &app, area, view);
            })
            .expect("draw");
        crate::ui::modals::post_summary::tests::buffer_text(terminal.backend().buffer())
    }

    /// What: `count` candidates of one class named `unit-NN.service`.
    ///
    /// Inputs:
    /// - `count`: Number of rows.
    /// - `class`: Class of every row.
    ///
    /// Output:
    /// - Rows `unit-01.service` … in order.
    ///
    /// Details:
    /// - Two-digit numbers so `unit-1` never matches inside `unit-10`.
    fn many(count: usize, class: ServiceClass) -> Vec<ServiceCandidate> {
        (1..=count)
            .map(|i| ServiceCandidate {
                unit: format!("unit-{i:02}.service"),
                package: "pkg".into(),
                class,
                preselected: class == ServiceClass::Normal,
            })
            .collect()
    }

    #[test]
    /// What: The list scrolls so the cursor row stays visible and shows what is hidden.
    ///
    /// Inputs:
    /// - 30 Normal rows at 100x24 with the cursor on the last row.
    ///
    /// Output:
    /// - `unit-30.service` is visible with the cursor marker, `unit-01` is not, and an
    ///   "↑ N more" indicator reports the hidden rows.
    ///
    /// Details:
    /// - Regression: the list was a clipped paragraph, so rows past ~18 could be selected
    ///   (and preselected rows sent) without ever being shown.
    fn list_scrolls_to_cursor() {
        let rows = many(30, ServiceClass::Normal);
        let selected = vec![true; rows.len()];
        let text = render_view(
            (100, 24),
            &RestartView {
                candidates: &rows,
                selected: &selected,
                cursor: 29,
                confirm_critical: false,
                confirm_scroll: 0,
            },
        );
        println!("{text}");
        assert!(text.contains("› [x] unit-30.service"), "{text}");
        assert!(!text.contains("unit-01.service"), "{text}");
        assert!(text.contains("more"), "{text}");
    }

    #[test]
    /// What: The critical confirmation never silently omits a unit.
    ///
    /// Inputs:
    /// - 30 selected Critical rows at 100x24, rendered at every scroll offset.
    ///
    /// Output:
    /// - The first screen shows the warning, the key hint and a "↓ N more" indicator;
    ///   across the offsets every unit appears.
    ///
    /// Details:
    /// - Regression: the confirmation was clipped with no indication that units were cut.
    fn confirm_shows_every_critical_unit() {
        let rows = many(30, ServiceClass::Critical(CriticalReason::Unknown));
        let selected = vec![true; rows.len()];
        let render_at = |scroll: usize| {
            render_view(
                (100, 24),
                &RestartView {
                    candidates: &rows,
                    selected: &selected,
                    cursor: 0,
                    confirm_critical: true,
                    confirm_scroll: scroll,
                },
            )
        };
        let first = render_at(0);
        println!("{first}");
        assert!(first.contains("interrupt your session"), "{first}");
        assert!(first.contains("restart anyway"), "{first}");
        assert!(first.contains("more"), "{first}");
        let screens: Vec<String> = (0..rows.len()).map(render_at).collect();
        println!("{}", screens[rows.len() - 1]);
        for row in &rows {
            assert!(
                screens
                    .iter()
                    .any(|s| s.contains(&format!("• {}", row.unit))),
                "{} never shown",
                row.unit
            );
        }
    }

    #[test]
    /// What: The list shows each unit with its package and class tag.
    ///
    /// Inputs:
    /// - nginx selected, sshd and the excluded unit not.
    ///
    /// Output:
    /// - `[x] nginx.service  (nginx)`, `[ ] sshd.service  (openssh)  [critical]`, and the
    ///   excluded row tagged "cannot be restarted".
    ///
    /// Details:
    /// - Text render via `TestBackend`.
    fn list_screen_rows() {
        let text = render_text(&[true, false, false], false);
        assert!(text.contains("[x] nginx.service  (nginx)"), "{text}");
        assert!(
            text.contains("[ ] sshd.service  (openssh)  [critical]"),
            "{text}"
        );
        assert!(
            text.contains("user@1000.service  (systemd)  [cannot be restarted]"),
            "{text}"
        );
    }

    #[test]
    /// What: The critical confirmation names each selected Critical unit and the risk.
    ///
    /// Inputs:
    /// - nginx and sshd selected, confirmation screen.
    ///
    /// Output:
    /// - The warning, `sshd.service: may drop SSH connections`, and no nginx row.
    ///
    /// Details:
    /// - Normal units are not repeated on the confirmation screen.
    fn confirm_screen_names_critical_units() {
        let text = render_text(&[true, true, false], true);
        assert!(text.contains("interrupt your session"), "{text}");
        assert!(
            text.contains("sshd.service: may drop SSH connections"),
            "{text}"
        );
        assert!(!text.contains("nginx.service"), "{text}");
    }
}
