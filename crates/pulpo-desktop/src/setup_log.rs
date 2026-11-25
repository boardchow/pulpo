use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::{AnyElement, AppContext as _, Context, Entity, FollowMode, InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window, div, list, px};
use pulpo_server::scripts;
use pulpo_server::workspaces::{Kind, Phase, Workspace, without_escapes};

use crate::spin::Spin;

const MAX_LINES: usize = 5000;
const MAX_READ: u64 = 1 << 20;
const MAX_PARTIAL: usize = 4096;
const POLL: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct Parser {
    inode: u64,
    offset: u64,
    pending: Vec<u8>,
}

#[derive(Default, Debug)]
pub struct Update {
    pub restart: bool,
    pub lines: Vec<String>,
    pub partial: String,
}

fn render_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.split('\r').rev().map(without_escapes).find(|segment| !segment.is_empty()).unwrap_or_default()
}

impl Parser {
    pub fn read(&mut self, path: &Path) -> Option<Update> {
        let mut file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        let replaced = meta.ino() != self.inode || meta.len() < self.offset;
        let restart = replaced && self.inode != 0;
        if replaced {
            self.offset = 0;
            self.pending.clear();
        }
        self.inode = meta.ino();
        let from = self.offset.max(meta.len().saturating_sub(MAX_READ));
        let skipping = from > self.offset;
        let start = if skipping { from - 1 } else { from };
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_to_end(&mut bytes).ok()?;
        self.offset = start + bytes.len() as u64;
        if skipping {
            self.pending.clear();
            let first_line = bytes.iter().position(|&b| b == b'\n').map_or(bytes.len(), |end| end + 1);
            bytes.drain(..first_line);
        }
        self.pending.extend(bytes);

        let (mut ends, mut done) = (Vec::new(), 0);
        for (ix, _) in self.pending.iter().enumerate().filter(|(_, b)| **b == b'\n') {
            ends.push((done, ix));
            done = ix + 1;
        }
        let lines = ends[ends.len().saturating_sub(MAX_LINES)..].iter().map(|&(start, end)| render_line(&self.pending[start..end])).collect();
        self.pending.drain(..done);
        let excess = self.pending.len().saturating_sub(MAX_PARTIAL);
        self.pending.drain(..excess);
        Some(Update { restart, lines, partial: render_line(&self.pending) })
    }
}

pub struct LogView {
    pub lines: VecDeque<String>,
    pub partial: String,
    pub state: ListState,
    pub live: bool,
    _poll: Task<()>,
}

