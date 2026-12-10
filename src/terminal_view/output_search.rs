//! ⌘F: a literal search through the output and scrollback, ordered bottom-to-top so the
//! newest matches come first, with all matches shaded and a live match counter.

use std::sync::Arc;

use super::*;

pub(super) struct OutputSearch {
    pub(super) input: Entity<crate::text_input::TextInput>,
    pub(super) matches: Option<SearchMatches>,
    pub(super) message: String,
    last_query: String,
    _changed: Subscription,
    /// The search for what's typed, after [`SEARCH_DELAY`]; replacing it cancels the last one.
    _pending: Option<gpui::Task<()>>,
}

impl OutputSearch {
    pub(super) fn count_label(&self) -> Option<String> {
        let matches = self.matches.as_ref()?;
        Some(matches.count_label())
    }

    pub(super) fn has_matches(&self) -> bool {
        self.matches.as_ref().is_some_and(|m| !m.ranges.is_empty())
    }
}

/// How long ⌘F waits after a keystroke before searching.
const SEARCH_DELAY: std::time::Duration = std::time::Duration::from_millis(120);
/// Cap collected matches so searching a single common character in huge scrollback stays instant.
const MAX_MATCHES: usize = 10_000;

/// All ⌘F matches (ordered bottom-to-top: index 0 is the newest/bottom-most match), along
/// with the scrollback size at the time they were found.
#[derive(Clone)]
pub(super) struct SearchMatches {
    ranges: Arc<Vec<std::ops::RangeInclusive<AlacPoint>>>,
    current: usize,
    capped: bool,
    history_size: usize,
}

impl SearchMatches {
    fn new(
        ranges: Vec<std::ops::RangeInclusive<AlacPoint>>,
        capped: bool,
        term: &Term<Listener>,
    ) -> Self {
        Self {
            ranges: Arc::new(ranges),
            current: 0,
            capped,
            history_size: term.grid().history_size(),
        }
    }

    pub(super) fn count_label(&self) -> String {
        if self.ranges.is_empty() {
            "0 / 0".to_string()
        } else if self.capped {
            format!("{} / {}+", self.current + 1, self.ranges.len())
        } else {
            format!("{} / {}", self.current + 1, self.ranges.len())
        }
    }

    fn shift_range(
        range: &std::ops::RangeInclusive<AlacPoint>,
        shift: i32,
        topmost: Line,
    ) -> Option<std::ops::RangeInclusive<AlacPoint>> {
        let start = AlacPoint::new(range.start().line - shift, range.start().column);
        let end = AlacPoint::new(range.end().line - shift, range.end().column);
        (start.line >= topmost).then_some(start..=end)
    }

    /// Resolves the active match in current grid coordinates.
    pub(super) fn resolve_current<T>(
        &self,
        term: &Term<T>,
    ) -> Option<std::ops::RangeInclusive<AlacPoint>> {
        let shift = term.grid().history_size().checked_sub(self.history_size)? as i32;
        let range = self.ranges.get(self.current)?;
        Self::shift_range(range, shift, term.topmost_line())
    }

    /// Resolves all matches overlapping `[top..=bottom]` plus the active match, in current
    /// grid coordinates.
    pub(super) fn resolve_visible<T>(
        &self,
        term: &Term<T>,
        top: Line,
        bottom: Line,
    ) -> (
        Vec<std::ops::RangeInclusive<AlacPoint>>,
        Option<std::ops::RangeInclusive<AlacPoint>>,
    ) {
        let Some(shift) = term.grid().history_size().checked_sub(self.history_size) else {
            return (Vec::new(), None);
        };
        let shift = shift as i32;
        let topmost = term.topmost_line();
        let active = self
            .ranges
            .get(self.current)
            .and_then(|range| Self::shift_range(range, shift, topmost));
        let visible = self
            .ranges
            .iter()
            .filter_map(|range| Self::shift_range(range, shift, topmost))
            .filter(|range| range.end().line >= top && range.start().line <= bottom)
            .collect();
        (visible, active)
    }
}

