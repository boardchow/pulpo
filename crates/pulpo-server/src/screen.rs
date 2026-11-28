use crate::terminal::palette;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, GridCell};
use alacritty_terminal::index::{Column, Line as GridLine, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermDamage, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color, CursorShape as Shape, Rgb};
use serde::{Deserialize, Serialize};

pub const BOLD: u16 = 1;
pub const ITALIC: u16 = 1 << 1;
pub const UNDERLINE: u16 = 1 << 2;
pub const DOUBLE_UNDERLINE: u16 = 1 << 3;
pub const UNDERCURL: u16 = 1 << 4;
pub const STRIKEOUT: u16 = 1 << 5;
pub const DIM: u16 = 1 << 6;
pub const INVERSE: u16 = 1 << 7;
pub const HIDDEN: u16 = 1 << 8;
pub const WIDE: u16 = 1 << 9;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Screen {
    pub rows: u16,
    pub cols: u16,
    pub full: bool,
    pub lines: Vec<Line>,
    pub cursor: Option<Cursor>,
    pub modes: Modes,
    pub display_offset: u32,
    pub history: u32,
    pub selection: Vec<(u16, u16, u16)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub row: u16,
    pub runs: Vec<Run>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub cols: u16,
    pub fg: Paint,
    pub bg: Paint,
    pub flags: u16,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Default,
    Rgb(u32),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum CursorShape {
    Block,
    Beam,
    Underline,
    HollowBlock,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub shape: CursorShape,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub enum MouseMode {
    #[default]
    None,
    Click,
    Drag,
    Motion,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct Modes {
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub alt_screen: bool,
    pub focus_events: bool,
    pub alternate_scroll: bool,
    pub mouse: MouseMode,
    pub sgr_mouse: bool,
    pub utf8_mouse: bool,
}

pub fn screen(term: &mut Term<impl EventListener>, full: bool) -> Screen {
    let (rows, cols) = (term.screen_lines(), term.columns());
    let damaged: Option<Vec<usize>> = match term.damage() {
        TermDamage::Partial(lines) if !full => Some(lines.map(|d| d.line).collect()),
        _ => None,
    };
    term.reset_damage();
    let content = term.renderable_content();
    let offset = content.display_offset;
    let mut lines: Vec<Line> = (0..rows)
        .filter(|r| damaged.as_ref().is_none_or(|d| d.contains(r)))
        .map(|row| Line {
            row: row as u16,
            runs: Vec::new(),
        })
        .collect();
    let mut blank_from = vec![0; rows];
    for cell in term.renderable_content().display_iter {
        if let (false, Some(p)) = (
            cell.cell.is_empty() || cell.flags.intersects(Flags::WIDE_CHAR_SPACER),
            point_to_viewport(offset, cell.point),
        ) {
            blank_from[p.line] = p.column.0 + 1;
        }
    }
    let (mut was_blank, mut current) = (false, 0);
    for cell in content.display_iter {
        let Some(point) = point_to_viewport(offset, cell.point) else {
            continue;
        };
        let flags = cell.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        while lines.get(current).is_some_and(|l| (l.row as usize) < point.line) {
            current += 1;
        }
        let Some(line) = lines.get_mut(current).filter(|l| l.row as usize == point.line) else {
            continue;
        };
        let wide = flags.contains(Flags::WIDE_CHAR);
        let blanked = flags.intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER);
        let (c, extra) = if blanked { (' ', None) } else { (cell.c, cell.zerowidth()) };
        let (mut fg, mut bg) = (paint(term, cell.fg), paint(term, cell.bg));
        if flags.contains(Flags::INVERSE) {
            let resolve = |p, default| {
                if p == Paint::Default {
                    Paint::Rgb(rgb(default))
                } else {
                    p
                }
            };
            (fg, bg) = (resolve(bg, 257), resolve(fg, 256));
        }
        let bits = style_bits(flags) | if wide { WIDE } else { 0 };
        let cols_taken = if wide { 2 } else { 1 };
        let blank = point.column.0 >= blank_from[point.line];
        let joins = std::mem::replace(&mut was_blank, blank) == blank;
        match line.runs.last_mut().filter(|run| joins && (run.fg, run.bg, run.flags) == (fg, bg, bits)) {
            Some(run) => {
                run.text.push(c);
                run.text.extend(extra.into_iter().flatten());
                run.cols += cols_taken;
            }
            None => {
                let mut text = String::from(c);
                text.extend(extra.into_iter().flatten());
                line.runs.push(Run {
                    text,
                    cols: cols_taken,
                    fg,
                    bg,
                    flags: bits,
                });
            }
        }
    }
    let cursor = (offset == 0 && content.mode.contains(TermMode::SHOW_CURSOR))
        .then(|| {
            match content.cursor.shape {
                Shape::Block => Some(CursorShape::Block),
                Shape::Beam => Some(CursorShape::Beam),
                Shape::Underline => Some(CursorShape::Underline),
                Shape::HollowBlock => Some(CursorShape::HollowBlock),
                Shape::Hidden => None,
            }
            .zip(point_to_viewport(0, content.cursor.point))
        })
        .flatten()
        .map(|(shape, p)| Cursor {
            row: p.line as u16,
            col: p.column.0 as u16,
            shape,
        });
    let mode = content.mode;
    let selection = content
        .selection
        .map(|range| selected_rows(&range, offset, rows, cols))
        .unwrap_or_default();
    Screen {
        rows: rows as u16,
        cols: cols as u16,
        full: damaged.is_none(),
        lines,
        cursor,
        modes: Modes {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            focus_events: mode.contains(TermMode::FOCUS_IN_OUT),
            alternate_scroll: mode.contains(TermMode::ALTERNATE_SCROLL),
            mouse: if mode.contains(TermMode::MOUSE_MOTION) {
                MouseMode::Motion
            } else if mode.contains(TermMode::MOUSE_DRAG) {
                MouseMode::Drag
            } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
                MouseMode::Click
            } else {
                MouseMode::None
            },
            sgr_mouse: mode.contains(TermMode::SGR_MOUSE),
            utf8_mouse: mode.contains(TermMode::UTF8_MOUSE),
        },
        display_offset: offset as u32,
        history: term.history_size() as u32,
        selection,
    }
}

fn hex(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

fn rgb(index: usize) -> u32 {
    hex(palette(index))
}

fn paint(term: &Term<impl EventListener>, color: Color) -> Paint {
    let indexed = |i: usize| Paint::Rgb(term.colors()[i].map_or_else(|| rgb(i), hex));
    match color {
        Color::Spec(c) => Paint::Rgb(hex(c)),
        Color::Indexed(i) => indexed(i as usize),
        Color::Named(name) => match name as usize {
            i @ 0..16 => indexed(i),
            i @ 259..=265 => indexed(i - 259),
            _ => Paint::Default,
        },
    }
}

fn style_bits(flags: Flags) -> u16 {
    let table = [
        (Flags::BOLD, BOLD),
        (Flags::ITALIC, ITALIC),
        (
            Flags::UNDERLINE | Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE,
            UNDERLINE,
        ),
        (Flags::DOUBLE_UNDERLINE, DOUBLE_UNDERLINE),
        (Flags::UNDERCURL, UNDERCURL),
        (Flags::STRIKEOUT, STRIKEOUT),
        (Flags::DIM, DIM),
        (Flags::INVERSE, INVERSE),
        (Flags::HIDDEN, HIDDEN),
    ];
    table
        .iter()
        .filter(|(f, _)| flags.intersects(*f))
        .fold(0, |bits, (_, bit)| bits | bit)
}

fn selected_rows(
    range: &alacritty_terminal::selection::SelectionRange,
    offset: usize,
    rows: usize,
    cols: usize,
) -> Vec<(u16, u16, u16)> {
    (0..rows)
        .filter_map(|row| {
            let line = GridLine(row as i32 - offset as i32);
            let hit = |c: &usize| range.contains(Point::new(line, Column(*c)));
            let first = (0..cols).find(hit)?;
            let last = (0..cols).rev().find(hit)?;
            Some((row as u16, first as u16, last as u16))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Listener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(rows: usize, cols: usize) -> Term<Listener> {
        Term::new(
            Config::default(),
            &TermSize::new(cols, rows),
            Listener::default(),
        )
    }

    fn feed(term: &mut Term<Listener>, bytes: &[u8]) {
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(term, bytes);
    }

    fn screen_of(bytes: &[u8], rows: usize, cols: usize, full: bool) -> Screen {
        let mut t = term(rows, cols);
        feed(&mut t, bytes);
        screen(&mut t, full)
    }

    fn text(s: &Screen, row: usize) -> String {
        s.lines[row].runs.iter().map(|r| r.text.as_str()).collect()
    }

    #[test]
    fn merges_cells_of_one_style_into_runs() {
        let s = screen_of(b"ab\x1b[31mcd\x1b[0me", 2, 10, true);
        let runs = &s.lines[0].runs;
        assert_eq!(
            runs.iter().map(|r| r.text.as_str()).collect::<Vec<_>>()[..3],
            ["ab", "cd", "e"]
        );
        assert_eq!(runs[1].fg, Paint::Rgb(0xEB5757));
    }

    #[test]
    fn wide_and_combining_characters_take_their_columns() {
        let s = screen_of("a界e\u{301}x".as_bytes(), 1, 10, true);
        let cols: u16 = s.lines[0].runs.iter().map(|r| r.cols).sum();
        assert_eq!(cols, 10);
        assert!(s.lines[0].runs.iter().any(|r| r.text.contains("e\u{301}")));
        assert_eq!(s.cursor.unwrap().col, 5);
        assert!(
            s.lines[0]
                .runs
                .iter()
                .any(|r| r.text == "界" && r.cols == 2 && r.flags & WIDE != 0)
        );
    }

    #[test]
    fn sends_only_the_lines_that_changed() {
        let mut t = term(3, 10);
        feed(&mut t, b"one\r\ntwo\r\nthree");
        screen(&mut t, true);
        feed(&mut t, b"\x1b[2;1Hxx");
        let s = screen(&mut t, false);
        assert!(!s.full);
        let rows: Vec<u16> = s.lines.iter().map(|l| l.row).collect();
        assert!(rows.contains(&1) && !rows.contains(&0));
    }

    #[test]
    fn reports_the_modes_the_app_needs_to_encode_input() {
        let s = screen_of(
            b"\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[?1049h",
            3,
            10,
            true,
        );
        assert!(
            s.modes.app_cursor
                && s.modes.bracketed_paste
                && s.modes.sgr_mouse
                && s.modes.alt_screen
        );
        assert_eq!(s.modes.mouse, MouseMode::Click);
    }

    #[test]
    fn default_colors_stay_default_and_palette_colors_resolve() {
        let s = screen_of(b"a\x1b[38;5;196mb\x1b[38;2;1;2;3mc\x1b[44md", 1, 4, true);
        let runs = &s.lines[0].runs;
        assert_eq!((runs[0].fg, runs[0].bg), (Paint::Default, Paint::Default));
        assert_eq!(runs[1].fg, Paint::Rgb(0xFF0000));
        assert_eq!(runs[2].fg, Paint::Rgb(0x010203));
        assert_eq!(runs[3].bg, Paint::Rgb(0x8FA4FF));
    }

    #[test]
    fn inverse_swaps_colors_on_the_server_and_resolves_defaults() {
        let s = screen_of(b"\x1b[7mx\x1b[31mr", 1, 2, true);
        let runs = &s.lines[0].runs;
        assert_eq!(
            (runs[0].fg, runs[0].bg),
            (Paint::Rgb(0x090909), Paint::Rgb(0xE3E4E7))
        );
        assert_eq!(
            (runs[1].fg, runs[1].bg),
            (Paint::Rgb(0x090909), Paint::Rgb(0xEB5757))
        );
        assert!(runs[0].flags & INVERSE != 0);
    }

    #[test]
    fn hidden_cells_are_sent_as_spaces() {
        let s = screen_of(b"\x1b[8msecret", 1, 6, true);
        assert_eq!(text(&s, 0), "      ");
    }

    #[test]
    fn style_flags_become_bits() {
        let s = screen_of(b"\x1b[1;3;4;9;2mx", 1, 1, true);
        assert_eq!(
            s.lines[0].runs[0].flags,
            BOLD | ITALIC | UNDERLINE | STRIKEOUT | DIM
        );
    }

    #[test]
    fn the_cursor_is_hidden_when_asked_or_scrolled_into_history() {
        assert!(screen_of(b"x", 2, 5, true).cursor.is_some());
        assert!(screen_of(b"\x1b[?25l", 2, 5, true).cursor.is_none());
        let mut t = term(2, 5);
        feed(&mut t, b"1\r\n2\r\n3\r\n4");
        t.scroll_display(alacritty_terminal::grid::Scroll::Delta(1));
        let s = screen(&mut t, true);
        assert!(s.cursor.is_none());
        assert_eq!((s.display_offset, s.history), (1, 2));
    }

    #[test]
    fn cursor_shape_follows_decscusr() {
        let s = screen_of(b"\x1b[6 q", 1, 5, true);
        assert_eq!(s.cursor.unwrap().shape, CursorShape::Beam);
    }

    #[test]
    fn selection_is_reported_per_visible_row() {
        use alacritty_terminal::index::Side;
        use alacritty_terminal::selection::{Selection, SelectionType};
        let mut t = term(3, 10);
        feed(&mut t, b"hello\r\nworld\r\nagain");
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(GridLine(0), Column(2)),
            Side::Left,
        );
        sel.update(Point::new(GridLine(1), Column(3)), Side::Right);
        t.selection = Some(sel);
        assert_eq!(screen(&mut t, true).selection, [(0, 2, 9), (1, 0, 3)]);
    }
}
