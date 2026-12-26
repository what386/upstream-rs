use std::io::{self, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use console::{AnsiCodeIterator, Key, Term, measure_text_width, style, truncate_str};

const MIN_VISIBLE_ROWS: usize = 1;
const FOOTER_ROWS: usize = 1;

static NO_PAGER: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PagerConfig {
    pub rows: usize,
    pub cols: usize,
}

impl PagerConfig {
    pub fn from_term(term: &Term) -> Self {
        let (rows, cols) = term.size();
        Self {
            rows: rows as usize,
            cols: cols as usize,
        }
    }

    fn content_rows(&self, header_rows: usize) -> usize {
        self.rows
            .saturating_sub(FOOTER_ROWS)
            .saturating_sub(header_rows)
            .max(MIN_VISIBLE_ROWS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagerAction {
    NextLine,
    PreviousLine,
    NextColumn,
    PreviousColumn,
    NextPage,
    PreviousPage,
    Top,
    Bottom,
    Quit,
    Interrupt,
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PagerState {
    top: usize,
    left: usize,
    total_lines: usize,
    visible_rows: usize,
    last_left: usize,
    horizontal_stops: Vec<usize>,
}

impl PagerState {
    fn new(
        total_lines: usize,
        visible_rows: usize,
        max_width: usize,
        visible_cols: usize,
        column_starts: &[usize],
    ) -> Self {
        let last_left = max_width.saturating_sub(visible_cols);
        Self {
            top: 0,
            left: 0,
            total_lines,
            visible_rows: visible_rows.max(MIN_VISIBLE_ROWS),
            last_left,
            horizontal_stops: table_scroll_stops(column_starts, last_left, visible_cols),
        }
    }

    fn last_top(&self) -> usize {
        self.total_lines.saturating_sub(self.visible_rows)
    }

    fn apply(&mut self, action: PagerAction) {
        match action {
            PagerAction::NextLine => {
                self.top = (self.top + 1).min(self.last_top());
            }
            PagerAction::PreviousLine => {
                self.top = self.top.saturating_sub(1);
            }
            PagerAction::NextColumn => {
                let next = self
                    .horizontal_stops
                    .partition_point(|&stop| stop <= self.left);

                self.left = self
                    .horizontal_stops
                    .get(next)
                    .copied()
                    .unwrap_or_else(|| (self.left + 1).min(self.last_left));
            }
            PagerAction::PreviousColumn => {
                let next = self
                    .horizontal_stops
                    .partition_point(|&stop| stop < self.left);

                self.left = self.horizontal_stops[..next]
                    .last()
                    .copied()
                    .unwrap_or_else(|| self.left.saturating_sub(1));
            }
            PagerAction::NextPage => {
                self.top = self
                    .top
                    .saturating_add(self.visible_rows)
                    .min(self.last_top());
            }
            PagerAction::PreviousPage => {
                self.top = self.top.saturating_sub(self.visible_rows);
            }
            PagerAction::Top => {
                self.top = 0;
            }
            PagerAction::Bottom => {
                self.top = self.last_top();
            }
            PagerAction::Quit | PagerAction::Interrupt | PagerAction::Ignore => {}
        }
    }
}

fn table_scroll_stops(
    column_starts: &[usize],
    last_left: usize,
    visible_cols: usize,
) -> Vec<usize> {
    if column_starts.is_empty() {
        return Vec::new();
    }

    let mut stops = vec![0];
    let mut previous = 0;
    let step = visible_cols.saturating_sub(1).max(1);
    for start in column_starts.iter().copied().chain([last_left]) {
        let target = start.min(last_left);
        // Keep oversized cells readable by overlapping their intermediate windows.
        while target.saturating_sub(previous) > visible_cols.max(1) {
            previous += step;
            stops.push(previous);
        }

        if target > previous {
            stops.push(target);
            previous = target;
        }
    }

    stops
}

pub fn set_no_pager(value: bool) {
    NO_PAGER.store(value, Ordering::Relaxed);
}

fn no_pager() -> bool {
    NO_PAGER.load(Ordering::Relaxed)
}

pub fn page_text(title: Option<&str>, text: &str) -> Result<()> {
    page_text_with_header(title, None, text, 0..0)
}

/// Page a listing, alternating only its data lines, leaving headings and footers alone.
pub fn page_listing(title: Option<&str>, text: &str, rows: Range<usize>) -> Result<()> {
    page_text_with_header(title, None, text, rows)
}

#[derive(Clone, Copy)]
struct TableFooter<'a> {
    metadata: &'a str,
    compact_width: Option<usize>,
}

impl TableFooter<'_> {
    fn width(self, terminal_width: usize) -> usize {
        self.compact_width
            .unwrap_or(terminal_width)
            .min(terminal_width)
    }
}

#[derive(Clone, Copy)]
struct TableLayout<'a> {
    footer: TableFooter<'a>,
    width: usize,
    column_starts: &'a [usize],
}

impl<'a> TableLayout<'a> {
    fn new(
        header: &str,
        footer_right: &'a str,
        text: &str,
        verbose: bool,
        column_starts: &'a [usize],
    ) -> Self {
        let width = header
            .lines()
            .chain(text.lines())
            .map(|line| measure_text_width(line.trim_end()))
            .max()
            .unwrap_or_default();

        Self {
            footer: TableFooter {
                metadata: footer_right,
                compact_width: (!verbose).then_some(width),
            },
            width,
            column_starts,
        }
    }
}

/// Page a table whose column starts are sorted offsets in terminal cells.
pub fn page_table(
    header: &str,
    footer_right: &str,
    text: &str,
    verbose: bool,
    column_starts: &[usize],
) -> Result<()> {
    page_text_with_header(
        Some(header),
        Some(TableLayout::new(
            header,
            footer_right,
            text,
            verbose,
            column_starts,
        )),
        text,
        0..usize::MAX,
    )
}

fn page_text_with_header(
    header: Option<&str>,
    table: Option<TableLayout<'_>>,
    text: &str,
    rows: Range<usize>,
) -> Result<()> {
    let footer = table.map(|table| table.footer);
    let separator_width = table.map(|table| table.width);
    if no_pager() {
        print_without_pager(header, text, separator_width, &rows)?;
        print_footer_metadata(footer);
        return Ok(());
    }

    let term = Term::stdout();
    if !term.is_term() {
        print_without_pager(header, text, separator_width, &rows)?;
        print_footer_metadata(footer);
        return Ok(());
    }

    let config = PagerConfig::from_term(&term);
    let page_content = if separator_width.is_some() {
        text.trim_end_matches('\n')
    } else {
        text
    };

    let lines = page_content
        .lines()
        .map(ToString::to_string)
        .collect::<Vec<_>>();

    let header_rows =
        header.map_or(0, |value| value.lines().count()) + usize::from(separator_width.is_some());

    let max_width = max_content_width(header, table.is_some(), &lines);
    let visible_rows = config.content_rows(header_rows);

    if lines.len() <= visible_rows && max_width <= config.cols {
        print_without_pager(header, text, separator_width, &rows)?;
        print_footer_metadata(footer);
        return Ok(());
    }

    page_lines(
        &term,
        header,
        table,
        &lines,
        PagerState::new(
            lines.len(),
            visible_rows,
            max_width,
            config.cols,
            table.map_or(&[], |table| table.column_starts),
        ),
        config.cols,
        &rows,
    )
}

fn print_without_pager(
    header: Option<&str>,
    text: &str,
    separator_width: Option<usize>,
    rows: &Range<usize>,
) -> Result<()> {
    if let Some(header) = header {
        for line in header.lines() {
            println!("{}", style(line).cyan().bold());
        }

        if let Some(width) = separator_width {
            println!("{}", "-".repeat(width));
        }
    }

    for (index, line) in text.split_inclusive('\n').enumerate() {
        // Keep line endings outside the style so resets never spill onto the next row.
        let (line, ending) = match line.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (line, ""),
        };

        print!("{}{ending}", listing_line(line, index, rows));
    }

    io::stdout().flush()?;
    Ok(())
}

fn print_footer_metadata(footer: Option<TableFooter<'_>>) {
    let Some(footer) = footer else {
        return;
    };

    let cols = footer.width(Term::stdout().size().1 as usize);
    println!("{}", footer_line("", Some(footer.metadata), cols));
}

fn page_lines(
    term: &Term,
    header: Option<&str>,
    table: Option<TableLayout<'_>>,
    lines: &[String],
    mut state: PagerState,
    cols: usize,
    rows: &Range<usize>,
) -> Result<()> {
    let mut rendered_lines = 0;

    loop {
        if rendered_lines > 0 {
            clear_rendered_view(term, rendered_lines)?;
        }

        rendered_lines = render_view(term, header, table, lines, &state, cols, rows)?;

        let action = action_for_key(term.read_key_raw()?);
        if action == PagerAction::Quit {
            break;
        }

        if action == PagerAction::Interrupt {
            clear_rendered_view(term, rendered_lines)?;
            crate::application::cancellation::request();
            return Err(crate::application::cancellation::Cancelled.into());
        }

        state.apply(action);
    }

    if rendered_lines > 0 {
        clear_rendered_view(term, rendered_lines)?;
    }

    Ok(())
}

fn render_view(
    term: &Term,
    header: Option<&str>,
    table: Option<TableLayout<'_>>,
    lines: &[String],
    state: &PagerState,
    cols: usize,
    rows: &Range<usize>,
) -> Result<usize> {
    let mut rendered = 0;

    if let Some(header) = header {
        for line in header.lines() {
            let line = if table.is_some() {
                horizontal_window(line, state.left, cols)
            } else {
                truncate_width(line, cols)
            };

            term.write_line(&style(line).cyan().bold().to_string())?;
            rendered += 1;
        }

        if let Some(table) = table {
            term.write_line(&"-".repeat(table.width.saturating_sub(state.left).min(cols)))?;
            rendered += 1;
        }
    }

    for (offset, line) in visible_lines(lines, state).iter().enumerate() {
        let line = horizontal_window(line, state.left, cols);
        term.write_line(&listing_line(&line, state.top + offset, rows))?;
        rendered += 1;
    }

    let footer = table.map(|table| table.footer);
    let show_keys = footer.is_none_or(|footer| footer.compact_width.is_none());
    let footer_width = footer.map_or(cols, |footer| footer.width(cols));
    let footer_right = footer.map(|footer| footer.metadata);
    let footer = footer_line(&footer_text(state, show_keys), footer_right, footer_width);
    term.write_str(&style(footer).dim().to_string())?;
    rendered += 1;

    Ok(rendered)
}

fn listing_line(line: &str, index: usize, rows: &Range<usize>) -> String {
    if rows.contains(&index) && !line.is_empty() {
        super::list_row(line, index - rows.start).to_string()
    } else {
        line.to_owned()
    }
}

fn clear_rendered_view(term: &Term, rendered_lines: usize) -> Result<()> {
    term.clear_line()?;
    if rendered_lines > 1 {
        term.clear_last_lines(rendered_lines - 1)?;
    }

    Ok(())
}

fn visible_lines<'a>(lines: &'a [String], state: &PagerState) -> &'a [String] {
    let end = state
        .top
        .saturating_add(state.visible_rows)
        .min(lines.len());

    &lines[state.top..end]
}

