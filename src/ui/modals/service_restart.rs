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
/// - Laid out by [`plan_layout`] and drawn by [`render_service_restart`].
///
/// Details:
/// - The intro can be shortened to one line or dropped, and the footer dropped, when the
///   terminal is short; the rows always keep at least half of the dialog.
struct Screen {
    /// Hint (list) or warning (confirmation) above the rows.
    intro: String,
    /// Style of `intro`.
    intro_style: Style,
    /// One line per unit.
    rows: Vec<Line<'static>>,
    /// Key hint below the rows (confirmation only; empty on the list).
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
/// - Key hint as intro, one row per candidate, anchored at the cursor.
///
/// Details:
/// - The rows scroll so the cursor is always visible.
fn list_screen(
    app: &AppState,
    candidates: &[ServiceCandidate],
    selected: &[bool],
    cursor: usize,
) -> Screen {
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
        intro: i18n::t(app, "app.modals.service_restart.hint"),
        intro_style: Style::default().fg(theme().subtext1),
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
/// - Warning as intro, each selected Critical unit with its interruption as rows, and
///   the key hint as footer.
///
/// Details:
/// - Shown only when a Critical unit is selected. The rows scroll, and the title reports
///   which of them are visible, so no unit is cut off without an indicator.
fn confirm_screen(
    app: &AppState,
    candidates: &[ServiceCandidate],
    selected: &[bool],
    scroll: usize,
) -> Screen {
    let th = theme();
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
    let footer = vec![Line::from(Span::styled(
        i18n::t(app, "app.modals.service_restart.confirm_hint"),
        Style::default()
            .fg(th.subtext1)
            .add_modifier(Modifier::BOLD),
    ))];
    Screen {
        intro: i18n::t(app, "app.modals.service_restart.confirm_critical"),
        intro_style: Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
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

/// Smallest dialog height (borders included) that still shows one unit row next to a
/// one-line warning and key hint; below it only a "too small" message is drawn.
const MIN_DIALOG_HEIGHT: u16 = 5;

/// What: How much of the intro text is drawn.
///
/// Inputs:
/// - Chosen by [`plan_layout`].
///
/// Output:
/// - Read when building the header section.
///
/// Details:
/// - `Short` clips the intro to one line with an ellipsis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntroMode {
    /// No intro line.
    Hidden,
    /// One clipped line.
    Short,
    /// The full wrapped text.
    Full,
}

/// What: Terminal rows each part of the dialog needs at full size.
///
/// Inputs:
/// - Measured from a [`Screen`] at the dialog's inner width.
///
/// Output:
/// - Input to [`plan_layout`].
///
/// Details:
/// - Heights are wrapped line counts.
#[derive(Debug, Clone, Copy)]
struct Needs {
    /// Wrapped height of the full intro.
    intro: usize,
    /// Wrapped height of the footer (0 when the screen has none).
    footer: usize,
    /// Wrapped height of all rows together.
    rows: usize,
}

/// What: Terminal rows given to each part of the dialog.
///
/// Inputs:
/// - Result of [`plan_layout`].
///
/// Output:
/// - Used to split the inner area.
///
/// Details:
/// - `unit_h` excludes the indicator lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    /// How the intro is drawn.
    intro: IntroMode,
    /// Rows used by the intro.
    intro_h: usize,
    /// Rows used by the footer (0 when dropped).
    footer_h: usize,
    /// Whether blank spacer lines separate intro, rows and footer.
    spacers: bool,
    /// Whether "↑/↓ N more" lines surround the rows.
    indicators: bool,
    /// Rows available for unit lines.
    unit_h: usize,
}

/// What: Take `n` rows from `free` when they fit.
///
/// Inputs:
/// - `free`: Remaining rows (decreased on success).
/// - `n`: Rows wanted.
///
/// Output:
/// - Whether the rows were taken.
///
/// Details:
/// - Helper for [`plan_layout`].
const fn take_rows(free: &mut usize, n: usize) -> bool {
    if n <= *free {
        *free -= n;
        true
    } else {
        false
    }
}

/// What: Split the dialog's inner height between rows and the surrounding text.
///
/// Inputs:
/// - `budget`: Inner height of the dialog.
/// - `needs`: Full-size heights.
///
/// Output:
/// - The [`Layout`].
///
/// Details:
/// - Unit rows first get up to half of the dialog (at least one row). The rest goes, in
///   order, to the footer key hint, a one-line intro, the full intro, the "N more" lines
///   and the spacers; whatever is left goes back to the rows. So when the terminal is
///   short the spacers are dropped first, then the indicators, then the intro (shortened
///   before it is dropped), then the footer. The title always carries the position.
fn plan_layout(budget: usize, needs: Needs) -> Layout {
    let reserve = needs.rows.min((budget / 2).max(1)).min(budget);
    let mut free = budget - reserve;
    let footer_h = if needs.footer > 0 && take_rows(&mut free, needs.footer) {
        needs.footer
    } else {
        0
    };
    let (intro, intro_h) = if !take_rows(&mut free, 1) {
        (IntroMode::Hidden, 0)
    } else if needs.intro <= 1 || take_rows(&mut free, needs.intro - 1) {
        (IntroMode::Full, needs.intro.max(1))
    } else {
        (IntroMode::Short, 1)
    };
    let overflow = needs.rows > reserve + free;
    let indicators = overflow && take_rows(&mut free, 2);
    let spacer_count = usize::from(intro_h > 0) + usize::from(footer_h > 0);
    // Without overflow the rows still need their share of `free`; with overflow spacers
    // are only kept when there was room for the indicators too.
    let rows_extra = if overflow { 0 } else { needs.rows - reserve };
    let spacers = spacer_count > 0
        && (!overflow || indicators)
        && free >= rows_extra + spacer_count
        && take_rows(&mut free, spacer_count);
    Layout {
        intro,
        intro_h,
        footer_h,
        spacers,
        indicators,
        unit_h: reserve + free,
    }
}

/// What: Clip text to `width` columns, ending in "…" when it was cut.
///
/// Inputs:
/// - `text`: Text.
/// - `width`: Columns.
///
/// Output:
/// - The text, or its clipped prefix plus an ellipsis.
///
/// Details:
/// - Used for the one-line intro.
fn clip_to_width(text: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.width() <= width {
        return text.to_string();
    }
    let limit = width.saturating_sub(1);
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > limit {
            break;
        }
        used += w;
        out.push(ch);
    }
    let mut out = out.trim_end().to_string();
    if width > 0 {
        out.push('…');
    }
    out
}

/// What: Last scroll offset that still fills the row area.
///
/// Inputs:
/// - `heights`: Wrapped height of each row.
/// - `capacity`: Rows available.
///
/// Output:
/// - Smallest first row such that every following row fits (at most the last row).
///
/// Details:
/// - Clamping `confirm_scroll` to this makes ↑ respond immediately after overscrolling.
fn max_top(heights: &[usize], capacity: usize) -> usize {
    let mut first = heights.len().saturating_sub(1);
    let mut used = heights.last().copied().unwrap_or(0);
    while first > 0 && used + heights[first - 1] <= capacity {
        first -= 1;
        used += heights[first];
    }
    first
}

/// What: Centered dialog rectangle.
///
/// Inputs:
/// - `area`: Full screen area.
/// - `wanted`: Height the content needs, borders included.
///
/// Output:
/// - The dialog rectangle.
///
/// Details:
/// - Keeps a one-row margin above and below on tall terminals; short terminals use the
///   full height so that the unit rows get every available line.
fn dialog_rect(area: Rect, wanted: usize) -> Rect {
    let w = area.width.saturating_sub(8).min(80);
    let max_h = if area.height >= 16 {
        area.height - 2
    } else {
        area.height
    };
    let wanted = u16::try_from(wanted).unwrap_or(u16::MAX);
    let h = wanted.max(8).min(max_h);
    Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    }
}

