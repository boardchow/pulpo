use crate::proto::SelectKind;
use crate::pty::Pty;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{ClearMode, CursorShape, CursorStyle, Handler as _, Processor, Rgb};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HISTORY: usize = 10_000;
const BUFFER: usize = 4 << 20;
const CLIPBOARD: usize = 1 << 20;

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
const BACKGROUND: u32 = 0x090909;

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
    /// What the program copied (OSC 52), for the apps' clipboards.
    pub copied: Option<String>,
    last_input: Instant,
    last_activity: Instant,
    working_since: Option<Instant>,
    pub pty: Pty,
    term: Term<Listener>,
    processor: Processor,
    events: Listener,
    // shortcut: scrollback older than this is lost across a server upgrade, move to a screen snapshot if it matters.
    buffer: Vec<u8>,
    /// Lines our own shrinks pushed into history: growing back may bring only these down.
    pushed: usize,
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
            copied: None,
            last_input: Instant::now(),
            last_activity: Instant::now(),
            working_since: None,
            pty,
            term,
            processor: Processor::new(),
            events,
            buffer: Vec::new(),
            pushed: 0,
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

    pub fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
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
        // `clear` erases history, then the screen, which the emulator moves into history. shortcut: missed when the two arrive in separate reads.
        if bytes.windows(4).any(|w| w == b"\x1b[3J") {
            self.term.clear_screen(ClearMode::Saved);
            self.pushed = 0;
        }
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
                Event::ClipboardStore(_, text) if text.len() <= CLIPBOARD => self.copied = Some(text),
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

    /// The mode bits and the cursor style (a DECSCUSR number, 0 for the default): set long ago, they may be older than the buffer.
    pub fn modes(&self) -> (u32, u8) {
        let style = self.term.cursor_style();
        let shape = match style.shape {
            CursorShape::Underline => 3,
            CursorShape::Beam => 5,
            _ => 1,
        };
        let cursor = if style == CursorStyle::default() { 0 } else { shape + u8::from(!style.blinking) };
        (self.term.mode().bits(), cursor)
    }

    /// After an upgrade: the answers to old queries are dropped, the modes the output no longer holds are set again
    /// (`None` from an older server), and a resize nudge makes full-screen programs redraw.
    pub fn replay(&mut self, output: &[u8], modes: Option<(u32, u8)>) {
        let (rows, cols) = self.size();
        let _ = self.feed(output);
        if let Some((mode, cursor)) = modes {
            let _ = self.feed(&restore(*self.term.mode(), TermMode::from_bits_truncate(mode), cursor));
        }
        self.copied = None;
        // Only the PTY: shrinking the emulator and growing it back would pull scrollback onto the screen.
        self.pty.resize(rows - 1, cols);
        self.pty.resize(rows, cols);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (old, new) = (self.term.screen_lines(), clamp(rows, cols).0 as usize);
        let (cursor, history) = (self.term.grid().cursor.point.line.0.max(0) as usize, self.term.grid().history_size());
        self.term.resize(size(rows, cols));
        if !self.term.mode().contains(TermMode::ALT_SCREEN) {
            if new < old {
                self.pushed += (cursor + 1).saturating_sub(new);
            } else if new > old {
                // The emulator fills grown rows from history, even history no shrink of ours pushed there.
                let allowed = self.pushed.min(new - old);
                let extra = history.min(new - old).saturating_sub(allowed);
                self.pushed -= allowed;
                if extra > 0 {
                    self.term.scroll_up(extra);
                    self.term.move_up(extra);
                }
            }
        }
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

/// The private modes a program sets, with their DECSET numbers; resets go first, as some exclude others.
const PRIVATE_MODES: [(TermMode, u16); 12] = [
    (TermMode::APP_CURSOR, 1),
    (TermMode::LINE_WRAP, 7),
    (TermMode::SHOW_CURSOR, 25),
    (TermMode::MOUSE_REPORT_CLICK, 1000),
    (TermMode::MOUSE_DRAG, 1002),
    (TermMode::MOUSE_MOTION, 1003),
    (TermMode::FOCUS_IN_OUT, 1004),
    (TermMode::UTF8_MOUSE, 1005),
    (TermMode::SGR_MOUSE, 1006),
    (TermMode::ALTERNATE_SCROLL, 1007),
    (TermMode::ALT_SCREEN, 1049),
    (TermMode::BRACKETED_PASTE, 2004),
];

fn restore(now: TermMode, saved: TermMode, cursor: u8) -> Vec<u8> {
    let mut out = String::new();
    for (_, n) in PRIVATE_MODES.iter().filter(|(flag, _)| now.contains(*flag) && !saved.contains(*flag)) {
        out += &format!("\x1b[?{n}l");
    }
    for (_, n) in PRIVATE_MODES.iter().filter(|(flag, _)| saved.contains(*flag) && !now.contains(*flag)) {
        out += &format!("\x1b[?{n}h");
    }
    if cursor != 0 {
        out += &format!("\x1b[{cursor} q");
    }
    out.into_bytes()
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
        assert_eq!(t.feed(b"\x1b]11;?\x07"), b"\x1b]11;rgb:0909/0909/0909\x07");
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
    fn keeps_what_a_program_copies_up_to_a_megabyte() {
        let mut t = idle_terminal(5, 20);
        t.feed(b"\x1b]52;c;aGk=\x07");
        assert_eq!(t.copied.take(), Some("hi".to_string()));
        t.feed(format!("\x1b]52;c;{}\x07", "YWFh".repeat(349_526)).as_bytes());
        assert_eq!(t.copied, None);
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
    fn a_replay_restores_the_modes_and_cursor_its_output_no_longer_holds() {
        let mut old = idle_terminal(5, 20);
        old.feed(b"\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?1h\x1b[?25l\x1b[?1049h\x1b[5 q");
        let mut new = idle_terminal(5, 20);
        new.feed(b"\x1b[?1000h\x1b[?1005h");
        new.replay(b"plain output", Some(old.modes()));
        assert_eq!((*new.term().mode(), new.term().cursor_style()), (*old.term().mode(), old.term().cursor_style()));
        let mut older = idle_terminal(5, 20);
        older.replay(b"plain output", None);
        assert_eq!(*older.term().mode(), *idle_terminal(5, 20).term().mode());
    }

    #[test]
    fn a_replay_keeps_cleared_lines_off_the_screen() {
        let mut t = idle_terminal(5, 20);
        t.replay(b"$ clear\r\n\x1b[3J\x1b[H\x1b[2J$ ", None);
        assert_eq!((0..5).map(|row| t.line_text(row)).collect::<Vec<_>>(), ["$", "", "", "", ""]);
    }

    #[test]
    fn growing_back_never_pulls_older_scrollback_onto_the_screen() {
        let mut t = idle_terminal(6, 20);
        t.feed(&(0..20).map(|i| format!("old {i}\r\n")).collect::<String>().into_bytes());
        t.feed(b"\x1b[3J\x1b[H\x1b[2J$ ");
        t.resize(3, 20);
        t.resize(6, 20);
        assert_eq!((0..6).map(|row| t.line_text(row)).collect::<Vec<_>>(), ["$", "", "", "", "", ""]);
    }

    #[test]
    fn growing_back_brings_back_what_shrinking_pushed_up() {
        let mut t = idle_terminal(4, 20);
        t.feed(b"one\r\ntwo\r\nthree\r\nfour");
        t.resize(2, 20);
        t.resize(4, 20);
        assert_eq!((0..4).map(|row| t.line_text(row)).collect::<Vec<_>>(), ["one", "two", "three", "four"]);
    }

    #[test]
    fn growing_after_clear_drops_what_shrinking_pushed_up() {
        let mut t = idle_terminal(6, 20);
        t.feed(b"1\r\n2\r\n3\r\n4\r\n5\r\n6");
        t.resize(3, 20);
        t.feed(b"\x1b[3J");
        t.resize(6, 20);
        assert_eq!((0..6).map(|row| t.line_text(row)).collect::<Vec<_>>(), ["4", "5", "6", "", "", ""]);
    }

    #[test]
    fn clear_leaves_nothing_to_scroll_back_to() {
        let mut t = idle_terminal(6, 20);
        t.feed(&(0..20).map(|i| format!("old {i}\r\n")).collect::<String>().into_bytes());
        t.feed(b"\x1b[3J\x1b[H\x1b[2J$ ");
        assert_eq!(t.term().grid().history_size(), 0);
    }

    #[test]
    fn resizing_changes_the_screen() {
        let mut t = idle_terminal(5, 20);
        t.resize(8, 30);
        assert_eq!((t.term().screen_lines(), t.term().columns()), (8, 30));
    }
}