fn footer_text(state: &PagerState, show_keys: bool) -> String {
    let start = if state.total_lines == 0 {
        0
    } else {
        state.top + 1
    };

    let end = state
        .top
        .saturating_add(state.visible_rows)
        .min(state.total_lines);

    let position = format!("-- {start}-{end}/{} --", state.total_lines);
    if show_keys {
        format!("{position} Space/PgDn:next b/PgUp:prev hjkl/arrows:scroll g:top G:bottom q:quit")
    } else {
        position
    }
}

fn footer_line(left: &str, right: Option<&str>, cols: usize) -> String {
    let Some(right) = right else {
        return truncate_width(left, cols);
    };

    let right = truncate_width(right, cols);
    let right_width = measure_text_width(&right);
    if right_width >= cols {
        return right;
    }

    let left_width = cols - right_width - 1;
    let left = truncate_width(left, left_width);
    let padding = left_width.saturating_sub(measure_text_width(&left));
    format!("{left}{:padding$} {right}", "")
}

fn truncate_width(value: &str, cols: usize) -> String {
    truncate_str(value, cols, "").into_owned()
}

fn max_content_width(
    header: Option<&str>,
    scroll_header_horizontally: bool,
    lines: &[String],
) -> usize {
    lines
        .iter()
        .map(|line| measure_text_width(line))
        .chain(if scroll_header_horizontally {
            header
                .into_iter()
                .flat_map(str::lines)
                .map(measure_text_width)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        })
        .max()
        .unwrap_or_default()
}