/// What: Draw the one-line "terminal too small" notice.
///
/// Inputs:
/// - `f`: Frame.
/// - `app`: Translations.
/// - `area`: Full screen area.
///
/// Output:
/// - Clears the area and draws the notice on its first line.
///
/// Details:
/// - No unit is drawn, so the handler ignores Enter in this state.
fn draw_too_small(f: &mut Frame, app: &AppState, area: Rect) {
    let th = theme();
    f.render_widget(Clear, area);
    let line = Rect {
        height: area.height.min(1),
        ..area
    };
    let widget = Paragraph::new(Line::from(Span::styled(
        i18n::t(app, "app.modals.service_restart.too_small"),
        Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
    )))
    .style(Style::default().bg(th.mantle));
    f.render_widget(widget, line);
}

/// What: Block title with the position of the visible rows.
///
/// Inputs:
/// - `app`: Translations.
/// - `anchor`: Screen anchor (list cursor or confirmation offset).
/// - `range`: Visible rows `(first, end)`.
/// - `total`: Number of rows.
///
/// Output:
/// - `Restart services · 15/30` on the list, `Restart services · 1–13 of 30` on the
///   confirmation, the plain title when there are no rows.
///
/// Details:
/// - The title costs no row, so the position stays visible on any terminal height.
fn title_text(app: &AppState, anchor: Anchor, range: (usize, usize), total: usize) -> String {
    if total == 0 {
        return i18n::t(app, "app.modals.service_restart.title");
    }
    match anchor {
        Anchor::Cursor(cursor) => i18n::t_fmt2(
            app,
            "app.modals.service_restart.title_position",
            cursor.min(total - 1) + 1,
            total,
        ),
        Anchor::Top(_) => i18n::t_fmt(
            app,
            "app.modals.service_restart.title_range",
            &[&(range.0 + 1), &range.1, &total],
        ),
    }
}

