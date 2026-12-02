use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::{fs, io};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Editor, EditorState, Escape, Input, InputEvent, InputState, Position};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString, ScrollHandle, ScrollStrategy, StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task, TestSupportExt as _, WeakEntity, Window, canvas, div, px};

use pulpo_server::changes::{self, Commit};

use crate::changes_view::{blame_bar, blame_text, tree_items};
use crate::files::{self, Entry, Search, Unopenable, MAX_HITS};
use crate::keys::{FindInFile, OpenSelected, SaveFile, SelectNext, SelectPrevious};
use crate::model::Model;
use crate::theme;

const FILES_POLL: Duration = Duration::from_secs(2);
const MENU: [&str; 4] = ["New file", "New folder", "Rename", "Delete"];

pub struct FilesView {
    model: Entity<Model>,
    focus: FocusHandle,
    filter: Entity<InputState>,
    back_to_filter: bool,
    items: Entity<TreeState>,
    folders: HashMap<u64, Folder>,
    shown: Option<u64>,
    note: Option<SharedString>,
    dim: Rc<HashSet<SharedString>>,
    // shortcut: files made outside the tree show in the filter only once it is emptied, relist on each poll if that bites.
    files: Arc<OnceLock<Vec<String>>>,
    matches: Vec<(String, Vec<u32>)>,
    hits: Option<Search>,
    hit: Option<usize>,
    hits_scroll: ScrollHandle,
    cancel: Arc<AtomicBool>,
    _search: Option<Task<()>>,
    _open: Option<Task<()>>,
    _save: Option<Task<()>>,
    paused: bool,
    _poll: Option<Task<()>>,
    trash: fn(&Path) -> io::Result<()>,
    _subscriptions: [Subscription; 4],
}

struct Folder {
    root: PathBuf,
    loaded: BTreeMap<String, Vec<Entry>>,
    expanded: BTreeSet<String>,
    open: Option<OpenFile>,
}

struct OpenFile {
    path: String,
    state: Entity<EditorState>,
    saved: String,
    stamp: Option<(SystemTime, u64)>,
    modified: bool,
    on_disk: Option<OnDisk>,
    reveal: Option<(usize, Range<usize>)>,
    line: usize,
    blame: Vec<Option<Commit>>,
    /// The file's stamp and HEAD when `blame` was read.
    blamed: Option<(Option<(SystemTime, u64)>, String)>,
    _change: Subscription,
    _cursor: Subscription,
}

struct Opening {
    id: u64,
    path: String,
    at: Option<(usize, Range<usize>)>,
    focus: bool,
    stamp: Option<(SystemTime, u64)>,
    text: String,
}

enum OnDisk {
    Changed,
    Deleted,
    Failed(SharedString),
}

enum Found {
    Paths(Vec<(String, Vec<u32>)>),
    Hits(Search),
}

