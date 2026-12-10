//! Where the line being edited sits in the grid, and text-editor selection and movement on it.

use super::*;

/// Cell of a character on the line being edited: grid line, starting column, and width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CharCell {
    pub(super) line: i32,
    pub(super) column: usize,
    pub(super) width: usize,
}

/// Active selection on the command line being edited, in character indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LineSelection {
    pub(super) buffer: String,
    pub(super) anchor: usize,
    pub(super) head: usize,
}

impl LineSelection {
    pub(super) fn new(buffer: String, anchor: usize, head: usize) -> Option<Self> {
        let len = buffer.chars().count();
        let anchor = anchor.min(len);
        let head = head.min(len);
        (anchor != head).then_some(Self {
            buffer,
            anchor,
            head,
        })
    }

    pub(super) fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub(super) fn text(&self) -> String {
        let range = self.range();
        self.buffer
            .chars()
            .skip(range.start)
            .take(range.len())
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Space,
    Punct,
}

fn char_class(c: char) -> CharClass {
    if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Space
    } else {
        CharClass::Punct
    }
}

/// Previous word boundary from character index `cursor`.
pub(super) fn word_left(text: &str, cursor: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut i = cursor.min(chars.len());
    while i > 0 && char_class(chars[i - 1]) != CharClass::Word {
        i -= 1;
    }
    while i > 0 && char_class(chars[i - 1]) == CharClass::Word {
        i -= 1;
    }
    i
}

/// Next word boundary from character index `cursor`.
pub(super) fn word_right(text: &str, cursor: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = cursor.min(len);
    while i < len && char_class(chars[i]) != CharClass::Word {
        i += 1;
    }
    while i < len && char_class(chars[i]) == CharClass::Word {
        i += 1;
    }
    i
}

/// Contiguous word, whitespace, or punctuation span containing `char_ix`, for double-click.
pub(super) fn word_span_at(text: &str, char_ix: usize) -> Range<usize> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return 0..0;
    }
    let ix = char_ix.min(chars.len() - 1);
    let target = char_class(chars[ix]);
    let mut start = ix;
    while start > 0 && char_class(chars[start - 1]) == target {
        start -= 1;
    }
    let mut end = ix + 1;
    while end < chars.len() && char_class(chars[end]) == target {
        end += 1;
    }
    start..end
}

pub(super) fn char_cells(term: &Term<Listener>, points: &[AlacPoint]) -> Vec<CharCell> {
    points
        .iter()
        .map(|p| CharCell {
            line: p.line.0,
            column: p.column.0,
            width: if term.grid()[*p].flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            },
        })
        .collect()
}

/// Grid cell where character cursor index `cursor` (`0..=cells.len()`) sits.
pub(super) fn cursor_grid_point(
    term: &Term<Listener>,
    cells: &[CharCell],
    cursor: usize,
    columns: usize,
) -> Option<AlacPoint> {
    if let Some(cell) = cells.get(cursor) {
        return Some(AlacPoint::new(
            Line(cell.line),
            alacritty_terminal::index::Column(cell.column),
        ));
    }
    let last = cells.last()?;
    let end_col = last.column + last.width;
    if end_col < columns {
        Some(AlacPoint::new(
            Line(last.line),
            alacritty_terminal::index::Column(end_col),
        ))
    } else if last.line + 1 < term.screen_lines() as i32 {
        Some(AlacPoint::new(
            Line(last.line + 1),
            alacritty_terminal::index::Column(0),
        ))
    } else {
        Some(AlacPoint::new(
            Line(last.line),
            alacritty_terminal::index::Column(columns.saturating_sub(1)),
        ))
    }
}

