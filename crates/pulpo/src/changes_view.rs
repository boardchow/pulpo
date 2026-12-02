use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::diff::{Diff, DiffAnnotation, DiffChangeIndicator, DiffDecoration, DiffFile, DiffGutterMarker, DiffFileStatus, DiffHunkSeparator, DiffLinePosition, DiffLineRange, DiffParseError, DiffParseOptions, DiffSide, DiffState};
use gpui_kit::component::input::{Enter, Escape, InputEvent, Textarea, TextareaState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::tree::{TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, h_resizable, resizable_panel, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, App, Bounds, MouseButton, Pixels, Role, ScrollStrategy, canvas, relative, MouseMoveEvent, MouseUpEvent, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window, div, px};
use pulpo_server::changes::{self, Comment, Commit};
use pulpo_server::proto::ToServer;

use crate::keys::{CommentLines, FocusDiff, FocusTree};
use crate::model::{Model, NOT_CONNECTED};
use crate::theme;

const CHANGES_POLL: Duration = Duration::from_secs(2);
/// How far below its row's top a header's content is drawn.
const HEADER_SLACK: Pixels = px(16.);

pub struct ChangesView {
    model: Entity<Model>,
    focus: FocusHandle,
    patch: Arc<str>,
    state: Entity<DiffState>,
    files: usize,
    pub tree: bool,
    items: Entity<TreeState>,
    error: Option<SharedString>,
    hovered: Option<DiffLinePosition>,
    viewing: Option<SharedString>,
    /// The file last found at the top: only a change of it marks.
    at_top: Option<SharedString>,
    /// Set by a pick until the top stops moving, so the tracker doesn't undo it.
    picked: bool,
    /// Where each drawn file header sat this frame and the last, to find the file at the top of the scroll.
    headers: Rc<RefCell<[Vec<(SharedString, Pixels)>; 2]>>,
    root: Option<PathBuf>,
    workspace: Option<u64>,
    drafts: HashMap<u64, Draft>,
    followed: Vec<Comment>,
    /// Where a press on the add button started: a drag from it comments on a range.
    pressed: Option<DiffLinePosition>,
    /// Saving a comment hands the keys to the composer, except in the expanded panel, which hides it.
    expanded: bool,
    commits: Vec<Commit>,
    /// The commit shown, `None` for All changes.
    commit: Option<String>,
    /// The commit the diff on screen is from, which lags `commit` until the next poll.
    diffed: Option<String>,
    branch: String,
    base: String,
    /// Each line's last commit for the diff on screen, by path and side (deleted or not).
    blames: HashMap<(String, bool), Vec<Option<Commit>>>,
    blaming: Option<(String, bool)>,
    _blame: Option<Task<()>>,
    branch_files: usize,
    commits_open: bool,
    paused: bool,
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
        cx.observe(&model, |this, _, cx| {
            this.watch(cx);
            cx.notify();
        })
        .detach();
        let state = cx.new(|cx| DiffState::new([], cx));
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let items = cx.new(|cx| TreeState::new(cx));
        cx.observe_in(&items, window, |this, items, _, cx| {
            let selected = items.read(cx).selected_entry().filter(|entry| !entry.is_folder()).map(|entry| entry.item().id.clone());
            if let Some(path) = selected.filter(|path| this.viewing.as_ref() != Some(path)) {
                this.scroll_to(&path, cx);
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.paused = !window.is_window_active();
            this.poll(cx);
        })
        .detach();
        let focus = cx.focus_handle();
        cx.on_focus(&focus, window, |this, window, cx| window.focus(&this.state.focus_handle(cx), cx)).detach();
        let mut this = Self { model, focus, patch: Arc::default(), state, files: 0, tree: false, items, error: None, hovered: None, viewing: None, at_top: None, picked: false, headers: Rc::default(), root: None, workspace: None, drafts: HashMap::new(), followed: vec![], pressed: None, expanded: false, commits: vec![], commit: None, diffed: None, branch: String::new(), base: String::new(), blames: HashMap::new(), blaming: None, _blame: None, branch_files: 0, commits_open: true, paused: false, _poll: None };
        this.watch(cx);
        this
    }

    pub fn files(&self) -> usize {
        self.branch_files
    }

    pub fn shows_diff(&self) -> bool {
        self.root.is_some() && self.error.is_none() && self.files > 0
    }

    pub fn comments<'a>(&self, cx: &'a App) -> &'a [Comment] {
        let m = self.model.read(cx);
        m.current.and_then(|id| m.comments.get(&id)).map_or(&[], Vec::as_slice)
    }

    pub fn set_tree(&mut self, tree: bool, expanded: bool, cx: &mut Context<Self>) {
        (self.tree, self.expanded) = (tree, expanded);
        cx.notify();
    }

    pub fn scroll_to(&mut self, path: &str, cx: &mut Context<Self>) {
        self.picked = true;
        self.mark(SharedString::from(path.to_string()), cx);
        self.state.update(cx, |state, cx| state.scroll_to_file(path, cx));
    }

    fn mark(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.items.update(cx, |tree, cx| {
            let ix = tree.index_of(&path);
            tree.set_selected_index(ix, cx);
        });
        self.viewing = Some(path);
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
        let current = self.model.read(cx).current;
        let switched = std::mem::replace(&mut self.workspace, current) != current;
        let root = self.model.read(cx).current().map(|ws| ws.root.clone());
        if root == self.root {
            if switched && self.commit.take().is_some() {
                self.hovered = None;
                self.poll(cx);
                cx.notify();
            }
            return;
        }
        self.root = root;
        (self.hovered, self.at_top, self.picked, self.commit, self.commits, self.branch, self.branch_files) = (None, None, false, None, vec![], String::new(), 0);
        (self.blames, self.blaming, self._blame) = (HashMap::new(), None, None);
        self.show(String::new(), Ok(vec![]), cx);
        self.poll(cx);
    }

    fn select(&mut self, sha: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if sha == self.commit {
            return;
        }
        (self.commit, self.hovered) = (sha, None);
        window.focus(&self.state.focus_handle(cx), cx);
        self.poll(cx);
        cx.notify();
    }

    fn commentable(&self) -> bool {
        self.diffed == self.commit && self.commit.as_ref().is_none_or(|sha| self.commits.iter().any(|c| c.sha == *sha && !c.pushed))
    }

    /// Who last changed the selected line, else the hovered one; read in the background the first time.
    fn blame(&mut self, cx: &mut Context<Self>) -> Option<Option<Commit>> {
        let line = self.state.read(cx).selected_lines().map(|lines| DiffLinePosition::new(lines.path().clone(), lines.end_side(), lines.end())).or(self.hovered.clone())?;
        let key = (line.path().to_string(), line.side() == DiffSide::Original);
        if let Some(lines) = self.blames.get(&key) {
            return lines.get(line.line().checked_sub(1)?).cloned();
        }
        if self.blaming.as_ref() != Some(&key) {
            let rev = match (&self.diffed, key.1) {
                (None, false) => None,
                (None, true) => Some(self.base.clone()),
                (Some(sha), false) => Some(sha.clone()),
                (Some(sha), true) => Some(format!("{sha}^")),
            };
            let (root, path, wanted) = (self.root.clone()?, key.0.clone(), key.clone());
            self.blaming = Some(key);
            self._blame = Some(cx.spawn(async move |this, cx| {
                let lines = cx.background_spawn(async move { changes::blame(&root, rev.as_deref(), &path) }).await;
                this.update(cx, |this, cx| {
                    if this.blaming.take_if(|key| *key == wanted).is_some() {
                        this.blames.insert(wanted, lines);
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
        None
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        self._poll = self.root.clone().filter(|_| !self.paused).map(|root| {
            cx.spawn(async move |this, cx| {
                let mut untracked = changes::Untracked::default();
                loop {
                    let Ok((commit, shown)) = this.read_with(cx, |this, _| (this.commit.clone(), this.patch.clone())) else { break };
                    let at = root.clone();
                    let (base, branch, commits, commit, patch, files, branch_files, kept) = cx
                        .background_spawn(async move {
                            let parse = |patch: &str| DiffFile::parse_with(patch, DiffParseOptions::new().truncated_hunks(true));
                            let base = changes::base(&at);
                            let (branch, commits) = (changes::patch(&at, &base, &mut untracked), changes::commits(&at, &base));
                            let commit = commit.filter(|sha| commits.iter().any(|c| c.sha == *sha));
                            let patch = commit.as_ref().map_or_else(|| branch.clone(), |sha| changes::commit_patch(&at, sha));
                            let files = (*patch != *shown).then(|| {
                                parse(&patch).map(|mut files| {
                                    files.sort_by_cached_key(|file| tree_order(file.path()));
                                    files
                                })
                            });
                            let branch_files = match (&commit, &files) {
                                (Some(_), _) => parse(&branch).ok().map(|files| files.len()),
                                (None, Some(files)) => files.as_ref().ok().map(Vec::len),
                                (None, None) => None,
                            };
                            (base, branch, commits, commit, patch, files, branch_files, untracked)
                        })
                        .await;
                    untracked = kept;
                    let shown = this.update(cx, |this, cx| {
                        if branch != this.branch || commits != this.commits {
                            cx.notify();
                        }
                        if branch != this.branch || commits != this.commits || commit != this.diffed {
                            (this.blames, this.blaming, this._blame) = (HashMap::new(), None, None);
                        }
                        this.follow(&branch, &commits, cx);
                        (this.diffed, this.base) = (commit.clone(), base);
                        (this.branch, this.commits, this.commit, this.branch_files) = (branch, commits, commit, branch_files.unwrap_or(this.branch_files));
                        if let Some(files) = files {
                            this.show(patch, files, cx);
                        }
                    });
                    if shown.is_err() {
                        break;
                    }
                    cx.background_executor().timer(CHANGES_POLL).await;
                }
            })
        });
    }

    /// A comment on a commit that left the branch (amend, rebase) goes back to the branch's diff.
    fn follow(&mut self, patch: &str, commits: &[Commit], cx: &mut Context<Self>) {
        let gone = |c: &mut Comment| c.commit.take_if(|sha| !commits.iter().any(|k| k.sha == *sha)).is_some();
        let mut list = self.comments(cx).to_vec();
        let orphaned = list.iter_mut().fold(false, |any, c| gone(c) | any);
        if let Some(draft) = self.model.read(cx).current.and_then(|id| self.drafts.get_mut(&id)) {
            if gone(&mut draft.comment) || patch != self.branch {
                changes::follow(std::slice::from_mut(&mut draft.comment), patch);
            }
        }
        if !orphaned && patch == self.branch && list == self.followed {
            return;
        }
        if !list.is_empty() && (changes::follow(&mut list, patch) | orphaned) {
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
        if *patch == *self.patch {
            return;
        }
        match files {
            Ok(files) => {
                (self.files, self.error, self.pressed) = (files.len(), None, None);
                let items = tree_items("", files.iter().map(|f| f.path().as_ref()).collect());
                let viewing = self.viewing.clone();
                self.items.update(cx, |tree, cx| {
                    tree.set_items(items, cx);
                    let ix = viewing.and_then(|path| tree.index_of(&path));
                    tree.set_selected_index(ix, cx);
                });
                let selected = self.state.read(cx).selected_lines().filter(|_| self.draft(cx).is_none());
                let end = selected.as_ref().map(|lines| DiffLinePosition::new(lines.path().clone(), lines.end_side(), lines.end()));
                let anchor = self.draft(cx).filter(|draft| draft.comment.commit == self.commit).map(|draft| DiffLinePosition::new(draft.comment.path.clone(), side(&draft.comment), draft.comment.last)).or(end.clone()).or(self.hovered.clone());
                self.state.update(cx, |state, cx| {
                    state.set_files(files, cx);
                    if end.is_some_and(|end| state.has_line(&end)) {
                        state.set_selected_lines(selected, cx);
                    }
                    // shortcut: a refresh keeps the draft's, selected or hovered line in view, not the exact scroll; fix when DiffState exposes its scroll offset.
                    if let Some(line) = anchor.filter(|line| state.has_line(line) && !state.is_file_collapsed(line.path())) {
                        state.scroll_to_line(line, cx);
                    }
                });
            }
            Err(e) => self.error = Some(e.to_string().into()),
        }
        self.patch = patch.into();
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
                let after = changes::new_line_after(&self.patch, range.path(), old).unwrap_or(new);
                let (first, last) = if after <= new { (after, new) } else { (new, after - 1) };
                (DiffSide::Modified, first, last)
            }
        };
        let range = DiffLineRange::new(range.path().clone(), side, first, last);
        let selected = self.state.update(cx, |state, cx| {
            state.set_selected_lines(Some(range.clone()), cx);
            state.selected_lines().map(|lines| (lines.start(), lines.end(), state.selected_text(cx)))
        });
        let Some((first, last, code)) = selected else { return };
        let code = code.lines().map(String::from).collect();
        self.edit(Comment { id: 0, path: range.path().to_string(), deleted: side == DiffSide::Original, first, last, text: String::new(), code, outdated: false, commit: self.commit.clone() }, window, cx);
    }

    fn dragged(&self) -> Option<DiffLineRange> {
        let (from, to) = (self.pressed.as_ref()?, self.hovered.as_ref()?);
        (from.path() == to.path()).then(|| DiffLineRange::new(from.path().clone(), from.side(), from.line(), to.line()).with_end_side(to.side()))
    }

    /// Only Esc drops a draft with text in it.
    fn keeps_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((input, commit)) = self.draft(cx).filter(|draft| !draft.input.read(cx).value().trim().is_empty()).map(|draft| (draft.input.clone(), draft.comment.commit.clone())) else { return false };
        self.select(commit, window, cx);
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
        self.state.update(cx, |state, cx| {
            let last = state.selected_lines().map(|lines| DiffLineRange::new(lines.path().clone(), lines.end_side(), lines.end(), lines.end()));
            state.set_selected_lines(last, cx);
        });
        window.focus(&self.state.focus_handle(cx), cx);
        cx.notify();
        self.model.read(cx).current.and_then(|id| self.drafts.remove(&id))
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).link.is_none() {
            return;
        }
        let Some(Draft { comment, input, .. }) = self.close(window, cx) else { return };
        self.state.update(cx, |state, cx| state.set_selected_lines(None, cx));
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
        if !self.expanded {
            window.dispatch_action(Box::new(crate::keys::FocusComposer), cx);
        }
    }

    fn delete(&mut self, id: u64, cx: &mut Context<Self>) {
        let list = self.comments(cx).iter().filter(|c| c.id != id).cloned().collect();
        self.send(list, cx);
    }

    fn focus_diff(&mut self, _: &FocusDiff, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.items.read(cx).selected_entry().filter(|entry| !entry.is_folder()).map(|entry| entry.item().id.clone()) else { return cx.propagate() };
        window.focus(&self.state.focus_handle(cx), cx);
        self.state.update(cx, |state, cx| {
            for side in [DiffSide::Modified, DiffSide::Original] {
                // The kit clips a range to the lines the patch has, which finds the file's first one.
                state.set_selected_lines(Some(DiffLineRange::new(path.clone(), side, 1, usize::MAX)), cx);
                if let Some(first) = state.selected_lines().map(|lines| lines.start()) {
                    state.set_selected_lines(Some(DiffLineRange::new(path.clone(), side, first, first)), cx);
                    return state.scroll_to_line(DiffLinePosition::new(path.clone(), side, first), cx);
                }
            }
        });
    }

    pub fn focus_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shows_diff() {
            return;
        }
        if !self.tree {
            return window.focus(&self.state.focus_handle(cx), cx);
        }
        self.items.update(cx, |tree, cx| {
            tree.set_selected_index(tree.entry(0).map(|_| 0), cx);
            tree.scroll_to_item(0, ScrollStrategy::Top);
            tree.focus(window, cx);
        });
    }

    fn focus_tree(&mut self, _: &FocusTree, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tree {
            return cx.propagate();
        }
        self.state.update(cx, |state, cx| state.set_selected_lines(None, cx));
        if let Some(path) = self.viewing.clone() {
            self.mark(path, cx);
        }
        self.items.update(cx, |tree, cx| tree.focus(window, cx));
    }

    fn comment_lines(&mut self, _: &CommentLines, window: &mut Window, cx: &mut Context<Self>) {
        let drafting = self.draft(cx).is_some_and(|draft| draft.input.focus_handle(cx).is_focused(window));
        match self.state.read(cx).selected_lines().filter(|_| !drafting && self.commentable()) {
            Some(range) => self.open(&range, window, cx),
            None => cx.propagate(),
        }
    }
}

/// Sorts paths as the tree lists them: a folder's folders before its files.
fn tree_order(path: &str) -> Vec<(bool, String)> {
    let mut parts: Vec<_> = path.split('/').map(|part| (false, part.to_string())).collect();
    if let Some(file) = parts.last_mut() {
        file.0 = true;
    }
    parts
}

pub(crate) fn tree_items(prefix: &str, paths: Vec<&str>) -> Vec<TreeItem> {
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

/// The last file whose header is at or above the top of `view`, else the one before the first header below it.
/// A header drawn `before` and gone now left through the nearer edge.
fn file_at_top(order: &[SharedString], drawn: &[(SharedString, Pixels)], before: &[(SharedString, Pixels)], view: Bounds<Pixels>) -> Option<SharedString> {
    let index = |path: &SharedString| order.iter().position(|p| p == path);
    let middle = view.top() + view.size.height / 2.;
    let gone = before.iter().filter(|(path, _)| !drawn.iter().any(|(p, _)| p == path));
    let went_up = gone.clone().filter(|(_, y)| *y < middle).map(|(path, _)| (path.clone(), view.top()));
    let went_down = gone.filter(|(_, y)| *y >= middle).map(|(path, _)| (path.clone(), view.bottom()));
    let headers: Vec<_> = drawn.iter().cloned().chain(went_up).chain(went_down).collect();
    let above = headers.iter().filter(|(_, y)| *y <= view.top() + HEADER_SLACK).filter_map(|(path, _)| index(path)).max();
    let below = headers.iter().filter_map(|(path, _)| index(path)).min();
    above.or(below.map(|ix| ix.saturating_sub(1))).and_then(|ix| order.get(ix).cloned())
}

fn ago(secs: i64) -> String {
    let (count, unit) = match secs {
        ..60 => return "now".into(),
        ..3_600 => (secs / 60, "m"),
        ..86_400 => (secs / 3_600, "h"),
        ..2_592_000 => (secs / 86_400, "d"),
        ..31_536_000 => (secs / 2_592_000, "mo"),
        _ => (secs / 31_536_000, "y"),
    };
    format!("{count}{unit} ago")
}

fn side(comment: &Comment) -> DiffSide {
    if comment.deleted { DiffSide::Original } else { DiffSide::Modified }
}

fn annotation_id(comment: &Comment) -> ElementId {
    ("comment", comment.id).into()
}

fn comment_row(comment: &Comment, in_prompt: bool, view: WeakEntity<ChangesView>, cx: &App) -> AnyElement {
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
        .child(div().text_color(muted).child(format!("{place}{}{}", if comment.deleted { " (deleted)" } else { "" }, if in_prompt { " \u{b7} Added to prompt" } else { "" })))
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
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(window, cx);
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Changes")
            .on_action(cx.listener(Self::focus_diff))
            .on_action(cx.listener(Self::focus_tree))
            .on_action(cx.listener(Self::comment_lines))
            .child(body)
    }
}

impl ChangesView {
    fn file_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let stats: HashMap<String, (usize, usize)> = self.state.read(cx).files().iter().map(|f| (f.path().to_string(), (f.additions(), f.deletions()))).collect();
        let (view, muted) = (cx.entity().downgrade(), cx.theme().muted_foreground);
        tree(&self.items, move |ix, entry, _, _, cx| {
            let (id, folder) = (entry.item().id.clone(), entry.is_folder());
            let icon = Icon::new(if folder { LucideIcon::Folder } else { LucideIcon::File }).size(theme::icon_size()).text_color(muted);
            let view = view.clone();
            ListItem::new(ix).rounded(px(6.)).pl(px(8. + 12. * entry.depth() as f32)).pr_2().cursor_pointer().text_size(theme::text()).on_click({
                let id = id.clone();
                move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.items.update(cx, |tree, cx| tree.focus(window, cx));
                        this.scroll_to(&id, cx);
                    })
                    .ok();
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

    fn commit_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.commits.is_empty() {
            return vec![];
        }
        let muted = cx.theme().muted_foreground;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
        let header = h_flex()
            .id("commits")
            .test_support()
            .aria_label("Commits")
            .aria_expanded(self.commits_open)
            .flex_shrink_0()
            .h(px(28.))
            .mt_1()
            .mx(px(-4.))
            .px(px(12.))
            .border_t_1()
            .border_color(cx.theme().border)
            .gap_1()
            .text_size(theme::text())
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.commits_open = !this.commits_open;
                cx.notify();
            }))
            .child(Icon::new(if self.commits_open { IconName::ChevronDown } else { IconName::ChevronRight }).size(theme::icon_size()).text_color(muted))
            .child(div().flex_1().child("Commits"))
            .child(div().text_color(muted).child(self.commits.len().to_string()));
        let row = |ix: usize, label: SharedString, sha: Option<String>, cx: &mut Context<Self>| {
            let selected = self.commit == sha;
            ListItem::new(("commit", ix)).accessibility_label(label).rounded(px(6.)).px_2().cursor_pointer().text_size(theme::text()).selected(selected).on_click(cx.listener(move |this, _, window, cx| this.select(sha.clone(), window, cx)))
        };
        let all = row(0, "All changes".into(), None, cx).child("All changes").into_any_element();
        let rows: Vec<_> = self
            .commits
            .iter()
            .enumerate()
            .map(|(ix, commit)| {
                let meta = h_flex()
                    .gap_1()
                    .text_color(muted)
                    .child(div().flex_1().min_w_0().truncate().child(format!("{} \u{b7} {} \u{b7} {}", commit.sha, commit.author, ago(now - commit.time))))
                    .when(commit.pushed, |el| el.child(div().flex_shrink_0().child("Pushed")));
                row(ix + 1, commit.subject.clone().into(), Some(commit.sha.clone()), cx).child(v_flex().w_full().child(div().truncate().child(commit.subject.clone())).child(meta)).into_any_element()
            })
            .collect();
        let list = v_flex().id("commit-list").flex_shrink_0().max_h(relative(0.5)).overflow_y_scroll().child(all).children(rows);
        [header.into_any_element()].into_iter().chain(self.commits_open.then(|| list.into_any_element())).collect()
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: SharedString, cx: &App| v_flex().size_full().items_center().justify_center().text_size(theme::text()).text_color(cx.theme().muted_foreground).child(text).into_any_element();
        if self.root.is_none() {
            return div().into_any_element();
        }
        let empty = |this: &Self, cx: &App| match &this.error {
            Some(error) => note(error.clone(), cx),
            None => theme::empty_state("no-changes", Icon::new(LucideIcon::FileDiff), "Changes appear here", "What the agent edits in this workspace shows up here, file by file.", cx).into_any_element(),
        };
        let nothing = self.error.is_some() || self.files == 0;
        if nothing && (!self.tree || self.commits.is_empty()) {
            return empty(self, cx);
        }
        let diff = if nothing { empty(self, cx) } else { self.diff(window, cx) };
        if !self.tree {
            let Some(shown) = self.commits.iter().find(|c| self.commit.as_ref() == Some(&c.sha)) else { return diff };
            let line = div().flex_shrink_0().px_3().py_1().truncate().text_size(theme::text()).text_color(cx.theme().muted_foreground).child(format!("{} {}", shown.sha, shown.subject));
            return v_flex().size_full().child(line).child(div().flex_1().min_h_0().w_full().child(diff)).into_any_element();
        }
        let column = v_flex().size_full().p_1().child(div().flex_1().min_h_0().key_context("ChangesTree").child(self.file_tree(cx))).children(self.commit_list(cx));
        h_resizable("changes-tree").child(resizable_panel().size(px(220.)).fixed().child(column)).child(resizable_panel().child(diff)).into_any_element()
    }

    fn diff(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut comments = self.comments(cx).to_vec();
        comments.extend(self.draft(cx).filter(|draft| draft.comment.id == 0).map(|draft| draft.comment.clone()));
        comments.retain(|c| c.commit == self.commit);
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
        let in_prompt = self.model.read(cx).current_chat().is_some_and(crate::composer::composes);
        let (view, font) = (cx.entity().downgrade(), cx.theme().font_family.clone());
        let (hover_view, headers) = (view.clone(), self.headers.clone());
        let diff = Diff::new(&self.state)
            .hunk_separator(DiffHunkSeparator::LineInfo)
            .change_indicator(DiffChangeIndicator::Bars)
            .soft_wrap(true)
            .render_header(move |file, _, cx| {
                let muted = cx.theme().muted_foreground;
                let status = match file.status() {
                    DiffFileStatus::Added => Some("Added file"),
                    DiffFileStatus::Deleted => Some("Deleted file"),
                    _ => None,
                };
                let (headers, path) = (headers.clone(), file.path().clone());
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(canvas(move |bounds, _, _| headers.borrow_mut()[0].push((path, bounds.top())), |_, _, _, _| {}).absolute().size_0())
                    .child(div().flex_1().min_w_0().truncate().child(file.path().clone()))
                    .children(counts(file.additions(), file.deletions(), cx))
                    .children(status.map(|status| div().text_color(muted).child(status)))
            })
            .bg(cx.theme().background)
            .border_0()
            .annotations(annotations)
            .decorations(decorations)
            .render_annotation(move |annotation, _, cx| {
                let Some(comment) = comments.iter().find(|c| annotation_id(c) == *annotation.id()) else { return div().into_any_element() };
                // The kit pads its annotation card by 12px; this fills it so the comment is one surface.
                let row = div().m(px(-12.)).px_4().py_3().bg(cx.theme().background).font_family(font.clone()).text_size(theme::text());
                match draft.as_ref().filter(|(id, _)| *id == comment.id) {
                    Some((_, input)) => {
                        let (view, save) = (view.clone(), view.clone());
                        let send = theme::icon_button("save-comment", Icon::new(LucideIcon::CornerDownLeft).text_color(cx.theme().muted_foreground))
                            .flex_shrink_0()
                            .tooltip_with_action("Add comment", &Enter { secondary: false, shift: false }, Some("Input"))
                            .on_click(move |_, window, cx| {
                                save.update(cx, |this, cx| this.save(window, cx)).ok();
                            });
                        row.on_action(move |_: &Escape, window, cx| {
                            view.update(cx, |this, cx| this.close(window, cx)).ok();
                        })
                        .child(h_flex().items_end().gap_2().child(div().flex_1().min_w_0().child(Textarea::new(input).cursor_text())).child(send))
                        .when(offline, |el| el.child(div().id("not-connected").test_support().aria_label(NOT_CONNECTED).text_color(cx.theme().danger).child(NOT_CONNECTED)))
                        .into_any_element()
                    }
                    None => row.child(comment_row(comment, in_prompt, view.clone(), cx)).into_any_element(),
                }
            })
            .gutter_markers(self.hovered.iter().filter(|_| self.commentable()).map(|line| DiffGutterMarker::new("add-comment", line.clone())))
            .render_gutter_marker({
                let view = hover_view.clone();
                move |marker, _, cx| {
                    let (view, line) = (view.clone(), marker.position().clone());
                    div()
                        .id("add-comment")
                        .test_support()
                        .role(Role::Button)
                        .aria_label(format!("Comment on line {}", line.line()))
                        .opacity(0.)
                        .group_hover("diff-line", |style| style.opacity(1.))
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .bg(cx.theme().button_primary)
                        .text_color(cx.theme().button_primary_foreground)
                        .child(Icon::new(IconName::Plus).size(px(14.)))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            view.update(cx, |this, _| this.pressed = Some(line.clone())).ok();
                        })
                }
            })
            // A row reports leaving after the next one reports entering, and a pressed row stops reporting, so a leave never clears it.
            .on_line_hover(move |line, _, cx| {
                if let Some(line) = line {
                    hover_view
                        .update(cx, |this, cx| {
                            if this.hovered.as_ref() != Some(line) {
                                this.hovered = Some(line.clone());
                                cx.notify();
                            }
                        })
                        .ok();
                }
            });
        // The kit sizes diff text at the mono size per 16px of rem, and the theme's rem is larger.
        let diff = window.with_rem_size(Some(px(16.)), |window| gpui_kit::RenderOnce::render(diff, window, cx).into_any_element());
        let blame = blame_bar(self.blame(cx).map_or_else(SharedString::default, |commit| blame_text(commit.as_ref())), cx);
        let top = Rc::new(Cell::new(Bounds::default()));
        let order: Vec<SharedString> = self.state.read(cx).files().iter().map(|f| f.path().clone()).collect();
        let (seen_top, headers, tracker) = (top.clone(), self.headers.clone(), cx.entity().downgrade());
        let diff = div()
            .id("changes-diff")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(canvas(move |bounds, _, _| top.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some(range) = this.dragged().filter(|_| event.pressed_button == Some(MouseButton::Left)) {
                    this.state.update(cx, |state, cx| state.set_selected_lines(Some(range), cx));
                }
            }))
            .capture_any_mouse_up(cx.listener(|this, _: &MouseUpEvent, window, cx| {
                if let Some(range) = this.dragged() {
                    this.pressed = None;
                    this.open(&range, window, cx);
                }
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.pressed.take().is_some() {
                    this.state.update(cx, |state, cx| state.set_selected_lines(None, cx));
                }
            }))
            .child(diff)
            .child(
                canvas(
                    move |_, _, cx| {
                        let [drawn, before] = &mut *headers.borrow_mut();
                        let at_top = file_at_top(&order, drawn, before, seen_top.get());
                        *before = std::mem::take(drawn);
                        if let Some(at_top) = at_top {
                            tracker.update(cx, |this, cx| {
                                let moved = this.at_top.replace(at_top.clone()).as_ref() != Some(&at_top);
                                if this.picked {
                                    this.picked = moved;
                                } else if moved && this.viewing.as_ref() != Some(&at_top) {
                                    this.mark(at_top, cx);
                                }
                            })
                            .ok();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0(),
            );
        v_flex().size_full().child(diff).child(blame).into_any_element()
    }
}

pub(crate) fn blame_text(commit: Option<&Commit>) -> SharedString {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    commit.map_or_else(|| "Not committed yet".into(), |c| format!("{}, {} \u{b7} {}", c.author, ago(now - c.time), c.subject).into())
}

/// Drawn even empty in Changes, so the diff doesn't jump while a blame loads.
pub(crate) fn blame_bar(text: SharedString, cx: &App) -> AnyElement {
    div().id("blame").test_support().aria_label(text.clone()).flex_shrink_0().h(px(28.)).flex().items_center().px_3().border_t_1().border_color(cx.theme().border).truncate().text_size(theme::text()).text_color(cx.theme().muted_foreground).child(text).into_any_element()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use gpui_kit::component::diff::{DiffFile, DiffLineRange, DiffParseOptions, DiffSide};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, Bounds, Entity, Point, TestAppContext, VisualTestContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::client;
    use pulpo_server::proto::ToServer;

    use super::*;
    use crate::model::Model;
    use crate::model::tests::ws;

    fn git(repo: &Path, args: &[&str]) {
        assert!(std::process::Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(repo).output().unwrap().status.success());
    }

    pub(crate) fn repo(edited: bool) -> PathBuf {
        let repo = crate::layout::scratch("changes");
        let git = |args: &[&str]| git(&repo, args);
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
            crate::keys::bind(cx);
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
        let mut paths = vec!["README.md", "src/z.rs", "src/a/b.rs", "Cargo.toml", "docs/x.md"];
        paths.sort_by_key(|p| tree_order(p));
        assert_eq!(paths, ["docs/x.md", "src/a/b.rs", "src/z.rs", "Cargo.toml", "README.md"], "the diff follows the tree");
    }

    #[test]
    fn the_file_at_the_top_is_the_last_header_above_it() {
        let order: Vec<SharedString> = vec!["a".into(), "b".into(), "c".into()];
        let list = |headers: &[(&str, f32)]| headers.iter().map(|(p, y)| (SharedString::from(p.to_string()), px(*y))).collect::<Vec<_>>();
        let view = Bounds { origin: gpui_kit::point(px(0.), px(100.)), size: gpui_kit::size(px(500.), px(600.)) };
        let at = |drawn: &[(&str, f32)], before: &[(&str, f32)]| file_at_top(&order, &list(drawn), &list(before), view);
        assert_eq!(at(&[("a", 100.), ("b", 300.)], &[]).as_deref(), Some("a"));
        assert_eq!(at(&[("a", -500.), ("b", 80.), ("c", 400.)], &[]).as_deref(), Some("b"));
        assert_eq!(at(&[("c", 300.)], &[]).as_deref(), Some("b"), "b's header scrolled away, its lines fill the top");
        assert_eq!(at(&[], &[]), None, "nothing to go by keeps the mark");
        assert_eq!(at(&[], &[("b", 200.)]).as_deref(), Some("b"), "a header that left from the upper half went up");
        assert_eq!(at(&[], &[("c", 650.)]).as_deref(), Some("b"), "one that left from the lower half went down");
    }

    #[gpui_kit::test]
    fn the_tree_marks_the_file_scrolled_to_the_top(cx: &mut TestAppContext) {
        let repo = repo(true);
        std::fs::write(repo.join("a.txt"), (0..200).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        std::fs::write(repo.join("b.txt"), (0..200).map(|n| format!("new {n}\n")).collect::<String>()).unwrap();
        let (handle, _, view, _) = open(cx, &[&repo]);
        let viewing = |cx: &mut TestAppContext| view.read_with(cx, |view, cx| view.items.read(cx).selected_item().map(|item| item.id.to_string()));
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert_eq!(viewing(cx).as_deref(), Some("a.txt"));
        for _ in 0..200 {
            act(cx, handle, |window, cx| {
                window.scroll("diff-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-80.))), cx);
                window.render_frame(cx);
            });
        }
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert_eq!(viewing(cx).as_deref(), Some("b.txt"));
        for _ in 0..200 {
            act(cx, handle, |window, cx| {
                window.scroll("diff-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(80.))), cx);
                window.render_frame(cx);
            });
        }
        assert_eq!(viewing(cx).as_deref(), Some("a.txt"), "and back up");
    }

    #[gpui_kit::test]
    fn shows_the_changed_files_and_counts_them(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, _, view, _) = open(cx, &[&repo]);
        assert_eq!(view.read_with(cx, |view, _| view.files()), 2);
        assert_eq!(paths(cx, &view), ["a.txt", "b.txt"]);
    }

    #[gpui_kit::test]
    fn a_clean_workspace_says_where_changes_will_appear(cx: &mut TestAppContext) {
        let repo = repo(false);
        let (handle, _, _, _) = open(cx, &[&repo]);
        let label = cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("no-changes").label().map(String::from)
        });
        assert_eq!(label.unwrap().as_deref(), Some("Changes appear here"));
    }

    #[test]
    fn time_ago_is_short() {
        assert_eq!([ago(5), ago(60), ago(3_599), ago(7_200), ago(86_400 * 3), ago(86_400 * 45), ago(86_400 * 800)], ["now", "1m ago", "59m ago", "2h ago", "3d ago", "1mo ago", "2y ago"]);
    }

    #[gpui_kit::test]
    fn a_selected_commit_shows_only_its_files(cx: &mut TestAppContext) {
        let repo = repo(false);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "add c"]);
        std::fs::write(repo.join("b.txt"), "new\n").unwrap();
        let (handle, _, view, _) = open(cx, &[&repo]);
        let commits = view.read_with(cx, |view, _| view.commits.clone());
        assert_eq!(commits.len(), 1);
        assert_eq!(view.read_with(cx, |view, _| view.files()), 2);
        assert_eq!(paths(cx, &view), ["b.txt", "c.txt"]);
        cx.update_window(handle, |_, window, cx| view.update(cx, |view, cx| view.select(Some(commits[0].sha.clone()), window, cx))).unwrap();
        cx.run_until_parked();
        assert_eq!(paths(cx, &view), ["c.txt"]);
        assert_eq!(view.read_with(cx, |view, _| view.files()), 2, "the tab still counts the branch");
        git(&repo, &["commit", "--amend", "-qm", "other"]);
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        assert_eq!(paths(cx, &view), ["b.txt", "c.txt"], "a vanished commit goes back to All changes");
    }

    #[gpui_kit::test]
    fn only_a_local_commit_takes_comments(cx: &mut TestAppContext) {
        let repo = repo(false);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("a.txt"), "one\n2\nthree\n").unwrap();
        git(&repo, &["commit", "-qam", "pushed"]);
        git(&repo, &["update-ref", "refs/remotes/origin/feat", "HEAD"]);
        std::fs::write(repo.join("a.txt"), "one\n2\n3\n").unwrap();
        git(&repo, &["commit", "-qam", "local"]);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        let commits = view.read_with(cx, |view, _| view.commits.clone());
        assert_eq!(commits.iter().map(|c| c.pushed).collect::<Vec<_>>(), [false, true]);
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(Some(commits[1].sha.clone()), window, cx)));
        assert!(!view.read_with(cx, |view, _| view.commentable()));
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(Some(commits[0].sha.clone()), window, cx)));
        draft_on(cx, handle, &view, 3, 3);
        act(cx, handle, |window, cx| window.input("Why 3?", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert_eq!(sent_comments(&sent).last().map(|list| list[0].commit.clone()), Some(Some(commits[0].sha.clone())));
        draft_on(cx, handle, &view, 1, 1);
        act(cx, handle, |window, cx| window.input("Kept", cx));
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(None, window, cx)));
        draft_on(cx, handle, &view, 2, 2);
        assert_eq!(view.read_with(cx, |view, _| view.commit.clone()), Some(commits[0].sha.clone()), "a draft with text brings its commit back");
        assert_eq!(draft_text(cx, &view).as_deref(), Some("Kept"));
    }

    #[gpui_kit::test]
    fn a_comment_on_a_commit_that_left_goes_back_to_the_branch(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, model, _, sent) = open(cx, &[&repo]);
        let comment = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 2, text: "Why?".into(), code: vec!["2".into()], outdated: false, commit: Some("deadbee".into()) };
        cx.update(|cx| model.update(cx, |m, cx| {
            m.comments.insert(1, vec![comment.clone()]);
            cx.notify();
        }));
        act(cx, handle, |_, _| {});
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        assert_eq!(sent_comments(&sent).last(), Some(&vec![Comment { commit: None, ..comment }]));
    }

    #[gpui_kit::test]
    fn the_selected_line_names_its_last_commit(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        let blame = |cx: &mut TestAppContext, side, line| {
            act(cx, handle, |_, cx| view.update(cx, |view, cx| view.state.update(cx, |state, cx| state.set_selected_lines(Some(DiffLineRange::new("a.txt", side, line, line)), cx))));
            act(cx, handle, |window, cx| window.render_frame(cx));
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("blame").and_then(|el| el.label().map(String::from))
            })
            .unwrap()
        };
        assert_eq!(blame(cx, DiffSide::Modified, 1).as_deref(), Some("t, now \u{b7} first"));
        assert_eq!(blame(cx, DiffSide::Modified, 2).as_deref(), Some("Not committed yet"));
        assert_eq!(blame(cx, DiffSide::Original, 2).as_deref(), Some("t, now \u{b7} first"), "a deleted line is blamed where the branch started");
        act(cx, handle, |_, cx| view.update(cx, |view, cx| view.state.update(cx, |state, cx| state.set_selected_lines(Some(DiffLineRange::new("b.txt", DiffSide::Modified, 1, 1)), cx))));
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert_eq!(view.read_with(cx, |view, _| view.blames.get(&("b.txt".to_string(), false)).cloned()), Some(vec![None]), "a new file isn't committed yet");
    }

    #[gpui_kit::test]
    fn a_picked_commit_blames_its_own_lines_and_a_change_blames_again(cx: &mut TestAppContext) {
        let repo = repo(false);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("a.txt"), "one\n2\nthree\n").unwrap();
        git(&repo, &["commit", "-qam", "second"]);
        let (handle, _, view, _) = open(cx, &[&repo]);
        let blame = |cx: &mut TestAppContext, side, line| {
            act(cx, handle, |_, cx| view.update(cx, |view, cx| view.state.update(cx, |state, cx| state.set_selected_lines(Some(DiffLineRange::new("a.txt", side, line, line)), cx))));
            act(cx, handle, |window, cx| window.render_frame(cx));
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("blame").and_then(|el| el.label().map(String::from))
            })
            .unwrap()
        };
        let sha = view.read_with(cx, |view, _| view.commits[0].sha.clone());
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(Some(sha), window, cx)));
        assert_eq!(blame(cx, DiffSide::Modified, 2).as_deref(), Some("t, now \u{b7} second"));
        assert_eq!(blame(cx, DiffSide::Original, 2).as_deref(), Some("t, now \u{b7} first"), "its parent had the deleted line");
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(None, window, cx)));
        assert_eq!(blame(cx, DiffSide::Modified, 2).as_deref(), Some("t, now \u{b7} second"));
        std::fs::write(repo.join("a.txt"), "one\ndeux\nthree\n").unwrap();
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        assert_eq!(blame(cx, DiffSide::Modified, 2).as_deref(), Some("Not committed yet"), "an edit drops the old blame");
    }

    #[gpui_kit::test]
    fn asks_git_only_while_the_window_is_active(cx: &mut TestAppContext) {
        let repo = repo(false);
        let (handle, _, view, _) = open(cx, &[&repo]);
        cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        assert!(paths(cx, &view).is_empty());
        VisualTestContext::from_window(handle, cx).deactivate_window();
        std::fs::write(repo.join("a.txt"), "changed\n").unwrap();
        for _ in 0..3 {
            cx.executor().advance_clock(CHANGES_POLL);
            cx.run_until_parked();
        }
        assert!(paths(cx, &view).is_empty());
        cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(paths(cx, &view), ["a.txt"]);
    }

    #[gpui_kit::test]
    fn picking_a_commit_redraws_even_when_its_diff_is_the_branch_one(cx: &mut TestAppContext) {
        let repo = repo(false);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "add c"]);
        let (handle, _, view, _) = open(cx, &[&repo]);
        let sha = view.read_with(cx, |view, _| view.commits[0].sha.clone());
        let redraws = Rc::new(Cell::new(0));
        let counted = redraws.clone();
        cx.update(|cx| cx.observe(&view, move |_, _| counted.set(counted.get() + 1)).detach());
        for pick in [Some(sha), None] {
            redraws.set(0);
            act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(pick.clone(), window, cx)));
            assert_eq!(view.read_with(cx, |view, _| view.commit.clone()), pick);
            assert!(redraws.get() > 0, "{pick:?} redraws");
        }
    }

    #[gpui_kit::test]
    fn a_diff_that_fails_to_parse_keeps_the_commit_list(cx: &mut TestAppContext) {
        let repo = repo(false);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "add c"]);
        let (handle, _, view, _) = open(cx, &[&repo]);
        cx.update(|cx| view.update(cx, |view, cx| {
            view.error = Some("Unreadable diff".into());
            view.set_tree(true, false, cx);
        }));
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert!(cx.update_window(handle, |_, window, _| window.try_find(("commit", 0usize)).is_some()).unwrap(), "All changes stays reachable");
    }

    #[gpui_kit::test]
    fn a_switch_to_a_workspace_on_the_same_folder_shows_all_changes(cx: &mut TestAppContext) {
        let repo = repo(false);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "add c"]);
        std::fs::write(repo.join("b.txt"), "new\n").unwrap();
        let (handle, model, view, _) = open(cx, &[&repo, &repo]);
        let sha = view.read_with(cx, |view, _| view.commits[0].sha.clone());
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.select(Some(sha), window, cx)));
        assert_eq!(paths(cx, &view), ["c.txt"]);
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.current = Some(2);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.commit.clone()), None);
        assert_eq!(paths(cx, &view), ["b.txt", "c.txt"]);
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
    fn a_refresh_keeps_the_selected_lines(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (_, _, view, _) = open(cx, &[&repo]);
        let (state, lines) = (view.read_with(cx, |view, _| view.state.clone()), DiffLineRange::new("a.txt", DiffSide::Modified, 2, 3));
        cx.update(|cx| state.update(cx, |state, cx| state.set_selected_lines(Some(lines.clone()), cx)));
        std::fs::write(repo.join("b.txt"), "new\nmore\n").unwrap();
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        assert_eq!(state.read_with(cx, |state, _| state.selected_lines()), Some(lines));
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
        let comment = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 3, text: "Rename this".into(), code: vec!["2".into(), "three".into()], outdated: false, commit: None };
        assert_eq!(sent_comments(&sent), [vec![comment]]);
        assert_eq!(draft_text(cx, &view), None);
        assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), None);
    }

    #[gpui_kit::test]
    fn the_return_button_saves_the_comment(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        draft_on(cx, handle, &view, 2, 2);
        act(cx, handle, |window, cx| window.input("Rename this", cx));
        act(cx, handle, |window, cx| {
            window.render_frame(cx);
            window.click("save-comment", cx);
        });
        assert_eq!(sent_comments(&sent).last().map(|list| list[0].text.as_str()), Some("Rename this"));
        assert_eq!(draft_text(cx, &view), None);
    }

    /// Drags with the mouse between two points of the window, then writes "These" and saves; `None` for x starts on the add button.
    fn drag_and_comment(cx: &mut TestAppContext, from: (Option<f32>, f32), to: f32) -> (Option<String>, Vec<Vec<Comment>>) {
        let repo = repo(true);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        act(cx, handle, |window, cx| {
            window.drag(gpui_kit::point(px(300.), px(from.1)), gpui_kit::point(px(300.), px(from.1)), cx);
            window.render_frame(cx);
        });
        let x = from.0.unwrap_or_else(|| cx.update_window(handle, |_, window, _| f32::from(window.find("add-comment").bounds().center().x)).unwrap());
        act(cx, handle, |window, cx| window.drag(gpui_kit::point(px(x), px(from.1)), gpui_kit::point(px(x), px(to)), cx));
        let draft = draft_text(cx, &view);
        act(cx, handle, |window, cx| window.input("These", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        (draft, sent_comments(&sent))
    }

    fn lines(sent: &[Vec<Comment>]) -> Option<(usize, usize)> {
        sent.last().map(|list| (list[0].first, list[0].last))
    }

    #[gpui_kit::test]
    fn a_drag_from_the_add_button_comments_on_the_range(cx: &mut TestAppContext) {
        let (_, sent) = drag_and_comment(cx, (None, 38.), 95.);
        assert_eq!(lines(&sent), Some((1, 3)), "{sent:?}");
    }

    #[gpui_kit::test]
    fn a_click_on_the_add_button_comments_on_its_line(cx: &mut TestAppContext) {
        let (_, sent) = drag_and_comment(cx, (None, 95.), 95.);
        assert_eq!(lines(&sent), Some((3, 3)), "{sent:?}");
    }

    #[gpui_kit::test]
    fn a_drag_released_outside_the_diff_opens_nothing_later(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        let drag = |cx: &mut TestAppContext, x: f32, from: f32, to: (f32, f32)| act(cx, handle, |window, cx| window.drag(gpui_kit::point(px(x), px(from)), gpui_kit::point(px(to.0), px(to.1)), cx));
        drag(cx, 300., 38., (300., 38.));
        let x = cx.update_window(handle, |_, window, _| f32::from(window.find("add-comment").bounds().center().x)).unwrap();
        drag(cx, x, 38., (x, 2000.));
        assert_eq!(draft_text(cx, &view), None);
        drag(cx, 300., 38., (300., 95.));
        assert_eq!(draft_text(cx, &view), None, "the drag released outside doesn't linger");
    }

    #[gpui_kit::test]
    fn a_tree_click_marks_that_file(cx: &mut TestAppContext) {
        let repo = repo(true);
        for name in ["c.txt", "d.txt"] {
            std::fs::write(repo.join(name), (0..60).map(|n| format!("{name} {n}\n")).collect::<String>()).unwrap();
        }
        let (handle, _, view, _) = open(cx, &[&repo]);
        act(cx, handle, |window, cx| {
            view.update(cx, |view, cx| view.scroll_to("c.txt", cx));
            window.render_frame(cx);
            window.render_frame(cx);
        });
        assert_eq!(view.read_with(cx, |view, cx| view.items.read(cx).selected_item().map(|item| item.id.to_string())).as_deref(), Some("c.txt"));
    }

    fn press(cx: &mut TestAppContext, handle: AnyWindowHandle, key: &str) {
        act(cx, handle, |window, cx| window.press(key, cx));
    }

    fn viewing(cx: &mut TestAppContext, view: &Entity<ChangesView>) -> Option<String> {
        view.read_with(cx, |view, _| view.viewing.as_ref().map(|path| path.to_string()))
    }

    fn diff_focused(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<ChangesView>) -> bool {
        cx.update_window(handle, |_, window, cx| view.read(cx).state.focus_handle(cx).is_focused(window)).unwrap()
    }

    fn tree_focused(cx: &mut TestAppContext, handle: AnyWindowHandle) -> bool {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.context_stack().last().is_some_and(|context| context.contains("Tree"))
        })
        .unwrap()
    }

    fn with_tree(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<ChangesView>) {
        cx.update(|cx| view.update(cx, |view, cx| view.set_tree(true, false, cx)));
        act(cx, handle, |window, cx| window.render_frame(cx));
    }

    #[gpui_kit::test]
    fn arrows_in_the_tree_scroll_the_diff_and_enter_moves_into_it(cx: &mut TestAppContext) {
        let repo = repo(true);
        for name in ["c.txt", "d.txt"] {
            std::fs::write(repo.join(name), (0..60).map(|n| format!("{name} {n}\n")).collect::<String>()).unwrap();
        }
        let (handle, _, view, _) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        act(cx, handle, |window, cx| {
            let row = window.within("entries").find_all(0usize)[0].bounds().center();
            window.drag(row, row, cx);
        });
        press(cx, handle, "down");
        assert_eq!(viewing(cx, &view).as_deref(), Some("b.txt"));
        press(cx, handle, "enter");
        assert!(diff_focused(cx, handle, &view));
        assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), Some(DiffLineRange::new("b.txt", DiffSide::Modified, 1, 1)));
        press(cx, handle, "escape");
        assert!(tree_focused(cx, handle));
        assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), None, "the diff shows no line any more");
    }

    #[gpui_kit::test]
    fn showing_changes_puts_the_keys_on_the_first_row(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.focus_first(window, cx)));
        assert!(tree_focused(cx, handle));
        assert_eq!(view.read_with(cx, |view, cx| view.items.read(cx).selected_index()), Some(0));
        press(cx, handle, "enter");
        assert!(diff_focused(cx, handle, &view));
        assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), Some(DiffLineRange::new("a.txt", DiffSide::Modified, 1, 1)));
    }

    #[gpui_kit::test]
    fn a_tree_pick_the_diff_cannot_scroll_to_stays(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        act(cx, handle, |window, cx| {
            let row = window.within("entries").find_all(0usize)[0].bounds().center();
            window.drag(row, row, cx);
        });
        press(cx, handle, "down");
        act(cx, handle, |window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        });
        assert_eq!(view.read_with(cx, |view, cx| view.items.read(cx).selected_item().map(|item| item.id.to_string())).as_deref(), Some("b.txt"));
        assert_eq!(viewing(cx, &view).as_deref(), Some("b.txt"));
    }

    #[gpui_kit::test]
    fn a_tree_pick_past_the_scroll_end_stays_until_a_scroll(cx: &mut TestAppContext) {
        let repo = repo(true);
        for name in ["c.txt", "d.txt"] {
            std::fs::write(repo.join(name), (0..60).map(|n| format!("{name} {n}\n")).collect::<String>()).unwrap();
        }
        std::fs::write(repo.join("e.txt"), "e\n").unwrap();
        let (handle, _, view, _) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        let click = |cx: &mut TestAppContext, ix: usize| {
            act(cx, handle, |window, cx| {
                let row = window.within("entries").find_all(ix)[0].bounds().center();
                window.drag(row, row, cx);
            })
        };
        click(cx, 0);
        click(cx, 4);
        for _ in 0..4 {
            act(cx, handle, |window, cx| window.render_frame(cx));
        }
        assert_eq!(view.read_with(cx, |view, cx| view.items.read(cx).selected_item().map(|item| item.id.to_string())).as_deref(), Some("e.txt"));
        assert_eq!(viewing(cx, &view).as_deref(), Some("e.txt"));
        for _ in 0..100 {
            act(cx, handle, |window, cx| {
                window.scroll("diff-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(80.))), cx);
                window.render_frame(cx);
            });
        }
        assert_eq!(viewing(cx, &view).as_deref(), Some("a.txt"));
    }

    #[gpui_kit::test]
    fn enter_on_a_folder_row_folds_it(cx: &mut TestAppContext) {
        let repo = repo(true);
        std::fs::create_dir(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/e.txt"), "e\n").unwrap();
        let (handle, _, view, _) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        act(cx, handle, |window, cx| {
            let row = window.within("entries").find_all(1usize)[0].bounds().center();
            window.drag(row, row, cx);
        });
        press(cx, handle, "up");
        assert_eq!(view.read_with(cx, |view, cx| view.items.read(cx).selected_item().map(|item| item.id.to_string())).as_deref(), Some("src"));
        let shown = |cx: &mut TestAppContext| view.read_with(cx, |view, cx| view.items.read(cx).index_of(&"src/e.txt".into()).is_some());
        press(cx, handle, "enter");
        assert!(!shown(cx));
        assert!(tree_focused(cx, handle));
        press(cx, handle, "enter");
        assert!(shown(cx));
    }

    #[gpui_kit::test]
    fn shift_arrows_and_enter_comment_on_lines(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, sent) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        act(cx, handle, |window, _| window.activate_window());
        act(cx, handle, |window, cx| {
            window.focus(&view.focus_handle(cx), cx);
            window.render_frame(cx);
        });
        for key in ["down", "down", "down", "shift-down", "enter"] {
            press(cx, handle, key);
        }
        act(cx, handle, |window, cx| window.input("These", cx));
        press(cx, handle, "enter");
        assert_eq!(lines(&sent_comments(&sent)), Some((2, 3)));
    }

    #[gpui_kit::test]
    fn esc_drops_a_draft_and_stays_in_the_diff(cx: &mut TestAppContext) {
        let repo = repo(true);
        let (handle, _, view, _) = open(cx, &[&repo]);
        with_tree(cx, handle, &view);
        draft_on(cx, handle, &view, 2, 3);
        press(cx, handle, "escape");
        assert_eq!(draft_text(cx, &view), None);
        assert!(diff_focused(cx, handle, &view));
        assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), Some(DiffLineRange::new("a.txt", DiffSide::Modified, 3, 3)));
    }

    #[gpui_kit::test]
    fn code_is_left_to_select(cx: &mut TestAppContext) {
        assert_eq!(drag_and_comment(cx, (Some(200.), 38.), 95.).0, None, "a drag over code selects text");
        assert_eq!(drag_and_comment(cx, (Some(200.), 95.), 95.).0, None, "a click on code opens nothing");
    }

    #[gpui_kit::test]
    fn a_range_from_deleted_into_added_lines_covers_the_added_side(cx: &mut TestAppContext) {
        let repo = repo(true);
        std::fs::write(repo.join("a.txt"), "zero\none\n2\nthree\n").unwrap();
        let (handle, _, view, sent) = open(cx, &[&repo]);
        let save = |cx: &mut TestAppContext, range: DiffLineRange| {
            cx.update_window(handle, |_, window, cx| view.update(cx, |view, cx| view.open(&range, window, cx))).unwrap();
            act(cx, handle, |window, cx| window.input("x", cx));
            act(cx, handle, |window, cx| window.press("enter", cx));
            sent_comments(&sent).last().cloned().unwrap_or_default().iter().map(|c| (c.first, c.last)).collect::<Vec<_>>()
        };
        assert!(save(cx, DiffLineRange::new("a.txt", DiffSide::Original, 2, 4).with_end_side(DiffSide::Modified)).contains(&(3, 4)), "down from a deleted line");
        assert!(save(cx, DiffLineRange::new("a.txt", DiffSide::Modified, 1, 2).with_end_side(DiffSide::Original)).contains(&(1, 2)), "down from an added line into deleted ones");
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
        let theirs = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 2, text: "Theirs".into(), code: vec!["2".into()], outdated: false, commit: None };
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
        let comment = Comment { id: 1, path: "a.txt".into(), deleted: false, first: 2, last: 3, text: "Rename this".into(), code: vec!["2".into(), "three".into()], outdated: false, commit: None };
        cx.update(|cx| model.update(cx, |m, _| m.comments.insert(1, vec![comment.clone()])));
        std::fs::write(repo.join("a.txt"), "x\ny\none\n2\nthree\n").unwrap();
        cx.executor().advance_clock(CHANGES_POLL);
        cx.run_until_parked();
        assert_eq!(sent_comments(&sent), [vec![Comment { first: 4, last: 5, ..comment }]]);
    }
}