/// What: Header lines: the intro in the chosen form plus an optional spacer.
///
/// Inputs:
/// - `screen`: Screen content.
/// - `layout`: Chosen layout.
/// - `width`: Inner width.
///
/// Output:
/// - Lines for the header section.
///
/// Details:
/// - The short form is clipped so it never wraps.
fn header_lines(screen: &Screen, layout: &Layout, width: usize) -> Vec<Line<'static>> {
    let text = match layout.intro {
        IntroMode::Hidden => return Vec::new(),
        IntroMode::Short => clip_to_width(&screen.intro, width),
        IntroMode::Full => screen.intro.clone(),
    };
    let mut lines = vec![Line::from(Span::styled(text, screen.intro_style))];
    if layout.spacers {
        lines.push(Line::from(""));
    }
    lines
}

/// What: Result of drawing the dialog, fed back into application state.
///
/// Inputs:
/// - Returned by [`render_service_restart`].
///
/// Output:
/// - Stored by the modal renderer.
///
/// Details:
/// - The key handler does not know the terminal size, so the renderer reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartRender {
    /// No unit row could be shown; Enter must be ignored.
    pub too_small: bool,
    /// `confirm_scroll` clamped to the last offset that still fills the row area.
    pub confirm_scroll: usize,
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
/// - Draws the list, or the critical confirmation screen, and returns a
///   [`RestartRender`] for the caller to store.
///
/// Details:
/// - Each row names the package that caused it, so heuristic matches are explainable.
/// - Unit rows get priority (see [`plan_layout`]); the title always shows the position,
///   so no unit is ever cut off silently. Below [`MIN_DIALOG_HEIGHT`] only a
///   "too small" notice is drawn.
pub fn render_service_restart(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    view: &RestartView<'_>,
) -> RestartRender {
    let screen = if view.confirm_critical {
        confirm_screen(app, view.candidates, view.selected, view.confirm_scroll)
    } else {
        list_screen(app, view.candidates, view.selected, view.cursor)
    };
    let width = usize::from(area.width.saturating_sub(8).min(80).saturating_sub(2));
    let heights: Vec<usize> = screen
        .rows
        .iter()
        .map(|l| wrapped_height(l, width))
        .collect();
    let needs = Needs {
        intro: wrapped_height(&Line::from(screen.intro.as_str()), width),
        footer: lines_height(&screen.footer, width),
        rows: heights.iter().sum(),
    };
    let rect = dialog_rect(area, needs.intro + needs.footer + needs.rows + 4);
    if rect.height < MIN_DIALOG_HEIGHT || width == 0 {
        draw_too_small(f, app, area);
        return RestartRender {
            too_small: true,
            confirm_scroll: view.confirm_scroll,
        };
    }
    let layout = plan_layout(usize::from(rect.height - 2), needs);
    let anchor = match screen.anchor {
        Anchor::Top(scroll) => Anchor::Top(scroll.min(max_top(&heights, layout.unit_h))),
        cursor @ Anchor::Cursor(_) => cursor,
    };
    let range = visible_range(&heights, layout.unit_h, anchor);
    let title = title_text(app, anchor, range, heights.len());
    draw_dialog(f, app, rect, &screen, &layout, range, title);
    RestartRender {
        too_small: false,
        confirm_scroll: match anchor {
            Anchor::Top(scroll) => scroll,
            Anchor::Cursor(_) => view.confirm_scroll,
        },
    }
}