impl LogView {
    pub fn new(path: PathBuf, live: bool, cx: &mut Context<Self>) -> Self {
        let _poll = cx.spawn(async move |this, cx| {
            let mut parser = Parser::default();
            loop {
                let read = path.clone();
                let (back, update) = cx
                    .background_spawn(async move {
                        let update = parser.read(&read);
                        (parser, update)
                    })
                    .await;
                parser = back;
                let Ok(live) = this.update(cx, |view, cx| {
                    if let Some(update) = update {
                        view.apply(update, cx);
                    }
                    view.live
                }) else {
                    break;
                };
                if !live {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        let state = ListState::new(0, ListAlignment::Top, px(400.));
        state.set_follow_mode(FollowMode::Tail);
        Self { lines: VecDeque::new(), partial: String::new(), state, live, _poll }
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        if !update.restart && update.lines.is_empty() && update.partial == self.partial {
            return;
        }
        if update.restart {
            self.lines.clear();
            self.partial.clear();
            self.state.reset(0);
        }
        let rows = |partial: &str| usize::from(!partial.is_empty());
        let (old_lines, old_rows) = (self.lines.len(), rows(&self.partial));
        let added = update.lines.len();
        self.lines.extend(update.lines);
        self.partial = update.partial;
        self.state.splice(old_lines..old_lines + old_rows, added + rows(&self.partial));
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        if excess > 0 {
            self.lines.drain(..excess);
            self.state.splice(0..excess, 0);
        }
        cx.notify();
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |this: &mut Self, ix: usize, _: &mut Window, _: &mut Context<Self>| {
            let text = this.lines.get(ix).unwrap_or(&this.partial).clone();
            div().w_full().min_h_4().child(text).into_any_element()
        };
        div().size_full().px_3().py_2().font_family(cx.theme().mono_font_family.clone()).text_xs().child(list(self.state.clone(), cx.processor(row)).size_full())
    }
}

pub fn busy(phase: &Phase) -> bool {
    matches!(phase, Phase::Creating { .. } | Phase::SettingUp { .. } | Phase::Removing { .. })
}

pub fn log_path(ws: &Workspace) -> Option<PathBuf> {
    match &ws.phase {
        Phase::Creating { .. } => None,
        Phase::SettingUp { log, .. } | Phase::SetupFailed { log } | Phase::Removing { log, .. } | Phase::RemoveFailed { log } => Some(log.clone()),
        Phase::Ready => ws.worktree.as_ref().filter(|_| ws.kind == Kind::Isolated).map(|wt| scripts::log_path("setup", &wt.project)),
    }
}

pub fn live(ws: &Workspace, view: Option<&Entity<LogView>>, close: Option<Button>, cx: &gpui_kit::App) -> AnyElement {
    let theme = cx.theme();
    let spin = || Spin::new("log-spin", Size::Small, theme.muted_foreground).into_any_element();
    let alert = || Icon::new(IconName::TriangleAlert).small().text_color(theme.danger).into_any_element();
    let (lead, text) = match &ws.phase {
        Phase::Creating { .. } => (spin(), "Creating the worktree and copying files".to_string()),
        Phase::SettingUp { .. } => (spin(), format!("Setting up {}", ws.label)),
        Phase::Removing { .. } => (spin(), format!("Removing {}", ws.label)),
        Phase::SetupFailed { .. } => (alert(), "Setup failed".to_string()),
        Phase::RemoveFailed { .. } => (alert(), "Removal failed".to_string()),
        Phase::Ready => (Icon::new(IconName::Info).small().text_color(theme.muted_foreground).into_any_element(), "Setup log".to_string()),
    };
    let header = h_flex().id("log-header").test_support().aria_label(text.clone()).gap_2().px_3().h(crate::theme::pane_header()).flex_shrink_0().border_b_1().border_color(theme.border).text_size(crate::theme::text()).child(lead).child(div().flex_1().child(text)).children(close);
    v_flex().size_full().child(header).child(div().flex_1().min_h_0().children(view.cloned())).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::time::Instant;

    use gpui_kit::test::TestWindowExt as _;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pulpo-setup-log-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("setup.log")
    }

    fn read(parser: &mut Parser, path: &Path) -> (Vec<String>, String, bool) {
        let update = parser.read(path).unwrap();
        (update.lines, update.partial, update.restart)
    }

    #[test]
    fn sends_only_the_new_lines_and_the_unfinished_one_apart() {
        let path = temp("append");
        std::fs::write(&path, "one\ntw").unwrap();
        let mut parser = Parser::default();
        assert_eq!(read(&mut parser, &path), (vec!["one".into()], "tw".into(), false));
        std::fs::write(&path, "one\ntwo\nthree\nfou").unwrap();
        assert_eq!(read(&mut parser, &path), (vec!["two".into(), "three".into()], "fou".into(), false));
        assert_eq!(read(&mut parser, &path), (vec![], "fou".into(), false));
    }

    #[test]
    fn restarts_when_the_file_shrinks_or_is_replaced() {
        let path = temp("restart");
        std::fs::write(&path, "old line one\nold line two\n").unwrap();
        let mut parser = Parser::default();
        read(&mut parser, &path);
        std::fs::write(&path, "new\n").unwrap();
        assert_eq!(read(&mut parser, &path), (vec!["new".into()], String::new(), true));
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "replaced file with more text\nand more\n").unwrap();
        assert_eq!(read(&mut parser, &path), (vec!["replaced file with more text".into(), "and more".into()], String::new(), true));
    }

    #[test]
    fn strips_escapes_keeps_the_last_redraw_and_decodes_lossily() {
        let path = temp("escapes");
        std::fs::write(&path, b"\x1b[32m\xe2\x9c\x93 done\x1b[0m\n\x1b[?25l\rstep 1\r\x1b[2Kstep 2\r\nbad \xff\n\rcurl 10%\rcurl 50%\r").unwrap();
        let (lines, partial, _) = read(&mut Parser::default(), &path);
        assert_eq!((lines, partial.as_str()), (vec!["\u{2713} done".into(), "step 2".into(), "bad \u{fffd}".into()], "curl 50%"));
    }

    #[test]
    fn a_missing_file_changes_nothing() {
        assert!(Parser::default().read(Path::new("/nowhere/setup.log")).is_none());
    }

    #[test]
    fn skipping_ahead_keeps_the_first_line_when_it_starts_exactly_there() {
        let path = temp("snap");
        let line = |n: usize| format!("{n:04}{}\n", "x".repeat(2043));
        std::fs::write(&path, (0..600).map(line).collect::<String>()).unwrap();
        let (lines, _, _) = read(&mut Parser::default(), &path);
        assert_eq!((lines.len(), &lines[0][..4]), (512, "0088"));
    }

    #[test]
    fn a_big_log_is_read_from_its_last_megabyte_in_linear_time() {
        let path = temp("big");
        let mut file = std::io::BufWriter::new(File::create(&path).unwrap());
        for n in 0..1_000_000 {
            writeln!(file, "line {n}").unwrap();
        }
        write!(file, "{}", "x".repeat(2 << 20)).unwrap();
        file.flush().unwrap();
        let started = Instant::now();
        let (lines, partial, _) = read(&mut Parser::default(), &path);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert!(lines.is_empty() && partial.len() <= MAX_PARTIAL);

        std::fs::write(&path, (0..1_000_000).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        let started = Instant::now();
        let (lines, _, _) = read(&mut Parser::default(), &path);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines.last().map(String::as_str), Some("line 999999"));
        assert!(lines.iter().all(|l| l.starts_with("line ") && l[5..].parse::<u32>().is_ok()));
    }

    fn view<'a>(cx: &'a mut gpui_kit::TestAppContext, name: &str, text: String, live: bool) -> (Entity<LogView>, PathBuf, &'a mut gpui_kit::VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let path = temp(name);
        std::fs::write(&path, text).unwrap();
        let p = path.clone();
        let (view, cx) = cx.add_window_view(|_, cx| LogView::new(p, live, cx));
        (view, path, cx)
    }

    fn settle(cx: &mut gpui_kit::VisualTestContext) {
        for _ in 0..2 {
            cx.executor().advance_clock(POLL * 2);
            cx.run_until_parked();
            cx.update(|window, cx| window.render_frame(cx));
        }
    }

    fn append(path: &Path, text: &str) {
        std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
    }

    #[gpui_kit::test]
    fn follows_the_end_until_scrolled_up_and_again_once_back_at_the_bottom(cx: &mut gpui_kit::TestAppContext) {
        let numbered = |range: std::ops::Range<usize>| range.map(|n| format!("line {n}\n")).collect::<String>();
        let (view, path, cx) = view(cx, "follow", numbered(0..300), true);
        let state = view.read_with(cx, |v, _| v.state.clone());
        settle(cx);
        assert!(state.is_following_tail());

        state.scroll_by(px(-100.));
        settle(cx);
        append(&path, &numbered(300..310));
        settle(cx);
        assert!(!state.is_following_tail());

        state.scroll_by(px(1e6));
        settle(cx);
        append(&path, &numbered(310..320));
        settle(cx);
        assert!(state.is_following_tail());
        assert_eq!(view.read_with(cx, |v, _| v.lines.len()), 320);
    }

    #[gpui_kit::test]
    fn shows_the_unfinished_line_as_a_last_row_replaced_when_it_ends(cx: &mut gpui_kit::TestAppContext) {
        let (view, path, cx) = view(cx, "partial", "one\ntw".into(), true);
        settle(cx);
        assert_eq!(view.read_with(cx, |v, _| (v.lines.len(), v.partial.clone(), v.state.item_count())), (1, "tw".into(), 2));
        append(&path, "o\n");
        settle(cx);
        assert_eq!(view.read_with(cx, |v, _| (v.lines.iter().cloned().collect::<Vec<_>>(), v.partial.clone(), v.state.item_count())), (vec!["one".into(), "two".into()], String::new(), 2));
    }

    #[gpui_kit::test]
    fn stops_polling_once_the_log_is_no_longer_live(cx: &mut gpui_kit::TestAppContext) {
        let (view, path, cx) = view(cx, "still", "a\n".into(), false);
        settle(cx);
        append(&path, "b\n");
        settle(cx);
        assert_eq!(view.read_with(cx, |v, _| v.lines.iter().cloned().collect::<Vec<_>>()), ["a"]);
    }

    #[gpui_kit::test]
    fn does_one_last_read_when_the_log_stops_being_live(cx: &mut gpui_kit::TestAppContext) {
        let (view, path, cx) = view(cx, "lastread", "a\n".into(), true);
        settle(cx);
        append(&path, "b\n");
        view.update(cx, |v, _| v.live = false);
        settle(cx);
        append(&path, "c\n");
        settle(cx);
        assert_eq!(view.read_with(cx, |v, _| v.lines.iter().cloned().collect::<Vec<_>>()), ["a", "b"]);
    }

    #[gpui_kit::test]
    fn the_poll_task_ends_with_the_view(cx: &mut gpui_kit::TestAppContext) {
        let (view, _, cx) = view(cx, "dropped", "a\n".into(), true);
        settle(cx);
        let weak = view.downgrade();
        cx.update(|window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
        cx.executor().advance_clock(POLL * 3);
        cx.run_until_parked();
        assert!(weak.upgrade().is_none());
    }
}
