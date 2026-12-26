//! The mouse: mapping positions to cells, selection, links, the wheel, and reporting it to
//! programs that ask for it (vim, htop…).

use super::*;

/// How often a selection is extended while its pointer rests beyond the terminal edge.
const SELECTION_AUTOSCROLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(35);

#[derive(Clone, Copy, Debug)]
pub(super) struct Press {
    point: AlacPoint,
    side: Side,
    /// A selection already exists (from a drag, double/triple click, or Shift+click).
    dragged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditDragMode {
    Char,
    Word,
}

#[derive(Clone, Debug)]
pub(super) struct EditPress {
    buffer: String,
    anchor: Range<usize>,
    mode: EditDragMode,
    grid_point: AlacPoint,
    grid_side: Side,
}

impl TerminalView {
    /// Number of display rows to scroll for an edge drag. Moving farther beyond an edge speeds
    /// the drag up, while a pointer just beyond it still scrolls one row at a time.
    fn selection_autoscroll_delta(
        position_y: f32,
        top: f32,
        line_height: f32,
        screen_lines: usize,
    ) -> i32 {
        let bottom = top + line_height * screen_lines as f32;
        let (distance, direction) = if position_y < top {
            (top - position_y, 1)
        } else if position_y >= bottom {
            (position_y - bottom, -1)
        } else {
            return 0;
        };
        let rows = (distance / line_height).floor() as i32 + 1;
        // Positive display deltas move toward older output; negative ones return toward the
        // prompt, which is the direction needed when dragging below the terminal.
        rows.clamp(1, 3) * direction
    }

    /// Scroll one edge-drag tick and update the selection endpoint in the newly visible grid.
    /// Returns false once the mouse button is released, which ends the timer task.
    fn continue_selection_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(position) = self.selection_drag_position else {
            return false;
        };
        if !self.press.is_some_and(|press| press.dragged) {
            return false;
        }
        let Some(geometry) = self.geometry.get() else {
            return true;
        };
        let term = self.terminal.read(cx).term.clone();
        let mut term = term.lock();
        let delta = Self::selection_autoscroll_delta(
            f32::from(position.y),
            f32::from(geometry.origin.y),
            f32::from(geometry.line_height),
            term.screen_lines(),
        );
        if delta == 0 {
            return true;
        }
        term.scroll_display(Scroll::Delta(delta));
        if let Some((point, side)) = self.grid_point_side(position, &term, true)
            && let Some(selection) = term.selection.as_mut()
        {
            selection.update(point, side);
        }
        drop(term);
        cx.notify();
        true
    }

