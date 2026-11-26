use crate::proto::SelectKind;
use crate::pty::Pty;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HISTORY: usize = 10_000;
const BUFFER: usize = 4 << 20;

const ANSI: [u32; 16] = [
    0x232429, 0xEB5757, 0x4CB782, 0xFCC581, 0x8FA4FF, 0xF1ADE0, 0x58EBDD, 0xD4D4D4, 0x595A5C, 0xF2777A, 0x6FD3A0, 0xFDD6A3, 0x94A8FF,
    0xF5C4EA, 0x55CDFF, 0xFFFFFF,
];
const BUSY_FOR: Duration = Duration::from_millis(1500);
/// Output this soon after input is the program answering you (echo, redraw), not work.
const ECHO: Duration = Duration::from_millis(400);
const BLIP: Duration = Duration::from_millis(300);
const TASK: Duration = Duration::from_secs(1);
const FOREGROUND: u32 = 0xE3E4E7;
const BACKGROUND: u32 = 0x101012;

fn rgb(hex: u32) -> Rgb {
    Rgb { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8 }
}

pub fn palette(index: usize) -> Rgb {
    match index {
        0..16 => rgb(ANSI[index]),
        16..232 => {
            let level = |n: usize| if n == 0 { 0 } else { (55 + 40 * n) as u8 };
            let n = index - 16;
            Rgb { r: level(n / 36), g: level(n / 6 % 6), b: level(n % 6) }
        }
        232..=255 => {
            let v = (8 + 10 * (index - 232)) as u8;
            Rgb { r: v, g: v, b: v }
        }
        257 => rgb(BACKGROUND),
        _ => rgb(FOREGROUND),
    }
}

#[derive(Clone, Default)]
pub struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

pub struct Terminal {
    pub id: u32,
    pub tag: String,
    pub workspace: u64,
    pub cwd: PathBuf,
    pub title: String,
    pub unread: bool,
    pub last_output: Instant,
    last_input: Instant,
    last_activity: Instant,
    working_since: Option<Instant>,
    pub pty: Pty,
    term: Term<Listener>,
    processor: Processor,
    events: Listener,
    // shortcut: scrollback older than this is lost across a server upgrade, move to a screen snapshot if it matters.
    buffer: Vec<u8>,
}

impl Terminal {
    pub fn new(id: u32, tag: String, workspace: u64, cwd: PathBuf, pty: Pty, rows: u16, cols: u16) -> Terminal {
        let events = Listener::default();
        let config = Config { scrolling_history: HISTORY, ..Config::default() };
        let term = Term::new(config, &size(rows, cols), events.clone());
        Terminal {
            id,
            tag,
            workspace,
            cwd,
            title: String::new(),
            unread: false,
            last_output: Instant::now(),
            last_input: Instant::now(),
            last_activity: Instant::now(),
            working_since: None,
            pty,
            term,
            processor: Processor::new(),
            events,
            buffer: Vec::new(),
        }
    }

    pub fn term(&self) -> &Term<Listener> {
        &self.term
    }

    pub fn term_mut(&mut self) -> &mut Term<Listener> {
        &mut self.term
    }

    pub fn size(&self) -> (u16, u16) {
        (self.term.screen_lines() as u16, self.term.columns() as u16)
    }

    pub fn buffer(&self) -> &[u8] {
        &self.buffer[self.buffer.len().saturating_sub(BUFFER)..]
    }

    pub fn typed(&mut self, now: Instant) {
        self.last_input = now;
    }

    pub fn seen(&mut self) {
        self.unread = false;
    }

    pub fn working(&self, now: Instant) -> bool {
        self.active(now) && self.working_since.is_some_and(|since| self.last_activity.duration_since(since) >= BLIP)
    }

    fn active(&self, now: Instant) -> bool {
        now.duration_since(self.last_activity) < BUSY_FOR
    }

