use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::diff::{Diff, DiffAnnotation, DiffChangeIndicator, DiffDecoration, DiffEvent, DiffFile, DiffFileStatus, DiffHoverHighlight, DiffHunkSeparator, DiffLinePosition, DiffLineRange, DiffParseError, DiffParseOptions, DiffSide, DiffState};
use gpui_kit::component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::tree::{TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window, div, px};
use pulpo_server::changes::{self, Comment};
use pulpo_server::proto::ToServer;

use crate::model::{Model, NOT_CONNECTED};
use crate::theme;

const CHANGES_POLL: Duration = Duration::from_secs(2);

pub struct ChangesView {
    model: Entity<Model>,
    patch: String,
    state: Entity<DiffState>,
    files: usize,
    pub tree: bool,
    items: Entity<TreeState>,
    error: Option<SharedString>,
    hovered: Option<DiffLinePosition>,
    viewing: Option<SharedString>,
    root: Option<PathBuf>,
    drafts: HashMap<u64, Draft>,
    followed: Vec<Comment>,
    /// A drag over line numbers is under way; keys and select-all end selections too.
    dragging: bool,
    _poll: Option<Task<()>>,
}

/// A comment being written; a new one has id 0.
struct Draft {
    comment: Comment,
    input: Entity<TextareaState>,
    _enter: Subscription,
}

