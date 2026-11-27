use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window, div, px};

use crate::changes_view::tree_items;
use crate::files::{self, Entry, Hit};
use crate::model::Model;
use crate::theme;

const FILES_POLL: Duration = Duration::from_secs(2);

pub struct FilesView {
    model: Entity<Model>,
    focus: FocusHandle,
    filter: Entity<InputState>,
    items: Entity<TreeState>,
    folders: HashMap<u64, Folder>,
    shown: Option<u64>,
    dim: Rc<HashSet<SharedString>>,
    files: Arc<OnceLock<Vec<String>>>,
    matches: Vec<String>,
    hits: Option<Vec<Hit>>,
    cancel: Arc<AtomicBool>,
    _search: Option<Task<()>>,
    _poll: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
}

struct Folder {
    root: PathBuf,
    loaded: BTreeMap<String, Vec<Entry>>,
    expanded: BTreeSet<String>,
}

enum Found {
    Paths(Vec<String>),
    Hits(Vec<Hit>),
}

impl FilesView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter, or ? to search").clean_on_escape());
        let items = cx.new(|cx| TreeState::new(cx));
        let _subscriptions = [
            cx.observe(&model, |this, _, cx| this.watch(cx)),
            cx.subscribe(&items, |this, _, event: &TreeEvent, cx| this.toggle(event, cx)),
            cx.subscribe_in(&filter, window, |this, filter, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { .. } if !filter.read(cx).value().starts_with('?') => {
                    if let Some(path) = this.matches.first().cloned() {
                        this.open(path, None, window, cx);
                    }
                }
                _ => {}
            }),
        ];
        let mut this = Self { model, focus: cx.focus_handle(), filter, items, folders: HashMap::new(), shown: None, dim: Rc::default(), files: Arc::default(), matches: vec![], hits: None, cancel: Arc::default(), _search: None, _poll: None, _subscriptions };
        this.watch(cx);
        this
    }

    pub fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |input, cx| input.focus(window, cx));
    }

    fn open(&mut self, _path: String, _line: Option<usize>, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn watch(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        self.folders.retain(|id, folder| m.workspaces.iter().any(|ws| ws.id == *id && ws.root == folder.root));
        let current = m.current().map(|ws| (ws.id, ws.root.clone()));
        let id = current.as_ref().map(|(id, _)| *id);
        if id == self.shown && id.is_none_or(|id| self.folders.contains_key(&id)) {
            return;
        }
        self.shown = id;
        self.files = Arc::default();
        self._poll = current.map(|(id, root)| {
            self.folders.entry(id).or_insert_with(|| Folder { root, loaded: BTreeMap::new(), expanded: BTreeSet::new() });
            self.poll(id, cx)
        });
        self.search(cx);
    }

    fn poll(&self, id: u64, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some((root, dirs))) = this.update(cx, |this, _| this.folders.get(&id).map(|f| (f.root.clone(), f.loaded.keys().chain(&f.expanded).cloned().chain([String::new()]).collect::<BTreeSet<_>>()))) else { break };
                let listed = cx.background_spawn(async move { dirs.into_iter().map(|dir| (list(&root.join(&dir)), dir)).collect::<Vec<_>>() }).await;
                if this.update(cx, |this, cx| this.apply(id, listed, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(FILES_POLL).await;
            }
        })
    }

    fn apply(&mut self, id: u64, listed: Vec<(Option<Vec<Entry>>, String)>, cx: &mut Context<Self>) {
        let Some(folder) = self.folders.get_mut(&id) else { return };
        let mut changed = false;
        for (entries, dir) in listed {
            changed |= folder.loaded.get(&dir) != entries.as_ref();
            match entries {
                Some(entries) => {
                    folder.loaded.insert(dir, entries);
                }
                None => {
                    changed |= folder.expanded.remove(&dir);
                    folder.loaded.remove(&dir);
                }
            }
        }
        if changed && self.shown == Some(id) {
            self.show_tree(cx);
        }
    }

    fn toggle(&mut self, event: &TreeEvent, cx: &mut Context<Self>) {
        let Some(id) = self.shown.filter(|_| self.filter.read(cx).value().is_empty()) else { return };
        let Some(folder) = self.folders.get_mut(&id) else { return };
        match event {
            TreeEvent::Expanded(dir) => {
                folder.expanded.insert(dir.to_string());
                if !folder.loaded.contains_key(dir.as_ref()) {
                    self._poll = Some(self.poll(id, cx));
                }
            }
            TreeEvent::Collapsed(dir) => {
                folder.expanded.remove(dir.as_ref());
            }
        }
    }

    fn show_tree(&mut self, cx: &mut Context<Self>) {
        if !self.filter.read(cx).value().is_empty() {
            return;
        }
        let mut dim = HashSet::new();
        let items = self.shown.and_then(|id| self.folders.get(&id)).map_or(vec![], |folder| folder_items(folder, "", false, &mut dim));
        self.dim = Rc::new(dim);
        self.set_items(items, cx);
    }

    fn set_items(&mut self, items: Vec<TreeItem>, cx: &mut Context<Self>) {
        self.items.update(cx, |tree, cx| {
            let selected = tree.selected_item().map(|item| item.id.clone());
            tree.set_items(items, cx);
            let ix = selected.and_then(|id| tree.index_of(&id));
            tree.set_selected_index(ix, cx);
        });
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self._search = None;
        let query = self.filter.read(cx).value().to_string();
        if query.is_empty() {
            (self.files, self.matches, self.hits) = (Arc::default(), vec![], None);
            self.show_tree(cx);
            return;
        }
        if query.strip_prefix('?').is_some_and(|text| text.chars().count() < 2) {
            self.hits = None;
            cx.notify();
            return;
        }
        let Some(root) = self.shown.and_then(|id| self.folders.get(&id)).map(|folder| folder.root.clone()) else { return };
        let (files, cancel) = (self.files.clone(), Arc::new(AtomicBool::new(false)));
        self.cancel = cancel.clone();
        let found = cx.background_spawn(async move {
            let files = files.get_or_init(|| {
                let mut files = files::list_files(&root);
                files.sort();
                files
            });
            match query.strip_prefix('?') {
                Some(text) => files::grep(&root, files, text, || cancel.load(Ordering::Relaxed)).map(Found::Hits),
                None => Some(Found::Paths(files::filter(files, &query))),
            }
        });
        self._search = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                match found {
                    Some(Found::Paths(paths)) => {
                        let items = tree_items("", paths.iter().map(String::as_str).collect());
                        (this.matches, this.dim) = (paths, Rc::default());
                        this.set_items(items, cx);
                    }
                    Some(Found::Hits(hits)) => this.hits = Some(hits),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

fn list(dir: &Path) -> Option<Vec<Entry>> {
    let mut entries = files::list_dir(dir).ok()?;
    for entry in &mut entries {
        entry.folder |= dir.join(&entry.name).is_dir();
    }
    entries.sort_by_key(|entry| !entry.folder);
    Some(entries)
}

fn folder_items(folder: &Folder, dir: &str, dim: bool, quiet: &mut HashSet<SharedString>) -> Vec<TreeItem> {
    let entries = folder.loaded.get(dir).into_iter().flatten();
    entries
        .map(|entry| {
            let id = if dir.is_empty() { entry.name.clone() } else { format!("{dir}/{}", entry.name) };
            let dim = dim || entry.ignored;
            if dim {
                quiet.insert(id.clone().into());
            }
            let item = TreeItem::new(id.clone(), entry.name.clone());
            if !entry.folder {
                return item;
            }
            let children = match folder.loaded.get(&id) {
                None => vec![TreeItem::new(format!("{id}/"), "Loading…").disabled(true)],
                Some(entries) if entries.is_empty() => vec![TreeItem::new(format!("{id}/"), "Empty").disabled(true)],
                Some(_) => folder_items(folder, &id, dim, quiet),
            };
            item.expanded(folder.expanded.contains(&id)).children(children)
        })
        .collect()
}

impl Focusable for FilesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.filter.read(cx).value().starts_with('?') { self.results(cx) } else { self.file_tree(cx).into_any_element() };
        v_flex().size_full().track_focus(&self.focus).child(div().p_1().child(Input::new(&self.filter).id("files-filter").cursor_text())).child(div().flex_1().min_h_0().p_1().child(body))
    }
}

