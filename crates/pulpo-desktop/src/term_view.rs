use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, BorderStyle, Bounds, ClipboardItem, ContentMask, Context, DispatchPhase, ElementInputHandler, EntityInputHandler, FocusHandle, Focusable, FontStyle, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent, ShapedLine, SharedString, Size, StrikethroughStyle, Styled as _, Task,
    TestSupportExt as _, TextAlign, TextRun, UTF16Selection, UnderlineStyle, WeakEntity, Window, canvas, div, fill, font, outline, point, px, rgb, size,
};
use pulpo_server::proto::{SelectKind, ToServer};
use pulpo_server::screen::{BOLD, Cursor, CursorShape, DIM, DOUBLE_UNDERLINE, HIDDEN, ITALIC, Line, Modes, MouseMode, Paint, Run, STRIKEOUT, Screen, UNDERCURL, UNDERLINE, WIDE};

use crate::keys::{CopySelection, Paste};
use crate::model::Model;
use crate::term_input::{self, MouseKind, Wheel};
use crate::theme;

const RESIZE_AFTER: Duration = Duration::from_millis(50);
const BLINK: Duration = Duration::from_millis(530);
/// One INPUT frame over the server's limit drops the connection, so big pastes go out in pieces.
const INPUT_CHUNK: usize = 64 * 1024;

pub struct TermView {
    pub id: u32,
    screen: Arc<Screen>,
    focus: FocusHandle,
    model: WeakEntity<Model>,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    grid: (u16, u16),
    sent: (u16, u16),
    resize: Option<((u16, u16), Task<()>)>,
    drag: Option<(SelectKind, (i32, u16))>,
    pressed: Option<MouseButton>,
    hovered: Option<(u16, u16)>,
    marked: Option<String>,
    scrolled: Pixels,
    typed: Instant,
    blinker: Option<Task<()>>,
}

impl TermView {
    pub fn new(id: u32, model: WeakEntity<Model>, cx: &mut Context<Self>) -> Self {
        let screen = Arc::new(Screen { rows: 0, cols: 0, full: true, lines: vec![], cursor: None, modes: Modes::default(), display_offset: 0, history: 0, selection: vec![] });
        Self { id, screen, focus: cx.focus_handle(), model, origin: Point::default(), cell: Size::default(), grid: (0, 0), sent: (0, 0), resize: None, drag: None, pressed: None, hovered: None, marked: None, scrolled: px(0.), typed: Instant::now(), blinker: None }
    }

    pub fn apply(&mut self, frame: Screen) {
        merge(Arc::make_mut(&mut self.screen), frame);
    }

    pub fn grid(&self) -> (u16, u16) {
        self.grid
    }

    #[cfg(test)]
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The (row, col) under a window position, clamped to the grid.
    pub fn cell_at(&self, position: Point<Pixels>) -> (u16, u16) {
        let at = |offset: Pixels, cell: Pixels, count: u16| ((offset / cell).max(0.) as u16).min(count.saturating_sub(1));
        (at(position.y - self.origin.y, self.cell.height, self.grid.0), at(position.x - self.origin.x, self.cell.width, self.grid.1))
    }