/// Target character index when moving one row up or down within a (possibly wrapped) command line.
/// At the first row, moving up goes to `0`; at the last row, moving down goes to `cells.len()`.
pub(super) fn vertical_target(cells: &[CharCell], cursor: usize, up: bool) -> usize {
    let Some(first) = cells.first() else {
        return 0;
    };
    let last = cells.last().unwrap();
    let (cur_line, cur_col) = match cells.get(cursor) {
        Some(cell) => (cell.line, cell.column as f32),
        None => (last.line, (last.column + last.width) as f32),
    };
    if up {
        if cur_line <= first.line {
            return 0;
        }
        let target_line = cur_line - 1;
        let min_col = cells
            .iter()
            .find(|c| c.line == target_line)
            .map_or(0., |c| c.column as f32);
        click_target(cells, target_line, cur_col.max(min_col)).unwrap_or(0)
    } else {
        if cur_line >= last.line {
            return cells.len();
        }
        click_target(cells, cur_line + 1, cur_col).unwrap_or(cells.len())
    }
}

/// Where the cursor should land (as a character index) when clicking at `line`, `column`
/// (fractional column). Like in an editor: the right half of a character puts the cursor
/// after it, and a click past the end of a row goes to the end of that row.
/// `None` if the click doesn't land on the line being edited (e.g. on the prompt).
pub(super) fn click_target(cells: &[CharCell], line: i32, column: f32) -> Option<usize> {
    let row: Vec<(usize, &CharCell)> = cells
        .iter()
        .enumerate()
        .filter(|(_, c)| c.line == line)
        .collect();
    let (first_ix, first) = *row.first()?;
    if column < first.column as f32 {
        // Left of the text: on a continuation row, the start of that row; on the
        // first row it's the prompt, which is left alone.
        return (first_ix > 0).then_some(first_ix);
    }
    for (ix, cell) in &row {
        let start = cell.column as f32;
        let end = start + cell.width as f32;
        if column >= start && column < end {
            let right_half = column - start >= cell.width as f32 / 2.;
            return Some(if right_half { ix + 1 } else { *ix });
        }
    }
    let (last_ix, _) = *row.last()?;
    Some(last_ix + 1)
}

/// Grid position of each character on the line being edited, walking back from the
/// cursor. `None` if the cells don't match the text the shell reported.
pub(super) fn locate_input(term: &Term<Listener>, line: &EditLine) -> Option<Vec<AlacPoint>> {
    let grid = term.grid();
    let chars: Vec<char> = line.buffer.chars().collect();
    let cursor = line.cursor.min(chars.len());
    let mut points = vec![AlacPoint::default(); chars.len()];

    let step_back = |point: AlacPoint| -> Option<AlacPoint> {
        let mut prev = point.sub(grid, Boundary::Grid, 1);
        if prev == point {
            return None;
        }
        if grid[prev]
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            let before = prev.sub(grid, Boundary::Grid, 1);
            if before == prev {
                return None;
            }
            prev = before;
        }
        Some(prev)
    };

    let mut point = grid.cursor.point;
    for i in (0..cursor).rev() {
        point = step_back(point)?;
        if grid[point].c != chars[i] {
            return None;
        }
        points[i] = point;
    }

    let mut point = grid.cursor.point;
    for i in cursor..chars.len() {
        if i > cursor {
            let width = if grid[point].flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let next = point.add(grid, Boundary::Grid, width);
            if next == point {
                return None;
            }
            point = next;
            if grid[point].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                point = point.add(grid, Boundary::Grid, 1);
            }
        }
        if point.column.0 >= grid.columns() || grid[point].c != chars[i] {
            return None;
        }
        points[i] = point;
    }
    Some(points)
}

pub(super) fn token_cells(
    buffer: &str,
    tokens: &[Token],
    cells: &[AlacPoint],
) -> HashMap<(i32, usize), TokenKind> {
    let mut map = HashMap::new();
    for (char_ix, (byte_ix, _)) in buffer.char_indices().enumerate() {
        if let Some(token) = tokens.iter().find(|t| t.range.contains(&byte_ix))
            && let Some(&point) = cells.get(char_ix)
        {
            map.insert((point.line.0, point.column.0), token.kind);
        }
    }
    map
}