fn literal_pattern(query: &str) -> String {
    let mut pattern = String::new();
    for c in query.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

/// Scans `term` from the bottom-right to the top-left, returning non-overlapping matches in
/// bottom-to-top order (newest first) and whether more than `limit` matches exist.
fn collect_matches_bottom_up<T>(
    term: &Term<T>,
    regex: &mut RegexSearch,
    limit: usize,
) -> (Vec<std::ops::RangeInclusive<AlacPoint>>, bool) {
    let top = AlacPoint::new(term.topmost_line(), alacritty_terminal::index::Column(0));
    let mut origin = AlacPoint::new(term.bottommost_line(), term.last_column());
    let mut matches = Vec::new();
    let mut capped = false;
    while let Some(found) = term.regex_search_left(regex, origin, top) {
        if matches.len() >= limit {
            capped = true;
            break;
        }
        let start = *found.start();
        matches.push(found);
        if start == top {
            break;
        }
        let next = term
            .expand_wide(start, Direction::Left)
            .sub(term, Boundary::None, 1);
        if next >= start {
            break;
        }
        origin = next;
    }
    (matches, capped)
}

impl TerminalView {
    pub(super) fn find_output(
        &mut self,
        _: &FindOutput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.is_none() {
            self.completion = None;
            let input = cx.new(|cx| crate::text_input::TextInput::new("Find in output…", cx));
            // A search can go through the whole scrollback, so it waits for a pause in typing.
            let changed = cx.subscribe(&input, |this, _, _: &crate::text_input::Changed, cx| {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SEARCH_DELAY).await;
                    this.update(cx, |this, cx| this.refresh_search(cx)).ok();
                });
                if let Some(search) = &mut this.search {
                    search._pending = Some(task);
                }
            });
            self.search = Some(OutputSearch {
                input,
                matches: None,
                message: String::new(),
                last_query: String::new(),
                _changed: changed,
                _pending: None,
            });
        }
        self.search
            .as_ref()
            .unwrap()
            .input
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        let query = search.input.read(cx).text().to_string();
        search.last_query = query.clone();
        search._pending = None;
        if query.is_empty() {
            search.matches = None;
            search.message.clear();
            cx.notify();
            return;
        }
        let Ok(mut regex) = RegexSearch::new(&literal_pattern(&query)) else {
            search.matches = None;
            search.message = "Search too long".into();
            cx.notify();
            return;
        };
        let term = self.terminal.read(cx).term.clone();
        let mut term = term.lock();
        let (ranges, capped) = collect_matches_bottom_up(&term, &mut regex, MAX_MATCHES);
        let matches = SearchMatches::new(ranges, capped, &term);
        if let Some(first) = matches.resolve_current(&term) {
            term.scroll_to_point(*first.start());
            search.message = "⏎ ↑ · ⇧⏎ ↓ · esc close".into();
        } else {
            search.message = "No matches".into();
        }
        search.matches = Some(matches);
        cx.notify();
    }

    /// Steps through matches in bottom-to-top order: `newer == false` moves up (older, `1/N -> 2/N`),
    /// `newer == true` moves down (newer, `2/N -> 1/N`).
    pub(super) fn step_search(&mut self, newer: bool, cx: &mut Context<Self>) {
        let needs_refresh = self.search.as_ref().is_some_and(|search| {
            let query = search.input.read(cx).text();
            query != search.last_query || search.matches.is_none()
        });
        if needs_refresh {
            self.refresh_search(cx);
            return;
        }
        let Some(search) = &mut self.search else {
            return;
        };
        let Some(matches) = &mut search.matches else {
            return;
        };
        let total = matches.ranges.len();
        if total == 0 {
            return;
        }
        matches.current = if newer {
            (matches.current + total - 1) % total
        } else {
            (matches.current + 1) % total
        };
        let term = self.terminal.read(cx).term.clone();
        let mut term = term.lock();
        if let Some(found) = matches.resolve_current(&term) {
            term.scroll_to_point(*found.start());
            cx.notify();
        } else {
            drop(term);
            self.refresh_search(cx);
        }
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_search_is_literal_and_finds_unicode_across_wrapped_rows() {
        use alacritty_terminal::{index::Column, term::search::RegexSearch};

        let term = search_term("prefix ñ.[x] suffix", 10, 4);
        let mut regex = RegexSearch::new(&super::literal_pattern("ñ.[x]")).unwrap();
        let (matches, capped) = super::collect_matches_bottom_up(&term, &mut regex, 100);
        assert!(!capped);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].start().column, Column(7));
        assert!(matches[0].end().line > matches[0].start().line);

        let mut regex = RegexSearch::new(&super::literal_pattern("ñ.[y]")).unwrap();
        let (matches, _) = super::collect_matches_bottom_up(&term, &mut regex, 100);
        assert!(matches.is_empty());
    }

    #[test]
    fn output_search_orders_bottom_to_top_and_counts_all_matches() {
        use alacritty_terminal::{index::Column, term::search::RegexSearch};

        let term = search_term(
            "match first\r\nother\r\nmatch mid match\r\nmatch last",
            20,
            2,
        );
        let mut regex = RegexSearch::new(&super::literal_pattern("match")).unwrap();
        let (matches, capped) = super::collect_matches_bottom_up(&term, &mut regex, 100);
        assert!(!capped);
        assert_eq!(matches.len(), 4);
        // Bottom-most (newest) match is first, oldest (in scrollback) is last.
        assert!(matches[0].start() > matches[1].start());
        assert!(matches[1].start() > matches[2].start());
        assert!(matches[2].start() > matches[3].start());
        assert!(matches[3].start().line.0 < 0);
        assert_eq!(matches[3].start().column, Column(0));

        // Capped limit stops cleanly and reports `capped = true`.
        let (limited, capped) = super::collect_matches_bottom_up(&term, &mut regex, 2);
        assert!(capped);
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0], matches[0]);
        assert_eq!(limited[1], matches[1]);

        let state = SearchMatches {
            ranges: Arc::new(matches.clone()),
            current: 0,
            capped: false,
            history_size: term.grid().history_size(),
        };
        assert_eq!(state.count_label(), "1 / 4");
        let (visible, active) = state.resolve_visible(&term, Line(0), Line(1));
        // Visible screen rows 0..=1 hold 3 matches (two on row 0, one on row 1); row -2 is in scrollback.
        assert_eq!(visible.len(), 3);
        assert_eq!(active, Some(matches[0].clone()));

        let capped_state = SearchMatches {
            ranges: Arc::new(limited),
            current: 1,
            capped: true,
            history_size: term.grid().history_size(),
        };
        assert_eq!(capped_state.count_label(), "2 / 2+");

        let empty_state = SearchMatches {
            ranges: Arc::new(Vec::new()),
            current: 0,
            capped: false,
            history_size: term.grid().history_size(),
        };
        assert_eq!(empty_state.count_label(), "0 / 0");
    }
}
