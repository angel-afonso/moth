//! Text field for the pickers and panels, with cursor movement, selection, word/line
//! shortcuts, clipboard, mouse drag, IME, single-line horizontal scroll and optional
//! auto-growing multiline wrapping.

use std::{cell::RefCell, ops::Range, panic::Location, rc::Rc};

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element,
    ElementId, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, ShapedLine, SharedString, Style,
    TextAlign, TextRun, UTF16Selection, Window, WrappedLine, actions, div, fill, point, prelude::*,
    px, relative, size,
};

use crate::{
    theme::{UI_FONT_FAMILY, font},
    tokens::TokensExt,
};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        Home,
        End,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectToStart,
        SelectToEnd,
        SelectAll,
        Newline,
        Copy,
        Cut,
        Paste,
        DeleteToStart,
        DeleteToEnd,
        DeleteWordLeft,
        DeleteWordRight
    ]
);

pub fn init(cx: &mut App) {
    let ctx = Some("TextInput");
    let multi = Some("TextInputMultiline");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("alt-left", WordLeft, ctx),
        KeyBinding::new("alt-right", WordRight, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("alt-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("alt-shift-right", SelectWordRight, ctx),
        KeyBinding::new("shift-home", SelectToStart, ctx),
        KeyBinding::new("shift-end", SelectToEnd, ctx),
        KeyBinding::new("secondary-a", SelectAll, ctx),
        KeyBinding::new("secondary-c", Copy, ctx),
        KeyBinding::new("secondary-x", Cut, ctx),
        KeyBinding::new("secondary-v", Paste, ctx),
        KeyBinding::new("ctrl-u", DeleteToStart, ctx),
        KeyBinding::new("ctrl-k", DeleteToEnd, ctx),
        KeyBinding::new("alt-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("alt-delete", DeleteWordRight, ctx),
        KeyBinding::new("ctrl-w", DeleteWordLeft, ctx),
        KeyBinding::new("up", Up, multi),
        KeyBinding::new("down", Down, multi),
        KeyBinding::new("shift-up", SelectUp, multi),
        KeyBinding::new("shift-down", SelectDown, multi),
        KeyBinding::new("shift-enter", Newline, multi),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-left", Home, ctx),
            KeyBinding::new("cmd-right", End, ctx),
            KeyBinding::new("ctrl-a", Home, ctx),
            KeyBinding::new("ctrl-e", End, ctx),
            KeyBinding::new("cmd-shift-left", SelectToStart, ctx),
            KeyBinding::new("cmd-shift-right", SelectToEnd, ctx),
            KeyBinding::new("cmd-backspace", DeleteToStart, ctx),
            KeyBinding::new("cmd-delete", DeleteToEnd, ctx),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-left", WordLeft, ctx),
            KeyBinding::new("ctrl-right", WordRight, ctx),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, ctx),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, ctx),
            KeyBinding::new("ctrl-backspace", DeleteWordLeft, ctx),
            KeyBinding::new("ctrl-delete", DeleteWordRight, ctx),
        ]);
    }
}

/// Emitted whenever the text changes.
pub struct Changed;

const LINE_HEIGHT: Pixels = px(22.);
const CARET_WIDTH: Pixels = px(1.5);

#[derive(Clone, Debug)]
struct VisualRow {
    /// Byte offsets in `text` covered by this visual row.
    byte_start: usize,
    byte_end: usize,
    /// True on the last visual row of a `\n`-delimited paragraph.
    is_last_in_para: bool,
    /// Top y coordinate relative to the content origin.
    y: Pixels,
    /// Width of text drawn on this visual row.
    width: Pixels,
    /// `(byte_offset, local_x)` for each character boundary on this visual row.
    boundaries: Vec<(usize, Pixels)>,
}

#[derive(Default)]
struct HitLayout {
    origin: Point<Pixels>,
    scroll_x: Pixels,
    max_scroll_x: Pixels,
    scroll_y: Pixels,
    max_scroll_y: Pixels,
    rows: Vec<VisualRow>,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    text: String,
    /// Cursor position in bytes.
    cursor: usize,
    /// Selection anchor in bytes, when non-empty (`anchor != cursor`).
    anchor: Option<usize>,
    marked: Option<Range<usize>>,
    placeholder: SharedString,
    font_size: Pixels,
    /// `None`: single-line with horizontal scroll. `Some(n)`: wrapping textarea up to `n` rows.
    max_lines: Option<usize>,
    layout: Rc<RefCell<HitLayout>>,
    dragging: bool,
    follow_cursor: bool,
    preferred_x: Option<Pixels>,
}

impl EventEmitter<Changed> for TextInput {}

fn max_scroll_x(content_width: Pixels, viewport_width: Pixels, caret_width: Pixels) -> Pixels {
    if viewport_width <= px(0.) {
        return px(0.);
    }
    (content_width + caret_width - viewport_width).max(px(0.))
}