impl ChangesView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, _, cx| this.watch(cx)).detach();
        let state = cx.new(|cx| DiffState::new([], cx));
        cx.subscribe_in(&state, window, |this, _, event: &DiffEvent, window, cx| match event {
            DiffEvent::SelectionStarted(_) => this.dragging = true,
            DiffEvent::SelectionEnded(range) if std::mem::take(&mut this.dragging) => this.open(range, window, cx),
            _ => {}
        })
        .detach();
        let items = cx.new(|cx| TreeState::new(cx));
        let mut this = Self { model, patch: String::new(), state, files: 0, tree: false, items, error: None, hovered: None, viewing: None, root: None, drafts: HashMap::new(), followed: vec![], dragging: false, _poll: None };
        this.watch(cx);
        this
    }

    pub fn files(&self) -> usize {
        self.files
    }

    pub fn shows_diff(&self) -> bool {
        self.root.is_some() && self.error.is_none() && self.files > 0
    }

    pub fn comments<'a>(&self, cx: &'a App) -> &'a [Comment] {
        let m = self.model.read(cx);
        m.current.and_then(|id| m.comments.get(&id)).map_or(&[], Vec::as_slice)
    }

    pub fn set_tree(&mut self, tree: bool, cx: &mut Context<Self>) {
        self.tree = tree;
        cx.notify();
    }

    pub fn scroll_to(&mut self, path: &str, cx: &mut Context<Self>) {
        self.viewing = Some(SharedString::from(path.to_string()));
        self.state.update(cx, |state, cx| state.scroll_to_file(path, cx));
        cx.notify();
    }

    /// A draft of another workspace sharing this folder is not drawn, so it can't keep the keys.
    pub fn hides_focus(&self, window: &Window, cx: &App) -> bool {
        let current = self.model.read(cx).current;
        self.drafts.iter().any(|(id, draft)| Some(*id) != current && draft.input.focus_handle(cx).is_focused(window))
    }

    fn draft(&self, cx: &App) -> Option<&Draft> {
        self.model.read(cx).current.and_then(|id| self.drafts.get(&id))
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        let workspaces = &self.model.read(cx).workspaces;
        self.drafts.retain(|id, _| workspaces.iter().any(|ws| ws.id == *id));
        let root = self.model.read(cx).current().map(|ws| ws.root.clone());
        if root == self.root {
            return;
        }
        self.root = root.clone();
        self.hovered = None;
        self.show(String::new(), Ok(vec![]), cx);
        self._poll = root.map(|root| {
            cx.spawn(async move |this, cx| {
                loop {
                    let at = root.clone();
                    let (patch, files) = cx
                        .background_spawn(async move {
                            let patch = changes::patch(&at);
                            let files = DiffFile::parse_with(&patch, DiffParseOptions::new().truncated_hunks(true));
                            (patch, files)
                        })
                        .await;
                    let shown = this.update(cx, |this, cx| {
                        this.follow(&patch, cx);
                        this.show(patch, files, cx);
                    });
                    if shown.is_err() {
                        break;
                    }
                    cx.background_executor().timer(CHANGES_POLL).await;
                }
            })
        });
    }

    fn follow(&mut self, patch: &str, cx: &mut Context<Self>) {
        let mut list = self.comments(cx).to_vec();
        if patch == self.patch && list == self.followed {
            return;
        }
        if let Some(draft) = self.model.read(cx).current.and_then(|id| self.drafts.get_mut(&id)) {
            changes::follow(std::slice::from_mut(&mut draft.comment), patch);
        }
        if !list.is_empty() && changes::follow(&mut list, patch) {
            self.send(list.clone(), cx);
        }
        self.followed = list;
    }

    fn send(&self, list: Vec<Comment>, cx: &App) {
        let m = self.model.read(cx);
        if let Some(workspace) = m.current {
            m.send(&ToServer::Comments { workspace, list });
        }
    }

    fn show(&mut self, patch: String, files: Result<Vec<DiffFile>, DiffParseError>, cx: &mut Context<Self>) {
        if patch == self.patch {
            return;
        }
        match files {
            Ok(files) => {
                (self.files, self.error) = (files.len(), None);
                let items = tree_items("", files.iter().map(|f| f.path().as_ref()).collect());
                self.items.update(cx, |tree, cx| tree.set_items(items, cx));
                let anchor = self.draft(cx).map(|draft| DiffLinePosition::new(draft.comment.path.clone(), side(&draft.comment), draft.comment.last)).or(self.hovered.clone());
                self.state.update(cx, |state, cx| {
                    state.set_files(files, cx);
                    // shortcut: a refresh keeps the draft's or hovered line in view, not the exact scroll; fix when DiffState exposes its scroll offset.
                    if let Some(line) = anchor.filter(|line| state.has_line(line) && !state.is_file_collapsed(line.path())) {
                        state.scroll_to_line(line, cx);
                    }
                });
            }
            Err(e) => self.error = Some(e.to_string().into()),
        }
        self.patch = patch;
        cx.notify();
    }

    fn open(&mut self, range: &DiffLineRange, window: &mut Window, cx: &mut Context<Self>) {
        if self.keeps_draft(window, cx) {
            return;
        }
        let (side, first, last) = match range.side() == range.end_side() {
            true => (range.side(), range.start().min(range.end()), range.start().max(range.end())),
            false => {
                let (old, new) = if range.side() == DiffSide::Original { (range.start(), range.end()) } else { (range.end(), range.start()) };
                let first = changes::new_line_after(&self.patch, range.path(), old).unwrap_or(new).min(new);
                (DiffSide::Modified, first, new)
            }
        };
        let range = DiffLineRange::new(range.path().clone(), side, first, last);
        let selected = self.state.update(cx, |state, cx| {
            state.set_selected_lines(Some(range.clone()), cx);
            state.selected_lines().map(|lines| (lines.start(), lines.end(), state.selected_text(cx)))
        });
        let Some((first, last, code)) = selected else { return };
        let code = code.lines().map(String::from).collect();
        self.edit(Comment { id: 0, path: range.path().to_string(), deleted: side == DiffSide::Original, first, last, text: String::new(), code, outdated: false }, window, cx);
    }

    /// Only Esc drops a draft with text in it.
    fn keeps_draft(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(input) = self.draft(cx).map(|draft| draft.input.clone()).filter(|input| !input.read(cx).value().trim().is_empty()) else { return false };
        input.update(cx, |input, cx| input.focus(window, cx));
        true
    }

    fn edit(&mut self, comment: Comment, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.model.read(cx).current else { return };
        if self.keeps_draft(window, cx) {
            return;
        }
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true));
        input.update(cx, |input, cx| {
            input.set_value(comment.text.clone(), window, cx);
            input.focus(window, cx);
        });
        let _enter = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.save(window, cx);
            }
        });
        self.drafts.insert(workspace, Draft { comment, input, _enter });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Draft> {
        self.state.update(cx, |state, cx| state.set_selected_lines(None, cx));
        window.focus(&self.state.focus_handle(cx), cx);
        cx.notify();
        self.model.read(cx).current.and_then(|id| self.drafts.remove(&id))
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).link.is_none() {
            return;
        }
        let Some(Draft { comment, input, .. }) = self.close(window, cx) else { return };
        let text = input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        let mut list = self.comments(cx).to_vec();
        match list.iter_mut().find(|c| c.id == comment.id) {
            Some(stored) => stored.text = text,
            None => list.push(Comment { id: list.iter().map(|c| c.id).max().unwrap_or(0) + 1, text, ..comment }),
        }
        self.send(list, cx);
    }

    fn delete(&mut self, id: u64, cx: &mut Context<Self>) {
        let list = self.comments(cx).iter().filter(|c| c.id != id).cloned().collect();
        self.send(list, cx);
    }
}