/// What: Draw the block and its header, row and footer sections.
///
/// Inputs:
/// - `f`: Frame.
/// - `app`: Translations.
/// - `rect`: Dialog rectangle.
/// - `screen`: Screen content (rows are consumed by cloning the visible window).
/// - `layout`: Chosen layout.
/// - `range`: Visible rows `(first, end)`.
/// - `title`: Block title.
///
/// Output:
/// - Draws the dialog.
///
/// Details:
/// - Split from [`render_service_restart`] to keep both functions short.
fn draw_dialog(
    f: &mut Frame,
    app: &AppState,
    rect: Rect,
    screen: &Screen,
    layout: &Layout,
    range: (usize, usize),
    title: String,
) {
    let th = theme();
    f.render_widget(Clear, rect);
    let border = if matches!(screen.anchor, Anchor::Top(_)) {
        th.yellow
    } else {
        th.mauve
    };
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(border).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(th.mantle));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let width = usize::from(inner.width);
    let header = header_lines(screen, layout, width);
    let mut footer = Vec::new();
    if layout.footer_h > 0 {
        if layout.spacers {
            footer.push(Line::from(""));
        }
        footer.extend(screen.footer.iter().cloned());
    }
    let to_u16 = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    let footer_h = to_u16(lines_height(&footer, width)).min(inner.height);
    let header_h = to_u16(lines_height(&header, width)).min(inner.height.saturating_sub(footer_h));
    let body_h = inner.height.saturating_sub(header_h + footer_h);
    let section = |y: u16, height: u16| Rect { y, height, ..inner };
    draw_section(f, header, section(inner.y, header_h));
    draw_section(f, footer, section(inner.y + header_h + body_h, footer_h));

    let (first, end) = range;
    let mut body = Vec::new();
    if layout.indicators {
        body.push(more_line(
            app,
            "app.modals.service_restart.more_above",
            first,
        ));
    }
    body.extend(screen.rows[first..end].iter().cloned());
    if layout.indicators {
        body.push(more_line(
            app,
            "app.modals.service_restart.more_below",
            screen.rows.len() - end,
        ));
    }
    draw_section(f, body, section(inner.y + header_h, body_h));
}