impl TerminalView {
    /// Drops selection or optimistic cursor state once the shell buffer changes or leaves the prompt.
    pub(super) fn sync_edit_state(&mut self, cx: &App) {
        let terminal = self.terminal.read(cx);
        let line = terminal
            .shell()
            .line
            .as_ref()
            .filter(|_| terminal.at_prompt());
        let Some(line) = line else {
            self.line_selection = None;
            self.pending_cursor = None;
            self.edit_press = None;
            return;
        };
        if self
            .line_selection
            .as_ref()
            .is_some_and(|sel| sel.buffer != line.buffer)
        {
            self.line_selection = None;
        }
        if self
            .pending_cursor
            .as_ref()
            .is_some_and(|(buf, pos)| *buf != line.buffer || *pos == line.cursor)
        {
            self.pending_cursor = None;
        }
    }

    pub(super) fn current_edit(&self, cx: &App) -> Option<EditLine> {
        let terminal = self.terminal.read(cx);
        let mut line = terminal
            .shell()
            .line
            .clone()
            .filter(|_| terminal.at_prompt())?;
        if let Some((buf, pos)) = &self.pending_cursor
            && *buf == line.buffer
        {
            line.cursor = (*pos).min(line.buffer.chars().count());
        }
        Some(line)
    }

    pub(super) fn active_line_selection(&self, cx: &App) -> Option<LineSelection> {
        let terminal = self.terminal.read(cx);
        let line = terminal
            .shell()
            .line
            .as_ref()
            .filter(|_| terminal.at_prompt())?;
        self.line_selection
            .clone()
            .filter(|sel| sel.buffer == line.buffer)
    }

    pub(super) fn take_active_line_selection(&mut self, cx: &App) -> Option<LineSelection> {
        let active = self.active_line_selection(cx);
        self.line_selection = None;
        active
    }

    pub(super) fn clear_edit_selection(&mut self) {
        self.line_selection = None;
        self.pending_cursor = None;
    }

    pub(super) fn set_edit_cursor(&mut self, buffer: &str, target: usize, cx: &mut Context<Self>) {
        let target = target.min(buffer.chars().count());
        self.pending_cursor = Some((buffer.to_string(), target));
        self.selected_block = None;
        self.terminal.update(cx, |t, cx| {
            t.move_line_cursor(target, cx);
        });
    }