fn tree_items(prefix: &str, paths: Vec<&str>) -> Vec<TreeItem> {
    let (mut folders, mut files) = (BTreeMap::<&str, Vec<&str>>::new(), vec![]);
    for path in paths {
        match path.split_once('/') {
            Some((folder, rest)) => folders.entry(folder).or_default().push(rest),
            None => files.push(path),
        }
    }
    let folders = folders.into_iter().map(|(folder, mut rest)| {
        let mut name = folder.to_string();
        while let Some((next, _)) = rest[0].split_once('/').filter(|(next, _)| rest.iter().all(|r| r.split_once('/').is_some_and(|(n, _)| n == *next))) {
            name = format!("{name}/{next}");
            rest = rest.iter().filter_map(|r| r.split_once('/')).map(|(_, r)| r).collect();
        }
        let id = format!("{prefix}{name}");
        TreeItem::new(id.clone(), name).expanded(true).children(tree_items(&format!("{id}/"), rest))
    });
    folders.chain(files.into_iter().map(|file| TreeItem::new(format!("{prefix}{file}"), file))).collect()
}

fn counts(added: usize, removed: usize, cx: &App) -> impl Iterator<Item = gpui_kit::Div> {
    let added = (added > 0).then(|| div().text_color(cx.theme().success).child(format!("+{added}")));
    let removed = (removed > 0).then(|| div().text_color(cx.theme().danger).child(format!("\u{2212}{removed}")));
    added.into_iter().chain(removed)
}

fn side(comment: &Comment) -> DiffSide {
    if comment.deleted { DiffSide::Original } else { DiffSide::Modified }
}

fn annotation_id(comment: &Comment) -> ElementId {
    ("comment", comment.id).into()
}

fn comment_row(comment: &Comment, view: WeakEntity<ChangesView>, cx: &App) -> AnyElement {
    let (id, muted) = (comment.id, cx.theme().muted_foreground);
    let group = SharedString::from(format!("comment-{id}"));
    let button = |name: &str, icon: Icon, tooltip: &'static str| theme::icon_button(SharedString::from(format!("{name}-comment-{id}")), icon.text_color(muted)).tooltip(tooltip);
    let editing = comment.clone();
    let (edit_view, delete_view) = (view.clone(), view);
    let place = match (comment.outdated, comment.first == comment.last) {
        (true, _) => "Outdated".to_string(),
        (false, true) => format!("Line {}", comment.first),
        (false, false) => format!("Lines {}\u{2013}{}", comment.first, comment.last),
    };
    v_flex()
        .id(group.clone())
        .group(group.clone())
        .gap_1()
        .child(div().text_color(muted).child(format!("{place}{} \u{b7} Added to prompt", if comment.deleted { " (deleted)" } else { "" })))
        .when(comment.outdated, |el| el.children(comment.code.iter().map(|line| div().font_family(cx.theme().mono_font_family.clone()).text_color(muted).child(format!("> {line}")))))
        .child(
            h_flex()
                .items_start()
                .gap_2()
                .child(div().flex_1().child(comment.text.clone()))
                .child(
                    h_flex()
                        .gap_1()
                        .opacity(0.)
                        .group_hover(group, |style| style.opacity(1.))
                        .child(button("edit", Icon::new(LucideIcon::Pencil), "Edit").on_click(move |_, window, cx| {
                            edit_view.update(cx, |this, cx| this.edit(editing.clone(), window, cx)).ok();
                        }))
                        .child(button("delete", Icon::new(IconName::Close), "Delete").on_click(move |_, _, cx| {
                            delete_view.update(cx, |this, cx| this.delete(id, cx)).ok();
                        })),
                ),
        )
        .into_any_element()
}