fn horizontal_window(value: &str, mut left: usize, cols: usize) -> String {
    if left == 0 {
        return truncate_width(value, cols);
    }

    let mut window = String::new();
    for (part, escape) in AnsiCodeIterator::new(value) {
        if escape || left == 0 {
            window.push_str(part);
            continue;
        }

        for (index, ch) in part.char_indices() {
            let width = measure_text_width(ch.encode_utf8(&mut [0; 4]));
            if width > left {
                // Leave space for the part of a wide character cut by the left edge.
                window.push_str(&" ".repeat(width - left));
                window.push_str(&part[index + ch.len_utf8()..]);
                left = 0;
                break;
            }

            left -= width;
            if left == 0 {
                window.push_str(&part[index + ch.len_utf8()..]);
                break;
            }
        }
    }

    truncate_width(&window, cols)
}

fn action_for_key(key: Key) -> PagerAction {
    match key {
        Key::Char('q') | Key::Escape => PagerAction::Quit,
        Key::CtrlC => PagerAction::Interrupt,
        Key::Char(' ') | Key::PageDown => PagerAction::NextPage,
        Key::Char('b') | Key::PageUp => PagerAction::PreviousPage,
        Key::Char('j') | Key::ArrowDown | Key::Enter => PagerAction::NextLine,
        Key::Char('k') | Key::ArrowUp => PagerAction::PreviousLine,
        Key::Char('h') | Key::ArrowLeft => PagerAction::PreviousColumn,
        Key::Char('l') | Key::ArrowRight => PagerAction::NextColumn,
        Key::Char('g') | Key::Home => PagerAction::Top,
        Key::Char('G') | Key::End => PagerAction::Bottom,
        _ => PagerAction::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PagerAction, PagerState, TableLayout, action_for_key, footer_line, footer_text,
        horizontal_window, max_content_width, page_text, visible_lines,
    };
    use console::Key;

    fn lines(count: usize) -> Vec<String> {
        (1..=count).map(|line| format!("line {line}")).collect()
    }

    #[test]
    fn next_and_previous_page_clamp_to_bounds() {
        let mut state = PagerState::new(10, 3, 10, 10, &[]);
        state.apply(PagerAction::NextPage);
        assert_eq!(state.top, 3);
        state.apply(PagerAction::NextPage);
        assert_eq!(state.top, 6);
        state.apply(PagerAction::NextPage);
        assert_eq!(state.top, 7);
        state.apply(PagerAction::PreviousPage);
        assert_eq!(state.top, 4);
        state.apply(PagerAction::PreviousPage);
        assert_eq!(state.top, 1);
        state.apply(PagerAction::PreviousPage);
        assert_eq!(state.top, 0);
    }

    #[test]
    fn line_navigation_clamps_to_bounds() {
        let mut state = PagerState::new(4, 2, 10, 10, &[]);
        state.apply(PagerAction::PreviousLine);
        assert_eq!(state.top, 0);
        state.apply(PagerAction::NextLine);
        state.apply(PagerAction::NextLine);
        state.apply(PagerAction::NextLine);
        assert_eq!(state.top, 2);
    }

    #[test]
    fn horizontal_navigation_clamps_to_bounds() {
        let mut state = PagerState::new(1, 2, 12, 5, &[]);
        state.apply(PagerAction::PreviousColumn);
        assert_eq!(state.left, 0);
        for _ in 0..20 {
            state.apply(PagerAction::NextColumn);
        }

        assert_eq!(state.left, 7);
        state.apply(PagerAction::PreviousColumn);
        assert_eq!(state.left, 6);
    }

    #[test]
    fn table_navigation_moves_between_columns_and_clamps_to_the_right_edge() {
        let mut state = PagerState::new(1, 2, 38, 20, &[0, 6, 15, 29]);
        for offset in [6, 15, 18, 18] {
            state.apply(PagerAction::NextColumn);
            assert_eq!(state.left, offset);
        }

        for offset in [15, 6, 0, 0] {
            state.apply(PagerAction::PreviousColumn);
            assert_eq!(state.left, offset);
        }
    }

    #[test]
    fn table_navigation_keeps_the_middle_of_wide_cells_reachable() {
        let mut state = PagerState::new(1, 2, 36, 10, &[0, 25]);
        for offset in [9, 18, 25, 26] {
            state.apply(PagerAction::NextColumn);
            assert_eq!(state.left, offset);
        }

        for offset in [25, 18, 9, 0] {
            state.apply(PagerAction::PreviousColumn);
            assert_eq!(state.left, offset);
        }
    }

    #[test]
    fn top_and_bottom_jump_to_expected_offsets() {
        let mut state = PagerState::new(10, 4, 10, 10, &[]);
        state.apply(PagerAction::Bottom);
        assert_eq!(state.top, 6);
        state.apply(PagerAction::Top);
        assert_eq!(state.top, 0);
    }

    #[test]
    fn visible_lines_returns_current_window() {
        let lines = lines(5);
        let mut state = PagerState::new(lines.len(), 2, 10, 10, &[]);
        state.apply(PagerAction::NextPage);
        assert_eq!(visible_lines(&lines, &state), &lines[2..4]);
    }

    #[test]
    fn footer_describes_visible_range() {
        let mut state = PagerState::new(12, 5, 10, 10, &[]);
        state.apply(PagerAction::NextPage);
        assert!(footer_text(&state, true).starts_with("-- 6-10/12 --"));
        assert_eq!(footer_text(&state, false), "-- 6-10/12 --");
    }

    #[test]
    fn footer_metadata_is_right_aligned() {
        let footer = footer_line("-- 1-5/12 --", Some("Packages (12)"), 40);
        assert_eq!(footer.chars().count(), 40);
        assert!(footer.ends_with("Packages (12)"));
    }

    #[test]
    fn compact_table_separator_and_footer_use_content_width() {
        let table = TableLayout::new(
            "ID  Name      ",
            "Packages (1)",
            "a   tool.exe  \n",
            false,
            &[0, 4],
        );

        assert_eq!(table.width, 12);
        assert_eq!(table.footer.width(80), table.width);
        assert_eq!(table.footer.width(8), 8);
    }

    #[test]
    fn max_content_width_includes_scrollable_header() {
        let lines = vec!["short".to_string()];

        assert_eq!(
            max_content_width(Some("a much longer header"), true, &lines),
            20
        );

        assert_eq!(
            max_content_width(Some("a much longer header"), false, &lines),
            5
        );
    }

    #[test]
    fn scrolling_and_clipping_keep_color_and_hyperlink_sequences_intact() {
        let line = "\x1b[38;5;214m\x1b]8;;https://example.test\x1b\\abcdef\x1b]8;;\x1b\\\x1b[0m";
        assert_eq!(max_content_width(Some(line), true, &[]), 6);
        assert_eq!(
            horizontal_window(line, 2, 2),
            "\x1b[38;5;214m\x1b]8;;https://example.test\x1b\\cd\x1b]8;;\x1b\\\x1b[0m"
        );

        assert_eq!(horizontal_window("a界bc", 2, 2), " b");
    }

    #[test]
    fn maps_less_like_keys_to_actions() {
        assert_eq!(action_for_key(Key::Char('q')), PagerAction::Quit);
        assert_eq!(action_for_key(Key::Char(' ')), PagerAction::NextPage);
        assert_eq!(action_for_key(Key::Char('b')), PagerAction::PreviousPage);
        assert_eq!(action_for_key(Key::Char('j')), PagerAction::NextLine);
        assert_eq!(action_for_key(Key::Char('k')), PagerAction::PreviousLine);
        assert_eq!(action_for_key(Key::Char('h')), PagerAction::PreviousColumn);
        assert_eq!(action_for_key(Key::Char('l')), PagerAction::NextColumn);
        assert_eq!(action_for_key(Key::ArrowLeft), PagerAction::PreviousColumn);
        assert_eq!(action_for_key(Key::ArrowRight), PagerAction::NextColumn);
        assert_eq!(action_for_key(Key::Char('g')), PagerAction::Top);
        assert_eq!(action_for_key(Key::Char('G')), PagerAction::Bottom);
        assert_eq!(action_for_key(Key::Unknown), PagerAction::Ignore);
    }

    #[test]
    #[ignore = "manual pager smoke test; run with --ignored --nocapture in a terminal"]
    fn manual_force_pager() {
        let mut text = String::new();
        for index in 1..=160 {
            text.push_str(&format!(
                "{index:03}  This is a manually generated pager test line with enough content to exercise truncation and navigation.\n"
            ));
        }

        page_text(Some("Manual pager smoke test"), &text).expect("pager should run");
    }
}