    pub fn settle(&mut self, now: Instant) {
        if !self.active(now)
            && let Some(since) = self.working_since.take()
            && self.last_activity.duration_since(since) >= TASK
        {
            self.unread = true;
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.feed_at(bytes, Instant::now())
    }

    // shortcut: a new prompt (OSC 133 A) does not end a run, add it if redraws at the prompt show as work.
    pub fn feed_at(&mut self, bytes: &[u8], now: Instant) -> Vec<u8> {
        self.last_output = now;
        if now.duration_since(self.last_input) > ECHO {
            self.settle(now);
            if !self.active(now) {
                self.working_since = Some(now);
            }
            self.last_activity = now;
        }
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > 2 * BUFFER {
            self.buffer.drain(..self.buffer.len() - BUFFER);
        }
        self.processor.advance(&mut self.term, bytes);
        let events = std::mem::take(&mut *self.events.0.lock().unwrap());
        let mut reply = Vec::new();
        for event in events {
            match event {
                Event::PtyWrite(text) => reply.extend(text.into_bytes()),
                Event::Title(title) => self.title = title,
                Event::ResetTitle => self.title.clear(),
                Event::Bell => self.unread = true,
                Event::ColorRequest(index, format) => {
                    let color = self.term.colors()[index].unwrap_or_else(|| palette(index));
                    reply.extend(format(color).into_bytes());
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = WindowSize { num_lines: self.term.screen_lines() as u16, num_cols: self.term.columns() as u16, cell_width: 0, cell_height: 0 };
                    reply.extend(format(size).into_bytes());
                }
                // shortcut: the server has no clipboard access, so a load reads as empty; read it in the app if it matters.
                Event::ClipboardLoad(_, format) => reply.extend(format("").into_bytes()),
                _ => {}
            }
        }
        reply
    }

    pub fn scroll(&mut self, delta: i32) {
        // The client's number is clamped before it reaches alacritty's unchecked addition.
        let reach = (self.term.history_size() + self.term.screen_lines()) as i32;
        self.term.scroll_display(Scroll::Delta(delta.clamp(-reach, reach)));
    }

    /// Whether it was scrolled up.
    pub fn scroll_to_bottom(&mut self) -> bool {
        let scrolled = self.term.grid().display_offset() != 0;
        self.term.scroll_display(Scroll::Bottom);
        scrolled
    }

    /// Points are (viewport row, col); a grid line is the viewport row less how far the view is scrolled up.
    pub fn select(&mut self, kind: SelectKind, start: (i32, u16), end: (i32, u16)) {
        let offset = self.term.grid().display_offset() as i32;
        let (top, bottom) = (-(self.term.history_size() as i32) - 1, self.term.screen_lines() as i32);
        let point = |(row, col): (i32, u16)| Point::new(Line(row.clamp(top, bottom) - offset), Column(col as usize));
        let ty = match kind {
            SelectKind::Simple => SelectionType::Simple,
            SelectKind::Word => SelectionType::Semantic,
            SelectKind::Line => SelectionType::Lines,
        };
        let (start, end) = (point(start), point(end));
        // Both end cells are in: alacritty drops a cell entered from its far side.
        let (from, to) = if end < start { (Side::Right, Side::Left) } else { (Side::Left, Side::Right) };
        let mut selection = Selection::new(ty, start, from);
        selection.update(end, to);
        self.term.selection = Some(selection);
    }

    /// After an upgrade: the answers to old queries are dropped, and a resize nudge makes full-screen programs redraw.
    pub fn replay(&mut self, output: &[u8]) {
        let (rows, cols) = self.size();
        let _ = self.feed(output);
        self.resize(rows - 1, cols);
        self.resize(rows, cols);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.term.resize(size(rows, cols));
        let (rows, cols) = self.size();
        self.pty.resize(rows, cols);
        self.typed(Instant::now());
    }

    #[cfg(test)]
    fn line_text(&self, row: i32) -> String {
        let line = &self.term.grid()[Line(row)];
        (0..self.term.columns()).map(|c| line[Column(c)].c).collect::<String>().trim_end().to_string()
    }
}

/// Sizes come from the apps: a huge one would have the emulator allocate billions of cells.
pub fn clamp(rows: u16, cols: u16) -> (u16, u16) {
    (rows.clamp(1, 1000), cols.clamp(1, 2000))
}

fn size(rows: u16, cols: u16) -> TermSize {
    let (rows, cols) = clamp(rows, cols);
    TermSize::new(cols as usize, rows as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn terminal_with(program: &str, args: &[&str], rows: u16, cols: u16) -> Terminal {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let pty = crate::pty::spawn(program, &args, Path::new("/"), &[], &[], (rows, cols)).unwrap();
        Terminal::new(1, "t".into(), 1, PathBuf::from("/"), pty, rows, cols)
    }

    fn terminal_running(script: &str, rows: u16, cols: u16) -> Terminal {
        terminal_with("/bin/sh", &["-c", script], rows, cols)
    }

    fn idle_terminal(rows: u16, cols: u16) -> Terminal {
        terminal_with("cat", &[], rows, cols)
    }

    #[test]
    fn shows_what_a_program_prints() {
        let mut t = terminal_running("printf 'hello\\r\\nworld'", 5, 20);
        t.feed(b"hello\r\nworld");
        assert_eq!(t.line_text(0), "hello");
        assert_eq!(t.line_text(1), "world");
    }

    #[test]
    fn answers_a_cursor_position_query() {
        let mut t = idle_terminal(5, 20);
        assert_eq!(t.feed(b"ab\x1b[6n"), b"\x1b[1;3R");
    }

    #[test]
    fn answers_a_background_color_query_from_the_palette() {
        let mut t = idle_terminal(5, 20);
        assert_eq!(t.feed(b"\x1b]11;?\x07"), b"\x1b]11;rgb:1010/1010/1212\x07");
    }

    #[test]
    fn keeps_the_title_and_marks_a_bell_unread() {
        let mut t = idle_terminal(5, 20);
        t.feed(b"\x1b]0;build\x07\x07");
        assert_eq!(t.title, "build");
        assert!(t.unread);
    }

    const SEC: Duration = Duration::from_secs(1);

    fn at(t: &mut Terminal, base: Instant, millis: u64) {
        t.feed_at(b"x", base + Duration::from_millis(millis));
    }

    #[test]
    fn a_long_run_of_output_marks_unread_and_seen_clears_it() {
        let mut t = idle_terminal(5, 20);
        let base = Instant::now() + 10 * SEC;
        t.typed(base);
        for ms in (500..=2000).step_by(250) {
            at(&mut t, base, ms);
        }
        assert!(t.working(base + 2 * SEC));
        t.settle(base + 3 * SEC);
        assert!(!t.unread);
        assert!(!t.working(base + 4 * SEC));
        t.settle(base + 4 * SEC);
        assert!(t.unread);
        t.seen();
        assert!(!t.unread);
    }

    #[test]
    fn echo_of_typing_is_not_work() {
        let mut t = idle_terminal(5, 20);
        let base = Instant::now() + 10 * SEC;
        for ms in (0..3000).step_by(200) {
            t.typed(base + Duration::from_millis(ms));
            at(&mut t, base, ms + 50);
        }
        assert!(!t.working(base + 3 * SEC));
        t.settle(base + 10 * SEC);
        assert!(!t.unread);
    }

    #[test]
    fn a_short_run_is_a_redraw() {
        let mut t = idle_terminal(5, 20);
        let base = Instant::now() + 10 * SEC;
        t.typed(base);
        at(&mut t, base, 500);
        at(&mut t, base, 700);
        assert!(!t.working(base + Duration::from_millis(800)));
        t.settle(base + 5 * SEC);
        assert!(!t.unread);
    }

    #[test]
    fn working_stops_when_the_output_does() {
        let mut t = idle_terminal(5, 20);
        let base = Instant::now() + 10 * SEC;
        t.typed(base);
        for ms in (500..=1000).step_by(100) {
            at(&mut t, base, ms);
        }
        assert!(t.working(base + Duration::from_millis(1200)));
        assert!(!t.working(base + 3 * SEC));
    }

    #[test]
    fn a_bell_marks_unread() {
        let mut t = idle_terminal(5, 20);
        assert!(!t.unread);
        t.feed(b"\x07");
        assert!(t.unread);
    }

    #[test]
    fn keeps_only_the_newest_four_megabytes_of_output() {
        let mut t = idle_terminal(5, 20);
        for _ in 0..5 {
            t.feed(&vec![b'x'; 1 << 20]);
        }
        assert_eq!(t.buffer().len(), 4 << 20);
    }

    #[test]
    fn resizing_changes_the_screen() {
        let mut t = idle_terminal(5, 20);
        t.resize(8, 30);
        assert_eq!((t.term().screen_lines(), t.term().columns()), (8, 30));
    }
}
