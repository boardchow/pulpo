use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::ops::Range;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ListHorizontalSizingBehavior, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, UniformListScrollHandle, Window, div, uniform_list};
use pulpo_server::scripts;
use pulpo_server::workspaces::{Kind, Phase, Workspace, without_escapes};

const MAX_LINES: usize = 5000;
const POLL: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct Tail {
    inode: u64,
    offset: u64,
    pending: Vec<u8>,
    pub lines: VecDeque<String>,
}

pub struct Chunk {
    inode: u64,
    from: u64,
    bytes: Vec<u8>,
}

pub fn read_since(path: &Path, inode: u64, offset: u64) -> Option<Chunk> {
    let mut file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let from = if meta.ino() != inode || meta.len() < offset { 0 } else { offset };
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(from)).ok()?;
    file.read_to_end(&mut bytes).ok()?;
    Some(Chunk { inode: meta.ino(), from, bytes })
}

impl Tail {
    pub fn cursor(&self) -> (u64, u64) {
        (self.inode, self.offset)
    }

    pub fn push(&mut self, chunk: Chunk) -> bool {
        let restarted = chunk.from != self.offset;
        if restarted {
            self.lines.clear();
            self.pending.clear();
        }
        let before = self.lines.len();
        self.inode = chunk.inode;
        self.offset = chunk.from + chunk.bytes.len() as u64;
        self.pending.extend(chunk.bytes);
        while let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let text = String::from_utf8_lossy(&line[..end]);
            let last_redraw = text.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default();
            self.lines.push_back(without_escapes(last_redraw));
            if self.lines.len() > MAX_LINES {
                self.lines.pop_front();
            }
        }
        restarted || self.lines.len() != before
    }
}

pub struct LogView {
    pub tail: Tail,
    scroll: UniformListScrollHandle,
    _poll: Task<()>,
}