impl FilesView {
    fn file_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, muted, dim) = (cx.entity().downgrade(), cx.theme().muted_foreground, self.dim.clone());
        tree(&self.items, move |ix, entry, _, _, _| {
            let row = ListItem::new(ix).rounded(px(6.)).pl(px(8. + 12. * entry.depth() as f32)).pr_2().text_size(theme::text());
            if entry.is_disabled() {
                return row.child(entry.item().label.clone());
            }
            let (id, folder) = (entry.item().id.clone(), entry.is_folder());
            let quiet = dim.contains(&id).then(theme::quiet);
            let icon = Icon::new(if folder { LucideIcon::Folder } else { LucideIcon::File }).size(theme::icon_size()).text_color(quiet.unwrap_or(muted));
            let view = view.clone();
            row.cursor_pointer()
                .when(!folder, |row| {
                    row.on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.open(id.to_string(), None, window, cx)).ok();
                    })
                })
                .child(h_flex().w_full().gap_2().items_center().child(icon).child(div().flex_1().min_w_0().truncate().when_some(quiet, |label, color| label.text_color(color)).child(entry.item().label.clone())))
        })
    }

    fn results(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(hits) = &self.hits else { return div().into_any_element() };
        if hits.is_empty() {
            return v_flex().size_full().items_center().justify_center().text_size(theme::text()).text_color(muted).child("No matches").into_any_element();
        }
        let (view, mono) = (cx.entity().downgrade(), cx.theme().mono_font_family.clone());
        let mut rows = vec![];
        for (ix, hit) in hits.iter().enumerate() {
            if ix == 0 || hits[ix - 1].path != hit.path {
                rows.push(div().id(("files-header", ix)).test_support().role(Role::Heading).aria_label(hit.path.clone()).px_2().pt_2().text_size(theme::text()).truncate().child(hit.path.clone()).into_any_element());
            }
            let (view, path, line) = (view.clone(), hit.path.clone(), hit.line);
            rows.push(
                h_flex()
                    .id(SharedString::from(format!("files-hit-{ix}")))
                    .test_support()
                    .role(Role::Button)
                    .aria_label(format!("{path} line {}", line + 1))
                    .gap_2()
                    .px_2()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.open(path.clone(), Some(line), window, cx)).ok();
                    })
                    .child(div().text_size(theme::text()).text_color(muted).child((line + 1).to_string()))
                    .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(px(12.)).child(hit.text.clone()))
                    .into_any_element(),
            );
        }
        v_flex().id("files-hits").size_full().overflow_y_scroll().children(rows).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{AnyWindowHandle, Bounds, Entity, Point, Role, TestAppContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::client;

    use super::*;
    use crate::model::Model;
    use crate::model::tests::ws;

    fn root(files: &[(&str, &str)]) -> PathBuf {
        let root = crate::layout::scratch("files-view");
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    fn open(cx: &mut TestAppContext, roots: &[&Path]) -> (AnyWindowHandle, Entity<Model>, Entity<FilesView>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("files-view-state"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let workspaces = roots.iter().enumerate().map(|(ix, root)| ws(ix as u64 + 1, root.to_str().unwrap())).collect();
        let (link, _) = client::recorder();
        let model = cx.new(|_| Model { workspaces, current: Some(1), link: Some(link), connected: true, ..Default::default() });
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(800.), px(600.)) })), ..Default::default() };
        let (handle, view) = cx.update(|cx| gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| FilesView::new(model.clone(), window, cx))).unwrap());
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx)).unwrap();
        (handle.into(), model, view)
    }

    fn act<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut gpui_kit::Window, &mut App) -> R) -> R {
        let result = cx.update_window(handle, |_, window, cx| f(window, cx)).unwrap();
        cx.run_until_parked();
        result
    }

    fn rows(cx: &mut TestAppContext, view: &Entity<FilesView>) -> Vec<(usize, String)> {
        view.read_with(cx, |view, cx| {
            let tree = view.items.read(cx);
            (0..).map_while(|ix| tree.entry(ix)).map(|entry| (entry.depth(), entry.item().label.to_string())).collect()
        })
    }

    fn top(cx: &mut TestAppContext, view: &Entity<FilesView>) -> Vec<String> {
        rows(cx, view).into_iter().filter(|(depth, _)| *depth == 0).map(|(_, label)| label).collect()
    }

    fn click_row(cx: &mut TestAppContext, handle: AnyWindowHandle, label: &str) {
        act(cx, handle, |window, cx| {
            let at = window.find_by_label(label).bounds().center();
            window.drag(at, at, cx);
        });
    }

    fn type_filter(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<FilesView>, text: &str) {
        act(cx, handle, |window, cx| {
            view.update(cx, |view, cx| view.focus_filter(window, cx));
            window.input(text, cx);
        });
        act(cx, handle, |window, cx| window.render_frame(cx));
    }

    #[gpui_kit::test]
    fn the_root_lists_folders_first(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("b.txt", ""), ("a.txt", "")]);
        let (_, _, view) = open(cx, &[&root]);
        assert_eq!(rows(cx, &view), [(0, "src".into()), (0, "a.txt".into()), (0, "b.txt".into())], "src is collapsed");
    }

    #[gpui_kit::test]
    fn an_ignored_env_file_shows_and_opens(cx: &mut TestAppContext) {
        let root = root(&[(".gitignore", ".env\n"), (".env", "SECRET=1\n")]);
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
        let (handle, _, view) = open(cx, &[&root]);
        assert_eq!(top(cx, &view), [".env", ".gitignore"]);
        assert!(view.read_with(cx, |view, _| view.dim.contains(".env") && !view.dim.contains(".gitignore")), ".env is dimmed");
        type_filter(cx, handle, &view, "env");
        assert_eq!(rows(cx, &view), [], "filtering skips ignored files");
    }

    #[gpui_kit::test]
    fn a_folder_loads_when_it_opens(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        cx.update_window(handle, |_, window, cx| {
            let at = window.find_by_label("src").bounds().center();
            window.drag(at, at, cx);
        })
        .unwrap();
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "Loading…".into()), (0, "a.txt".into())]);
        cx.run_until_parked();
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into()), (0, "a.txt".into())]);
    }

    #[gpui_kit::test]
    fn new_and_removed_files_show_on_the_next_poll(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("b.txt", ""), ("a.txt", "")]);
        let (_, _, view) = open(cx, &[&root]);
        std::fs::write(root.join("c.txt"), "").unwrap();
        std::fs::remove_file(root.join("a.txt")).unwrap();
        cx.executor().advance_clock(FILES_POLL);
        cx.run_until_parked();
        assert_eq!(top(cx, &view), ["src", "b.txt", "c.txt"]);
    }

    #[gpui_kit::test]
    fn typing_filters_the_tree_and_esc_clears_it(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("b.txt", ""), ("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "main");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into())]);
        act(cx, handle, |window, cx| window.press("escape", cx));
        assert_eq!(view.read_with(cx, |view, cx| view.filter.read(cx).value().to_string()), "");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (0, "a.txt".into()), (0, "b.txt".into())]);
    }

    #[gpui_kit::test]
    fn a_question_mark_searches_inside_files(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "needle\n"), ("src/main.rs", "x\nneedle\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        let (headers, hits) = act(cx, handle, |window, _| {
            let headers: Vec<_> = window.find_all_by_role(Role::Heading).iter().map(|h| h.label().unwrap_or_default().to_string()).collect();
            let hits: Vec<_> = (0..).map_while(|ix| window.try_find(format!("files-hit-{ix}"))).map(|hit| hit.label().unwrap_or_default().to_string()).collect();
            (headers, hits)
        });
        assert_eq!(headers, ["a.txt", "src/main.rs"]);
        assert_eq!(hits, ["a.txt line 1", "src/main.rs line 2"]);
        act(cx, handle, |window, cx| window.press("escape", cx));
        type_filter(cx, handle, &view, "?n");
        assert!(act(cx, handle, |window, _| window.try_find("files-hit-0").is_none()), "one character searches nothing");
    }

    #[gpui_kit::test]
    fn each_workspace_keeps_its_own_expanded_folders(cx: &mut TestAppContext) {
        let (first, second) = (root(&[("src/main.rs", "")]), root(&[("src/lib.rs", "")]));
        let (handle, model, view) = open(cx, &[&first, &second]);
        click_row(cx, handle, "src");
        let switch = |cx: &mut TestAppContext, id| {
            cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.current = Some(id);
                    cx.notify();
                })
            });
            cx.run_until_parked();
        };
        switch(cx, 2);
        assert_eq!(rows(cx, &view), [(0, "src".into())]);
        switch(cx, 1);
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into())]);
    }
}