#[cfg(test)]
mod tests {
    use super::{RestartRender, RestartView, render_service_restart};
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
        render_view_outcome(size, view).0
    }

    /// What: English test app.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `AppState` with en-US translations.
    ///
    /// Details:
    /// - Shared by the render helpers.
    fn english_app() -> AppState {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app
    }

    /// What: Render a dialog state and keep the renderer's result.
    ///
    /// Inputs:
    /// - `size`: `(width, height)` of the test backend.
    /// - `view`: Dialog state.
    ///
    /// Output:
    /// - Screen text and the [`RestartRender`].
    ///
    /// Details:
    /// - English strings.
    fn render_view_outcome(size: (u16, u16), view: &RestartView<'_>) -> (String, RestartRender) {
        render_with(&english_app(), size, view)
    }

    /// What: Render a dialog state with a prepared app.
    ///
    /// Inputs:
    /// - `app`: App with translations.
    /// - `size`: `(width, height)` of the test backend.
    /// - `view`: Dialog state.
    ///
    /// Output:
    /// - Screen text and the [`RestartRender`].
    ///
    /// Details:
    /// - Lets the height sweeps load the locale file once.
    fn render_with(
        app: &AppState,
        size: (u16, u16),
        view: &RestartView<'_>,
    ) -> (String, RestartRender) {
        let mut terminal = Terminal::new(TestBackend::new(size.0, size.1)).expect("terminal");
        let mut outcome = None;
        terminal
            .draw(|f| {
                let area = f.area();
                outcome = Some(render_service_restart(f, app, area, view));
            })
            .expect("draw");
        let text = crate::ui::modals::post_summary::tests::buffer_text(terminal.backend().buffer());
        (text, outcome.expect("rendered"))
    }

    #[test]
    /// What: An overscrolled confirmation offset is clamped to the last full window.
    ///
    /// Inputs:
    /// - 30 selected Critical rows at 100x24 with `confirm_scroll` 29.
    ///
    /// Output:
    /// - The returned offset is below 29, the last unit is visible, and one step up from
    ///   the clamped offset changes the first visible unit.
    ///
    /// Details:
    /// - Before the clamp, ↑ did nothing until the offset dropped back into range.
    fn overscroll_is_clamped() {
        let rows = many(30, ServiceClass::Critical(CriticalReason::Unknown));
        let selected = vec![true; rows.len()];
        let view = |scroll: usize| RestartView {
            candidates: &rows,
            selected: &selected,
            cursor: 0,
            confirm_critical: true,
            confirm_scroll: scroll,
        };
        let (text, outcome) = render_view_outcome((100, 24), &view(29));
        assert!(outcome.confirm_scroll < 29, "{outcome:?}");
        assert!(text.contains("• unit-30.service"), "{text}");
        let (at_clamp, _) = render_view_outcome((100, 24), &view(outcome.confirm_scroll));
        assert_eq!(text, at_clamp);
        let (one_up, _) = render_view_outcome((100, 24), &view(outcome.confirm_scroll - 1));
        let first = format!("• unit-{:02}.service", outcome.confirm_scroll);
        assert!(one_up.contains(&first), "{one_up}");
        assert!(!at_clamp.contains(&first), "{at_clamp}");
    }

    #[test]
    /// What: The modal renderer records whether the dialog was too small.
    ///
    /// Inputs:
    /// - `Modal::ServiceRestart` with 30 rows, drawn through `render_modals` at heights
    ///   4 and 24.
    ///
    /// Output:
    /// - `service_restart_too_small` is `true` at 4 and `false` at 24.
    ///
    /// Details:
    /// - This is the flag the key handler reads to ignore Enter.
    fn renderer_records_too_small_flag() {
        let mut app = english_app();
        let rows = many(30, ServiceClass::Normal);
        app.modal = crate::state::Modal::ServiceRestart {
            selected: vec![true; rows.len()],
            candidates: rows,
            cursor: 0,
            confirm_critical: false,
            confirm_scroll: 0,
            return_to: Box::new(crate::state::Modal::None),
        };
        for (height, expected) in [(4, true), (24, false)] {
            let mut terminal = Terminal::new(TestBackend::new(100, height)).expect("terminal");
            terminal
                .draw(|f| {
                    let area = f.area();
                    crate::ui::modals::render_modals(f, &mut app, area);
                })
                .expect("draw");
            assert_eq!(app.service_restart_too_small, expected, "height {height}");
        }
    }

    #[test]
    /// What: Print the small-terminal renders used in the review report.
    ///
    /// Inputs:
    /// - 30 Critical units at 100x8 (confirmation), 30 Normal at 100x7 (list), and the
    ///   list at 100x4.
    ///
    /// Output:
    /// - Printed screens; asserts only that each has a unit row or the notice.
    ///
    /// Details:
    /// - Run with `--nocapture` to see the screens.
    fn print_small_renders() {
        let app = english_app();
        let critical = many(30, ServiceClass::Critical(CriticalReason::Unknown));
        let normal = many(30, ServiceClass::Normal);
        let confirm = render_small(&app, &critical, 8, true, 0);
        let list = render_small(&app, &normal, 7, false, 14);
        let tiny = render_small(&app, &normal, 4, false, 0);
        println!(
            "--- 100x8 confirm ---\n{confirm}\n--- 100x7 list ---\n{list}\n--- 100x4 ---\n{tiny}"
        );
        assert!(confirm.contains("• unit-01.service"), "{confirm}");
        assert!(list.contains("› [x] unit-15.service"), "{list}");
        assert!(tiny.contains("Terminal too small"), "{tiny}");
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

    /// What: Render a list or confirmation view of `rows` at `(100, height)`.
    ///
    /// Inputs:
    /// - `app`: App with translations.
    /// - `rows`: Candidates (all selected).
    /// - `height`: Terminal height.
    /// - `confirm`: Whether to draw the confirmation screen.
    /// - `position`: List cursor, or confirmation scroll offset.
    ///
    /// Output:
    /// - Screen text.
    ///
    /// Details:
    /// - Shorthand for the small-terminal tests.
    fn render_small(
        app: &AppState,
        rows: &[ServiceCandidate],
        height: u16,
        confirm: bool,
        position: usize,
    ) -> String {
        let selected = vec![true; rows.len()];
        render_with(
            app,
            (100, height),
            &RestartView {
                candidates: rows,
                selected: &selected,
                cursor: if confirm { 0 } else { position },
                confirm_critical: confirm,
                confirm_scroll: if confirm { position } else { 0 },
            },
        )
        .0
    }

    #[test]
    /// What: On short terminals the list always shows the cursor row and its position.
    ///
    /// Inputs:
    /// - 30 Normal rows at heights 5..=24, the cursor on every row in turn.
    ///
    /// Output:
    /// - The cursor row is drawn and the title shows `cursor/30`.
    ///
    /// Details:
    /// - Regression: header, footer and the "N more" lines were sized first, so at
    ///   height 7 no unit row was left.
    fn list_shows_cursor_row_at_small_heights() {
        let app = english_app();
        let rows = many(30, ServiceClass::Normal);
        for height in 5..=24 {
            for cursor in 0..rows.len() {
                let text = render_small(&app, &rows, height, false, cursor);
                let row = format!("› [x] unit-{:02}.service", cursor + 1);
                assert!(
                    text.contains(&row),
                    "height {height} cursor {cursor}:\n{text}"
                );
                let counter = format!("· {}/30", cursor + 1);
                assert!(text.contains(&counter), "height {height}:\n{text}");
            }
        }
    }

    #[test]
    /// What: On short terminals the confirmation shows units and every unit is reachable.
    ///
    /// Inputs:
    /// - 30 selected Critical rows at heights 5..=24, every scroll offset.
    ///
    /// Output:
    /// - Each screen shows at least one unit and the `of 30` title counter; together the
    ///   offsets show every unit.
    ///
    /// Details:
    /// - Regression: at height 8 the confirmation showed no unit at any offset while the
    ///   second Enter still restarted them.
    fn confirm_reaches_every_unit_at_small_heights() {
        let app = english_app();
        let rows = many(30, ServiceClass::Critical(CriticalReason::Unknown));
        for height in 5..=24 {
            let screens: Vec<String> = (0..rows.len())
                .map(|scroll| render_small(&app, &rows, height, true, scroll))
                .collect();
            for text in &screens {
                assert!(text.contains("• unit-"), "height {height}:\n{text}");
                assert!(text.contains("of 30"), "height {height}:\n{text}");
            }
            for row in &rows {
                let line = format!("• {}", row.unit);
                assert!(
                    screens.iter().any(|s| s.contains(&line)),
                    "height {height}: {} never shown",
                    row.unit
                );
            }
        }
    }

    #[test]
    /// What: Below five rows only a "too small" message is drawn.
    ///
    /// Inputs:
    /// - 30 rows at height 4, list and confirmation.
    ///
    /// Output:
    /// - The message, and no unit row.
    ///
    /// Details:
    /// - The handler ignores Enter in this state (see the events tests).
    fn too_small_terminal_shows_message() {
        let app = english_app();
        let normal = many(30, ServiceClass::Normal);
        let critical = many(30, ServiceClass::Critical(CriticalReason::Unknown));
        for (rows, confirm) in [(&normal, false), (&critical, true)] {
            let text = render_small(&app, rows, 4, confirm, 0);
            assert!(text.contains("Terminal too small"), "{text}");
            assert!(!text.contains("unit-"), "{text}");
        }
    }

    #[test]
    /// What: Empty and one-row dialogs render at every small height without panicking.
    ///
    /// Inputs:
    /// - 0 and 1 rows, heights 1..=8, list and confirmation.
    ///
    /// Output:
    /// - No panic; a single row is shown from height 5 up.
    ///
    /// Details:
    /// - Guards the layout arithmetic at its edges.
    fn tiny_dialogs_do_not_panic() {
        let app = english_app();
        for class in [
            ServiceClass::Normal,
            ServiceClass::Critical(CriticalReason::Unknown),
        ] {
            let confirm = class != ServiceClass::Normal;
            for count in [0, 1] {
                let rows = many(count, class);
                for height in 1..=8 {
                    let text = render_small(&app, &rows, height, confirm, 0);
                    if count == 1 && height >= 5 {
                        assert!(text.contains("unit-01.service"), "height {height}:\n{text}");
                    }
                }
            }
        }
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
