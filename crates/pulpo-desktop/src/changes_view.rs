use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::diff::{Diff, DiffChangeIndicator, DiffFile, DiffHoverHighlight, DiffHunkSeparator, DiffLinePosition, DiffParseOptions, DiffState};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Task, Window, div, px};
use pulpo_server::changes;

use crate::model::Model;

const CHANGES_POLL: Duration = Duration::from_secs(2);

pub struct ChangesView {
    model: Entity<Model>,
    patch: String,
    state: Entity<DiffState>,
    files: usize,
    error: Option<SharedString>,
    hovered: Option<DiffLinePosition>,
    root: Option<PathBuf>,
    _poll: Option<Task<()>>,
}

impl ChangesView {
    pub fn new(model: Entity<Model>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, _, cx| this.watch(cx)).detach();
        let state = cx.new(|cx| DiffState::new([], cx));
        let mut this = Self { model, patch: String::new(), state, files: 0, error: None, hovered: None, root: None, _poll: None };
        this.watch(cx);
        this
    }

    pub fn files(&self) -> usize {
        self.files
    }

    pub fn scroll_to(&mut self, path: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.scroll_to_file(path, cx));
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        let root = self.model.read(cx).current().map(|ws| ws.root.clone());
        if root == self.root {
            return;
        }
        self.root = root.clone();
        self.hovered = None;
        self.show(String::new(), cx);
        self._poll = root.map(|root| {
            cx.spawn(async move |this, cx| {
                loop {
                    let at = root.clone();
                    let patch = cx.background_spawn(async move { changes::patch(&at) }).await;
                    if this.update(cx, |this, cx| this.show(patch, cx)).is_err() {
                        break;
                    }
                    cx.background_executor().timer(CHANGES_POLL).await;
                }
            })
        });
    }

    fn show(&mut self, patch: String, cx: &mut Context<Self>) {
        if patch == self.patch {
            return;
        }
        match DiffFile::parse_with(&patch, DiffParseOptions::new().truncated_hunks(true)) {
            Ok(files) => {
                (self.files, self.error) = (files.len(), None);
                let hovered = self.hovered.clone();
                self.state.update(cx, |state, cx| {
                    state.set_files(files, cx);
                    // shortcut: a refresh keeps the hovered line in view, not the exact scroll; fix when DiffState exposes its scroll offset.
                    if let Some(line) = hovered.filter(|line| state.has_line(line) && !state.is_file_collapsed(line.path())) {
                        state.scroll_to_line(line, cx);
                    }
                });
            }
            Err(e) => self.error = Some(e.to_string().into()),
        }
        self.patch = patch;
        cx.notify();
    }
}

impl Focusable for ChangesView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = |text: SharedString| v_flex().size_full().items_center().justify_center().text_size(crate::theme::text()).text_color(cx.theme().muted_foreground).child(text).into_any_element();
        if self.root.is_none() {
            return div().into_any_element();
        }
        if let Some(error) = self.error.clone() {
            return note(error);
        }
        if self.files == 0 {
            return note("No changes".into());
        }
        let view = cx.entity().downgrade();
        let diff = Diff::new(&self.state)
            .hover_highlight(DiffHoverHighlight::Line)
            .hunk_separator(DiffHunkSeparator::LineInfo)
            .change_indicator(DiffChangeIndicator::Bars)
            .bg(cx.theme().title_bar)
            .border_0()
            .on_line_hover(move |line, _, cx| {
                if let Some(line) = line {
                    view.update(cx, |this, _| this.hovered = Some(line.clone())).ok();
                }
            });
        // The kit sizes diff text at the mono size per 16px of rem, and the theme's rem is larger.
        window.with_rem_size(Some(px(16.)), |window| gpui_kit::RenderOnce::render(diff, window, cx).into_any_element())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::component::diff::{DiffFile, DiffLineRange, DiffParseOptions, DiffSide};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, Entity, Point, TestAppContext, WindowBounds, WindowOptions, px, size};

    use super::*;
    use crate::model::Model;
    use crate::model::tests::ws;

    pub(crate) fn repo(edited: bool) -> PathBuf {
        let repo = crate::layout::scratch("changes");
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(&repo).output().unwrap().status.success());
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        if edited {
            std::fs::write(repo.join("a.txt"), "one\n2\nthree\n").unwrap();
            std::fs::write(repo.join("b.txt"), "new\n").unwrap();
        }
        repo
    }

    fn open(cx: &mut TestAppContext, roots: &[&Path]) -> (Entity<Model>, Entity<ChangesView>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("changes-state"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let workspaces = roots.iter().enumerate().map(|(ix, root)| ws(ix as u64 + 1, root.to_str().unwrap())).collect();
        let model = cx.new(|_| Model { workspaces, current: Some(1), connected: true, ..Default::default() });
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(800.), px(600.)) })), ..Default::default() };
        let (handle, view) = cx.update(|cx| gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| ChangesView::new(model.clone(), window, cx))).unwrap());
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        (model, view)
    }

    fn paths(cx: &mut TestAppContext, view: &Entity<ChangesView>) -> Vec<String> {
        view.read_with(cx, |view, cx| view.state.read(cx).files().iter().map(|f| f.path().to_string()).collect())
    }

    #[gpui_kit::test]
    fn shows_the_changed_files_and_counts_them(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, view) = open(cx, &[&repo]);
        assert_eq!(view.read_with(cx, |view, _| view.files()), 2);
        assert_eq!(paths(cx, &view), ["a.txt", "b.txt"]);
    }

    #[gpui_kit::test]
    fn an_unchanged_patch_keeps_the_view_as_it_is(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, view) = open(cx, &[&repo]);
        let state = view.read_with(cx, |view, _| view.state.clone());
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_file_collapsed("a.txt", true, cx);
                state.set_selected_lines(Some(DiffLineRange::new("b.txt", DiffSide::Modified, 1, 1)), cx);
            })
        });
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        state.read_with(cx, |state, _| {
            assert!(state.is_file_collapsed("a.txt"));
            assert!(state.selected_lines().is_some());
        });
    }

    #[gpui_kit::test]
    fn a_workspace_switch_shows_the_other_changes(cx: &mut TestAppContext) {
        let (edited, clean) = (repo(true), repo(false));
        let (model, view) = open(cx, &[&edited, &clean]);
        assert_eq!(view.read_with(cx, |view, _| view.files()), 2);
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.current = Some(2);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.files()), 0);
        assert!(paths(cx, &view).is_empty());
    }

    #[test]
    fn a_file_cut_to_its_header_parses_next_to_a_whole_one() {
        let patch = "diff --git a/big.txt b/big.txt\nindex 1111111..2222222 100644\n--- a/big.txt\n+++ b/big.txt\ndiff --git a/a.txt b/a.txt\nindex 3333333..4444444 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+2\n";
        let files = DiffFile::parse_with(patch, DiffParseOptions::new().truncated_hunks(true)).unwrap();
        let shown: Vec<(String, usize, usize)> = files.iter().map(|f| (f.path().to_string(), f.additions(), f.deletions())).collect();
        assert_eq!(shown, [("big.txt".into(), 0, 0), ("a.txt".into(), 1, 1)]);
    }
}