impl LogView {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let _poll = cx.spawn(async move |this, cx| {
            loop {
                let Ok((inode, offset)) = this.read_with(cx, |view, _| view.tail.cursor()) else { break };
                let read = path.clone();
                let chunk = cx.background_spawn(async move { read_since(&read, inode, offset) }).await;
                if this.update(cx, |view, cx| chunk.map_or((), |chunk| view.append(chunk, cx))).is_err() {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self { tail: Tail::default(), scroll: UniformListScrollHandle::new(), _poll }
    }

    fn append(&mut self, chunk: Chunk, cx: &mut Context<Self>) {
        let following = self.scroll.is_scrolled_to_end() != Some(false);
        if self.tail.push(chunk) {
            if following {
                self.scroll.scroll_to_bottom();
            }
            cx.notify();
        }
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = |this: &mut Self, range: Range<usize>, _: &mut Window, _: &mut Context<Self>| {
            range.map(|ix| div().h_4().whitespace_nowrap().child(this.tail.lines[ix].clone())).collect::<Vec<_>>()
        };
        div().size_full().px_3().py_2().font_family(cx.theme().mono_font_family.clone()).text_xs().child(
            uniform_list("log-lines", self.tail.lines.len(), cx.processor(lines))
                .track_scroll(&self.scroll)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .size_full(),
        )
    }
}

pub fn log_path(ws: &Workspace) -> Option<PathBuf> {
    match &ws.phase {
        Phase::Creating { .. } => None,
        Phase::SettingUp { log, .. } | Phase::SetupFailed { log } | Phase::Removing { log, .. } | Phase::RemoveFailed { log } => Some(log.clone()),
        Phase::Ready => ws.worktree.as_ref().filter(|_| ws.kind == Kind::Isolated).map(|wt| scripts::log_path("setup", &wt.project)).filter(|log| log.exists()),
    }
}

pub fn live(ws: &Workspace, view: Option<&Entity<LogView>>, close: Option<Button>, cx: &gpui_kit::App) -> AnyElement {
    let theme = cx.theme();
    let (lead, text) = match &ws.phase {
        Phase::Creating { .. } => (Spinner::new().small().into_any_element(), "Creating the worktree and copying files".to_string()),
        Phase::SettingUp { .. } => (Spinner::new().small().into_any_element(), format!("Setting up {}", ws.label)),
        Phase::Removing { .. } => (Spinner::new().small().into_any_element(), format!("Removing {}", ws.label)),
        Phase::SetupFailed { .. } => (Icon::new(IconName::TriangleAlert).small().text_color(theme.danger).into_any_element(), "Setup failed".to_string()),
        Phase::RemoveFailed { .. } => (Icon::new(IconName::TriangleAlert).small().text_color(theme.danger).into_any_element(), "Removal failed".to_string()),
        Phase::Ready => (Icon::new(IconName::Info).small().text_color(theme.muted_foreground).into_any_element(), "Setup log".to_string()),
    };
    let header = h_flex().id("log-header").test_support().aria_label(text.clone()).gap_2().px_3().py_2().border_b_1().border_color(theme.border).text_sm().child(lead).child(div().flex_1().child(text)).children(close);
    v_flex().size_full().child(header).child(div().flex_1().min_h_0().children(view.cloned())).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pulpo-setup-log-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("setup.log")
    }

    fn advance(tail: &mut Tail, path: &Path) -> bool {
        let (inode, offset) = tail.cursor();
        read_since(path, inode, offset).is_some_and(|chunk| tail.push(chunk))
    }

    fn lines(tail: &Tail) -> Vec<&str> {
        tail.lines.iter().map(String::as_str).collect()
    }

    #[test]
    fn appends_only_the_new_bytes_and_waits_for_a_whole_line() {
        let path = temp("append");
        std::fs::write(&path, "one\ntw").unwrap();
        let mut tail = Tail::default();
        assert!(advance(&mut tail, &path));
        assert_eq!(lines(&tail), ["one"]);
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        assert!(advance(&mut tail, &path));
        assert_eq!(lines(&tail), ["one", "two", "three"]);
        assert!(!advance(&mut tail, &path));
    }

    #[test]
    fn restarts_when_the_file_shrinks_or_is_replaced() {
        let path = temp("restart");
        std::fs::write(&path, "old line one\nold line two\n").unwrap();
        let mut tail = Tail::default();
        advance(&mut tail, &path);
        std::fs::write(&path, "new\n").unwrap();
        assert!(advance(&mut tail, &path));
        assert_eq!(lines(&tail), ["new"]);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "replaced file with more text\nand more\n").unwrap();
        assert!(advance(&mut tail, &path));
        assert_eq!(lines(&tail), ["replaced file with more text", "and more"]);
    }

    #[test]
    fn strips_escapes_keeps_the_last_carriage_return_redraw_and_decodes_lossily() {
        let path = temp("escapes");
        std::fs::write(&path, b"\x1b[32m\xe2\x9c\x93 done\x1b[0m\n\x1b[?25l\rstep 1\r\x1b[2Kstep 2\r\nbad \xff\n").unwrap();
        let mut tail = Tail::default();
        advance(&mut tail, &path);
        assert_eq!(lines(&tail), ["\u{2713} done", "step 2", "bad \u{fffd}"]);
    }

    #[test]
    fn keeps_the_last_5000_lines() {
        let path = temp("cap");
        std::fs::write(&path, (1..=5100).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        let mut tail = Tail::default();
        advance(&mut tail, &path);
        assert_eq!(tail.lines.len(), 5000);
        assert_eq!((tail.lines.front().unwrap().as_str(), tail.lines.back().unwrap().as_str()), ("line 101", "line 5100"));
    }

    #[test]
    fn a_missing_file_changes_nothing() {
        let mut tail = Tail::default();
        assert!(!advance(&mut tail, Path::new("/nowhere/setup.log")));
    }

    #[gpui_kit::test]
    fn follows_the_end_until_scrolled_up_and_again_once_back_at_the_bottom(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{point, px};
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let path = temp("follow");
        let numbered = |range: Range<usize>| range.map(|n| format!("line {n}\n")).collect::<String>();
        std::fs::write(&path, numbered(0..300)).unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| LogView::new(path.clone(), cx));
        let settle = |cx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                cx.executor().advance_clock(POLL * 2);
                cx.run_until_parked();
                cx.update(|window, cx| window.render_frame(cx));
            }
        };
        let append = |range: Range<usize>| std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(numbered(range).as_bytes()).unwrap();
        let scroll = view.read_with(cx, |v, _| v.scroll.clone());
        settle(cx);
        assert_eq!(scroll.is_scrolled_to_end(), Some(true));

        scroll.0.borrow().base_handle.set_offset(point(px(0.), px(-100.)));
        append(300..310);
        settle(cx);
        assert_eq!(scroll.is_scrolled_to_end(), Some(false));

        let bottom = -scroll.0.borrow().base_handle.max_offset().y;
        scroll.0.borrow().base_handle.set_offset(point(px(0.), bottom));
        append(310..320);
        settle(cx);
        assert_eq!(scroll.is_scrolled_to_end(), Some(true));
        assert_eq!(view.read_with(cx, |v, _| v.tail.lines.len()), 320);
    }
}
