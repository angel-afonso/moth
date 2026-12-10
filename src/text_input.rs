//! Single-line text field for the pickers and panels, with cursor movement, selection,
//! word/line shortcuts, clipboard, mouse drag and IME.

use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, Point, ScrollDelta, ScrollWheelEvent, ShapedLine, SharedString, TextRun,
    UTF16Selection, Window, actions, canvas, div, fill, point, prelude::*, px, size,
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
        WordLeft,
        WordRight,
        Home,
        End,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectToStart,
        SelectToEnd,
        SelectAll,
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

const CARET_WIDTH: Pixels = px(1.5);

#[derive(Default)]
struct HitLayout {
    origin_x: Pixels,
    scroll_x: Pixels,
    max_scroll: Pixels,
    /// `(byte_offset, x)` for every character boundary in `text`, including `text.len()`.
    boundaries: Vec<(usize, Pixels)>,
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
    layout: Rc<RefCell<HitLayout>>,
    dragging: bool,
    follow_cursor: bool,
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

fn hit_offset_for_x(
    boundaries: &[(usize, Pixels)],
    origin_x: Pixels,
    scroll_x: Pixels,
    position_x: Pixels,
    fallback: usize,
) -> usize {
    let x = position_x - origin_x + scroll_x;
    boundaries
        .iter()
        .min_by(|(_, a), (_, b)| {
            ((*a - x).abs())
                .partial_cmp(&(*b - x).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(fallback, |(ix, _)| *ix)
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
            layout: Rc::new(RefCell::new(HitLayout::default())),
            dragging: false,
            follow_cursor: true,
        }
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
        cx.notify();
    }

    fn replace(&mut self, range: Range<usize>, new_text: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), new_text);
        self.cursor = range.start + new_text.len();
        self.anchor = None;
        self.follow_cursor = true;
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
            self.replace(0..self.cursor, "", cx);
        }
    }

    fn delete_to_end(&mut self, _: &DeleteToEnd, _: &mut Window, cx: &mut Context<Self>) {
        if !self.delete_selection(cx) {
            self.replace(self.cursor..self.text.len(), "", cx);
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

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_left_byte(&self.text, self.cursor), false, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_right_byte(&self.text, self.cursor), false, cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, false, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.text.len(), false, cx);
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
        self.move_to(0, true, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.text.len(), true, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if !self.text.is_empty() {
            self.anchor = Some(0);
            self.cursor = self.text.len();
            self.follow_cursor = true;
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
            let line = text.lines().next().unwrap_or_default().to_string();
            let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
            self.replace(range, &line, cx);
        }
    }

    fn offset_for_x(&self, position_x: Pixels) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let layout = self.layout.borrow();
        hit_offset_for_x(
            &layout.boundaries,
            layout.origin_x,
            layout.scroll_x,
            position_x,
            self.text.len(),
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        let target = self.offset_for_x(event.position.x);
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
            cx.notify();
        } else {
            self.dragging = true;
            self.move_to(target, event.modifiers.shift, cx);
        }
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging && event.pressed_button == Some(MouseButton::Left) {
            let target = self.offset_for_x(event.position.x);
            self.move_to(target, true, cx);
        }
    }

    fn scroll_wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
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
        if layout.max_scroll <= px(0.) {
            return;
        }
        let next = (layout.scroll_x - delta_x).clamp(px(0.), layout.max_scroll);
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
        // Single line: newlines are dropped.
        let new_text = new_text.replace(['\n', '\r'], "");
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
        let x_for = |offset: usize| {
            layout
                .boundaries
                .iter()
                .find(|(ix, _)| *ix == offset)
                .map_or(px(0.), |(_, x)| *x)
        };
        let start_x = (bounds.origin.x + x_for(range.start) - layout.scroll_x)
            .clamp(bounds.origin.x, bounds.right());
        let end_x =
            (bounds.origin.x + x_for(range.end) - layout.scroll_x).clamp(start_x, bounds.right());
        Some(Bounds::new(
            point(start_x, bounds.origin.y),
            size((end_x - start_x).max(CARET_WIDTH), bounds.size.height),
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

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.text.is_empty();
        let raw_text = self.text.clone();
        let text: SharedString = if empty {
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
        let font_size = self.font_size;
        let entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let layout_store = self.layout.clone();
        let follow_cursor = self.follow_cursor;

        div()
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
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
            .h(px(22.))
            .child(
                canvas(
                    move |bounds, window, _| {
                        let len = text.len();
                        let underline = marked.map(|range| (range, color));
                        let mut runs = Vec::new();
                        let base = |len: usize| TextRun {
                            len,
                            font: font(UI_FONT_FAMILY),
                            color,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        match &underline {
                            Some((range, color)) if !empty && range.end <= len => {
                                if range.start > 0 {
                                    runs.push(base(range.start));
                                }
                                runs.push(TextRun {
                                    underline: Some(gpui::UnderlineStyle {
                                        thickness: px(1.),
                                        color: Some(*color),
                                        wavy: false,
                                    }),
                                    ..base(range.len())
                                });
                                if range.end < len {
                                    runs.push(base(len - range.end));
                                }
                            }
                            _ => runs.push(base(len)),
                        }
                        let line: ShapedLine = window
                            .text_system()
                            .shape_line(text, font_size, &runs, None);
                        let boundaries = if empty {
                            Vec::new()
                        } else {
                            raw_text
                                .char_indices()
                                .map(|(i, _)| (i, line.x_for_index(i)))
                                .chain([(raw_text.len(), line.x_for_index(raw_text.len()))])
                                .collect()
                        };
                        let cursor_x = line.x_for_index(cursor);
                        let sel_x = selection.map(|range| {
                            (line.x_for_index(range.start), line.x_for_index(range.end))
                        });
                        let mut layout = layout_store.borrow_mut();
                        let viewport_width = bounds.size.width;
                        let (scroll_x, max_scroll) = if empty {
                            (px(0.), px(0.))
                        } else {
                            let max_scroll =
                                max_scroll_x(line.width.max(cursor_x), viewport_width, CARET_WIDTH);
                            let scroll_x = if follow_cursor {
                                next_scroll_x(
                                    layout.scroll_x,
                                    cursor_x,
                                    line.width,
                                    viewport_width,
                                    CARET_WIDTH,
                                )
                            } else {
                                layout.scroll_x.clamp(px(0.), max_scroll)
                            };
                            (scroll_x, max_scroll)
                        };
                        *layout = HitLayout {
                            origin_x: bounds.origin.x,
                            scroll_x,
                            max_scroll,
                            boundaries,
                        };
                        (line, cursor_x, sel_x, scroll_x)
                    },
                    move |bounds, (line, cursor_x, sel_x, scroll_x), window, cx| {
                        let text_origin = point(bounds.origin.x - scroll_x, bounds.origin.y);
                        let mask = bounds.intersect(&window.content_mask().bounds);
                        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                            if focused && let Some((x0, x1)) = sel_x {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(text_origin.x + x0, bounds.origin.y + px(2.)),
                                        size((x1 - x0).max(px(1.)), bounds.size.height - px(4.)),
                                    ),
                                    selection_color,
                                ));
                            }
                            line.paint(
                                text_origin,
                                bounds.size.height,
                                gpui::TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                            if focused {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(text_origin.x + cursor_x, bounds.origin.y + px(2.)),
                                        size(CARET_WIDTH, bounds.size.height - px(4.)),
                                    ),
                                    accent,
                                ));
                            }
                        });
                        window.handle_input(
                            &focus_handle,
                            gpui::ElementInputHandler::new(bounds, entity),
                            cx,
                        );
                    },
                )
                .size_full(),
            )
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

        // Short text stays pinned to the left.
        assert_eq!(
            next_scroll_x(px(40.), px(100.), px(120.), viewport, caret),
            px(0.)
        );

        // Typing past the right edge scrolls so the caret fits at the right edge.
        let scroll = next_scroll_x(px(0.), px(300.), px(300.), viewport, caret);
        assert_eq!(scroll, px(101.5));

        // Moving inside the visible region doesn't shift the viewport.
        assert_eq!(
            next_scroll_x(scroll, px(220.), px(300.), viewport, caret),
            scroll
        );

        // Moving past the left edge scrolls back to reveal the cursor.
        let scroll = next_scroll_x(scroll, px(80.), px(300.), viewport, caret);
        assert_eq!(scroll, px(80.));

        // Jumping to the start resets to 0; deleting text clamps trailing space.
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
    fn hit_testing_accounts_for_horizontal_scroll() {
        let boundaries = vec![
            (0, px(0.)),
            (1, px(10.)),
            (2, px(20.)),
            (3, px(30.)),
            (4, px(40.)),
        ];
        // Box starts at x=100, scrolled left by 20px, so x=105 hits text x=25 -> offset 2 or 3.
        assert_eq!(
            hit_offset_for_x(&boundaries, px(100.), px(20.), px(100.), 4),
            2
        );
        assert_eq!(
            hit_offset_for_x(&boundaries, px(100.), px(20.), px(111.), 4),
            3
        );
        // Dragging past the left edge reaches characters before the scroll offset.
        assert_eq!(
            hit_offset_for_x(&boundaries, px(100.), px(20.), px(82.), 4),
            0
        );
    }
}
