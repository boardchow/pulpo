use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, Context, FocusHandle, Focusable, FontStyle, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render, ShapedLine,
    SharedString, Size, StrikethroughStyle, Styled as _, Task, TextAlign, TextRun, UnderlineStyle, WeakEntity, Window, canvas, div, fill, font, outline, point, px, rgb, size,
};
use pulpo_server::proto::ToServer;
use pulpo_server::screen::{BOLD, CursorShape, DIM, DOUBLE_UNDERLINE, HIDDEN, ITALIC, Line, Modes, Paint, Run, STRIKEOUT, Screen, UNDERCURL, UNDERLINE, WIDE};

use crate::model::Model;
use crate::theme;

const RESIZE_AFTER: Duration = Duration::from_millis(50);

pub struct TermView {
    pub id: u32,
    screen: Screen,
    focus: FocusHandle,
    model: WeakEntity<Model>,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    grid: (u16, u16),
    resize: Option<Task<()>>,
}

impl TermView {
    pub fn new(id: u32, model: WeakEntity<Model>, cx: &mut Context<Self>) -> Self {
        let screen = Screen { rows: 0, cols: 0, full: true, lines: vec![], cursor: None, modes: Modes::default(), display_offset: 0, history: 0, selection: vec![] };
        Self { id, screen, focus: cx.focus_handle(), model, origin: Point::default(), cell: Size::default(), grid: (0, 0), resize: None }
    }

    pub fn apply(&mut self, frame: Screen) {
        merge(&mut self.screen, frame);
    }

    fn measured(&mut self, origin: Point<Pixels>, cell: Size<Pixels>, grid: (u16, u16), cx: &mut Context<Self>) {
        (self.origin, self.cell) = (origin, cell);
        if grid == self.grid || grid.0 == 0 || grid.1 == 0 {
            return;
        }
        self.grid = grid;
        self.resize = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_AFTER).await;
            let _ = this.update(cx, |view, cx| {
                if let Some(link) = view.model.upgrade().and_then(|m| m.read(cx).link.clone()) {
                    link.send(&ToServer::Resize { id: view.id, rows: grid.0, cols: grid.1 });
                }
            });
        }));
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "the Terminal tab reads these to encode mouse and keys"))]
impl TermView {
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn cell(&self) -> Size<Pixels> {
        self.cell
    }

    /// The (row, col) under a window position, clamped to the grid.
    pub fn cell_at(&self, position: Point<Pixels>) -> (u16, u16) {
        let at = |offset: Pixels, cell: Pixels, count: u16| ((offset / cell).max(0.) as u16).min(count.saturating_sub(1));
        (at(position.y - self.origin.y, self.cell.height, self.grid.0), at(position.x - self.origin.x, self.cell.width, self.grid.1))
    }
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

fn paint(bounds: Bounds<Pixels>, screen: &Screen, cell: Size<Pixels>, focused: bool, colors: &Colors, window: &mut Window, cx: &mut App) {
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
    let Some(cursor) = screen.cursor else { return };
    let under = screen.lines.iter().find(|l| l.row == cursor.row).and_then(|line| columns(line).find(|(col, run)| (*col..col + run.cols).contains(&cursor.col)));
    let wide = under.is_some_and(|(_, run)| run.flags & WIDE != 0);
    let block = span(cursor.row, cursor.col, if wide { 2 } else { 1 });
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

impl Focusable for TermView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TermView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = Colors { fg: theme.foreground, bg: theme.title_bar, family: theme.mono_font_family.clone() };
        let (screen, focused, view) = (self.screen.clone(), self.focus.is_focused(window), cx.entity());
        let measure = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let cell = cell_size(window, cx);
            let grid = ((bounds.size.height / cell.height) as u16, (bounds.size.width / cell.width) as u16);
            view.update(cx, |view, cx| view.measured(bounds.origin, cell, grid, cx));
            cell
        };
        let bg = colors.bg;
        let draw = move |bounds, cell, window: &mut Window, cx: &mut App| paint(bounds, &screen, cell, focused, &colors, window, cx);
        div().size_full().track_focus(&self.focus).bg(bg).child(canvas(measure, draw).size_full())
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, TestAppContext, px, size};
    use pulpo_server::proto::ToServer;
    use pulpo_server::screen::{Cursor, CursorShape, Paint, WIDE};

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
        let cell = view.read_with(cx, |v, _| v.cell());
        assert!(cell.width > px(0.) && cell.height == px(17.), "{cell:?}");
        let (rows, cols) = ((px(400.) / cell.height) as u16, (px(800.) / cell.width) as u16);
        assert_eq!(*sent.lock().unwrap(), vec![ToServer::Resize { id: 7, rows, cols }]);
        assert_eq!(view.read_with(cx, |v, _| v.cell_at(gpui_kit::point(cell.width * 3.5, cell.height * 2.5))), (2, 3));
    }
}