fn next_scroll_x(
    scroll_x: Pixels,
    cursor_x: Pixels,
    line_width: Pixels,
    viewport_width: Pixels,
    caret_width: Pixels,
) -> Pixels {
    if viewport_width <= px(0.) {
        return px(0.);
    }
    let max_scroll = max_scroll_x(line_width.max(cursor_x), viewport_width, caret_width);
    let mut next = scroll_x.clamp(px(0.), max_scroll);
    if cursor_x < next {
        next = cursor_x;
    } else if cursor_x + caret_width > next + viewport_width {
        next = cursor_x + caret_width - viewport_width;
    }
    next.clamp(px(0.), max_scroll)
}

fn max_scroll_y(content_height: Pixels, viewport_height: Pixels) -> Pixels {
    if viewport_height <= px(0.) {
        return px(0.);
    }
    (content_height - viewport_height).max(px(0.))
}

fn next_scroll_y(
    scroll_y: Pixels,
    cursor_y: Pixels,
    content_height: Pixels,
    viewport_height: Pixels,
    line_height: Pixels,
) -> Pixels {
    if viewport_height <= px(0.) {
        return px(0.);
    }
    let max_scroll = max_scroll_y(content_height.max(cursor_y + line_height), viewport_height);
    let mut next = scroll_y.clamp(px(0.), max_scroll);
    if cursor_y < next {
        next = cursor_y;
    } else if cursor_y + line_height > next + viewport_height {
        next = cursor_y + line_height - viewport_height;
    }
    next.clamp(px(0.), max_scroll)
}