    /// The grid counts as sent only once a link took it, so a resize made while disconnected goes out on reconnect.
    fn measured(&mut self, origin: Point<Pixels>, cell: Size<Pixels>, grid: (u16, u16), cx: &mut Context<Self>) {
        (self.origin, self.cell, self.grid) = (origin, cell, grid);
        if grid == self.sent || grid.0 == 0 || grid.1 == 0 {
            self.resize = None;
            return;
        }
        if self.resize.as_ref().is_some_and(|(pending, _)| *pending == grid) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_AFTER).await;
            let _ = this.update(cx, |view, cx| {
                view.resize = None;
                if let Some(link) = view.link(cx) {
                    link.send(&ToServer::Resize { id: view.id, rows: grid.0, cols: grid.1 });
                    view.sent = grid;
                }
            });
        });
        self.resize = Some((grid, task));
    }

    fn link(&self, cx: &App) -> Option<pulpo_server::client::Link> {
        self.model.upgrade().and_then(|m| m.read(cx).link.clone())
    }

    fn send(&self, message: ToServer, cx: &App) {
        if let Some(link) = self.link(cx) {
            link.send(&message);
        }
    }

    fn input(&self, bytes: &[u8], cx: &App) {
        if let Some(link) = self.link(cx) {
            for chunk in bytes.chunks(INPUT_CHUNK) {
                link.input(self.id, chunk);
            }
        }
    }

    /// Printable keys go on to the input handler, so dead keys, press-and-hold and IMEs compose.
    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Keystroke { modifiers: m, key_char, .. } = &event.keystroke;
        if !m.control && !m.alt && !m.platform && !m.function && key_char.as_ref().is_some_and(|text| !text.chars().any(char::is_control)) {
            return;
        }
        if let Some(bytes) = term_input::key(&event.keystroke, &self.screen.modes) {
            self.typed = Instant::now();
            self.input(&bytes, cx);
            cx.stop_propagation();
        }
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if !self.screen.selection.is_empty() {
            self.send(ToServer::Copy { id: self.id }, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.typed = Instant::now();
            self.input(&term_input::paste(&text, &self.screen.modes), cx);
        }
    }

    /// Shift keeps the mouse for selecting even when the program asks for it.
    fn reports(&self, modifiers: Modifiers) -> bool {
        self.screen.modes.mouse != MouseMode::None && !modifiers.shift
    }

    fn report(&self, kind: MouseKind, button: term_input::Button, position: Point<Pixels>, modifiers: Modifiers, cx: &App) {
        let (row, col) = self.cell_at(position);
        if let Some(bytes) = term_input::mouse(kind, button, col, row, modifiers, &self.screen.modes) {
            self.input(&bytes, cx);
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(button) = button(event.button) else { return };
        if self.reports(event.modifiers) {
            self.pressed = Some(event.button);
            self.report(MouseKind::Down, button, event.position, event.modifiers, cx);
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let (row, col) = self.cell_at(event.position);
        if event.modifiers.platform {
            if let Some(url) = url_at(&self.screen, row, col) {
                cx.open_url(&url);
            }
            return;
        }
        let kind = match event.click_count {
            1 => SelectKind::Simple,
            2 => SelectKind::Word,
            _ => SelectKind::Line,
        };
        let at = (i32::from(row), col);
        (self.drag, self.pressed, self.hovered) = (Some((kind, at)), Some(event.button), Some((row, col)));
        self.send(if kind == SelectKind::Simple { ToServer::ClearSelection { id: self.id } } else { ToServer::Select { id: self.id, kind, start: at, end: at } }, cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let cell = self.cell_at(event.position);
        if self.hovered.replace(cell) == Some(cell) {
            return;
        }
        if self.reports(event.modifiers) {
            let (kind, button) = self.pressed.and_then(button).map_or((MouseKind::Move, term_input::Button::None), |b| (MouseKind::Drag, b));
            self.report(kind, button, event.position, event.modifiers, cx);
            return;
        }
        if let (Some(MouseButton::Left), Some((kind, start))) = (self.pressed, self.drag) {
            self.send(ToServer::Select { id: self.id, kind, start, end: (i32::from(cell.0), cell.1) }, cx);
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        (self.drag, self.pressed) = (None, None);
        if let Some(button) = button(event.button).filter(|_| self.reports(event.modifiers)) {
            self.report(MouseKind::Up, button, event.position, event.modifiers, cx);
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.cell.height <= px(0.) {
            return;
        }
        self.scrolled += event.delta.pixel_delta(self.cell.height).y;
        let lines = (self.scrolled / self.cell.height) as i32;
        if lines == 0 {
            return;
        }
        self.scrolled -= self.cell.height * lines as f32;
        let (row, col) = self.cell_at(event.position);
        match term_input::wheel(lines, col, row, &self.screen.modes) {
            Wheel::Bytes(bytes) => self.input(&bytes, cx),
            Wheel::Scroll(delta) => self.send(ToServer::Scroll { id: self.id, delta }, cx),
        }
    }
}

fn button(button: MouseButton) -> Option<term_input::Button> {
    match button {
        MouseButton::Left => Some(term_input::Button::Left),
        MouseButton::Middle => Some(term_input::Button::Middle),
        MouseButton::Right => Some(term_input::Button::Right),
        _ => None,
    }
}

/// The http(s) URL in the word under (row, col), without the punctuation that usually follows one.
fn url_at(screen: &Screen, row: u16, col: u16) -> Option<String> {
    let line = screen.lines.iter().find(|l| l.row == row)?;
    let cells: Vec<char> = line.runs.iter().flat_map(|run| run.text.chars().flat_map(move |c| if run.flags & WIDE != 0 { vec![c, '\0'] } else { vec![c] })).collect();
    let in_url = |c: &char| !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>' | '`');
    let col = usize::from(col);
    if !cells.get(col).is_some_and(in_url) {
        return None;
    }
    let start = cells[..col].iter().rposition(|c| !in_url(c)).map_or(0, |i| i + 1);
    let end = cells[col..].iter().position(|c| !in_url(c)).map_or(cells.len(), |i| col + i);
    let word: String = cells[start..end].iter().filter(|&&c| c != '\0').collect();
    let at = word.find("https://").or_else(|| word.find("http://"))?;
    Some(word[at..].trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']).to_string())
}

fn merge(screen: &mut Screen, frame: Screen) {
    if frame.full {
        *screen = frame;
        return;
    }
    let mut lines = std::mem::take(&mut screen.lines);
    for line in frame.lines {
        match lines.iter_mut().find(|l| l.row == line.row) {
            Some(old) => *old = line,
            None => lines.push(line),
        }
    }
    lines.retain(|l| l.row < frame.rows);
    *screen = Screen { lines, full: true, ..frame };
}

fn columns(line: &Line) -> impl Iterator<Item = (u16, &Run)> {
    line.runs.iter().scan(0, |col, run| {
        let start = *col;
        *col += run.cols;
        Some((start, run))
    })
}

/// The advance forced on each glyph, so wide and fallback glyphs stay on the grid.
fn glyph_width(run: &Run, cell: Pixels) -> Pixels {
    if run.flags & WIDE != 0 { cell * 2. } else { cell }
}

fn cell_size(window: &Window, cx: &App) -> Size<Pixels> {
    let text = theme::terminal_text();
    let id = window.text_system().resolve_font(&font(cx.theme().mono_font_family.clone()));
    let width = window.text_system().advance(id, text, 'm').map_or(text * 0.6, |a| a.width);
    size(width, (text * 1.3).round())
}

struct Colors {
    fg: Hsla,
    bg: Hsla,
    family: SharedString,
}

impl Colors {
    fn of(&self, paint: Paint, default: Hsla) -> Hsla {
        match paint {
            Paint::Default => default,
            Paint::Rgb(c) => rgb(c).into(),
        }
    }

    fn shape(&self, run: &Run, color: Hsla, cell: Pixels, window: &Window) -> ShapedLine {
        let mut font = font(self.family.clone());
        if run.flags & BOLD != 0 {
            font.weight = FontWeight::BOLD;
        }
        if run.flags & ITALIC != 0 {
            font.style = FontStyle::Italic;
        }
        let underline = (run.flags & (UNDERLINE | DOUBLE_UNDERLINE | UNDERCURL) != 0).then_some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: run.flags & UNDERCURL != 0 });
        let strikethrough = (run.flags & STRIKEOUT != 0).then_some(StrikethroughStyle { thickness: px(1.), color: Some(color) });
        let text_run = TextRun { len: run.text.len(), font, color, background_color: None, underline, strikethrough };
        window.text_system().shape_line(run.text.clone().into(), theme::terminal_text(), &[text_run], Some(glyph_width(run, cell)))
    }
}

fn cursor_shown(focused: bool, since_typed: Duration) -> bool {
    !focused || (since_typed.as_millis() / BLINK.as_millis()).is_multiple_of(2)
}

fn paint(bounds: Bounds<Pixels>, screen: &Screen, cell: Size<Pixels>, focused: bool, blink_on: bool, colors: &Colors, window: &mut Window, cx: &mut App) {
    let at = |row: u16, col: u16| point(bounds.origin.x + cell.width * col as f32, bounds.origin.y + cell.height * row as f32);
    let span = |row: u16, col: u16, cols: u16| Bounds::new(at(row, col), size(cell.width * cols as f32, cell.height));
    for line in &screen.lines {
        let mut quad: Option<(u16, u16, u32)> = None;
        for (col, run) in columns(line) {
            let bg = match run.bg {
                Paint::Rgb(c) => Some(c),
                Paint::Default => None,
            };
            match (&mut quad, bg) {
                (Some((_, end, c)), Some(bg)) if *end == col && *c == bg => *end += run.cols,
                _ => {
                    if let Some((start, end, c)) = quad.take() {
                        window.paint_quad(fill(span(line.row, start, end - start), rgb(c)));
                    }
                    quad = bg.map(|c| (col, col + run.cols, c));
                }
            }
        }
        if let Some((start, end, c)) = quad {
            window.paint_quad(fill(span(line.row, start, end - start), rgb(c)));
        }
        for (col, run) in columns(line) {
            let plain = run.flags & (UNDERLINE | DOUBLE_UNDERLINE | UNDERCURL | STRIKEOUT) == 0;
            if run.flags & HIDDEN != 0 || (plain && run.text.chars().all(|c| c == ' ')) {
                continue;
            }
            let fg = colors.of(run.fg, colors.fg);
            let fg = if run.flags & DIM != 0 { fg.opacity(0.66) } else { fg };
            let _ = colors.shape(run, fg, cell.width, window).paint(at(line.row, col), cell.height, TextAlign::Left, None, window, cx);
        }
    }
    for &(row, first, last) in &screen.selection {
        window.paint_quad(fill(span(row, first, last.saturating_sub(first) + 1), theme::terminal_selection()));
    }
    let Some(cursor) = screen.cursor.filter(|_| blink_on) else { return };
    let under = run_at(screen, cursor.row, cursor.col);
    let (col, cols) = cursor_block(screen, cursor);
    let block = span(cursor.row, col, cols);
    let shape = if focused { cursor.shape } else { CursorShape::HollowBlock };
    let color = theme::terminal_cursor();
    match shape {
        CursorShape::Block => {
            window.paint_quad(fill(block, color));
            if let Some((col, run)) = under.filter(|(_, run)| run.flags & HIDDEN == 0) {
                let glyph = colors.shape(run, colors.of(run.bg, colors.bg), cell.width, window);
                window.with_content_mask(Some(ContentMask { bounds: block }), |window| {
                    let _ = glyph.paint(at(cursor.row, col), cell.height, TextAlign::Left, None, window, cx);
                });
            }
        }
        CursorShape::Beam => window.paint_quad(fill(Bounds::new(block.origin, size(px(2.), cell.height)), color)),
        CursorShape::Underline => window.paint_quad(fill(Bounds::new(point(block.origin.x, block.bottom() - px(2.)), size(block.size.width, px(2.))), color)),
        CursorShape::HollowBlock => window.paint_quad(outline(block, color, BorderStyle::Solid)),
    }
}

/// The text an input method is still composing, underlined over the cursor.
fn paint_marked(text: &str, at: Point<Pixels>, cell: Size<Pixels>, colors: &Colors, window: &mut Window, cx: &mut App) {
    let underline = UnderlineStyle { thickness: px(1.), color: Some(colors.fg), wavy: false };
    let run = TextRun { len: text.len(), font: font(colors.family.clone()), color: colors.fg, background_color: None, underline: Some(underline), strikethrough: None };
    let line = window.text_system().shape_line(text.to_string().into(), theme::terminal_text(), &[run], None);
    window.paint_quad(fill(Bounds::new(at, size(line.width(), cell.height)), colors.bg));
    let _ = line.paint(at, cell.height, TextAlign::Left, None, window, cx);
}

fn run_at(screen: &Screen, row: u16, col: u16) -> Option<(u16, &Run)> {
    screen.lines.iter().find(|l| l.row == row).and_then(|line| columns(line).find(|(start, run)| (*start..start + run.cols).contains(&col)))
}

fn cursor_block(screen: &Screen, cursor: Cursor) -> (u16, u16) {
    match run_at(screen, cursor.row, cursor.col) {
        Some((start, run)) if run.flags & WIDE != 0 => (start + (cursor.col - start) / 2 * 2, 2),
        _ => (cursor.col, 1),
    }
}

impl EntityInputHandler for TermView {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        self.typed = Instant::now();
        self.input(text.as_bytes(), cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = Some(text.to_string()).filter(|text| !text.is_empty());
        cx.notify();
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let (row, col, cols) = self.screen.cursor.map_or((0, 0, 1), |cursor| {
            let (col, cols) = cursor_block(&self.screen, cursor);
            (cursor.row, col, cols)
        });
        Some(Bounds::new(self.origin + point(self.cell.width * col as f32, self.cell.height * row as f32), size(self.cell.width * cols as f32, self.cell.height)))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.typed = Instant::now();
            self.input(&term_input::paste(&text, &self.screen.modes), cx);
        }
    }
}

impl Focusable for TermView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TermView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = Colors { fg: theme.foreground, bg: theme.background, family: theme.mono_font_family.clone() };
        let (screen, focused, view) = (self.screen.clone(), self.focus.is_focused(window), cx.entity());
        let blink_on = cursor_shown(focused, self.typed.elapsed());
        if focused && let Some(model) = self.model.upgrade() {
            let id = self.id;
            model.update(cx, |m, _| {
                if let Some(workspace) = m.terminals.iter().find(|t| t.id == id).map(|t| t.workspace) {
                    m.last_terminal.insert(workspace, id);
                }
            });
        }
        if !focused {
            self.blinker = None;
        } else if self.blinker.is_none() {
            self.blinker = Some(cx.spawn(async move |this, cx| {
                loop {
                    let Ok(since) = this.read_with(cx, |view, _| view.typed.elapsed()) else { return };
                    cx.background_executor().timer(BLINK - Duration::from_millis((since.as_millis() % BLINK.as_millis()) as u64)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }));
        }
        let (focus, marked) = (self.focus.clone(), self.marked.clone());
        let measure = {
            let view = view.clone();
            move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                let cell = cell_size(window, cx);
                let grid = ((bounds.size.height / cell.height) as u16, (bounds.size.width / cell.width) as u16);
                view.update(cx, |view, cx| view.measured(bounds.origin, cell, grid, cx));
                cell
            }
        };
        let bg = colors.bg;
        let draw = move |bounds: Bounds<Pixels>, cell: Size<Pixels>, window: &mut Window, cx: &mut App| {
            window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(bounds, &screen, cell, focused, blink_on, &colors, window, cx);
                if let Some(text) = &marked {
                    let (row, col) = screen.cursor.map_or((0, 0), |cursor| (cursor.row, cursor_block(&screen, cursor).0));
                    paint_marked(text, bounds.origin + point(cell.width * col as f32, cell.height * row as f32), cell, &colors, window, cx);
                }
            });
            // A press that started here is followed outside the pane too, so the program sees the drag end.
            let moved = view.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && moved.read(cx).pressed.is_some() {
                    moved.update(cx, |view, cx| view.mouse_move(event, window, cx));
                }
            });
            let released = view.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && released.read(cx).pressed == Some(event.button) {
                    released.update(cx, |view, cx| view.mouse_up(event, window, cx));
                }
            });
        };
        div()
            .id(SharedString::from(format!("term-{}", self.id)))
            .test_support()
            .key_context("Terminal")
            .size_full()
            .px(theme::terminal_inset())
            .py(theme::terminal_inset() / 2.)
            .track_focus(&self.focus)
            .bg(bg)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(|this, event, window, cx| {
                if this.pressed.is_none() {
                    this.mouse_move(event, window, cx);
                }
            }))
            .on_scroll(cx.listener(Self::scroll))
            .child(canvas(measure, draw).size_full())
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, px, size};
    use pulpo_server::proto::ToServer;
    use pulpo_server::screen::{CursorShape, Paint, WIDE};

    use super::*;

    fn run(text: &str, cols: u16, flags: u16) -> Run {
        Run { text: text.into(), cols, fg: Paint::Default, bg: Paint::Default, flags }
    }

    fn screen(full: bool, lines: Vec<Line>, cursor: Option<Cursor>) -> Screen {
        Screen { rows: 3, cols: 10, full, lines, cursor, modes: Modes::default(), display_offset: 0, history: 0, selection: vec![] }
    }

    #[test]
    fn applies_damage_frames_over_a_full_frame() {
        let line = |row, text| Line { row, runs: vec![run(text, 10, 0)] };
        let mut state = screen(true, vec![line(0, "zero"), line(1, "one"), line(2, "two")], None);
        let cursor = Cursor { row: 1, col: 3, shape: CursorShape::Beam };
        merge(&mut state, screen(false, vec![line(1, "ONE")], Some(cursor)));
        assert_eq!(state.lines, vec![line(0, "zero"), line(1, "ONE"), line(2, "two")]);
        assert_eq!((state.cursor, state.full), (Some(cursor), true));
        merge(&mut state, screen(true, vec![line(0, "new")], None));
        assert_eq!(state.lines, vec![line(0, "new")]);
    }

    #[test]
    fn paints_wide_characters_on_two_cells() {
        let line = Line { row: 0, runs: vec![run("a", 1, 0), run("界界", 4, WIDE), run("b", 1, 0)] };
        let cell = px(7.5);
        let placed: Vec<(Pixels, Pixels)> = columns(&line).map(|(col, run)| (cell * col as f32, glyph_width(run, cell))).collect();
        assert_eq!(placed, [(px(0.), cell), (cell, cell * 2.), (cell * 5., cell)]);
    }

    #[test]
    fn the_cursor_blinks_only_while_focused() {
        let shown = |focused, ms| cursor_shown(focused, Duration::from_millis(ms));
        assert_eq!([shown(true, 0), shown(true, 600), shown(true, 1100), shown(false, 600)], [true, false, true, true]);
    }

    #[test]
    fn a_cursor_on_the_second_half_of_a_wide_char_covers_the_char() {
        let line = Line { row: 0, runs: vec![run("a", 1, 0), run("界界", 4, WIDE), run("b", 1, 0)] };
        let state = screen(true, vec![line], None);
        let block = |col| cursor_block(&state, Cursor { row: 0, col, shape: CursorShape::Block });
        assert_eq!([0, 1, 2, 3, 4, 5].map(block), [(0, 1), (1, 2), (1, 2), (3, 2), (3, 2), (5, 1)]);
        assert_eq!(cursor_block(&state, Cursor { row: 2, col: 7, shape: CursorShape::Block }), (7, 1));
    }

    #[test]
    fn finds_the_url_under_a_command_click() {
        let line = Line { row: 1, runs: vec![run("界", 2, WIDE), run(" see (https://pulpo.sh/docs?a=1). ok", 36, 0)] };
        let state = screen(true, vec![line], None);
        assert_eq!(url_at(&state, 1, 12).as_deref(), Some("https://pulpo.sh/docs?a=1"));
        assert_eq!(url_at(&state, 1, 4), None);
        assert_eq!(url_at(&state, 1, 37), None);
        assert_eq!(url_at(&state, 0, 12), None);
    }

    fn open(cx: &mut TestAppContext, link: Option<pulpo_server::client::Link>) -> (Entity<Model>, Entity<TermView>, &mut gpui_kit::VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let model = cx.new(|_| Model { link, ..Default::default() });
        let weak = model.downgrade();
        let (view, cx) = cx.add_window_view(|_, cx| TermView::new(7, weak, cx));
        (model, view, cx)
    }

    fn typed(typed: &std::sync::Mutex<Vec<(u32, Vec<u8>)>>) -> Vec<String> {
        typed.lock().unwrap().iter().map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned()).collect()
    }

    #[gpui_kit::test]
    fn composed_text_is_sent_once_it_is_committed(cx: &mut TestAppContext) {
        let (link, _, input) = pulpo_server::client::recorder_with_input();
        let (_model, view, cx) = open(cx, Some(link));
        view.update_in(cx, |v, window, cx| {
            v.replace_and_mark_text_in_range(None, "´", None, window, cx);
            assert_eq!(v.marked_text_range(window, cx), Some(0..1));
            v.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            v.replace_text_in_range(None, "é你", window, cx);
            assert_eq!(v.marked_text_range(window, cx), None);
        });
        assert_eq!(typed(&input), ["é你"]);
    }

    #[gpui_kit::test]
    fn plain_keys_go_through_the_input_handler_once_and_control_keys_through_key_down(cx: &mut TestAppContext) {
        let (link, _, input) = pulpo_server::client::recorder_with_input();
        let (_model, view, cx) = open(cx, Some(link));
        cx.update(|window, cx| {
            window.focus(&view.focus_handle(cx), cx);
            window.render_frame(cx);
            for key in ["a", "shift-b", "space", "ctrl-c", "up", "alt-f"] {
                window.press(key, cx);
            }
        });
        assert_eq!(typed(&input), ["a", "B", " ", "\x03", "\x1b[A", "\x1bf"]);
    }

    #[gpui_kit::test]
    fn a_huge_paste_goes_out_in_frames_the_server_accepts(cx: &mut TestAppContext) {
        let (link, _, input) = pulpo_server::client::recorder_with_input();
        let (_model, view, cx) = open(cx, Some(link));
        let text = "x".repeat(INPUT_CHUNK * 2 + 10);
        view.update(cx, |v, cx| v.input(text.as_bytes(), cx));
        let frames = typed(&input);
        assert_eq!(frames.iter().map(String::len).collect::<Vec<_>>(), [INPUT_CHUNK, INPUT_CHUNK, 10]);
        assert!(frames.concat() == text);
    }

    #[gpui_kit::test]
    fn painting_keeps_one_copy_of_the_screen(cx: &mut TestAppContext) {
        let (_, view, cx) = open(cx, None);
        let line = |row, text| Line { row, runs: vec![run(text, 4, 0)] };
        view.update(cx, |v, _| v.apply(screen(true, vec![line(0, "zero"), line(1, "one")], None)));
        cx.update(|window, cx| window.render_frame(cx));
        let before = view.read_with(cx, |v, _| Arc::as_ptr(&v.screen));
        view.update(cx, |v, _| v.apply(screen(false, vec![line(1, "ONE")], None)));
        assert_eq!(view.read_with(cx, |v, _| Arc::as_ptr(&v.screen)), before);
    }

    #[gpui_kit::test]
    fn a_resize_made_while_disconnected_is_sent_once_connected(cx: &mut TestAppContext) {
        let (model, _, cx) = open(cx, None);
        cx.simulate_resize(size(px(500.), px(400.)));
        cx.update(|window, cx| window.render_frame(cx));
        cx.executor().advance_clock(std::time::Duration::from_millis(60));
        cx.run_until_parked();
        let (link, sent) = pulpo_server::client::recorder();
        model.update(cx, |m, _| m.link = Some(link));
        cx.update(|window, cx| window.render_frame(cx));
        cx.executor().advance_clock(std::time::Duration::from_millis(60));
        cx.run_until_parked();
        assert!(matches!(sent.lock().unwrap().as_slice(), [ToServer::Resize { id: 7, .. }]), "{:?}", sent.lock().unwrap());
    }

    #[gpui_kit::test]
    fn measures_rows_and_cols_from_its_bounds(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let (link, sent) = pulpo_server::client::recorder();
        let model = cx.new(|_| Model { link: Some(link), ..Default::default() });
        let weak = model.downgrade();
        let (view, cx) = cx.add_window_view(|_, cx| TermView::new(7, weak, cx));
        for width in [px(500.), px(800.)] {
            cx.simulate_resize(size(width, px(400.)));
            cx.update(|window, cx| window.render_frame(cx));
            cx.executor().advance_clock(std::time::Duration::from_millis(20));
        }
        assert!(sent.lock().unwrap().is_empty());
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        let cell = view.read_with(cx, |v, _| v.cell);
        assert!(cell.width > px(0.) && cell.height == px(17.), "{cell:?}");
        let inset = theme::terminal_inset();
        let (rows, cols) = (((px(400.) - inset) / cell.height) as u16, ((px(800.) - inset * 2.) / cell.width) as u16);
        assert_eq!(*sent.lock().unwrap(), vec![ToServer::Resize { id: 7, rows, cols }]);
        assert_eq!(view.read_with(cx, |v, _| v.cell_at(gpui_kit::point(inset + cell.width * 3.5, inset / 2. + cell.height * 2.5))), (2, 3));
    }
}