    /// Start the timer once for a drag. It stays inexpensive while the pointer is inside the
    /// grid, then scrolls immediately when the pointer crosses an edge.
    fn start_selection_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.selection_autoscroll.is_some() {
            return;
        }
        self.selection_autoscroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(SELECTION_AUTOSCROLL_INTERVAL)
                    .await;
                let active = this
                    .update(cx, |this, cx| this.continue_selection_drag(cx))
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        }));
    }

    /// Grid cell under `position` and which side of it was hit. With `clamp`, a point
    /// off-screen is clamped to the edge (for dragging a selection past it).
    fn grid_point_side(
        &self,
        position: Point<Pixels>,
        term: &Term<Listener>,
        clamp: bool,
    ) -> Option<(AlacPoint, Side)> {
        let geometry = self.geometry.get()?;
        let mut column = (position.x - geometry.origin.x) / geometry.cell_width;
        let mut row = (position.y - geometry.origin.y) / geometry.line_height;
        let (columns, lines) = (term.columns() as f32, term.screen_lines() as f32);
        if clamp {
            column = column.clamp(0., columns - 0.01);
            row = row.clamp(0., lines - 0.01);
        } else if column < 0. || row < 0. || column >= columns || row >= lines {
            return None;
        }
        let side = if column.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        // The terminal's own offset, not the last frame's: clearing the scrollback since then
        // (`clear`, ⌘K) would leave that one pointing at rows that no longer exist.
        let display_offset = term.grid().display_offset() as i32;
        Some((
            AlacPoint::new(
                alacritty_terminal::index::Line(row as i32 - display_offset),
                alacritty_terminal::index::Column(column as usize),
            ),
            side,
        ))
    }

    pub(super) fn grid_point(
        &self,
        position: Point<Pixels>,
        term: &Term<Listener>,
    ) -> Option<AlacPoint> {
        self.grid_point_side(position, term, false)
            .map(|(point, _)| point)
    }

    /// Link under the mouse. The line being typed has no links: clicking there
    /// moves the cursor.
    fn link_under(&self, position: Point<Pixels>, cx: &App) -> Option<HoveredLink> {
        let terminal = self.terminal.read(cx);
        let term = terminal.term.clone();
        let term = term.lock();
        let point = self.grid_point(position, &term)?;
        if let Some(edit) = terminal
            .shell()
            .line
            .as_ref()
            .filter(|_| terminal.at_prompt())
            && locate_input(&term, edit).is_some_and(|cells| cells.contains(&point))
        {
            return None;
        }
        // Over SSH the paths belong to the server: there's no local file to open.
        let cwd = terminal
            .shell()
            .cwd
            .as_deref()
            .filter(|_| terminal.shell().remote.is_none());
        link_at(&term, point, cwd)
    }

    /// The program wants the mouse (vim, htop…) and local selection wasn't forced with Shift.
    fn reports_mouse(&self, shift: bool, cx: &App) -> bool {
        let term = self.terminal.read(cx).term.clone();
        let term = term.lock();
        !shift && mouse::wants_mouse(*term.mode()) && term.grid().display_offset() == 0
    }

    /// Sends the event to the program if its mouse mode asks for it.
    fn send_mouse(
        &mut self,
        button: Option<mouse::Button>,
        action: mouse::Action,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let bytes = {
            let term = self.terminal.read(cx).term.clone();
            let term = term.lock();
            let Some((point, _)) = self.grid_point_side(position, &term, true) else {
                return false;
            };
            let mods = mouse::Mods {
                shift: modifiers.shift,
                alt: modifiers.alt,
                control: modifiers.control,
            };
            let line = (point.line.0 + term.grid().display_offset() as i32).max(0) as usize;
            if action == mouse::Action::Motion
                && self.last_motion_cell == Some((point.column.0, line))
            {
                return true;
            }
            self.last_motion_cell = Some((point.column.0, line));
            mouse::report(button, action, point.column.0, line, mods, *term.mode())
        };
        match bytes {
            Some(bytes) => {
                self.terminal.update(cx, |t, cx| t.input(bytes, cx));
                true
            }
            None => false,
        }
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection_drag_position = None;
        self.selection_autoscroll.take();
        self.focus_handle.focus(window, cx);
        if self.agent_panel.take().is_some() {
            cx.notify();
        }
        let shift = event.modifiers.shift;
        if self.reports_mouse(shift, cx) {
            self.reported_press = self.send_mouse(
                Some(mouse::Button::Left),
                mouse::Action::Press,
                event.position,
                &event.modifiers,
                cx,
            );
            return;
        }
        // A click that only activates the window doesn't open links.
        if !event.first_mouse
            && !shift
            && event.click_count == 1
            && let Some(link) = self.link_under(event.position, cx)
        {
            self.link_press = Some(link.target);
            return;
        }

        if self.try_edit_mouse_down(event, cx) {
            return;
        }
        self.line_selection = None;
        self.edit_press = None;

        let term = self.terminal.read(cx).term.clone();
        let mut term = term.lock();
        let Some((point, side)) = self.grid_point_side(event.position, &term, false) else {
            return;
        };
        let selection_type = match event.click_count {
            2 => Some(SelectionType::Semantic),
            3.. => Some(SelectionType::Lines),
            _ => None,
        };
        let mut dragged = true;
        match selection_type {
            // Double click: word; triple: line. Dragging afterwards extends by words/lines.
            Some(ty) => term.selection = Some(Selection::new(ty, point, side)),
            // Shift+click extends the existing selection.
            None if shift && term.selection.is_some() => {
                if let Some(selection) = term.selection.as_mut() {
                    selection.update(point, side);
                }
            }
            None => {
                term.selection = None;
                dragged = false;
            }
        }
        drop(term);
        self.press = Some(Press {
            point,
            side,
            dragged,
        });
        cx.notify();
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button == Some(MouseButton::Left) {
            if self.reported_press {
                self.send_mouse(
                    Some(mouse::Button::Left),
                    mouse::Action::Motion,
                    event.position,
                    &event.modifiers,
                    cx,
                );
                return;
            }
            if self.drag_edit_selection(event.position, cx) {
                return;
            }
            if let Some(mut press) = self.press {
                let term = self.terminal.read(cx).term.clone();
                let mut term = term.lock();
                let Some((point, side)) = self.grid_point_side(event.position, &term, true) else {
                    return;
                };
                if !press.dragged {
                    if point == press.point && side == press.side {
                        return;
                    }
                    term.selection = Some(Selection::new(
                        SelectionType::Simple,
                        press.point,
                        press.side,
                    ));
                    press.dragged = true;
                }
                if let Some(selection) = term.selection.as_mut() {
                    selection.update(point, side);
                }
                drop(term);
                self.press = Some(press);
                self.selection_drag_position = Some(event.position);
                self.start_selection_autoscroll(cx);
                cx.notify();
                return;
            }
        }
        if event.pressed_button.is_none() && self.reports_mouse(event.modifiers.shift, cx) {
            self.send_mouse(
                None,
                mouse::Action::Motion,
                event.position,
                &event.modifiers,
                cx,
            );
        }
        // Moving within a cell changes nothing, and looking for a link isn't free.
        let point = {
            let term = self.terminal.read(cx).term.clone();
            let term = term.lock();
            self.grid_point(event.position, &term)
        };
        if point == self.hover_point {
            return;
        }
        self.hover_point = point;
        let link = self.link_under(event.position, cx);
        if link != self.hovered_link {
            self.hovered_link = link;
            cx.notify();
        }
    }

    pub(super) fn mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection_drag_position = None;
        self.selection_autoscroll.take();
        if std::mem::take(&mut self.reported_press) {
            self.send_mouse(
                Some(mouse::Button::Left),
                mouse::Action::Release,
                event.position,
                &event.modifiers,
                cx,
            );
            return;
        }
        if let Some(target) = self.link_press.take() {
            if self
                .link_under(event.position, cx)
                .is_some_and(|link| link.target == target)
            {
                match target {
                    LinkTarget::Url(url) => cx.open_url(&url),
                    LinkTarget::File(file) => {
                        window.dispatch_action(Box::new(crate::workspace::OpenFile { file }), cx)
                    }
                    LinkTarget::Reveal(path) => cx.reveal_path(&path),
                }
            }
            return;
        }
        if self.edit_press.take().is_some() {
            return;
        }
        if let Some(press) = self.press.take()
            && press.dragged
        {
            let term = self.terminal.read(cx).term.clone();
            let mut term = term.lock();
            if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                term.selection = None;
            }
        }
    }

    /// Right click: the menu, or for a program that wants the mouse, the click.
    pub(super) fn right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reports_mouse(event.modifiers.shift, cx) {
            let link = self.link_under(event.position, cx).map(|link| link.target);
            self.deploy_context_menu(link.as_ref(), event.position, window, cx);
            cx.stop_propagation();
            return;
        }
        self.other_button(
            mouse::Button::Right,
            mouse::Action::Press,
            event.position,
            &event.modifiers,
            cx,
        );
    }

    /// Right or middle click: only relevant to programs that want the mouse.
    pub(super) fn other_button(
        &mut self,
        button: mouse::Button,
        action: mouse::Action,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.reports_mouse(modifiers.shift, cx) {
            self.send_mouse(Some(button), action, position, modifiers, cx);
        }
    }

    /// Click, Shift+click, double-click, or triple-click on the command line being typed:
    /// places the cursor and manages command-line selection like a text editor.
    fn try_edit_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let shift = event.modifiers.shift;
        let Some(geometry) = self.geometry.get() else {
            return false;
        };
        let Some(current) = self.current_edit(cx).filter(|e| !e.buffer.is_empty()) else {
            return false;
        };
        let column = (event.position.x - geometry.origin.x) / geometry.cell_width;
        let row = (event.position.y - geometry.origin.y) / geometry.line_height;
        if column < 0. || row < 0. {
            return false;
        }
        let (point, side, cells) = {
            let terminal = self.terminal.read(cx);
            let Some(shell_edit) = terminal
                .shell()
                .line
                .as_ref()
                .filter(|_| terminal.at_prompt())
            else {
                return false;
            };
            let term = terminal.term.clone();
            let mut term = term.lock();
            if shift && term.selection.is_some() {
                return false;
            }
            let Some((point, side)) = self.grid_point_side(event.position, &term, false) else {
                return false;
            };
            let Some(points) = locate_input(&term, shell_edit) else {
                return false;
            };
            let cells = char_cells(&term, &points);
            if click_target(&cells, point.line.0, column).is_none() {
                return false;
            }
            term.selection = None;
            (point, side, cells)
        };
        let Some(target) = click_target(&cells, point.line.0, column) else {
            return false;
        };

        self.press = None;
        let buffer = current.buffer;
        if event.click_count >= 3 {
            let len = buffer.chars().count();
            self.line_selection = LineSelection::new(buffer.clone(), 0, len);
            self.set_edit_cursor(&buffer, len, cx);
            self.edit_press = None;
            cx.notify();
            return true;
        }
        if event.click_count == 2 {
            let char_ix = cells
                .iter()
                .position(|c| {
                    c.line == point.line.0
                        && column >= c.column as f32
                        && column < (c.column + c.width) as f32
                })
                .unwrap_or_else(|| target.saturating_sub(1));
            let span = word_span_at(&buffer, char_ix);
            self.line_selection = LineSelection::new(buffer.clone(), span.start, span.end);
            self.set_edit_cursor(&buffer, span.end, cx);
            self.edit_press = Some(EditPress {
                buffer,
                anchor: span,
                mode: EditDragMode::Word,
                grid_point: point,
                grid_side: side,
            });
            cx.notify();
            return true;
        }
        if shift {
            let anchor = self
                .active_line_selection(cx)
                .map_or(current.cursor, |s| s.anchor);
            self.line_selection = LineSelection::new(buffer.clone(), anchor, target);
            self.set_edit_cursor(&buffer, target, cx);
            self.edit_press = Some(EditPress {
                buffer,
                anchor: anchor..anchor,
                mode: EditDragMode::Char,
                grid_point: point,
                grid_side: side,
            });
            cx.notify();
            return true;
        }

        self.line_selection = None;
        self.set_edit_cursor(&buffer, target, cx);
        self.edit_press = Some(EditPress {
            buffer,
            anchor: target..target,
            mode: EditDragMode::Char,
            grid_point: point,
            grid_side: side,
        });
        cx.notify();
        true
    }

    /// Updates a drag started on the command line, or hands off to terminal grid selection if the
    /// pointer crosses upward into previous output.
    fn drag_edit_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(edit_press) = self.edit_press.clone() else {
            return false;
        };
        let Some(geometry) = self.geometry.get() else {
            return true;
        };
        let (point, side, cells) = {
            let terminal = self.terminal.read(cx);
            let shell_edit = terminal
                .shell()
                .line
                .as_ref()
                .filter(|l| terminal.at_prompt() && l.buffer == edit_press.buffer);
            let Some(shell_edit) = shell_edit else {
                self.edit_press = None;
                return false;
            };
            let term = terminal.term.clone();
            let mut term = term.lock();
            let Some((point, side)) = self.grid_point_side(position, &term, true) else {
                return true;
            };
            let Some(points) = locate_input(&term, shell_edit) else {
                return true;
            };
            let cells = char_cells(&term, &points);
            if let Some(first) = cells.first()
                && point.line.0 < first.line
            {
                let mut sel = Selection::new(
                    SelectionType::Simple,
                    edit_press.grid_point,
                    edit_press.grid_side,
                );
                sel.update(point, side);
                term.selection = Some(sel);
                drop(term);
                self.edit_press = None;
                self.line_selection = None;
                self.press = Some(Press {
                    point: edit_press.grid_point,
                    side: edit_press.grid_side,
                    dragged: true,
                });
                self.selection_drag_position = Some(position);
                self.start_selection_autoscroll(cx);
                cx.notify();
                return true;
            }
            (point, side, cells)
        };
        let _ = side;
        let (Some(first), Some(last)) = (cells.first(), cells.last()) else {
            return true;
        };
        let column = ((position.x - geometry.origin.x) / geometry.cell_width).max(0.);
        let target = if point.line.0 > last.line {
            cells.len()
        } else if point.line.0 == first.line && column < first.column as f32 {
            0
        } else {
            click_target(&cells, point.line.0, column).unwrap_or(cells.len())
        };
        let (anchor, head) = match edit_press.mode {
            EditDragMode::Char => (edit_press.anchor.start, target),
            EditDragMode::Word => {
                let ix = if target < edit_press.anchor.start {
                    target
                } else {
                    target.saturating_sub(1)
                };
                let span = word_span_at(&edit_press.buffer, ix);
                if span.start < edit_press.anchor.start {
                    (edit_press.anchor.end, span.start)
                } else {
                    (edit_press.anchor.start, span.end)
                }
            }
        };
        let next_sel = LineSelection::new(edit_press.buffer.clone(), anchor, head);
        let cur_head = self
            .active_line_selection(cx)
            .map(|s| s.head)
            .or_else(|| self.current_edit(cx).map(|e| e.cursor));
        if next_sel != self.line_selection || cur_head != Some(head) {
            self.line_selection = next_sel;
            self.set_edit_cursor(&edit_press.buffer, head, cx);
            cx.notify();
        }
        true
    }

    pub(super) fn scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = match event.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => {
                let line_height = self
                    .geometry
                    .get()
                    .map_or(TERMINAL_LINE_HEIGHT, |g| g.line_height);
                p.y / line_height
            }
        };
        self.scroll_remainder += delta;
        let lines = self.scroll_remainder.trunc();
        self.scroll_remainder -= lines;
        if lines == 0. {
            return;
        }

        // If the program wants the mouse, the wheel is sent as wheel events.
        if self.reports_mouse(event.modifiers.shift, cx) {
            let button = if lines > 0. {
                mouse::Button::WheelUp
            } else {
                mouse::Button::WheelDown
            };
            for _ in 0..lines.abs() as usize {
                self.send_mouse(
                    Some(button),
                    mouse::Action::Press,
                    event.position,
                    &event.modifiers,
                    cx,
                );
            }
            return;
        }

        let mode = self.terminal.read(cx).mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // In full-screen programs (less, vim) the wheel is translated to arrow keys.
            let app = mode.contains(TermMode::APP_CURSOR);
            let key = match (lines > 0., app) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            let bytes = key.repeat(lines.abs() as usize).into_bytes();
            self.terminal.update(cx, |t, cx| t.input(bytes, cx));
        } else {
            self.terminal.update(cx, |t, cx| t.scroll(lines as i32, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_edge_drag_scrolls_toward_the_pointer() {
        let top = 100.;
        let line_height = 20.;
        let lines = 10;

        assert_eq!(
            TerminalView::selection_autoscroll_delta(180., top, line_height, lines),
            0
        );
        assert_eq!(
            TerminalView::selection_autoscroll_delta(99., top, line_height, lines),
            1
        );
        assert_eq!(
            TerminalView::selection_autoscroll_delta(60., top, line_height, lines),
            3
        );
        assert_eq!(
            TerminalView::selection_autoscroll_delta(300., top, line_height, lines),
            -1
        );
        assert_eq!(
            TerminalView::selection_autoscroll_delta(380., top, line_height, lines),
            -3
        );
    }
}