    pub(super) fn replace_edit_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.line_selection = None;
        self.pending_cursor = None;
        self.selected_block = None;
        self.terminal.update(cx, |t, cx| {
            t.replace_line_range(range, text, cx);
        });
    }

    pub(super) fn insert_or_replace_input(&mut self, text: &str, cx: &mut Context<Self>) {
        self.pending_cursor = None;
        if let Some(sel) = self.take_active_line_selection(cx) {
            self.replace_edit_range(sel.range(), text, cx);
            return;
        }
        self.terminal
            .update(cx, |t, cx| t.input(text.as_bytes().to_vec(), cx));
    }

    fn vertical_edit_target(&self, head: usize, up: bool, cx: &App) -> usize {
        let terminal = self.terminal.read(cx);
        let Some(shell_line) = terminal
            .shell()
            .line
            .as_ref()
            .filter(|_| terminal.at_prompt())
        else {
            return 0;
        };
        let term = terminal.term.clone();
        let term = term.lock();
        if let Some(points) = locate_input(&term, shell_line) {
            let cells = char_cells(&term, &points);
            if !cells.is_empty() {
                return vertical_target(&cells, head, up);
            }
        }
        if up {
            0
        } else {
            shell_line.buffer.chars().count()
        }
    }

    /// Handles text-editor navigation, selection, and deletion shortcuts on the prompt line.
    pub(super) fn handle_prompt_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(line) = self.current_edit(cx) else {
            return false;
        };
        let m = &keystroke.modifiers;
        let key = keystroke.key.as_str();
        let len = line.buffer.chars().count();
        let selection = self.active_line_selection(cx);
        let head = selection.as_ref().map_or(line.cursor.min(len), |s| s.head);
        let anchor = selection.as_ref().map_or(head, |s| s.anchor);

        let no_mods = !m.control && !m.alt && !m.platform;
        let word_mod = (m.alt && !m.control && !m.platform)
            || (!cfg!(target_os = "macos") && m.control && !m.alt && !m.platform);
        let line_mod = m.platform && !m.alt && !m.control;

        let move_to = match key {
            "left" if line_mod => Some((0, m.shift)),
            "home" if no_mods => Some((0, m.shift)),
            "right" if line_mod => Some((len, m.shift)),
            "end" if no_mods => Some((len, m.shift)),
            "left" if word_mod => Some((word_left(&line.buffer, head), m.shift)),
            "right" if word_mod => Some((word_right(&line.buffer, head), m.shift)),
            "left" if no_mods && m.shift => Some((head.saturating_sub(1), true)),
            "right" if no_mods && m.shift => Some(((head + 1).min(len), true)),
            "left" if no_mods => selection.as_ref().map(|s| (s.range().start, false)),
            "right" if no_mods => selection.as_ref().map(|s| (s.range().end, false)),
            "up" if no_mods && m.shift => Some((self.vertical_edit_target(head, true, cx), true)),
            "down" if no_mods && m.shift => {
                Some((self.vertical_edit_target(head, false, cx), true))
            }
            _ => None,
        };
        if let Some((target, extend)) = move_to {
            self.terminal.read(cx).term.lock().selection = None;
            self.line_selection = if extend {
                LineSelection::new(line.buffer.clone(), anchor, target)
            } else {
                None
            };
            self.set_edit_cursor(&line.buffer, target, cx);
            cx.notify();
            return true;
        }

        if let Some(sel) = &selection {
            if matches!(key, "backspace" | "delete") && (no_mods || word_mod || line_mod) {
                self.replace_edit_range(sel.range(), "", cx);
                cx.notify();
                return true;
            }
            if key == "enter" && no_mods && m.shift {
                self.replace_edit_range(sel.range(), "\n", cx);
                cx.notify();
                return true;
            }
            if key == "escape" && no_mods && !m.shift {
                self.line_selection = None;
                cx.notify();
                return true;
            }
        } else if !m.shift {
            match key {
                "backspace" if line_mod => {
                    if head > 0 {
                        self.replace_edit_range(0..head, "", cx);
                    }
                    return true;
                }
                "delete" if line_mod => {
                    if head < len {
                        self.replace_edit_range(head..len, "", cx);
                    }
                    return true;
                }
                "backspace" if word_mod => {
                    let start = word_left(&line.buffer, head);
                    if start < head {
                        self.replace_edit_range(start..head, "", cx);
                    }
                    return true;
                }
                "delete" if word_mod => {
                    let end = word_right(&line.buffer, head);
                    if head < end {
                        self.replace_edit_range(head..end, "", cx);
                    }
                    return true;
                }
                _ => {}
            }
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(line: i32, start: usize, widths: &[usize]) -> Vec<CharCell> {
        let mut column = start;
        widths
            .iter()
            .map(|&width| {
                let cell = CharCell {
                    line,
                    column,
                    width,
                };
                column += width;
                cell
            })
            .collect()
    }

    #[test]
    fn clicks_land_on_nearest_boundary() {
        // `git push` starting at column 2 (after "❯ ").
        let line = cells(5, 2, &[1; 8]);
        assert_eq!(click_target(&line, 5, 2.2), Some(0));
        assert_eq!(click_target(&line, 5, 2.7), Some(1));
        assert_eq!(click_target(&line, 5, 6.1), Some(4));
        // Past the end goes to the end.
        assert_eq!(click_target(&line, 5, 40.), Some(8));
        // On the prompt or another row: nothing.
        assert_eq!(click_target(&line, 5, 0.5), None);
        assert_eq!(click_target(&line, 4, 3.), None);
    }

    #[test]
    fn handles_wide_chars_and_wrapped_rows() {
        // "a界b": the wide character takes two cells.
        let line = cells(0, 2, &[1, 2, 1]);
        assert_eq!(click_target(&line, 0, 3.4), Some(1));
        assert_eq!(click_target(&line, 0, 4.2), Some(2));
        assert_eq!(click_target(&line, 0, 5.1), Some(2));
        assert_eq!(click_target(&line, 0, 5.7), Some(3));

        // Line wrapped across two rows: 4 characters on row 3 and 2 on row 4.
        let mut wrapped = cells(3, 76, &[1; 4]);
        wrapped.extend(cells(4, 0, &[1; 2]));
        assert_eq!(click_target(&wrapped, 4, 0.2), Some(4));
        assert_eq!(click_target(&wrapped, 4, 10.), Some(6));
    }

    #[test]
    fn empty_line_has_no_target() {
        assert_eq!(click_target(&[], 0, 3.), None);
    }

    #[test]
    fn word_boundaries_and_spans_match_editor_rules() {
        let cmd = "git push --set-upstream origin/main";
        let len = cmd.chars().count();
        assert_eq!(word_left(cmd, len), 31); // before "main"
        assert_eq!(word_left(cmd, 31), 24); // before "origin"
        assert_eq!(word_left(cmd, 24), 15); // before "upstream"
        assert_eq!(word_left(cmd, 15), 11); // before "set"
        assert_eq!(word_left(cmd, 11), 4); // before "push"
        assert_eq!(word_left(cmd, 4), 0); // before "git"
        assert_eq!(word_left(cmd, 0), 0);

        assert_eq!(word_right(cmd, 0), 3); // after "git"
        assert_eq!(word_right(cmd, 3), 8); // after "push"
        assert_eq!(word_right(cmd, 8), 14); // after "set"
        assert_eq!(word_right(cmd, 14), 23); // after "upstream"
        assert_eq!(word_right(cmd, 23), 30); // after "origin"
        assert_eq!(word_right(cmd, 30), len); // after "main"

        assert_eq!(word_span_at(cmd, 5), 4..8); // "push"
        assert_eq!(word_span_at(cmd, 9), 9..11); // "--"
        assert_eq!(word_span_at(cmd, 3), 3..4); // " "
    }

    #[test]
    fn selection_normalizes_and_extracts_utf8_chars() {
        let buf = "echo á界b".to_string();
        assert_eq!(LineSelection::new(buf.clone(), 5, 5), None);
        let backward = LineSelection::new(buf, 8, 5).unwrap();
        assert_eq!(backward.range(), 5..8);
        assert_eq!(backward.text(), "á界b");
    }

    #[test]
    fn vertical_movement_steps_across_wrapped_rows_or_line_ends() {
        // Prompt occupies cols 0..2 on row 3 (`4` chars at cols 2..6), then wraps to row 4 (`3` chars at cols 0..3).
        let mut wrapped = cells(3, 2, &[1; 4]);
        wrapped.extend(cells(4, 0, &[1; 3]));
        // On first row, up goes to start of command.
        assert_eq!(vertical_target(&wrapped, 2, true), 0);
        // On first row at col 3 (char 1), down goes to col 3 on row 4 (end of row 4 = 7).
        assert_eq!(vertical_target(&wrapped, 1, false), 7);
        // On second row at col 1 (char 5), up goes to row 3 (clamped to prompt end = char 0).
        assert_eq!(vertical_target(&wrapped, 5, true), 0);
        // On second row, down goes to end of command.
        assert_eq!(vertical_target(&wrapped, 5, false), 7);
    }
}