impl FilesView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter, or ? to search").clean_on_escape());
        let items = cx.new(|cx| TreeState::new(cx));
        let _subscriptions = [
            cx.observe_in(&model, window, |this, _, window, cx| {
                this.watch(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&items, window, |this, _, event: &TreeEvent, window, cx| this.toggle(event, window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                this.paused = !window.is_window_active();
                this._poll = this.shown.map(|id| this.poll(id, window, cx));
            }),
            cx.subscribe_in(&filter, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { .. } => {
                    this.back_to_filter = true;
                    this.activate(window, cx);
                }
                _ => {}
            }),
        ];
        let mut this = Self { model, focus: cx.focus_handle(), filter, back_to_filter: false, items, folders: HashMap::new(), shown: None, note: None, dim: Rc::default(), files: Arc::default(), matches: vec![], hits: None, hit: None, hits_scroll: ScrollHandle::new(), cancel: Arc::default(), _search: None, _open: None, _save: None, paused: false, _poll: None, trash: files::trash, _subscriptions };
        this.watch(window, cx);
        this
    }

    pub fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.read(cx).value().starts_with('?') {
            return self.focus_filter(window, cx);
        }
        let tree = self.items.read(cx);
        let first = (0..).map_while(|ix| tree.entry(ix)).position(|entry| !entry.is_disabled());
        self.select(first, cx);
        self.items.update(cx, |tree, cx| tree.focus(window, cx));
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.back_to_filter || self.filter.read(cx).value().starts_with('?') {
            true => self.focus_filter(window, cx),
            false => self.items.update(cx, |tree, cx| tree.focus(window, cx)),
        }
    }

    pub fn modified_files(&self) -> usize {
        self.folders.values().filter(|folder| folder.open.as_ref().is_some_and(|open| open.modified)).count()
    }

    pub fn unsaved(&self, workspace: u64) -> Option<String> {
        let open = self.folders.get(&workspace)?.open.as_ref().filter(|open| open.modified)?;
        Some(split(&open.path).1.to_string())
    }

    fn open_file(&self) -> Option<&OpenFile> {
        self.shown.and_then(|id| self.folders.get(&id)).and_then(|folder| folder.open.as_ref())
    }

    fn open_file_mut(&mut self) -> Option<&mut OpenFile> {
        self.shown.and_then(|id| self.folders.get_mut(&id)).and_then(|folder| folder.open.as_mut())
    }

    fn open(&mut self, path: String, at: Option<(usize, Range<usize>)>, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, folder)) = self.shown.and_then(|id| Some((id, self.folders.get(&id)?))) else { return };
        if let Some(state) = folder.open.as_ref().filter(|open| open.path == path).map(|open| open.state.clone()) {
            self.note = None;
            if let Some(at) = &at {
                state.update(cx, |state, cx| reveal(state, at, window, cx));
            }
            if focus {
                state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
            return;
        }
        let full = folder.root.join(&path);
        let read = cx.background_spawn(async move { (stamp(&full), files::read(&full)) });
        self._open = Some(cx.spawn_in(window, async move |this, cx| {
            let (stamp, text) = read.await;
            this.update_in(cx, |this, window, cx| this.show(id, path, at, focus, stamp, text, window, cx)).ok();
        }));
    }

    fn show(&mut self, id: u64, path: String, at: Option<(usize, Range<usize>)>, focus: bool, stamp: Option<(SystemTime, u64)>, text: Result<String, Unopenable>, window: &mut Window, cx: &mut Context<Self>) {
        let text = match text {
            Ok(text) => text,
            Err(why) => {
                self.note = Some(match why {
                    Unopenable::Binary => "Binary file".into(),
                    Unopenable::TooLarge(len) => format!("Too large to open ({:.1} MB)", len as f64 / (1 << 20) as f64).into(),
                    Unopenable::Unreadable(error) => error.into(),
                });
                cx.notify();
                return;
            }
        };
        let opening = Opening { id, path, at, focus, stamp, text };
        match self.folders.get(&id).and_then(|folder| folder.open.as_ref()).filter(|open| open.modified) {
            Some(open) => self.ask(&open.path, opening, window, cx),
            None => self.install(&opening, window, cx),
        }
    }

    fn ask(&self, name: &str, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Save changes to {}?", Path::new(name).file_name().unwrap_or_default().to_string_lossy());
        let (view, opening) = (cx.entity().downgrade(), Rc::new(opening));
        window.open_dialog(cx, move |dialog, _, _| {
            let (save, discard) = ((view.clone(), opening.clone()), (view.clone(), opening.clone()));
            dialog
                .title(theme::dialog_title(title.clone()))
                .centered()
                .on_ok(move |_, window, cx| {
                    save.0.update(cx, |this, cx| this.write(Some(save.1.clone()), window, cx)).ok();
                    true
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("files-unsaved-cancel").cursor_pointer().label("Cancel")))
                        .child(Button::new("files-unsaved-discard").cursor_pointer().label("Don't save").on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            discard.0.update(cx, |this, cx| this.install(&discard.1, window, cx)).ok();
                        }))
                        .child(DialogAction::new().child(Button::new("files-unsaved-save").cursor_pointer().primary().label("Save"))),
                )
        });
    }

    fn install(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        let (id, text) = (opening.id, opening.text.clone());
        let Some(folder) = self.folders.get_mut(&id) else { return };
        let state = cx.new(|cx| EditorState::new(window, cx).language(language(&opening.path)).soft_wrap(true).default_value(text.clone()));
        state.update(cx, |state, cx| {
            match &opening.at {
                Some(at) => reveal(state, at, window, cx),
                None => state.set_cursor_position(Position::new(0, 0), window, cx),
            }
            if opening.focus {
                state.focus(window, cx);
            }
        });
        let _change = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
            if let (InputEvent::Change, Some(open)) = (event, this.folders.get_mut(&id).and_then(|folder| folder.open.as_mut())) {
                open.modified = state.read(cx).value() != open.saved.as_str();
                cx.notify();
            }
        });
        let _cursor = cx.observe(&state, move |this, state, cx| {
            let line = state.read(cx).cursor_position().line as usize;
            if let Some(open) = this.folders.get_mut(&id).and_then(|folder| folder.open.as_mut()).filter(|open| open.line != line) {
                open.line = line;
                cx.notify();
            }
        });
        folder.open = Some(OpenFile { path: opening.path.clone(), state, saved: text, stamp: opening.stamp, modified: false, on_disk: None, reveal: opening.at.clone(), line: 0, blame: vec![], blamed: None, _change, _cursor });
        self.note = None;
        self._poll = Some(self.poll(id, window, cx));
        cx.notify();
    }

    fn follow(&mut self, id: u64, path: String, now: Option<(SystemTime, u64)>, text: Option<Result<String, Unopenable>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folders.get_mut(&id) else { return };
        let Some(open) = folder.open.as_mut().filter(|open| open.path == path && open.stamp != now) else { return };
        open.stamp = now;
        match (now, text) {
            (None, _) if !open.modified => folder.open = None,
            (None, _) => open.on_disk = Some(OnDisk::Deleted),
            (Some(_), Some(Ok(text))) if !open.modified => {
                let line = open.state.read(cx).cursor_position().line as usize;
                open.state.update(cx, |state, cx| {
                    state.set_value(text.clone(), window, cx);
                    if let Some(at) = std::iter::once(0).chain(text.match_indices('\n').map(|(ix, _)| ix + 1)).nth(line) {
                        state.set_selected_range(at..at, cx);
                    }
                });
                (open.saved, open.on_disk) = (text, None);
            }
            _ => open.on_disk = Some(OnDisk::Changed),
        }
        cx.notify();
    }

    fn save(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        self.write(None, window, cx);
    }

    fn write(&mut self, then: Option<Rc<Opening>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, folder)) = self.shown.and_then(|id| Some((id, self.folders.get(&id)?))) else { return };
        let Some(open) = &folder.open else { return };
        let (path, full, text) = (open.path.clone(), folder.root.join(&open.path), open.state.read(cx).value().to_string());
        let previous = self._save.take();
        self._save = Some(cx.spawn_in(window, async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let written = text.clone();
            let result = cx.background_spawn(async move { fs::write(&full, written).map(|()| stamp(&full)) }).await;
            this.update_in(cx, |this, window, cx| this.saved(id, path, text, result, then, window, cx)).ok();
        }));
    }

    fn saved(&mut self, id: u64, path: String, text: String, result: io::Result<Option<(SystemTime, u64)>>, then: Option<Rc<Opening>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.folders.get_mut(&id).and_then(|folder| folder.open.as_mut()).filter(|open| open.path == path) else { return };
        cx.notify();
        match result {
            Ok(stamp) => {
                open.modified = open.state.read(cx).value() != text.as_str();
                (open.saved, open.stamp, open.on_disk) = (text, stamp, None);
                open.blame.clear();
                self._poll = Some(self.poll(id, window, cx));
                if let Some(then) = then {
                    self.install(&then, window, cx);
                }
            }
            Err(error) => open.on_disk = Some(OnDisk::Failed(error.to_string().into())),
        }
    }

    fn find(&mut self, _: &FindInFile, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.open_file().filter(|_| self.note.is_none()).map(|open| open.state.clone()) {
            state.update(cx, |state, cx| {
                state.focus(window, cx);
                state.open_search(false, cx);
            });
        }
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown else { return };
        if let Some(open) = self.open_file_mut() {
            (open.stamp, open.modified) = (None, false);
            self._poll = Some(self.poll(id, window, cx));
        }
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open_file_mut() {
            open.on_disk = None;
            cx.notify();
        }
    }

    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        self.folders.retain(|id, folder| m.workspaces.iter().any(|ws| ws.id == *id && ws.root == folder.root));
        let current = m.current().map(|ws| (ws.id, ws.root.clone()));
        let id = current.as_ref().map(|(id, _)| *id);
        if id == self.shown && id.is_none_or(|id| self.folders.contains_key(&id)) {
            return;
        }
        self.shown = id;
        (self.files, self.note, self._open) = (Arc::default(), None, None);
        self._poll = current.map(|(id, root)| {
            self.folders.entry(id).or_insert_with(|| Folder { root, loaded: BTreeMap::new(), expanded: BTreeSet::new(), open: None });
            self.poll(id, window, cx)
        });
        self.search(cx);
    }

    fn poll(&self, id: u64, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        if self.paused {
            return Task::ready(());
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(Some((root, dirs, open))) = this.update(cx, |this, _| {
                    this.folders.get(&id).map(|f| (f.root.clone(), f.expanded.iter().cloned().chain([String::new()]).collect::<BTreeSet<_>>(), f.open.as_ref().map(|open| (open.path.clone(), open.stamp, open.modified, open.blamed.clone()))))
                }) else {
                    break;
                };
                let (listed, disk) = cx
                    .background_spawn(async move {
                        let listed = dirs.into_iter().map(|dir| (files::list_dir(&root.join(&dir)).ok(), dir)).collect::<Vec<_>>();
                        let disk = open.map(|(path, known, modified, blamed)| {
                            let full = root.join(&path);
                            let now = stamp(&full);
                            let text = (now.is_some() && now != known && !modified).then(|| files::read(&full));
                            let key = (now, changes::head_sha(&root));
                            let blame = (blamed.as_ref() != Some(&key)).then(|| (key, changes::blame(&root, None, &path)));
                            (path, now, text, blame)
                        });
                        (listed, disk)
                    })
                    .await;
                let applied = this.update_in(cx, |this, window, cx| {
                    this.apply(id, listed, cx);
                    if let Some((path, now, text, blame)) = disk {
                        let open = this.folders.get_mut(&id).and_then(|folder| folder.open.as_mut()).filter(|open| open.path == path);
                        if let (Some((key, lines)), Some(open)) = (blame, open) {
                            (open.blamed, open.blame) = (Some(key), lines);
                            cx.notify();
                        }
                        this.follow(id, path, now, text, window, cx);
                    }
                });
                if applied.is_err() {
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

    fn toggle(&mut self, event: &TreeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown.filter(|_| self.filter.read(cx).value().is_empty()) else { return };
        let Some(folder) = self.folders.get_mut(&id) else { return };
        match event {
            TreeEvent::Expanded(dir) => {
                folder.expanded.insert(dir.to_string());
                self._poll = Some(self.poll(id, window, cx));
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

    fn select(&self, ix: Option<usize>, cx: &mut Context<Self>) {
        self.items.update(cx, |tree, cx| {
            tree.set_selected_index(ix, cx);
            if let Some(ix) = ix {
                tree.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
        });
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.filter.read(cx).value().starts_with('?') {
            let Some(search) = &self.hits else { return };
            let next = self.hit.map_or((by > 0).then_some(0), |at| at.checked_add_signed(by)).filter(|&at| at < search.hits.len());
            if let Some(next) = next {
                self.hits_scroll.scroll_to_item(child_ix(search, next));
                self.hit = Some(next);
                cx.notify();
            }
            return;
        }
        let tree = self.items.read(cx);
        let mut ix = tree.selected_index();
        loop {
            ix = match ix {
                Some(at) => at.checked_add_signed(by),
                None => (by > 0).then_some(0),
            };
            match ix.and_then(|at| tree.entry(at)) {
                None => return,
                Some(entry) if entry.is_disabled() => {}
                Some(_) => return self.select(ix, cx),
            }
        }
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filtered = !self.filter.read(cx).value().is_empty();
        if self.filter.read(cx).value().starts_with('?') {
            let hit = self.hit.and_then(|ix| self.hits.as_ref()?.hits.get(ix)).map(|hit| (hit.path.clone(), (hit.line, hit.column.clone())));
            if let Some((path, at)) = hit {
                self.open(path, Some(at), true, window, cx);
            }
            return;
        }
        if filtered && self.matches.is_empty() {
            return;
        }
        let tree = self.items.read(cx);
        let Some(entry) = tree.selected_index().and_then(|ix| tree.entry(ix)) else { return };
        let (id, expanded) = (entry.item().id.clone(), entry.is_expanded());
        if !entry.is_folder() {
            return self.open(id.to_string(), None, true, window, cx);
        }
        if !filtered {
            let event = if expanded { TreeEvent::Collapsed(id) } else { TreeEvent::Expanded(id) };
            self.toggle(&event, window, cx);
            return self.show_tree(cx);
        }
        // TreeItem clones share their expanded state.
        entry.item().clone().expanded(!expanded);
        let top = (0..).map_while(|ix| tree.entry(ix)).filter(|entry| entry.depth() == 0).map(|entry| entry.item().clone()).collect();
        self.set_items(top, cx);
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
        (self._search, self.matches, self.hit) = (None, vec![], None);
        let query = self.filter.read(cx).value().to_string();
        if query.is_empty() {
            (self.files, self.hits) = (Arc::default(), None);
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
                    Some(Found::Paths(found)) => {
                        let items = tree_items("", found.iter().map(|(path, _)| path.as_str()).collect());
                        (this.matches, this.dim) = (found, Rc::default());
                        this.set_items(items, cx);
                        let best = this.matches.first().and_then(|(path, _)| this.items.read(cx).index_of(&path.clone().into()));
                        this.select(best, cx);
                    }
                    Some(Found::Hits(search)) => {
                        this.hits_scroll.scroll_to_item(child_ix(&search, 0));
                        (this.hits, this.hit) = (Some(search), Some(0));
                    }
                    None => {}
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn on_menu(&mut self, item: &'static str, shown: Option<u64>, entry: Option<(String, bool)>, window: &mut Window, cx: &mut Context<Self>) {
        if shown != self.shown {
            return;
        }
        let (on_item, (path, folder)) = (entry.is_some(), entry.unwrap_or_default());
        let dir = split(&path).0.to_string();
        match (item, on_item) {
            ("Rename", true) => self.ask_name(item, dir, Some(path), window, cx),
            ("Delete", true) => self.delete(path, dir, window, cx),
            ("New file" | "New folder", _) => self.ask_name(item, if folder { path } else { dir }, None, window, cx),
            _ => {}
        }
    }

    fn ask_name(&self, title: &'static str, dir: String, from: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.shown else { return };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(from.as_deref().map_or("", |from| split(from).1)));
        let (view, focus, error) = (cx.entity().downgrade(), input.clone(), Rc::new(RefCell::new(None::<SharedString>)));
        let (folder, ok) = (title == "New folder", if from.is_some() { "Rename" } else { "Create" });
        window.open_dialog(cx, move |dialog, _, cx| {
            let (view, field, shown, dir, from) = (view.clone(), input.clone(), error.clone(), dir.clone(), from.clone());
            dialog
                .title(theme::dialog_title(title))
                .centered()
                .w(px(420.))
                .child(Input::new(&input).id("files-name").cursor_text())
                .children(error.borrow().clone().map(|text| div().id("files-name-error").test_support().aria_label(text.clone()).text_size(theme::text()).text_color(cx.theme().danger).child(text)))
                .on_ok(move |_, window, cx| {
                    let name = field.read(cx).value().to_string();
                    match files::check_name(&name) {
                        Ok(()) => {
                            let to = if dir.is_empty() { name } else { format!("{dir}/{name}") };
                            view.update(cx, |this, cx| this.name(id, to, from.clone(), folder, shown.clone(), window, cx)).ok();
                        }
                        Err(why) => {
                            *shown.borrow_mut() = Some(why.into());
                            window.refresh();
                        }
                    }
                    false
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("files-name-cancel").cursor_pointer().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("files-name-ok").cursor_pointer().primary().label(ok))),
                )
        });
        window.defer(cx, move |window, cx| window.focus(&focus.focus_handle(cx), cx));
    }

    fn name(&mut self, id: u64, to: String, from: Option<String>, folder: bool, error: Rc<RefCell<Option<SharedString>>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.folders.get(&id).map(|f| f.root.clone()) else { return };
        let dir = split(&to).0.to_string();
        let (full, parent, source) = (root.join(&to), root.join(&dir), from.as_ref().map(|from| root.join(from)));
        let done = cx.background_spawn(async move {
            match source {
                Some(source) => files::rename(&source, &full),
                None => files::create(&full, folder),
            }
            .map(|()| files::list_dir(&parent).ok())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = done.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(entries) => {
                    window.close_dialog(cx);
                    if let (Some(from), Some(f)) = (&from, this.folders.get_mut(&id)) {
                        let moved = |path: &str| within(path, from).map(|rest| format!("{to}{rest}"));
                        f.loaded = std::mem::take(&mut f.loaded).into_iter().map(|(dir, entries)| (moved(&dir).unwrap_or(dir), entries)).collect();
                        f.expanded = std::mem::take(&mut f.expanded).into_iter().map(|dir| moved(&dir).unwrap_or(dir)).collect();
                        if let Some(open) = f.open.as_mut()
                            && let Some(path) = moved(&open.path)
                        {
                            open.path = path;
                        }
                    }
                    this.relist(id, dir, entries, cx);
                    if from.is_none() && !folder && this.shown == Some(id) {
                        this.open(to, None, false, window, cx);
                    }
                }
                Err(e) => {
                    *error.borrow_mut() = Some(if e.kind() == io::ErrorKind::AlreadyExists { "A file or folder with that name already exists".into() } else { e.to_string().into() });
                    window.refresh();
                }
            })
            .ok();
        })
        .detach();
    }

    fn delete(&mut self, path: String, dir: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, root)) = self.shown.and_then(|id| Some((id, self.folders.get(&id)?.root.clone()))) else { return };
        let (trash, full, parent) = (self.trash, root.join(&path), root.join(&dir));
        let done = cx.background_spawn(async move { trash(&full).map(|()| files::list_dir(&parent).ok()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = done.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(entries) => {
                    let Some(f) = this.folders.get_mut(&id) else { return };
                    f.loaded.retain(|dir, _| within(dir, &path).is_none());
                    f.expanded.retain(|dir| within(dir, &path).is_none());
                    if let Some(open) = f.open.as_ref().map(|open| open.path.clone()).filter(|open| within(open, &path).is_some()) {
                        this.follow(id, open, None, None, window, cx);
                    }
                    this.relist(id, dir, entries, cx);
                }
                Err(error) => {
                    let text = SharedString::from(error.to_string());
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title(theme::dialog_title("Couldn't move to the Trash"))
                            .centered()
                            .child(div().text_size(theme::text()).child(text.clone()))
                            .footer(DialogFooter::new().child(DialogAction::new().child(Button::new("files-trash-ok").cursor_pointer().primary().label("OK"))))
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    fn relist(&mut self, id: u64, dir: String, entries: Option<Vec<Entry>>, cx: &mut Context<Self>) {
        if let (Some(f), Some(entries)) = (self.folders.get_mut(&id), entries) {
            f.expanded.insert(dir.clone());
            f.loaded.insert(dir, entries);
        }
        if self.shown == Some(id) {
            self.files = Arc::default();
            self.search(cx);
        }
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn within<'a>(path: &'a str, item: &str) -> Option<&'a str> {
    path.strip_prefix(item).filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn menu(view: &WeakEntity<FilesView>, shown: Option<u64>, entry: Option<(String, bool)>, menu: PopupMenu) -> PopupMenu {
    let items = if entry.is_some() { &MENU[..] } else { &MENU[..2] };
    items.iter().fold(menu, |menu, &item| {
        let (view, entry) = (view.clone(), entry.clone());
        menu.item(PopupMenuItem::new(item).on_click(move |_, window, cx| {
            view.update(cx, |this, cx| this.on_menu(item, shown, entry.clone(), window, cx)).ok();
        }))
    })
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn language(path: &str) -> SharedString {
    let path = Path::new(path);
    path.extension().or(path.file_name()).map_or(String::new(), |name| name.to_string_lossy().to_lowercase()).into()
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

fn reveal(state: &mut EditorState, (line, column): &(usize, Range<usize>), window: &mut Window, cx: &mut Context<EditorState>) {
    state.set_cursor_position(Position::new(*line as u32, 0), window, cx);
    let start: usize = state.value().split('\n').take(*line).map(|text| text.len() + 1).sum();
    state.set_selected_range(start + column.start..start + column.end, cx);
    if let (Some(rows), Some(height)) = (state.visible_row_range(), state.line_height()) {
        let top = line.saturating_sub(rows.len() / 2);
        state.set_scroll_y_f64(-(top as f64) * f64::from(f32::from(height)), cx);
    }
}

fn child_ix(search: &Search, ix: usize) -> usize {
    let hits = &search.hits;
    let mut child = 1;
    for at in 0..=ix {
        if at == 0 || hits[at - 1].path != hits[at].path {
            child += 1 + usize::from(at > 0 && search.more.contains(&hits[at - 1].path));
        }
        child += usize::from(at < ix);
    }
    child
}

fn row_label(path: &str, label: &SharedString, marks: Option<&Vec<u32>>) -> AnyElement {
    let Some(marks) = marks else { return label.clone().into_any_element() };
    let offset = path.chars().count() - label.chars().count();
    let starts: Vec<usize> = label.char_indices().map(|(at, _)| at).collect();
    let ranges: Vec<_> = marks.iter().filter_map(|&ix| (ix as usize).checked_sub(offset)).filter_map(|ix| Some(starts[ix]..*starts.get(ix + 1).unwrap_or(&label.len()))).collect();
    let style = gpui_kit::HighlightStyle { background_color: Some(theme::match_bg()), ..Default::default() };
    let letters: String = ranges.iter().map(|range| &label[range.clone()]).collect();
    div().id(format!("files-marked-{path}")).test_support().aria_label(letters).child(StyledText::new(label.clone()).with_highlights(ranges.into_iter().map(|range| (range, style)))).into_any_element()
}

impl Focusable for FilesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.filter.read(cx).value().starts_with('?') { self.results(cx) } else { self.file_tree(cx).into_any_element() };
        let muted = cx.theme().muted_foreground;
        let suffix = if self.filter.read(cx).value().is_empty() {
            div().id("files-filter-shortcut").test_support().aria_label("\u{2318}P").text_color(muted).child("\u{2318}P").into_any_element()
        } else {
            let filter = self.filter.clone();
            theme::icon_button("files-filter-clear", Icon::new(IconName::Close).text_color(muted))
                .on_click(move |_, window, cx| {
                    filter.update(cx, |input, cx| {
                        input.clean(window, cx);
                        input.focus(window, cx);
                    })
                })
                .into_any_element()
        };
        let field = Input::new(&self.filter).id("files-filter").cursor_text().suffix(suffix);
        let column = v_flex().size_full().child(div().p_1().key_context("FilesFilter").on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx))).on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx))).child(field)).child(div().flex_1().min_h_0().p_1().child(body));
        h_flex()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Files")
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::find))
            .child(h_resizable("files-tree").child(resizable_panel().size(px(220.)).fixed().child(column)).child(resizable_panel().child(self.file(cx))))
    }
}

impl FilesView {
    fn file_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, muted, accent, dim) = (cx.entity().downgrade(), cx.theme().muted_foreground, cx.theme().primary, self.dim.clone());
        let modified = self.open_file().filter(|open| open.modified).map(|open| SharedString::from(open.path.clone()));
        let (rows, root, shown) = (view.clone(), view.clone(), self.shown);
        let marks: HashMap<String, Vec<u32>> = self.matches.iter().cloned().collect();
        let tree = tree(&self.items, move |ix, entry, _, _, _| {
            let row = ListItem::new(ix).rounded(px(6.)).pl(px(8. + 12. * entry.depth() as f32)).pr_2().text_size(theme::text());
            if entry.is_disabled() {
                return row.child(entry.item().label.clone());
            }
            let (id, folder) = (entry.item().id.clone(), entry.is_folder());
            let quiet = dim.contains(&id).then(theme::quiet);
            let marked = modified.as_ref() == Some(&id);
            let icon = Icon::new(if folder { LucideIcon::Folder } else { LucideIcon::File }).size(theme::icon_size()).text_color(quiet.unwrap_or(muted));
            let view = view.clone();
            row.cursor_pointer()
                .when(!folder, |row| {
                    row.on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.open(id.to_string(), None, false, window, cx)).ok();
                    })
                })
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(icon)
                        .child(div().min_w_0().truncate().when_some(quiet, |label, color| label.text_color(color)).child(row_label(&entry.item().id, &entry.item().label, marks.get(entry.item().id.as_str()))))
                        .when(marked, |row| row.child(div().id("files-modified").test_support().size(px(6.)).flex_shrink_0().rounded_full().bg(accent))),
                )
        })
        .context_menu(move |_, entry, popup, _, _| menu(&rows, shown, Some((entry.item().id.to_string(), entry.is_folder())), popup));
        div().size_full().key_context("FilesTree").on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
            this.back_to_filter = false;
            this.activate(window, cx);
        })).child(tree).context_menu(move |popup, _, _| menu(&root, shown, None, popup))
    }

    fn results(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(search) = &self.hits else { return div().into_any_element() };
        if search.hits.is_empty() {
            return v_flex().size_full().items_center().justify_center().text_size(theme::text()).text_color(muted).child("No matches").into_any_element();
        }
        let (view, mono, accent) = (cx.entity().downgrade(), cx.theme().mono_font_family.clone(), cx.theme().primary);
        let style = gpui_kit::HighlightStyle { background_color: Some(theme::match_bg()), ..Default::default() };
        let count: SharedString = match search.total {
            1 => "1 match".into(),
            MAX_HITS => format!("{MAX_HITS}+ matches").into(),
            total => format!("{total} matches").into(),
        };
        let mut rows = vec![div().id("files-count").test_support().aria_label(count.clone()).px_2().pt_1().text_size(theme::text()).text_color(muted).child(count).into_any_element()];
        let more = |path: &str| div().id(SharedString::from(format!("files-more-{path}"))).test_support().aria_label("More matches in this file.").px_2().text_size(theme::text()).text_color(muted).child("More matches in this file.").into_any_element();
        for (ix, hit) in search.hits.iter().enumerate() {
            if ix == 0 || search.hits[ix - 1].path != hit.path {
                if ix > 0 && search.more.contains(&search.hits[ix - 1].path) {
                    rows.push(more(&search.hits[ix - 1].path));
                }
                let (folder, name) = hit.path.rsplit_once('/').map_or(("", hit.path.as_str()), |(folder, name)| (folder, name));
                rows.push(
                    h_flex()
                        .id(("files-header", ix))
                        .test_support()
                        .role(Role::Heading)
                        .aria_label(hit.path.clone())
                        .gap_2()
                        .px_2()
                        .pt_2()
                        .items_center()
                        .text_size(theme::text())
                        .child(Icon::new(LucideIcon::File).size(theme::icon_size()).text_color(muted))
                        .child(div().flex_shrink_0().child(name.to_string()))
                        .child(div().min_w_0().truncate().text_color(muted).child(folder.to_string()))
                        .into_any_element(),
                );
            }
            let (view, selected, target) = (view.clone(), self.hit == Some(ix), (hit.path.clone(), (hit.line, hit.column.clone())));
            rows.push(
                h_flex()
                    .id(SharedString::from(format!("files-hit-{ix}")))
                    .test_support()
                    .role(Role::Button)
                    .aria_selected(selected)
                    .aria_label(format!("{} line {}", hit.path, hit.line + 1))
                    .gap_2()
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if selected { accent } else { gpui_kit::transparent_black() })
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        let (path, at) = target.clone();
                        view.update(cx, |this, cx| {
                            this.hit = Some(ix);
                            this.open(path, Some(at), false, window, cx);
                        })
                        .ok();
                    })
                    .child(div().text_size(theme::text()).text_color(muted).child((hit.line + 1).to_string()))
                    .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(theme::text()).child(StyledText::new(hit.text.clone()).with_highlights([(hit.at.clone(), style)])))
                    .into_any_element(),
            );
        }
        if search.hits.last().is_some_and(|hit| search.more.contains(&hit.path)) {
            rows.push(more(&search.hits[search.hits.len() - 1].path));
        }
        v_flex().id("files-hits").track_scroll(&self.hits_scroll).size_full().overflow_y_scroll().children(rows).into_any_element()
    }

    fn file(&self, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: SharedString| v_flex().id("files-note").test_support().aria_label(text.clone()).size_full().items_center().justify_center().text_size(theme::text()).text_color(cx.theme().muted_foreground).child(text).into_any_element();
        if let Some(text) = self.note.clone() {
            return note(text);
        }
        let Some(open) = self.open_file() else {
            return theme::empty_state("files-empty", Icon::new(LucideIcon::Folder), "Open files appear here", "Pick a file in the tree, or press \u{2318}P to find one.", cx).into_any_element();
        };
        let bar = open.on_disk.as_ref().map(|on_disk| {
            let text = match on_disk {
                OnDisk::Changed => "Changed on disk".into(),
                OnDisk::Deleted => "Deleted on disk".into(),
                OnDisk::Failed(error) => error.clone(),
            };
            h_flex()
                .id("files-on-disk")
                .test_support()
                .aria_label(text.clone())
                .gap_2()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .text_size(theme::text())
                .child(div().flex_1().min_w_0().truncate().child(text))
                .when(matches!(on_disk, OnDisk::Changed), |bar| bar.child(Button::new("files-reload").cursor_pointer().label("Reload").on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))))
                .child(Button::new("files-keep").cursor_pointer().label("Keep").on_click(cx.listener(|this, _, _, cx| this.keep(cx))))
        });
        let editor = Editor::new(&open.state).bordered(false).h_full().cursor_text();
        let blame = open.blame.get(open.line).filter(|_| !open.modified).map(|commit| blame_bar(blame_text(commit.as_ref()), cx));
        let view = cx.entity().downgrade();
        // A new editor has no layout to scroll by until it has drawn once.
        let reveal = canvas(
            move |_, window, cx| {
                view.update(cx, |this, cx| {
                    if let Some((at, state)) = this.open_file_mut().and_then(|open| Some((open.reveal.take()?, open.state.clone()))) {
                        window.defer(cx, move |window, cx| state.update(cx, |state, cx| reveal(state, &at, window, cx)));
                    }
                })
                .ok();
            },
            |_, _, _, _| {},
        );
        v_flex().size_full().children(bar).child(div().id("files-editor").test_support().on_action(cx.listener(|this, _: &Escape, window, cx| this.back(window, cx))).flex_1().min_h_0().child(editor).child(reveal.absolute().size_0())).children(blame).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{AnyWindowHandle, Bounds, Entity, Point, Role, TestAppContext, VisualTestContext, WindowBounds, WindowOptions, px, size};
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
            crate::keys::bind(cx);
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

    fn press(cx: &mut TestAppContext, handle: AnyWindowHandle, key: &str) {
        act(cx, handle, |window, cx| window.press(key, cx));
        act(cx, handle, |window, cx| window.render_frame(cx));
    }

    fn selected(cx: &mut TestAppContext, view: &Entity<FilesView>) -> Option<String> {
        view.read_with(cx, |view, cx| view.items.read(cx).selected_item().map(|item| item.id.to_string()))
    }

    fn focused_filter(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<FilesView>) -> bool {
        act(cx, handle, |window, cx| view.read(cx).filter.read(cx).focus_handle(cx).is_focused(window))
    }

    fn focused_tree(cx: &mut TestAppContext, handle: AnyWindowHandle) -> bool {
        act(cx, handle, |window, cx| {
            window.render_frame(cx);
            window.context_stack().iter().any(|context| context.contains("FilesTree"))
        })
    }

    #[gpui_kit::test]
    fn esc_goes_back_where_the_file_was_opened_from(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "b.txt");
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.focus_tree(window, cx)));
        press(cx, handle, "enter");
        assert!(focused_editor(cx, handle, &view));
        press(cx, handle, "escape");
        assert!(focused_tree(cx, handle), "opened from the filtered tree");
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.focus_filter(window, cx)));
        press(cx, handle, "enter");
        press(cx, handle, "escape");
        assert!(focused_filter(cx, handle, &view), "opened from the field");
    }

    #[gpui_kit::test]
    fn the_tree_takes_the_keys_and_enter_opens_a_file_for_editing(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", "fn main() {}\n"), ("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.focus_tree(window, cx)));
        assert!(focused_tree(cx, handle));
        assert_eq!(selected(cx, &view).as_deref(), Some("src"));
        press(cx, handle, "enter");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into()), (0, "a.txt".into())], "Enter opens the folder");
        press(cx, handle, "down");
        press(cx, handle, "down");
        press(cx, handle, "enter");
        assert_eq!(open_path(cx, &view).as_deref(), Some("a.txt"));
        assert!(focused_editor(cx, handle, &view));
        type_text(cx, handle, "x");
        assert!(modified(cx, &view), "the file is open for editing");
        press(cx, handle, "escape");
        assert!(focused_tree(cx, handle));
        assert_eq!(selected(cx, &view).as_deref(), Some("a.txt"));
    }

    #[gpui_kit::test]
    fn a_search_hit_far_down_a_file_opens_mid_view(cx: &mut TestAppContext) {
        let text: String = (0..400).map(|n| if n == 300 { "the needle\n".to_string() } else { format!("line {n}\n") }).collect();
        let root = root(&[("long.txt", &text)]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        press(cx, handle, "enter");
        for _ in 0..3 {
            act(cx, handle, |window, cx| window.render_frame(cx));
        }
        let rows = view.read_with(cx, |view, cx| view.open_file().unwrap().state.read(cx).visible_row_range());
        assert!(rows.as_ref().is_some_and(|rows| rows.start + 5 < 300 && 300 + 5 < rows.end), "the line shows mid-view: {rows:?}");
    }

    fn focused_editor(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<FilesView>) -> bool {
        act(cx, handle, |window, cx| view.read(cx).open_file().is_some_and(|open| open.state.focus_handle(cx).is_focused(window)))
    }

    #[gpui_kit::test]
    fn the_clear_button_shows_while_the_field_has_text(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        assert!(label(cx, handle, "files-filter-clear").is_none());
        type_filter(cx, handle, &view, "a");
        act(cx, handle, |window, cx| window.click("files-filter-clear", cx));
        assert_eq!(view.read_with(cx, |view, cx| view.filter.read(cx).value().to_string()), "");
        assert_eq!(label(cx, handle, "files-filter-shortcut").as_deref(), Some("\u{2318}P"));
        assert_eq!(top(cx, &view), ["a.txt"]);
        assert!(view.read_with(cx, |view, _| view.matches.is_empty()));
        assert!(act(cx, handle, |window, cx| view.read(cx).filter.read(cx).focus_handle(cx).is_focused(window)));
    }

    #[gpui_kit::test]
    fn filter_rows_mark_the_matched_letters(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("Makefile", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "ma");
        assert_eq!(label(cx, handle, "files-marked-Makefile").as_deref(), Some("Ma"));
        assert_eq!(label(cx, handle, "files-marked-src/main.rs").as_deref(), Some("ma"));
    }

    #[gpui_kit::test]
    fn the_root_lists_folders_first(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("b.txt", ""), ("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        assert_eq!(rows(cx, &view), [(0, "src".into()), (0, "a.txt".into()), (0, "b.txt".into())], "src is collapsed");
        assert_eq!(label(cx, handle, "files-empty").as_deref(), Some("Open files appear here"));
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
    fn a_collapsed_folder_is_listed_again_only_when_it_opens(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "src");
        click_row(cx, handle, "src");
        let loaded = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.folders[&1].loaded.get("src").map(Vec::len));
        assert_eq!(loaded(cx), Some(1));
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        cx.executor().advance_clock(FILES_POLL);
        cx.run_until_parked();
        assert_eq!(loaded(cx), Some(1));
        click_row(cx, handle, "src");
        cx.run_until_parked();
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "lib.rs".into()), (1, "main.rs".into()), (0, "a.txt".into())]);
    }

    #[gpui_kit::test]
    fn lists_files_only_while_the_window_is_active(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        VisualTestContext::from_window(handle, cx).deactivate_window();
        std::fs::write(root.join("b.txt"), "").unwrap();
        for _ in 0..3 {
            cx.executor().advance_clock(FILES_POLL);
            cx.run_until_parked();
        }
        assert_eq!(top(cx, &view), ["a.txt"]);
        cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(top(cx, &view), ["a.txt", "b.txt"]);
    }

    #[gpui_kit::test]
    fn typing_filters_the_tree_and_esc_clears_it(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("b.txt", ""), ("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        let shortcut = |cx: &mut TestAppContext| act(cx, handle, |window, cx| {
            window.render_frame(cx);
            window.try_find("files-filter-shortcut").and_then(|s| s.label().map(String::from))
        });
        assert_eq!(shortcut(cx).as_deref(), Some("\u{2318}P"));
        type_filter(cx, handle, &view, "main");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into())]);
        assert_eq!(shortcut(cx), None, "typed text takes the shortcut's place");
        act(cx, handle, |window, cx| window.press("escape", cx));
        assert_eq!(view.read_with(cx, |view, cx| view.filter.read(cx).value().to_string()), "");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (0, "a.txt".into()), (0, "b.txt".into())]);
        assert_eq!(shortcut(cx).as_deref(), Some("\u{2318}P"));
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
    fn search_results_count_group_and_cap_hits(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", &"needle\n".repeat(7)), ("bin/run", "x needle\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        assert_eq!(label(cx, handle, "files-count").as_deref(), Some("8 matches"));
        assert!(label(cx, handle, "files-more-a.txt").is_some());
        assert_eq!(label(cx, handle, "files-hit-5").as_deref(), Some("bin/run line 1"));
    }

    #[gpui_kit::test]
    fn enter_on_a_hit_opens_it_with_the_match_selected(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "x\n  find the needle\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        press(cx, handle, "enter");
        let (line, picked) = view.read_with(cx, |view, cx| {
            let state = view.open_file().unwrap().state.read(cx);
            (state.cursor_position().line, state.selected_text().to_string())
        });
        assert_eq!((line, picked.as_str()), (1, "needle"));
        assert!(focused_editor(cx, handle, &view));
    }

    #[gpui_kit::test]
    fn down_and_up_move_between_hits(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "needle\nneedle\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        press(cx, handle, "down");
        assert_eq!(view.read_with(cx, |view, _| view.hit), Some(1));
        press(cx, handle, "down");
        assert_eq!(view.read_with(cx, |view, _| view.hit), Some(1), "stops at the last hit");
        press(cx, handle, "up");
        press(cx, handle, "enter");
        assert_eq!(view.read_with(cx, |view, cx| view.open_file().unwrap().state.read(cx).cursor_position().line), 0);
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

    fn editor(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<FilesView>) -> Option<String> {
        act(cx, handle, |window, cx| window.render_frame(cx));
        let shown = act(cx, handle, |window, _| window.try_find("files-editor").is_some());
        shown.then(|| view.read_with(cx, |view, cx| view.open_file().unwrap().state.read(cx).value().to_string()))
    }

    fn label(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &'static str) -> Option<String> {
        act(cx, handle, |window, cx| window.render_frame(cx));
        act(cx, handle, |window, _| window.try_find(id).map(|el| el.label().unwrap_or_default().to_string()))
    }

    fn type_text(cx: &mut TestAppContext, handle: AnyWindowHandle, text: &str) {
        act(cx, handle, |window, cx| window.input(text, cx));
    }

    fn save(cx: &mut TestAppContext, handle: AnyWindowHandle) {
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::SaveFile), cx));
    }

    fn poll(cx: &mut TestAppContext) {
        cx.executor().advance_clock(FILES_POLL);
        cx.run_until_parked();
    }

    fn modified(cx: &mut TestAppContext, view: &Entity<FilesView>) -> bool {
        view.read_with(cx, |view, _| view.open_file().unwrap().modified)
    }

    #[gpui_kit::test]
    fn a_click_opens_a_file_and_cmd_s_saves_it(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "a.txt");
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("one\n"));
        type_text(cx, handle, "x");
        assert!(label(cx, handle, "files-modified").is_some(), "the row shows the modified dot");
        save(cx, handle);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "xone\n");
        assert!(label(cx, handle, "files-modified").is_none());
    }

    #[gpui_kit::test]
    fn the_cursor_line_names_its_last_commit(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n")]);
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(&root).status().unwrap().success());
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-qm", "first"]);
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "a.txt");
        assert_eq!(label(cx, handle, "blame").as_deref(), Some("t, now \u{b7} first"), "at once");
        let state = view.read_with(cx, |view, _| view.open_file().unwrap().state.clone());
        act(cx, handle, |window, cx| state.update(cx, |state, cx| state.set_cursor_position(Position::new(1, 0), window, cx)));
        assert_eq!(label(cx, handle, "blame").as_deref(), Some("Not committed yet"));
        std::fs::write(root.join("a.txt"), "zero\none\ntwo\n").unwrap();
        cx.executor().advance_clock(FILES_POLL);
        assert_eq!(label(cx, handle, "blame").as_deref(), Some("t, now \u{b7} first"), "the reloaded file is blamed again");
        type_text(cx, handle, "x");
        assert_eq!(label(cx, handle, "blame"), None, "an edited file's lines may not match");
    }

    #[gpui_kit::test]
    fn an_ignored_env_file_opens_and_saves(cx: &mut TestAppContext) {
        let root = root(&[(".gitignore", ".env\n"), (".env", "SECRET=1\n")]);
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, ".env");
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("SECRET=1\n"));
        type_text(cx, handle, "# ");
        save(cx, handle);
        assert_eq!(std::fs::read_to_string(root.join(".env")).unwrap(), "# SECRET=1\n");
    }

    #[gpui_kit::test]
    fn a_search_hit_opens_its_line(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "needle\n"), ("src/main.rs", "x\nneedle\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        act(cx, handle, |window, cx| window.click("files-hit-1", cx));
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("x\nneedle\n"));
        let (path, line) = view.read_with(cx, |view, cx| {
            let open = view.open_file().unwrap();
            (open.path.clone(), open.state.read(cx).cursor_position().line)
        });
        assert_eq!((path.as_str(), line), ("src/main.rs", 1));
    }

    #[gpui_kit::test]
    fn binary_and_large_files_show_why_they_dont_open(cx: &mut TestAppContext) {
        let big = "a".repeat(files::MAX_OPEN as usize + 1);
        let root = root(&[("bin", "a\0b"), ("big", &big)]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "bin");
        assert_eq!(label(cx, handle, "files-note").as_deref(), Some("Binary file"));
        click_row(cx, handle, "big");
        assert_eq!(label(cx, handle, "files-note").as_deref(), Some("Too large to open (1.0 MB)"));
        assert_eq!(editor(cx, handle, &view), None);
    }

    #[gpui_kit::test]
    fn a_file_changed_on_disk_reloads_when_unedited(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\ntwo\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?two");
        act(cx, handle, |window, cx| window.click("files-hit-0", cx));
        std::fs::write(root.join("a.txt"), "zero\none\ntwo\n").unwrap();
        poll(cx);
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("zero\none\ntwo\n"));
        assert_eq!(label(cx, handle, "files-on-disk"), None);
        assert_eq!(view.read_with(cx, |view, cx| view.open_file().unwrap().state.read(cx).cursor_position().line), 1, "the cursor keeps its line");
    }

    #[gpui_kit::test]
    fn a_file_changed_on_disk_while_edited_asks(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "x");
        std::fs::write(root.join("a.txt"), "agent\n").unwrap();
        poll(cx);
        assert_eq!(label(cx, handle, "files-on-disk").as_deref(), Some("Changed on disk"));
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("xone\n"));
        act(cx, handle, |window, cx| window.click("files-keep", cx));
        poll(cx);
        assert_eq!(label(cx, handle, "files-on-disk"), None, "Keep closes the bar until the next change");
        save(cx, handle);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "xone\n");

        type_text(cx, handle, "y");
        std::fs::write(root.join("a.txt"), "agent again\n").unwrap();
        poll(cx);
        assert_eq!(label(cx, handle, "files-on-disk").as_deref(), Some("Changed on disk"));
        act(cx, handle, |window, cx| window.click("files-reload", cx));
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("agent again\n"));
        assert!(!modified(cx, &view));
        assert_eq!(label(cx, handle, "files-on-disk"), None);
    }

    #[gpui_kit::test]
    fn a_deleted_open_file_closes_unless_edited(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "a.txt");
        std::fs::remove_file(root.join("a.txt")).unwrap();
        poll(cx);
        assert_eq!(editor(cx, handle, &view), None);

        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        poll(cx);
        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "x");
        std::fs::remove_file(root.join("a.txt")).unwrap();
        poll(cx);
        assert_eq!(label(cx, handle, "files-on-disk").as_deref(), Some("Deleted on disk"));
        save(cx, handle);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "xone\n");
    }

    #[gpui_kit::test]
    fn an_unsaved_edit_survives_a_workspace_switch(cx: &mut TestAppContext) {
        let (first, second) = (root(&[("a.txt", "one\n")]), root(&[("b.txt", "")]));
        let (handle, model, view) = open(cx, &[&first, &second]);
        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "x");
        for id in [2, 1] {
            cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.current = Some(id);
                    cx.notify();
                })
            });
            cx.run_until_parked();
        }
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("xone\n"));
        assert_eq!(view.read_with(cx, |view, _| view.modified_files()), 1);
    }

    #[gpui_kit::test]
    fn opening_another_file_with_unsaved_edits_asks(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        let open_path = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.open_file().unwrap().path.clone());
        let disk = |name| std::fs::read_to_string(root.join(name)).unwrap();
        let answer = |cx: &mut TestAppContext, button| {
            click_row(cx, handle, "b.txt");
            act(cx, handle, |window, cx| window.render_frame(cx));
            act(cx, handle, |window, cx| window.click(button, cx));
        };
        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "x");

        answer(cx, "files-unsaved-cancel");
        assert_eq!((open_path(cx).as_str(), editor(cx, handle, &view).as_deref(), disk("a.txt").as_str()), ("a.txt", Some("xone\n"), "one\n"));

        answer(cx, "files-unsaved-discard");
        assert_eq!((open_path(cx).as_str(), editor(cx, handle, &view).as_deref(), disk("a.txt").as_str()), ("b.txt", Some("two\n"), "one\n"));

        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "y");
        answer(cx, "files-unsaved-save");
        assert_eq!((open_path(cx).as_str(), editor(cx, handle, &view).as_deref(), disk("a.txt").as_str()), ("b.txt", Some("two\n"), "yone\n"));
        assert_eq!(view.read_with(cx, |view, _| view.modified_files()), 0);
    }

    fn run_menu(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<FilesView>, path: Option<&str>, item: &'static str) {
        act(cx, handle, |window, cx| {
            view.update(cx, |view, cx| {
                let tree = view.items.read(cx);
                let entry = path.map(|path| (path.to_string(), (0..).map_while(|ix| tree.entry(ix)).find(|entry| entry.item().id.as_ref() == path).unwrap().is_folder()));
                view.on_menu(item, view.shown, entry, window, cx);
            })
        });
    }

    fn submit(cx: &mut TestAppContext, handle: AnyWindowHandle, name: &str) {
        act(cx, handle, |window, cx| window.render_frame(cx));
        act(cx, handle, |window, cx| {
            window.press("cmd-a", cx);
            window.input(name, cx);
            window.click("files-name-ok", cx);
        });
    }

    fn open_path(cx: &mut TestAppContext, view: &Entity<FilesView>) -> Option<String> {
        view.read_with(cx, |view, _| view.open_file().map(|open| open.path.clone()))
    }

    #[gpui_kit::test]
    fn new_file_creates_and_opens_it(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        run_menu(cx, handle, &view, Some("src"), "New file");
        submit(cx, handle, "x.rs");
        assert_eq!(std::fs::read_to_string(root.join("src/x.rs")).unwrap(), "");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into()), (1, "x.rs".into()), (0, "a.txt".into())]);
        assert_eq!(open_path(cx, &view).as_deref(), Some("src/x.rs"));
        assert_eq!(editor(cx, handle, &view).as_deref(), Some(""));
    }

    #[gpui_kit::test]
    fn new_folder_refuses_an_existing_name(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        run_menu(cx, handle, &view, None, "New folder");
        submit(cx, handle, "src");
        assert_eq!(label(cx, handle, "files-name-error").as_deref(), Some("A file or folder with that name already exists"));
        submit(cx, handle, "a/b");
        assert_eq!(label(cx, handle, "files-name-error").as_deref(), Some("A name can't contain /"));
        assert!(act(cx, handle, |window, _| window.try_find("files-name").is_some()), "the dialog stays");
    }

    #[gpui_kit::test]
    fn rename_moves_the_open_file_with_its_edits(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "x");
        run_menu(cx, handle, &view, Some("a.txt"), "Rename");
        submit(cx, handle, "c.txt");
        assert!(!root.join("a.txt").exists());
        assert_eq!(std::fs::read_to_string(root.join("c.txt")).unwrap(), "one\n");
        assert_eq!(top(cx, &view), ["c.txt"]);
        assert_eq!(open_path(cx, &view).as_deref(), Some("c.txt"));
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("xone\n"));
        assert!(modified(cx, &view));
        save(cx, handle);
        assert_eq!(std::fs::read_to_string(root.join("c.txt")).unwrap(), "xone\n");
    }

    #[gpui_kit::test]
    fn renaming_a_folder_keeps_its_open_file_and_expanded_folders(cx: &mut TestAppContext) {
        let root = root(&[("src/a.txt", "one\n"), ("src/sub/b.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        click_row(cx, handle, "src");
        act(cx, handle, |window, cx| window.render_frame(cx));
        click_row(cx, handle, "a.txt");
        type_text(cx, handle, "x");
        act(cx, handle, |window, cx| window.render_frame(cx));
        click_row(cx, handle, "sub");
        run_menu(cx, handle, &view, Some("src"), "Rename");
        submit(cx, handle, "lib");
        assert_eq!(rows(cx, &view), [(0, "lib".into()), (1, "sub".into()), (2, "b.txt".into()), (1, "a.txt".into())]);
        assert_eq!(open_path(cx, &view).as_deref(), Some("lib/a.txt"));
        assert_eq!(editor(cx, handle, &view).as_deref(), Some("xone\n"));
        save(cx, handle);
        assert_eq!(std::fs::read_to_string(root.join("lib/a.txt")).unwrap(), "xone\n");
    }

    #[gpui_kit::test]
    fn delete_closes_an_unedited_open_file(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n"), ("b.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        view.update(cx, |view, _| view.trash = |path| std::fs::remove_file(path));
        click_row(cx, handle, "a.txt");
        run_menu(cx, handle, &view, Some("a.txt"), "Delete");
        assert!(!root.join("a.txt").exists());
        assert_eq!(top(cx, &view), ["b.txt"]);
        assert_eq!(editor(cx, handle, &view), None);
    }

    #[gpui_kit::test]
    fn a_menu_without_its_item_or_its_workspace_touches_nothing(cx: &mut TestAppContext) {
        static TRASHED: AtomicBool = AtomicBool::new(false);
        let root = root(&[("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        view.update(cx, |view, _| {
            view.trash = |_| {
                TRASHED.store(true, Ordering::Relaxed);
                Ok(())
            }
        });
        run_menu(cx, handle, &view, None, "Delete");
        run_menu(cx, handle, &view, None, "Rename");
        act(cx, handle, |window, cx| view.update(cx, |view, cx| view.on_menu("Delete", Some(2), Some(("a.txt".into(), false)), window, cx)));
        act(cx, handle, |window, cx| window.render_frame(cx));
        assert!(root.join("a.txt").exists() && !TRASHED.load(Ordering::Relaxed));
        assert!(act(cx, handle, |window, _| window.try_find("files-name").is_none()), "nothing asks for a name");
    }

    #[gpui_kit::test]
    fn enter_waits_for_the_new_filter_results(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "a.txt");
        act(cx, handle, |window, cx| {
            window.input("x", cx);
            window.press("enter", cx);
        });
        assert_eq!(open_path(cx, &view), None);
    }

    #[gpui_kit::test]
    fn enter_waits_for_the_new_search_results(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "needle\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "?needle");
        act(cx, handle, |window, cx| {
            window.input("x", cx);
            window.press("enter", cx);
        });
        assert_eq!(open_path(cx, &view), None);
    }

    #[gpui_kit::test]
    fn right_clicking_below_the_rows_offers_only_new(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "")]);
        let (handle, _, _) = open(cx, &[&root]);
        let menu = |cx: &mut TestAppContext, at: Point<gpui_kit::Pixels>| {
            act(cx, handle, |window, cx| {
                window.pointer_down(at, gpui_kit::MouseButton::Right, cx);
                window.pointer_up(at, gpui_kit::MouseButton::Right, cx);
            });
            act(cx, handle, |window, cx| window.render_frame(cx));
            act(cx, handle, |window, cx| {
                let labels = ["New file", "New folder", "Rename", "Delete"].map(|label| window.find_all_by_label(label).len());
                window.press("escape", cx);
                labels
            })
        };
        assert_eq!(menu(cx, Point::new(px(100.), px(500.))), [1, 1, 0, 0]);
        let row = act(cx, handle, |window, _| window.find_by_label("a.txt").bounds().center());
        assert_eq!(menu(cx, row), [1, 1, 1, 1], "one menu, not the root's too");
    }

    #[gpui_kit::test]
    fn arrows_and_enter_in_the_field_open_a_file_and_esc_comes_back(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", "fn main() {}\n"), ("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "");
        press(cx, handle, "down");
        assert_eq!(selected(cx, &view).as_deref(), Some("src"));
        press(cx, handle, "enter");
        assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into()), (0, "a.txt".into())], "Enter opens the folder");
        press(cx, handle, "down");
        press(cx, handle, "enter");
        assert_eq!(open_path(cx, &view).as_deref(), Some("src/main.rs"));
        assert!(focused_editor(cx, handle, &view));
        press(cx, handle, "escape");
        assert!(focused_filter(cx, handle, &view));
        assert_eq!(selected(cx, &view).as_deref(), Some("src/main.rs"));
    }

    #[gpui_kit::test]
    fn a_new_filter_selects_the_best_match_and_arrows_stop_at_the_ends(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("Makefile", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "Makefile");
        assert_eq!(selected(cx, &view).as_deref(), Some("Makefile"));
        press(cx, handle, "down");
        press(cx, handle, "down");
        assert_eq!(selected(cx, &view).as_deref(), Some("Makefile"), "the last row stays selected");
        assert_eq!(view.read_with(cx, |view, cx| view.filter.read(cx).value().to_string()), "Makefile", "the field keeps its text");
    }

    #[gpui_kit::test]
    fn arrows_with_nothing_to_select_do_nothing(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "zzz");
        press(cx, handle, "down");
        press(cx, handle, "enter");
        assert_eq!(open_path(cx, &view), None);
    }

    #[gpui_kit::test]
    fn esc_in_the_editor_closes_its_find_bar_first(cx: &mut TestAppContext) {
        let root = root(&[("a.txt", "one\n")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "a.txt");
        press(cx, handle, "enter");
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::FindInFile), cx));
        press(cx, handle, "escape");
        assert!(!focused_filter(cx, handle, &view));
        press(cx, handle, "escape");
        assert!(focused_filter(cx, handle, &view));
    }

    #[gpui_kit::test]
    fn enter_on_a_folder_in_the_filtered_tree_folds_it(cx: &mut TestAppContext) {
        let root = root(&[("src/main.rs", ""), ("src/lib.rs", "")]);
        let (handle, _, view) = open(cx, &[&root]);
        type_filter(cx, handle, &view, "rs");
        press(cx, handle, "up");
        press(cx, handle, "up");
        assert_eq!(selected(cx, &view).as_deref(), Some("src"));
        press(cx, handle, "enter");
        assert_eq!(rows(cx, &view), [(0, "src".into())]);
        assert_eq!(selected(cx, &view).as_deref(), Some("src"));
        press(cx, handle, "enter");
        assert_eq!(rows(cx, &view).len(), 3);
    }
}