impl Focusable for ChangesView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(window, cx);
        div().size_full().child(body)
    }
}

impl ChangesView {
    fn file_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let stats: HashMap<String, (usize, usize)> = self.state.read(cx).files().iter().map(|f| (f.path().to_string(), (f.additions(), f.deletions()))).collect();
        let (view, muted, viewing) = (cx.entity().downgrade(), cx.theme().muted_foreground, self.viewing.clone());
        tree(&self.items, move |ix, entry, _, _, cx| {
            let (id, folder) = (entry.item().id.clone(), entry.is_folder());
            let icon = Icon::new(if folder { LucideIcon::Folder } else { LucideIcon::File }).size(theme::icon_size()).text_color(muted);
            let view = view.clone();
            ListItem::new(ix).selected(viewing.as_ref() == Some(&id)).pl(px(8. + 12. * entry.depth() as f32)).pr_2().cursor_pointer().text_size(theme::text()).on_click({
                let id = id.clone();
                move |_, _, cx| {
                    view.update(cx, |this, cx| this.scroll_to(&id, cx)).ok();
                }
            }).child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(icon)
                    .child(div().flex_1().min_w_0().truncate().child(entry.item().label.clone()))
                    .children(stats.get(id.as_ref()).map(|(added, removed)| h_flex().gap_1().children(counts(*added, *removed, cx))))
            )
        })
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: SharedString| v_flex().size_full().items_center().justify_center().text_size(theme::text()).text_color(cx.theme().muted_foreground).child(text).into_any_element();
        if self.root.is_none() {
            return div().into_any_element();
        }
        if let Some(error) = self.error.clone() {
            return note(error);
        }
        if self.files == 0 {
            return note("No changes".into());
        }
        let mut comments = self.comments(cx).to_vec();
        comments.extend(self.draft(cx).filter(|draft| draft.comment.id == 0).map(|draft| draft.comment.clone()));
        let first_file = self.state.read(cx).files()[0].path().clone();
        let has_file = |path: &str| self.state.read(cx).files().iter().any(|f| f.path() == path);
        let annotations: Vec<DiffAnnotation> = comments
            .iter()
            .map(|c| match (c.outdated, has_file(&c.path)) {
                (false, _) => DiffAnnotation::line(annotation_id(c), DiffLinePosition::new(c.path.clone(), side(c), c.last)),
                (true, true) => DiffAnnotation::file(annotation_id(c), c.path.clone()),
                (true, false) => DiffAnnotation::file(annotation_id(c), first_file.clone()),
            })
            .collect();
        let tint = cx.theme().primary.opacity(0.15);
        let decorations: Vec<DiffDecoration> = comments.iter().filter(|c| !c.outdated).map(|c| DiffDecoration::new(DiffLineRange::new(c.path.clone(), side(c), c.first, c.last)).with_background(tint)).collect();
        let draft = self.draft(cx).map(|draft| (draft.comment.id, draft.input.clone()));
        let offline = self.model.read(cx).link.is_none();
        let (view, font) = (cx.entity().downgrade(), cx.theme().font_family.clone());
        let hover_view = view.clone();
        let diff = Diff::new(&self.state)
            .hover_highlight(DiffHoverHighlight::Line)
            .hunk_separator(DiffHunkSeparator::LineInfo)
            .change_indicator(DiffChangeIndicator::Bars)
            .soft_wrap(true)
            .render_header(|file, _, cx| {
                let muted = cx.theme().muted_foreground;
                let status = match file.status() {
                    DiffFileStatus::Added => Some("Added file"),
                    DiffFileStatus::Deleted => Some("Deleted file"),
                    _ => None,
                };
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(file.path().clone()))
                    .children(counts(file.additions(), file.deletions(), cx))
                    .children(status.map(|status| div().text_color(muted).child(status)))
            })
            .bg(cx.theme().title_bar)
            .border_0()
            .annotations(annotations)
            .decorations(decorations)
            .render_annotation(move |annotation, _, cx| {
                let Some(comment) = comments.iter().find(|c| annotation_id(c) == *annotation.id()) else { return div().into_any_element() };
                let row = div().mx_2().my_1().px_3().py_2().rounded(px(8.)).bg(cx.theme().background).font_family(font.clone()).text_size(theme::text());
                match draft.as_ref().filter(|(id, _)| *id == comment.id) {
                    Some((_, input)) => {
                        let view = view.clone();
                        row.on_action(move |_: &Escape, window, cx| {
                            view.update(cx, |this, cx| this.close(window, cx)).ok();
                        })
                        .child(Textarea::new(input).appearance(false).cursor_text())
                        .when(offline, |el| el.child(div().id("not-connected").test_support().aria_label(NOT_CONNECTED).text_color(cx.theme().danger).child(NOT_CONNECTED)))
                        .into_any_element()
                    }
                    None => row.child(comment_row(comment, view.clone(), cx)).into_any_element(),
                }
            })
            .on_add_annotation({
                let view = hover_view.clone();
                move |range, window, cx| {
                    view.update(cx, |this, cx| this.open(range, window, cx)).ok();
                }
            })
            .on_line_click({
                let view = hover_view.clone();
                move |line, _, window, cx| {
                    let range = DiffLineRange::new(line.path().clone(), line.side(), line.line(), line.line());
                    view.update(cx, |this, cx| this.open(&range, window, cx)).ok();
                }
            })
            // shortcut: the tree marks the file under the pointer, not the one at the top of the scroll; follow the scroll when DiffState exposes it.
            .on_line_hover(move |line, _, cx| {
                if let Some(line) = line {
                    hover_view
                        .update(cx, |this, cx| {
                            this.hovered = Some(line.clone());
                            if this.viewing.as_ref() != Some(line.path()) {
                                this.viewing = Some(line.path().clone());
                                cx.notify();
                            }
                        })
                        .ok();
                }
            });
        // The kit sizes diff text at the mono size per 16px of rem, and the theme's rem is larger.
        let diff = window.with_rem_size(Some(px(16.)), |window| gpui_kit::RenderOnce::render(diff, window, cx).into_any_element());
        if !self.tree {
            return diff;
        }
        h_flex().size_full().child(div().w(px(220.)).h_full().flex_shrink_0().border_r_1().border_color(cx.theme().border).child(self.file_tree(cx))).child(div().flex_1().min_w_0().h_full().child(diff)).into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use gpui_kit::component::diff::{DiffFile, DiffLineRange, DiffParseOptions, DiffSide};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, Bounds, Entity, Point, TestAppContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::client;
    use pulpo_server::proto::ToServer;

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

    type Sent = Arc<Mutex<Vec<ToServer>>>;

    fn open(cx: &mut TestAppContext, roots: &[&Path]) -> (AnyWindowHandle, Entity<Model>, Entity<ChangesView>, Sent) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("changes-state"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let workspaces = roots.iter().enumerate().map(|(ix, root)| ws(ix as u64 + 1, root.to_str().unwrap())).collect();
        let (link, sent) = client::recorder();
        let model = cx.new(|_| Model { workspaces, current: Some(1), link: Some(link), connected: true, ..Default::default() });
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(800.), px(600.)) })), ..Default::default() };
        let (handle, view) = cx.update(|cx| gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| ChangesView::new(model.clone(), window, cx))).unwrap());
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx)).unwrap();
        (handle.into(), model, view, sent)
    }

    fn paths(cx: &mut TestAppContext, view: &Entity<ChangesView>) -> Vec<String> {
        view.read_with(cx, |view, cx| view.state.read(cx).files().iter().map(|f| f.path().to_string()).collect())
    }

    #[test]
    fn tree_rows_fold_single_child_folders() {
        fn rows(items: &[TreeItem], depth: usize, out: &mut Vec<String>) {
            for item in items {
                out.push(format!("{}{}{}", "  ".repeat(depth), item.label, if item.is_folder() { "/" } else { "" }));
                rows(&item.children, depth + 1, out);
            }
        }
        let mut lines = vec![];
        rows(&tree_items("", vec!["src/a/b.rs", "src/a/c.rs", "README.md"]), 0, &mut lines);
        assert_eq!(lines, ["src/a/", "  b.rs", "  c.rs", "README.md"]);
    }

    #[gpui_kit::test]
    fn shows_the_changed_files_and_counts_them(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, _, view, _) = open(cx, &[&repo]);
        assert_eq!(view.read_with(cx, |view, _| view.files()), 2);
        assert_eq!(paths(cx, &view), ["a.txt", "b.txt"]);
    }

    #[gpui_kit::test]
    fn an_unchanged_patch_keeps_the_view_as_it_is(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, _, view, _) = open(cx, &[&repo]);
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
        let (_, model, view, _) = open(cx, &[&edited, &clean]);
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

    fn sent_comments(sent: &Sent) -> Vec<Vec<Comment>> {
        sent.lock().unwrap().iter().filter_map(|m| if let ToServer::Comments { workspace: 1, list } = m { Some(list.clone()) } else { None }).collect()
    }

    fn draft_on(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<ChangesView>, first: usize, last: usize) {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |view, cx| view.open(&DiffLineRange::new("a.txt", DiffSide::Modified, first, last), window, cx));
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn act(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut gpui_kit::Window, &mut App)) {
        cx.update_window(handle, |_, window, cx| f(window, cx)).unwrap();
        cx.run_until_parked();
    }

    fn draft_text(cx: &mut TestAppContext, view: &Entity<ChangesView>) -> Option<String> {
        view.read_with(cx, |view, cx| view.draft(cx).map(|d| d.input.read(cx).value().to_string()))
    }

    #[gpui_kit::test]
    fn saving_a_draft_sends_the_comment_with_its_code(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        draft_on(cx, handle, &view, 2, 3);
        act(cx, handle, |window, cx| window.input("Rename this", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        let comment = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 3, text: "Rename this".into(), code: vec!["2".into(), "three".into()], outdated: false };
        assert_eq!(sent_comments(&sent), [vec![comment]]);
        assert_eq!(draft_text(cx, &view), None);
    }

    #[gpui_kit::test]
    fn a_drag_from_deleted_to_added_lines_comments_on_the_whole_range(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        let range = DiffLineRange::new("a.txt", DiffSide::Original, 2, 3).with_end_side(DiffSide::Modified);
        let state = view.read_with(cx, |view, _| view.state.clone());
        act(cx, handle, |_, cx| {
            state.update(cx, |_, cx| {
                cx.emit(DiffEvent::SelectionStarted(range.clone()));
                cx.emit(DiffEvent::SelectionEnded(range.clone()));
            })
        });
        act(cx, handle, |window, cx| window.input("Both lines", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        let comment = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 3, text: "Both lines".into(), code: vec!["2".into(), "three".into()], outdated: false };
        assert_eq!(sent_comments(&sent), [vec![comment]]);
    }

    #[gpui_kit::test]
    fn a_selection_made_with_keys_opens_no_draft(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        let state = view.read_with(cx, |view, _| view.state.clone());
        act(cx, handle, |_, cx| state.update(cx, |_, cx| cx.emit(DiffEvent::SelectionEnded(DiffLineRange::new("a.txt", DiffSide::Modified, 1, 3)))));
        assert_eq!(draft_text(cx, &view), None);
    }

    #[gpui_kit::test]
    fn an_empty_draft_or_esc_sends_nothing(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert_eq!(draft_text(cx, &view), None);
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.input("Never mind", cx));
        act(cx, handle, |window, cx| window.press("escape", cx));
        assert_eq!(draft_text(cx, &view), None);
        assert!(sent_comments(&sent).is_empty());
    }

    #[gpui_kit::test]
    fn saving_while_disconnected_keeps_the_draft(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, model, view, sent) = open(cx, &[&repo]);
        cx.update(|cx| model.update(cx, |m, _| (m.link, m.connected) = (None, false)));
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.input("Keep me", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert_eq!(draft_text(cx, &view).as_deref(), Some("Keep me"));
        assert!(sent_comments(&sent).is_empty());
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert!(cx.update_window(handle, |_, window, _| window.try_find("not-connected").is_some()).unwrap());
    }

    #[gpui_kit::test]
    fn a_draft_stays_with_its_workspace(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, model, view, sent) = open(cx, &[&repo, &repo]);
        let theirs = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 2, text: "Theirs".into(), code: vec!["2".into()], outdated: false };
        cx.update(|cx| model.update(cx, |m, _| m.comments.insert(2, vec![theirs.clone()])));
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.input("Mine", cx));
        let change = |cx: &mut TestAppContext, f: fn(&mut Model)| {
            cx.update(|cx| {
                model.update(cx, |m, cx| {
                    f(m);
                    cx.notify();
                })
            });
            cx.run_until_parked();
        };
        change(cx, |m| m.current = Some(2));
        assert_eq!(draft_text(cx, &view), None);
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert!(!sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::Comments { .. })));
        assert_eq!(model.read_with(cx, |m, _| m.comments[&2].clone()), [theirs]);
        change(cx, |m| m.current = Some(1));
        assert_eq!(draft_text(cx, &view).as_deref(), Some("Mine"));
        change(cx, |m| m.workspaces.retain(|ws| ws.id != 1));
        assert!(view.read_with(cx, |view, _| view.drafts.is_empty()), "a deleted workspace takes its draft along");
    }

    #[gpui_kit::test]
    fn a_click_on_code_keeps_a_typed_draft(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.input("Half a thought", cx));
        act(cx, handle, |window, cx| {
            window.render_frame(cx);
            window.within(("diff-file", 0usize)).within(("new", 0usize)).click("source", cx);
        });
        assert_eq!(draft_text(cx, &view).as_deref(), Some("Half a thought"));
        assert_eq!(view.read_with(cx, |view, cx| view.draft(cx).map(|d| (d.comment.first, d.comment.last))), Some((2, 2)));
    }

    #[gpui_kit::test]
    fn a_refresh_keeps_the_comment_being_written(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.input("Half a thought", cx));
        std::fs::write(repo.join("a.txt"), "zero\none\n2\nthree\n").unwrap();
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert_eq!(draft_text(cx, &view).as_deref(), Some("Half a thought"));
        assert_eq!(view.read_with(cx, |view, cx| view.draft(cx).map(|d| (d.comment.first, d.comment.last))), Some((3, 3)), "the draft follows its line");
    }

    #[gpui_kit::test]
    fn moved_lines_take_their_comment_along(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, model, _, sent) = open(cx, &[&repo]);
        let comment = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 3, text: "Rename this".into(), code: vec!["2".into(), "three".into()], outdated: false };
        cx.update(|cx| model.update(cx, |m, _| m.comments.insert(1, vec![comment.clone()])));
        std::fs::write(repo.join("a.txt"), "x\ny\none\n2\nthree\n").unwrap();
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        assert_eq!(sent_comments(&sent), [vec![Comment { first: 4, last: 5, ..comment }]]);
    }
}