fn closest_boundary_x(boundaries: &[(usize, Pixels)], target_x: Pixels, fallback: usize) -> usize {
    boundaries
        .iter()
        .min_by(|(_, a), (_, b)| {
            ((*a - target_x).abs())
                .partial_cmp(&(*b - target_x).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(fallback, |(ix, _)| *ix)
}

fn hit_offset_for_point(
    rows: &[VisualRow],
    origin: Point<Pixels>,
    scroll_x: Pixels,
    scroll_y: Pixels,
    position: Point<Pixels>,
    fallback: usize,
) -> usize {
    if rows.is_empty() {
        return fallback;
    }
    let local_x = position.x - origin.x + scroll_x;
    let row = if rows.len() == 1 {
        &rows[0]
    } else {
        let local_y = position.y - origin.y + scroll_y;
        let row_ix = (f32::from(local_y) / f32::from(LINE_HEIGHT))
            .floor()
            .clamp(0., (rows.len() - 1) as f32) as usize;
        &rows[row_ix]
    };
    closest_boundary_x(&row.boundaries, local_x, row.byte_end)
}

fn row_index_for_cursor(rows: &[VisualRow], cursor: usize) -> usize {
    for (ix, row) in rows.iter().enumerate() {
        let in_row = if row.is_last_in_para {
            cursor >= row.byte_start && cursor <= row.byte_end
        } else {
            cursor >= row.byte_start && cursor < row.byte_end
        };
        if in_row {
            return ix;
        }
    }
    rows.len().saturating_sub(1)
}

fn cursor_position_in_rows(rows: &[VisualRow], cursor: usize) -> Point<Pixels> {
    if rows.is_empty() {
        return point(px(0.), px(0.));
    }
    let row = &rows[row_index_for_cursor(rows, cursor)];
    let x = row
        .boundaries
        .iter()
        .find(|(ix, _)| *ix == cursor)
        .map_or(px(0.), |(_, x)| *x);
    point(x, row.y)
}

fn selection_rects_for_rows(
    rows: &[VisualRow],
    selection: Range<usize>,
) -> Vec<(Pixels, Pixels, Pixels)> {
    let mut rects = Vec::new();
    for row in rows {
        if selection.end <= row.byte_start || selection.start > row.byte_end {
            continue;
        }
        if selection.start == row.byte_end
            && (!row.is_last_in_para || selection.end <= row.byte_end)
        {
            continue;
        }
        let start_ix = selection.start.max(row.byte_start);
        let end_ix = selection.end.min(row.byte_end);
        let x0 = if start_ix <= row.byte_start {
            px(0.)
        } else {
            row.boundaries
                .iter()
                .find(|(ix, _)| *ix == start_ix)
                .map_or(px(0.), |(_, x)| *x)
        };
        let mut x1 = if end_ix >= row.byte_end {
            row.width
        } else {
            row.boundaries
                .iter()
                .find(|(ix, _)| *ix == end_ix)
                .map_or(row.width, |(_, x)| *x)
        };
        if row.is_last_in_para && selection.end > row.byte_end {
            x1 += px(6.);
        }
        if x1 > x0 {
            rects.push((row.y, x0, x1));
        }
    }
    rects
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_left_byte(text: &str, offset: usize) -> usize {
    let mut iter = text[..offset.min(text.len())]
        .char_indices()
        .rev()
        .peekable();
    while iter.peek().is_some_and(|(_, c)| !is_word_char(*c)) {
        iter.next();
    }
    let mut pos = iter.peek().map_or(0, |(i, c)| i + c.len_utf8());
    while let Some(&(i, c)) = iter.peek() {
        if !is_word_char(c) {
            break;
        }
        pos = i;
        iter.next();
    }
    pos
}

fn word_right_byte(text: &str, offset: usize) -> usize {
    let start = offset.min(text.len());
    let mut iter = text[start..].char_indices().peekable();
    while iter.peek().is_some_and(|(_, c)| !is_word_char(*c)) {
        iter.next();
    }
    while iter.peek().is_some_and(|(_, c)| is_word_char(*c)) {
        iter.next();
    }
    iter.peek().map_or(text.len(), |(i, _)| start + i)
}

fn paragraph_runs(
    para_start: usize,
    para_len: usize,
    empty: bool,
    marked: Option<&Range<usize>>,
    color: Hsla,
) -> Vec<TextRun> {
    let base = |len: usize| TextRun {
        len,
        font: font(UI_FONT_FAMILY),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    if empty || para_len == 0 {
        return vec![base(para_len)];
    }
    let Some(range) = marked else {
        return vec![base(para_len)];
    };
    let para_end = para_start + para_len;
    let mark_start = range.start.max(para_start);
    let mark_end = range.end.min(para_end);
    if mark_start >= mark_end {
        return vec![base(para_len)];
    }
    let local_start = mark_start - para_start;
    let local_end = mark_end - para_start;
    let mut runs = Vec::new();
    if local_start > 0 {
        runs.push(base(local_start));
    }
    runs.push(TextRun {
        underline: Some(gpui::UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        ..base(local_end - local_start)
    });
    if local_end < para_len {
        runs.push(base(para_len - local_end));
    }
    runs
}

fn shape_paragraphs(
    display_text: &str,
    empty: bool,
    marked: Option<&Range<usize>>,
    color: Hsla,
    font_size: Pixels,
    wrap_width: Pixels,
    window: &mut Window,
) -> Vec<(usize, WrappedLine)> {
    let mut result = Vec::new();
    let mut offset = 0;
    for para in display_text.split('\n') {
        let runs = paragraph_runs(offset, para.len(), empty, marked, color);
        let shaped = window
            .text_system()
            .shape_text(
                SharedString::from(para.to_string()),
                font_size,
                &runs,
                Some(wrap_width),
                None,
            )
            .ok()
            .and_then(|mut lines| lines.pop())
            .unwrap_or_default();
        result.push((offset, shaped));
        offset += para.len() + 1;
    }
    result
}

fn build_multiline_rows(
    paragraphs: &[(usize, WrappedLine)],
    raw_text: &str,
    empty: bool,
) -> Vec<VisualRow> {
    let mut rows = Vec::new();
    let mut y = px(0.);
    for (para_start, wrapped) in paragraphs {
        let unwrapped = &wrapped.unwrapped_layout;
        let para_len = wrapped.len();
        let mut splits = Vec::with_capacity(wrapped.wrap_boundaries().len() + 1);
        let mut prev = 0;
        for wb in wrapped.wrap_boundaries() {
            if let Some(run) = unwrapped.runs.get(wb.run_ix)
                && let Some(glyph) = run.glyphs.get(wb.glyph_ix)
            {
                let ix = glyph.index.clamp(prev, para_len);
                if ix > prev {
                    splits.push(ix);
                    prev = ix;
                }
            }
        }
        splits.push(para_len);

        let total_subrows = splits.len();
        let mut sub_start = 0;
        for (sub_ix, &sub_end) in splits.iter().enumerate() {
            let is_last_in_para = sub_ix + 1 == total_subrows;
            let row_start_x = unwrapped.x_for_index(sub_start);
            let row_end_x = unwrapped.x_for_index(sub_end);
            let width = (row_end_x - row_start_x).max(px(0.));
            let boundaries = if empty {
                Vec::new()
            } else {
                let slice_start = para_start + sub_start;
                let slice_end = (para_start + sub_end).min(raw_text.len());
                let slice = raw_text.get(slice_start..slice_end).unwrap_or("");
                slice
                    .char_indices()
                    .map(|(rel, _)| {
                        let local = sub_start + rel;
                        let x = (unwrapped.x_for_index(local) - row_start_x).max(px(0.));
                        (para_start + local, x)
                    })
                    .chain([(slice_end, width)])
                    .collect()
            };
            rows.push(VisualRow {
                byte_start: para_start + sub_start,
                byte_end: para_start + sub_end,
                is_last_in_para,
                y,
                width,
                boundaries,
            });
            y += LINE_HEIGHT;
            sub_start = sub_end;
        }
    }
    rows
}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: String::new(),
            cursor: 0,
            anchor: None,
            marked: None,
            placeholder: placeholder.into(),
            font_size: px(14.),
            max_lines: None,
            layout: Rc::new(RefCell::new(HitLayout::default())),
            dragging: false,
            follow_cursor: true,
            preferred_x: None,
        }
    }

    /// Makes the field wrap text and grow vertically like a textarea, up to `max_lines` rows
    /// before scrolling vertically.
    pub fn multiline(mut self, max_lines: usize) -> Self {
        self.max_lines = Some(max_lines.max(1));
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into();
        self.cursor = self.text.len();
        self.anchor = None;
        self.marked = None;
        self.follow_cursor = true;
        self.preferred_x = None;
        cx.emit(Changed);
        cx.notify();
    }

    fn selection_range(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?.min(self.text.len());
        let cursor = self.cursor.min(self.text.len());
        (anchor != cursor).then(|| anchor.min(cursor)..anchor.max(cursor))
    }

    fn move_to(&mut self, target: usize, extend: bool, cx: &mut Context<Self>) {
        let target = target.min(self.text.len());
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            self.anchor = (anchor != target).then_some(anchor);
        } else {
            self.anchor = None;
        }
        self.cursor = target;
        self.follow_cursor = true;
        self.preferred_x = None;
        cx.notify();
    }

    fn move_vertical(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let (target, next_preferred) = {
            let layout = self.layout.borrow();
            if layout.rows.is_empty() {
                return;
            }
            let row_ix = row_index_for_cursor(&layout.rows, self.cursor);
            let cur_pos = cursor_position_in_rows(&layout.rows, self.cursor);
            let target_x = self.preferred_x.unwrap_or(cur_pos.x);
            let next_row = row_ix as isize + delta;
            if next_row < 0 {
                (0, None)
            } else if next_row >= layout.rows.len() as isize {
                (self.text.len(), None)
            } else {
                let row = &layout.rows[next_row as usize];
                let fallback = if delta < 0 {
                    row.byte_start
                } else {
                    row.byte_end
                };
                (
                    closest_boundary_x(&row.boundaries, target_x, fallback),
                    Some(target_x),
                )
            }
        };
        let target = target.min(self.text.len());
        if extend {
            let anchor = self.anchor.unwrap_or(self.cursor);
            self.anchor = (anchor != target).then_some(anchor);
        } else {
            self.anchor = None;
        }
        self.cursor = target;
        self.follow_cursor = true;
        self.preferred_x = next_preferred;
        cx.notify();
    }

    fn replace(&mut self, range: Range<usize>, new_text: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), new_text);
        self.cursor = range.start + new_text.len();
        self.anchor = None;
        self.follow_cursor = true;
        self.preferred_x = None;
        cx.emit(Changed);
        cx.notify();
    }

    fn delete_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(range) = self.selection_range() {
            self.replace(range, "", cx);
            return true;
        }
        false
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        self.text[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text[offset..]
            .chars()
            .next()
            .map_or(offset, |c| offset + c.len_utf8())
    }

    fn line_start(&self, offset: usize) -> usize {
        if self.max_lines.is_none() {
            return 0;
        }
        self.text[..offset.min(self.text.len())]
            .rfind('\n')
            .map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        if self.max_lines.is_none() {
            return self.text.len();
        }
        let start = offset.min(self.text.len());
        self.text[start..]
            .find('\n')
            .map_or(self.text.len(), |i| start + i)
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if self.delete_selection(cx) {
            return;
        }
        if self.cursor > 0 {
            let start = self.prev_boundary(self.cursor);
            self.replace(start..self.cursor, "", cx);
        }
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if self.delete_selection(cx) {
            return;
        }
        if self.cursor < self.text.len() {
            let end = self.next_boundary(self.cursor);
            self.replace(self.cursor..end, "", cx);
        }
    }

    fn delete_to_start(&mut self, _: &DeleteToStart, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection(cx) {
            let start = self.line_start(self.cursor);
            self.replace(start..self.cursor, "", cx);
        }
    }

    fn delete_to_end(&mut self, _: &DeleteToEnd, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection(cx) {
            let end = self.line_end(self.cursor);
            self.replace(self.cursor..end, "", cx);
        }
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection(cx) {
            let start = word_left_byte(&self.text, self.cursor);
            self.replace(start..self.cursor, "", cx);
        }
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection(cx) {
            let end = word_right_byte(&self.text, self.cursor);
            self.replace(self.cursor..end, "", cx);
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let target = match self.selection_range() {
            Some(range) => range.start,
            None => self.prev_boundary(self.cursor),
        };
        self.move_to(target, false, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let target = match self.selection_range() {
            Some(range) => range.end,
            None => self.next_boundary(self.cursor),
        };
        self.move_to(target, false, cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, false, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, true, cx);
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if self.max_lines.is_some() {
            let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
            self.replace(range, "\n", cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_left_byte(&self.text, self.cursor), false, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_right_byte(&self.text, self.cursor), false, cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor), false, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor), false, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.prev_boundary(self.cursor), true, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_boundary(self.cursor), true, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_left_byte(&self.text, self.cursor), true, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_right_byte(&self.text, self.cursor), true, cx);
    }

    fn select_to_start(&mut self, _: &SelectToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor), true, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor), true, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if !self.text.is_empty() {
            self.anchor = Some(0);
            self.cursor = self.text.len();
            self.follow_cursor = true;
            self.preferred_x = None;
            cx.notify();
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.selection_range() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[range].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.selection_range() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text[range.clone()].to_string(),
            ));
            self.replace(range, "", cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let inserted = if self.max_lines.is_some() {
                text.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                text.lines().next().unwrap_or_default().to_string()
            };
            let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
            self.replace(range, &inserted, cx);
        }
    }

    fn offset_for_point(&self, position: Point<Pixels>) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let layout = self.layout.borrow();
        hit_offset_for_point(
            &layout.rows,
            layout.origin,
            layout.scroll_x,
            layout.scroll_y,
            position,
            self.text.len(),
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        let target = self.offset_for_point(event.position);
        if event.click_count >= 3 {
            self.select_all(&SelectAll, window, cx);
            self.dragging = false;
        } else if event.click_count == 2 && !self.text.is_empty() {
            let left = word_left_byte(&self.text, self.next_boundary(target.min(self.text.len())));
            let right = word_right_byte(&self.text, left);
            self.anchor = (left != right).then_some(left);
            self.cursor = right;
            self.dragging = false;
            self.follow_cursor = true;
            self.preferred_x = None;
            cx.notify();
        } else {
            self.dragging = true;
            self.move_to(target, event.modifiers.shift, cx);
        }
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging && event.pressed_button == Some(MouseButton::Left) {
            let target = self.offset_for_point(event.position);
            self.move_to(target, true, cx);
        }
    }

    fn scroll_wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.max_lines.is_some() {
            let delta_y = match event.delta {
                ScrollDelta::Pixels(p) => p.y,
                ScrollDelta::Lines(p) => LINE_HEIGHT * p.y,
            };
            if delta_y == px(0.) {
                return;
            }
            let mut layout = self.layout.borrow_mut();
            if layout.max_scroll_y <= px(0.) {
                return;
            }
            let next = (layout.scroll_y - delta_y).clamp(px(0.), layout.max_scroll_y);
            if next != layout.scroll_y {
                layout.scroll_y = next;
                self.follow_cursor = false;
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        let delta_x = match event.delta {
            ScrollDelta::Pixels(p) => {
                if p.x != px(0.) {
                    p.x
                } else if event.modifiers.shift {
                    p.y
                } else {
                    px(0.)
                }
            }
            ScrollDelta::Lines(p) => {
                let x = if p.x != 0. {
                    p.x
                } else if event.modifiers.shift {
                    p.y
                } else {
                    0.
                };
                self.font_size * x
            }
        };
        if delta_x == px(0.) {
            return;
        }
        let mut layout = self.layout.borrow_mut();
        if layout.max_scroll_x <= px(0.) {
            return;
        }
        let next = (layout.scroll_x - delta_x).clamp(px(0.), layout.max_scroll_x);
        if next != layout.scroll_x {
            layout.scroll_x = next;
            self.follow_cursor = false;
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn utf16_to_offset(&self, utf16: usize) -> usize {
        let mut count = 0;
        for (i, c) in self.text.char_indices() {
            if count >= utf16 {
                return i;
            }
            count += c.len_utf16();
        }
        self.text.len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())]
            .encode_utf16()
            .count()
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_to_offset(range.start)..self.utf16_to_offset(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if let Some(range) = self.selection_range() {
            return Some(UTF16Selection {
                range: self.range_to_utf16(&range),
                reversed: self.anchor.is_some_and(|a| a > self.cursor),
            });
        }
        let cursor = self.offset_to_utf16(self.cursor);
        Some(UTF16Selection {
            range: cursor..cursor,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.take())
            .or_else(|| self.selection_range())
            .unwrap_or(self.cursor..self.cursor);
        let new_text = if self.max_lines.is_some() {
            new_text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            new_text.replace(['\n', '\r'], "")
        };
        self.replace(range, &new_text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .or_else(|| self.selection_range())
            .unwrap_or(self.cursor..self.cursor);
        self.text.replace_range(range.clone(), new_text);
        self.marked = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        self.cursor = range.start + new_text.len();
        self.anchor = None;
        self.follow_cursor = true;
        self.preferred_x = None;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let layout = self.layout.borrow();
        let start = cursor_position_in_rows(&layout.rows, range.start);
        let end = cursor_position_in_rows(&layout.rows, range.end);
        let start_x =
            (bounds.origin.x + start.x - layout.scroll_x).clamp(bounds.origin.x, bounds.right());
        let start_y = (bounds.origin.y + start.y - layout.scroll_y).clamp(
            bounds.origin.y,
            (bounds.bottom() - LINE_HEIGHT).max(bounds.origin.y),
        );
        let width = if start.y == end.y {
            let end_x = (bounds.origin.x + end.x - layout.scroll_x).clamp(start_x, bounds.right());
            (end_x - start_x).max(CARET_WIDTH)
        } else {
            CARET_WIDTH
        };
        Some(Bounds::new(
            point(start_x, start_y),
            size(width, LINE_HEIGHT),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

struct TextInputElement {
    empty: bool,
    raw_text: String,
    display_text: SharedString,
    color: Hsla,
    accent: Hsla,
    selection_color: Hsla,
    cursor: usize,
    selection: Option<Range<usize>>,
    marked: Option<Range<usize>>,
    focused: bool,
    font_size: Pixels,
    max_lines: Option<usize>,
    entity: Entity<TextInput>,
    focus_handle: FocusHandle,
    layout_store: Rc<RefCell<HitLayout>>,
    follow_cursor: bool,
}

enum ShapedContent {
    Single {
        line: Box<ShapedLine>,
        scroll_x: Pixels,
        cursor_x: Pixels,
        sel_x: Option<(Pixels, Pixels)>,
    },
    Multi {
        paragraphs: Vec<(Pixels, WrappedLine)>,
        scroll_y: Pixels,
        cursor_pos: Point<Pixels>,
        sel_rects: Vec<(Pixels, Pixels, Pixels)>,
    },
}

impl IntoElement for TextInputElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextInputElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<ShapedContent>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.min_size.width = px(0.).into();
        let Some(max_lines) = self.max_lines else {
            style.size.height = LINE_HEIGHT.into();
            return (window.request_layout(style, [], cx), ());
        };
        let display_text = self.display_text.clone();
        let empty = self.empty;
        let marked = self.marked.clone();
        let color = self.color;
        let font_size = self.font_size;
        let layout_id = window.request_measured_layout(
            style,
            move |known_dimensions, available_space, window, _| {
                let width = known_dimensions
                    .width
                    .unwrap_or(match available_space.width {
                        AvailableSpace::Definite(w) => w,
                        AvailableSpace::MinContent | AvailableSpace::MaxContent => px(240.),
                    });
                let wrap_width = (width - CARET_WIDTH).max(px(1.));
                let paragraphs = shape_paragraphs(
                    display_text.as_ref(),
                    empty,
                    marked.as_ref(),
                    color,
                    font_size,
                    wrap_width,
                    window,
                );
                let total_rows: usize = paragraphs
                    .iter()
                    .map(|(_, line)| line.wrap_boundaries().len() + 1)
                    .sum::<usize>()
                    .max(1);
                let height = LINE_HEIGHT * total_rows.min(max_lines) as f32;
                size(width, height)
            },
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        if self.max_lines.is_some() {
            let wrap_width = (bounds.size.width - CARET_WIDTH).max(px(1.));
            let paragraphs = shape_paragraphs(
                self.display_text.as_ref(),
                self.empty,
                self.marked.as_ref(),
                self.color,
                self.font_size,
                wrap_width,
                window,
            );
            let rows = build_multiline_rows(&paragraphs, &self.raw_text, self.empty);
            let content_height = LINE_HEIGHT * rows.len().max(1) as f32;
            let cursor_pos = if self.empty {
                point(px(0.), px(0.))
            } else {
                cursor_position_in_rows(&rows, self.cursor)
            };
            let sel_rects = self
                .selection
                .clone()
                .map(|sel| selection_rects_for_rows(&rows, sel))
                .unwrap_or_default();
            let mut layout = self.layout_store.borrow_mut();
            let viewport_height = bounds.size.height;
            let (scroll_y, max_y) = if self.empty {
                (px(0.), px(0.))
            } else {
                let max_y = max_scroll_y(content_height, viewport_height);
                let scroll_y = if self.follow_cursor {
                    next_scroll_y(
                        layout.scroll_y,
                        cursor_pos.y,
                        content_height,
                        viewport_height,
                        LINE_HEIGHT,
                    )
                } else {
                    layout.scroll_y.clamp(px(0.), max_y)
                };
                (scroll_y, max_y)
            };
            *layout = HitLayout {
                origin: bounds.origin,
                scroll_x: px(0.),
                max_scroll_x: px(0.),
                scroll_y,
                max_scroll_y: max_y,
                rows,
            };
            let mut positioned = Vec::with_capacity(paragraphs.len());
            let mut y = px(0.);
            for (_, wrapped) in paragraphs {
                let rows_in_para = wrapped.wrap_boundaries().len() + 1;
                positioned.push((y, wrapped));
                y += LINE_HEIGHT * rows_in_para as f32;
            }
            Some(ShapedContent::Multi {
                paragraphs: positioned,
                scroll_y,
                cursor_pos,
                sel_rects,
            })
        } else {
            let runs = paragraph_runs(
                0,
                self.display_text.len(),
                self.empty,
                self.marked.as_ref(),
                self.color,
            );
            let line: ShapedLine = window.text_system().shape_line(
                self.display_text.clone(),
                self.font_size,
                &runs,
                None,
            );
            let boundaries: Vec<(usize, Pixels)> = if self.empty {
                Vec::new()
            } else {
                self.raw_text
                    .char_indices()
                    .map(|(i, _)| (i, line.x_for_index(i)))
                    .chain([(self.raw_text.len(), line.x_for_index(self.raw_text.len()))])
                    .collect()
            };
            let cursor_x = line.x_for_index(self.cursor);
            let sel_x = self
                .selection
                .as_ref()
                .map(|range| (line.x_for_index(range.start), line.x_for_index(range.end)));
            let mut layout = self.layout_store.borrow_mut();
            let viewport_width = bounds.size.width;
            let (scroll_x, max_x) = if self.empty {
                (px(0.), px(0.))
            } else {
                let max_x = max_scroll_x(line.width.max(cursor_x), viewport_width, CARET_WIDTH);
                let scroll_x = if self.follow_cursor {
                    next_scroll_x(
                        layout.scroll_x,
                        cursor_x,
                        line.width,
                        viewport_width,
                        CARET_WIDTH,
                    )
                } else {
                    layout.scroll_x.clamp(px(0.), max_x)
                };
                (scroll_x, max_x)
            };
            *layout = HitLayout {
                origin: bounds.origin,
                scroll_x,
                max_scroll_x: max_x,
                scroll_y: px(0.),
                max_scroll_y: px(0.),
                rows: vec![VisualRow {
                    byte_start: 0,
                    byte_end: self.raw_text.len(),
                    is_last_in_para: true,
                    y: px(0.),
                    width: line.width,
                    boundaries,
                }],
            };
            Some(ShapedContent::Single {
                line: Box::new(line),
                scroll_x,
                cursor_x,
                sel_x,
            })
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(shaped) = prepaint.take() else {
            return;
        };
        let mask = bounds.intersect(&window.content_mask().bounds);
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| match shaped {
            ShapedContent::Single {
                line,
                scroll_x,
                cursor_x,
                sel_x,
            } => {
                let text_origin = point(bounds.origin.x - scroll_x, bounds.origin.y);
                if self.focused
                    && let Some((x0, x1)) = sel_x
                {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(text_origin.x + x0, bounds.origin.y + px(2.)),
                            size((x1 - x0).max(px(1.)), bounds.size.height - px(4.)),
                        ),
                        self.selection_color,
                    ));
                }
                line.paint(
                    text_origin,
                    bounds.size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
                if self.focused {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(text_origin.x + cursor_x, bounds.origin.y + px(2.)),
                            size(CARET_WIDTH, bounds.size.height - px(4.)),
                        ),
                        self.accent,
                    ));
                }
            }
            ShapedContent::Multi {
                paragraphs,
                scroll_y,
                cursor_pos,
                sel_rects,
            } => {
                if self.focused {
                    for (y, x0, x1) in sel_rects {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(
                                    bounds.origin.x + x0,
                                    bounds.origin.y + y - scroll_y + px(2.),
                                ),
                                size((x1 - x0).max(px(1.)), LINE_HEIGHT - px(4.)),
                            ),
                            self.selection_color,
                        ));
                    }
                }
                for (y, wrapped) in paragraphs {
                    wrapped
                        .paint(
                            point(bounds.origin.x, bounds.origin.y + y - scroll_y),
                            LINE_HEIGHT,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .ok();
                }
                if self.focused {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                bounds.origin.x + cursor_pos.x,
                                bounds.origin.y + cursor_pos.y - scroll_y + px(2.),
                            ),
                            size(CARET_WIDTH, LINE_HEIGHT - px(4.)),
                        ),
                        self.accent,
                    ));
                }
            }
        });
        window.handle_input(
            &self.focus_handle,
            gpui::ElementInputHandler::new(bounds, self.entity.clone()),
            cx,
        );
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.text.is_empty();
        let raw_text = self.text.clone();
        let display_text: SharedString = if empty {
            self.placeholder.clone()
        } else {
            self.text.clone().into()
        };
        let tokens = cx.tokens();
        let ui = &tokens.ui;
        let color = if empty { ui.text_placeholder } else { ui.text };
        let accent = ui.accent;
        let selection_color = tokens.terminal.selection;
        let cursor = if empty { 0 } else { self.cursor };
        let selection = if empty { None } else { self.selection_range() };
        let marked = self.marked.clone();
        let focused = self.focus_handle.is_focused(window);
        let multiline = self.max_lines.is_some();

        let element = TextInputElement {
            empty,
            raw_text,
            display_text,
            color,
            accent,
            selection_color,
            cursor,
            selection,
            marked,
            focused,
            font_size: self.font_size,
            max_lines: self.max_lines,
            entity: cx.entity(),
            focus_handle: self.focus_handle.clone(),
            layout_store: self.layout.clone(),
            follow_cursor: self.follow_cursor,
        };

        let content = div()
            .track_focus(&self.focus_handle)
            .when(multiline, |el| {
                el.key_context("TextInputMultiline")
                    .on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_action(cx.listener(Self::newline))
            })
            .w_full()
            .child(element);

        div()
            .key_context("TextInput")
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_to_start))
            .on_action(cx.listener(Self::delete_to_end))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_to_start))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = false;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = false;
                }),
            )
            .on_scroll_wheel(cx.listener(Self::scroll_wheel))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .when(!multiline, |el| el.h(LINE_HEIGHT))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_word_steps_handle_multibyte_utf8() {
        let s = "buscar canción --rápido";
        assert_eq!(word_left_byte(s, s.len()), 18); // before "rápido"
        assert_eq!(word_left_byte(s, 18), 7); // before "canción"
        assert_eq!(word_left_byte(s, 7), 0);
        assert_eq!(word_right_byte(s, 0), 6); // after "buscar"
        assert_eq!(word_right_byte(s, 6), 15); // after "canción"
        assert_eq!(word_right_byte(s, 15), s.len());
    }

    #[test]
    fn horizontal_scroll_follows_cursor_within_viewport() {
        let viewport = px(200.);
        let caret = px(1.5);

        assert_eq!(
            next_scroll_x(px(40.), px(100.), px(120.), viewport, caret),
            px(0.)
        );
        let scroll = next_scroll_x(px(0.), px(300.), px(300.), viewport, caret);
        assert_eq!(scroll, px(101.5));
        assert_eq!(
            next_scroll_x(scroll, px(220.), px(300.), viewport, caret),
            scroll
        );
        let scroll = next_scroll_x(scroll, px(80.), px(300.), viewport, caret);
        assert_eq!(scroll, px(80.));
        assert_eq!(
            next_scroll_x(scroll, px(0.), px(300.), viewport, caret),
            px(0.)
        );
        assert_eq!(
            next_scroll_x(px(101.5), px(150.), px(250.), viewport, caret),
            px(51.5)
        );
    }

    #[test]
    fn vertical_scroll_follows_cursor_within_textarea() {
        let viewport = LINE_HEIGHT * 3.;
        let content = LINE_HEIGHT * 6.;

        assert_eq!(
            next_scroll_y(px(0.), LINE_HEIGHT * 4., content, viewport, LINE_HEIGHT),
            LINE_HEIGHT * 2.
        );
        assert_eq!(
            next_scroll_y(
                LINE_HEIGHT * 2.,
                LINE_HEIGHT * 3.,
                content,
                viewport,
                LINE_HEIGHT
            ),
            LINE_HEIGHT * 2.
        );
        assert_eq!(
            next_scroll_y(
                LINE_HEIGHT * 2.,
                LINE_HEIGHT,
                content,
                viewport,
                LINE_HEIGHT
            ),
            LINE_HEIGHT
        );
        assert_eq!(
            next_scroll_y(
                LINE_HEIGHT * 3.,
                px(0.),
                LINE_HEIGHT * 2.,
                viewport,
                LINE_HEIGHT
            ),
            px(0.)
        );
    }

    #[test]
    fn hit_testing_and_selection_across_wrapped_rows() {
        let rows = vec![
            VisualRow {
                byte_start: 0,
                byte_end: 6,
                is_last_in_para: false,
                y: px(0.),
                width: px(60.),
                boundaries: vec![(0, px(0.)), (2, px(20.)), (4, px(40.)), (6, px(60.))],
            },
            VisualRow {
                byte_start: 6,
                byte_end: 11,
                is_last_in_para: true,
                y: LINE_HEIGHT,
                width: px(50.),
                boundaries: vec![(6, px(0.)), (8, px(20.)), (11, px(50.))],
            },
        ];

        // Boundary at wrap split (6) belongs to row 1 at x=0.
        assert_eq!(
            cursor_position_in_rows(&rows, 6),
            point(px(0.), LINE_HEIGHT)
        );
        assert_eq!(cursor_position_in_rows(&rows, 4), point(px(40.), px(0.)));

        // Clicking on row 1 hits its boundaries.
        assert_eq!(
            hit_offset_for_point(
                &rows,
                point(px(100.), px(50.)),
                px(0.),
                px(0.),
                point(px(122.), px(50.) + LINE_HEIGHT + px(4.)),
                11,
            ),
            8
        );

        // Selection spanning wrap boundary produces two row rectangles.
        let rects = selection_rects_for_rows(&rows, 2..8);
        assert_eq!(
            rects,
            vec![(px(0.), px(20.), px(60.)), (LINE_HEIGHT, px(0.), px(20.))]
        );
    }
}
