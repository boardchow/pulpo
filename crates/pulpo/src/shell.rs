use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Size, TitleBar, WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{Action, AnyElement, AnyView, AnyWindowHandle, App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton, ParentElement, Render, Role, SharedString, ScrollHandle, StatefulInteractiveElement, StyleRefinement, Styled as _, Task, TestSupportExt as _, Window, div, px};
use pulpo_server::proto::{ChatStatus, Checks, PullState, Review, TermInfo, ToServer};
use pulpo_server::workspaces::Phase;

use crate::changes_view::ChangesView;
use crate::chat_view::{ChatView, RunCommand};
use crate::files_view::FilesView;
use crate::notes_view::NotesView;
use crate::keys::{CloseTerminal, CommandPalette, ExpandPanel, FindFile, FocusComposer, NewTerminal, NewWorkspace, NextWorkspace, PreviousWorkspace, Quit, SelectWorkspace, ShowChanges, ShowFiles, ShowNotes, ShowTerminal, OpenPullRequest, ToggleChangedFiles, TogglePanel, ToggleSetupLog, ToggleSidebar};
use crate::layout::{self, Layout, Panel};
use crate::model::Model;
use crate::new_workspace;
use crate::setup_log::{self, LogView};
use crate::sidebar::{self, repo_name};
use crate::spin::Spin;
use crate::terminals;

// Room for the traffic lights when the panel is the only column.
const TRAFFIC_LIGHTS_INSET: gpui_kit::Pixels = px(80.);

const BRANCH_POLL: std::time::Duration = std::time::Duration::from_secs(3);

const TABS: [(&str, LucideIcon, &str); 4] = [("Changes", LucideIcon::FileDiff, ""), ("Files", LucideIcon::Folder, ""), ("Notes", LucideIcon::NotebookPen, ""), ("Terminal", LucideIcon::SquareTerminal, "No terminals")];
pub const NOTES: usize = 2;
const TERMINAL: usize = 3;
const PANEL_BUTTONS: gpui_kit::Pixels = px(56.);
const PANEL_BUTTON: gpui_kit::Pixels = px(26.);

pub struct Shell {
    model: Entity<Model>,
    layout: Layout,
    log: Option<(PathBuf, Entity<LogView>)>,
    log_open: bool,
    has_log: bool,
    /// Set up while shown: its setup log stays until its agent is ready.
    setting_up: HashSet<u64>,
    log_key: Option<(u64, std::mem::Discriminant<Phase>)>,
    /// The workspace whose chat the setup log covered on the last frame.
    chat_covered: Option<u64>,
    branch: Option<String>,
    branch_root: Option<PathBuf>,
    _branch_poll: Option<Task<()>>,
    active: bool,
    focus: FocusHandle,
    watching: Option<Vec<u32>>,
    first_shell: Option<u64>,
    tab_scroll: ScrollHandle,
    form: Option<Entity<new_workspace::Form>>,
    scrolled_to: Option<u32>,
    chat: Entity<ChatView>,
    changes: Option<Entity<ChangesView>>,
    files: Option<Entity<FilesView>>,
    notes: Option<Entity<NotesView>>,
    asking: Weak<()>,
}

impl Shell {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, model, cx| {
            let current = model.read(cx).current;
            if current != this.layout.current {
                this.layout.current = current;
                this.log_open = false;
                layout::save(&this.layout);
            }
            this.refresh_has_log(cx);
            this.watch_branch(cx);
            this.sync(cx);
            cx.notify();
        })
        .detach();
        let chat = cx.new(|cx| ChatView::new(model.clone(), cx));
        cx.subscribe(&chat, |this, _, RunCommand(command), cx| this.run(command.clone(), true, cx)).detach();
        let mut this = Self {
            model,
            layout: layout::load(),
            log: None,
            log_open: false,
            has_log: false,
            setting_up: HashSet::new(),
            log_key: None,
            chat_covered: None,
            branch: None,
            branch_root: None,
            _branch_poll: None,
            active: true,
            focus: cx.focus_handle(),
            watching: None,
            first_shell: None,
            tab_scroll: ScrollHandle::new(),
            form: None,
            scrolled_to: None,
            chat,
            changes: None,
            files: None,
            notes: None,
            asking: Weak::new(),
        };
        this.refresh_has_log(cx);
        this.watch_branch(cx);
        this
    }

    fn watch_branch(&mut self, cx: &mut Context<Self>) {
        let root = self.model.read(cx).current().map(|ws| ws.root.clone());
        if root != self.branch_root {
            (self.branch_root, self.branch, self._branch_poll) = (root, None, None);
        }
        if !self.active || self._branch_poll.is_some() {
            return;
        }
        self._branch_poll = self.branch_root.clone().map(|root| {
            cx.spawn(async move |this, cx| {
                loop {
                    let at = root.clone();
                    let head = cx.background_spawn(async move { pulpo_server::git::head(&at) }).await;
                    let Ok(()) = this.update(cx, |this, cx| {
                        if this.branch != head {
                            this.branch = head;
                            cx.notify();
                        }
                    }) else {
                        break;
                    };
                    cx.background_executor().timer(BRANCH_POLL).await;
                }
            })
        });
    }

    fn pull_request(&self, cx: &App) -> Option<(u64, String)> {
        let m = self.model.read(cx);
        m.current.and_then(|id| m.pull(id)).filter(|pull| matches!(pull.state, PullState::Open | PullState::Draft)).map(|pull| (pull.number, pull.url.clone()))
    }

    fn refresh_has_log(&mut self, cx: &mut Context<Self>) {
        let current = self.model.read(cx).current();
        let key = current.map(|ws| (ws.id, std::mem::discriminant(&ws.phase)));
        if key == self.log_key {
            return;
        }
        self.log_key = key;
        self.has_log = false;
        let Some(path) = current.filter(|ws| ws.phase == Phase::Ready).and_then(setup_log::log_path) else { return };
        cx.spawn(async move |this, cx| {
            let exists = cx.background_spawn(async move { path.exists() }).await;
            this.update(cx, |this, cx| {
                if this.log_key == key {
                    this.has_log = exists;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle_group(&mut self, repo: PathBuf, cx: &mut Context<Self>) {
        match self.layout.collapsed.iter().position(|r| *r == repo) {
            Some(ix) => _ = self.layout.collapsed.remove(ix),
            None => self.layout.collapsed.push(repo),
        }
        layout::save(&self.layout);
        cx.notify();
    }

    fn set_tab(&self, tab: usize, cx: &mut App) {
        self.model.update(cx, |m, _| {
            if let Some(ws) = m.current {
                m.tabs.insert(ws, tab);
            }
        });
    }

    fn show_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.set_tab(tab, cx);
        if self.layout.panel == Panel::Hidden {
            self.set_panel(Panel::Shown, cx);
        }
        self.sync(cx);
        cx.notify();
    }

    fn toggle_setup_log(&mut self, cx: &mut Context<Self>) {
        if self.model.read(cx).current().is_some_and(|ws| ws.phase == Phase::Ready) && (self.log_open || self.has_log) {
            self.log_open = !self.log_open;
            cx.notify();
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.layout.hide_sidebar = !self.layout.hide_sidebar;
        layout::save(&self.layout);
        cx.notify();
    }

    fn set_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.layout.panel = panel;
        layout::save(&self.layout);
        self.sync(cx);
        self.show_tree(cx);
        cx.notify();
    }

    fn toggle_tree(&mut self, cx: &mut Context<Self>) {
        if self.layout.panel == Panel::Expanded {
            return;
        }
        self.layout.tree = !self.layout.tree;
        layout::save(&self.layout);
        self.show_tree(cx);
        cx.notify();
    }

    /// The expanded panel has room for the tree, so it always shows there.
    fn show_tree(&self, cx: &mut App) {
        let expanded = self.layout.panel == Panel::Expanded;
        if let Some(changes) = &self.changes {
            changes.update(cx, |changes, cx| changes.set_tree(self.layout.tree || expanded, expanded, cx));
        }
    }

    /// The chat hides when the panel expands, and its focus would leave the window's keys with nowhere to go.
    fn toggle_expanded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expand = self.layout.panel != Panel::Expanded;
        let in_panel = self.model.read(cx).views.values().any(|view| view.focus_handle(cx).is_focused(window)) || self.changes.as_ref().is_some_and(|changes| changes.focus_handle(cx).contains_focused(window, cx)) || self.files.as_ref().is_some_and(|files| files.focus_handle(cx).contains_focused(window, cx)) || self.notes.as_ref().is_some_and(|notes| notes.focus_handle(cx).contains_focused(window, cx));
        if expand && !in_panel {
            window.focus(&self.focus, cx);
        }
        self.set_panel(if expand { Panel::Expanded } else { Panel::Shown }, cx);
    }

    fn shown_terminals(&self, cx: &App) -> Vec<u32> {
        let m = self.model.read(cx);
        selected_terminal(m).filter(|_| m.tab() == TERMINAL && self.layout.panel != Panel::Hidden).into_iter().collect()
    }

    /// Keeps the watched screens, the read marks and the first shell in step with the model.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown_terminals(cx);
        let m = self.model.read(cx);
        if m.link.is_none() {
            (self.watching, self.first_shell) = (None, None);
        } else if self.watching.as_ref() != Some(&shown) {
            m.send(&ToServer::Watch { ids: shown.clone() });
            self.watching = Some(shown.clone());
        }
        for t in m.terminals.iter().filter(|t| t.unread && shown.contains(&t.id)) {
            m.send(&ToServer::Seen { id: t.id });
        }
        if let Some(ws) = m.current().filter(|ws| m.listed && m.link.is_some() && ws.phase == Phase::Ready && self.first_shell != Some(ws.id)) {
            self.first_shell = Some(ws.id);
            if !m.terminals.iter().any(|t| t.workspace == ws.id) {
                m.spawn(ws.id, cx);
            }
        }
    }

    fn show_terminals(&mut self, cx: &mut App) {
        self.set_tab(TERMINAL, cx);
        if self.layout.panel == Panel::Hidden {
            self.layout.panel = Panel::Shown;
            layout::save(&self.layout);
        }
    }

    fn run(&mut self, command: String, reuse: bool, cx: &mut Context<Self>) {
        self.show_terminals(cx);
        self.model.update(cx, |m, cx| m.run(command, reuse, cx));
        self.sync(cx);
        cx.notify();
    }

    fn new_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.model.read(cx).current().map(|ws| ws.id) else { return };
        self.show_terminals(cx);
        self.model.update(cx, |m, cx| {
            m.focus_spawned = m.link.is_some();
            m.spawn(ws, cx);
        });
        self.sync(cx);
        cx.notify();
    }

    fn show_terminal(&mut self, id: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(TERMINAL, cx);
        self.model.update(cx, |m, _| {
            if let (Some(ws), Some(id)) = (m.current, id) {
                m.shown_terminal.insert(ws, id);
            }
        });
        let m = self.model.read(cx);
        if let Some(handle) = selected_terminal(m).and_then(|id| m.views.get(&id)).map(|view| view.focus_handle(cx)) {
            window.focus(&handle, cx);
        }
        self.sync(cx);
        cx.notify();
    }

    fn close_focused_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let main = workspace_terminals(m).next().map(|t| t.id);
        let focused = m.terminals.iter().find(|t| m.views.get(&t.id).is_some_and(|view| view.focus_handle(cx).is_focused(window)));
        if let Some(t) = focused.filter(|t| Some(t.id) != main) {
            m.send(&ToServer::Close { id: t.id });
        }
    }

    pub fn asks_before_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let modified = self.files.as_ref().map_or(0, |files| files.read(cx).modified_files());
        if modified == 0 {
            return false;
        }
        if self.asking.upgrade().is_some() {
            return true;
        }
        let open = Rc::new(());
        self.asking = Rc::downgrade(&open);
        let text: SharedString = if modified == 1 { "1 file has unsaved changes.".into() } else { format!("{modified} files have unsaved changes.").into() };
        window.open_dialog(cx, move |dialog, _, cx| {
            // The dialog keeps `open` alive, so `asking` tells whether it still shows.
            let _ = &open;
            dialog
                .title(crate::theme::dialog_title("Quit with unsaved changes?"))
                .centered()
                .child(div().id("quit-body").test_support().aria_label(text.clone()).text_sm().text_color(cx.theme().muted_foreground).child(text.clone()))
                .on_ok(|_, _, cx| {
                    cx.quit();
                    true
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().child(Button::new("quit-cancel").cursor_pointer().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("quit-confirm").cursor_pointer().danger().label("Quit"))),
                )
        });
        true
    }

    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Model)) {
        self.model.update(cx, |m, cx| {
            f(m);
            cx.notify();
        });
    }
}

// shortcut: gpui's macOS platform has no applicationShouldTerminate:, so quitting from the Dock, logging out or restarting drops unsaved edits, hook it when gpui does.
pub fn ask_before_quitting(handle: AnyWindowHandle, shell: Entity<Shell>, cx: &mut App) {
    let asks = move |window: &mut Window, cx: &mut App| shell.update(cx, |shell, cx| shell.asks_before_quit(window, cx));
    let closing = asks.clone();
    handle.update(cx, |_, window, cx| window.on_window_should_close(cx, move |window, cx| !closing(window, cx))).ok();
    // A key's action runs inside the window's update, where the window can't be updated again.
    cx.on_action(move |_: &Quit, cx| {
        let asks = asks.clone();
        cx.defer(move |cx| {
            if !handle.update(cx, |_, window, cx| asks(window, cx)).unwrap_or(false) {
                cx.quit();
            }
        });
    });
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn top(id: &'static str, bar: TitleBar) -> impl IntoElement {
    div().id(id).test_support().flex_shrink_0().child(bar.h(crate::theme::pane_header()))
}

fn tab(id: ElementId, label: SharedString, active: bool, cx: &App) -> impl StatefulInteractiveElement + ParentElement + IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Tab)
        .aria_label(label)
        .aria_selected(active)
        .relative()
        .flex_shrink_0()
        .cursor_pointer()
        .h(px(26.))
        .px_2()
        .gap_1p5()
        .rounded(px(6.))
        .text_size(crate::theme::text())
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .map(|el| if active { el.bg(theme.accent).text_color(theme.foreground) } else { el.text_color(theme.muted_foreground).hover(|el| el.text_color(theme.foreground)) })
}

fn hint(text: &'static str, action: impl Action) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text).action(&action, None).build(window, cx)
}

fn workspace_terminals(m: &Model) -> impl Iterator<Item = &TermInfo> {
    m.terminals.iter().filter(move |t| Some(t.workspace) == m.current)
}

fn selected_terminal(m: &Model) -> Option<u32> {
    let wanted = m.current.and_then(|ws| m.shown_terminal.get(&ws));
    workspace_terminals(m).find(|t| Some(&t.id) == wanted).or_else(|| workspace_terminals(m).next()).map(|t| t.id)
}

fn placeholder(text: impl Into<SharedString>, cx: &Context<Shell>) -> impl IntoElement {
    v_flex().size_full().items_center().justify_center().text_size(crate::theme::text()).text_color(cx.theme().muted_foreground).child(text.into())
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.is_window_active() != self.active {
            self.active = !self.active;
            self._branch_poll = None;
            self.watch_branch(cx);
        }
        let composing = self.model.read(cx).new_workspace || self.model.read(cx).workspaces.is_empty();
        if !composing {
            self.form = None;
        } else if self.form.is_none() {
            let model = self.model.clone();
            self.form = Some(cx.new(|cx| new_workspace::Form::new(model, new_workspace::home(), window, cx)));
        }
        let model = self.model.clone();
        let changes = match &self.changes {
            Some(changes) => changes.clone(),
            None => {
                let changes = cx.new(|cx| ChangesView::new(model, window, cx));
                self.changes = Some(changes.clone());
                self.show_tree(cx);
                changes
            }
        };
        let files = self.files.get_or_insert_with(|| cx.new(|cx| FilesView::new(self.model.clone(), window, cx))).clone();
        let notes = self.notes.get_or_insert_with(|| cx.new(|cx| NotesView::new(self.model.clone(), window, cx))).clone();
        let changed = changes.read(cx).files();
        let shown = self.shown_terminals(cx);
        let open_tab = self.model.read(cx).tab();
        let changes_hidden = open_tab != 0 || self.layout.panel == Panel::Hidden || !changes.read(cx).shows_diff();
        let hidden_focus = self.model.read(cx).views.iter().any(|(id, view)| !shown.contains(id) && view.focus_handle(cx).is_focused(window)) || (changes_hidden && changes.focus_handle(cx).contains_focused(window, cx)) || changes.read(cx).hides_focus(window, cx) || ((open_tab != 1 || self.layout.panel == Panel::Hidden) && files.focus_handle(cx).contains_focused(window, cx)) || ((open_tab != NOTES || self.layout.panel == Panel::Hidden) && notes.focus_handle(cx).contains_focused(window, cx));
        if hidden_focus || window.focused(cx).is_none() {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let m = self.model.read(cx);
        let muted = cx.theme().muted_foreground;
        let current = m.current().cloned();
        let chat = current.as_ref().and_then(|ws| m.chats.iter().find(|c| c.workspace == ws.id));
        let composes = chat.is_some_and(crate::composer::composes);
        let starting: Option<SharedString> = chat.filter(|c| c.status == ChatStatus::Starting).map(|c| format!("Starting {}", c.agent).into());
        if let Some(ws) = &current {
            if setup_log::busy(&ws.phase) {
                self.setting_up.insert(ws.id);
            } else if ws.phase != Phase::Ready || starting.is_none() {
                self.setting_up.remove(&ws.id);
            }
        }
        let starting = starting.filter(|_| current.as_ref().is_some_and(|ws| self.setting_up.contains(&ws.id)));
        let shows_log = current.as_ref().filter(|ws| self.log_open || ws.phase != Phase::Ready || starting.is_some());
        let wanted = shows_log.and_then(setup_log::log_path);
        let live = shows_log.is_some_and(|ws| setup_log::busy(&ws.phase));
        let reusable = self.log.as_ref().is_some_and(|(path, view)| Some(path) == wanted.as_ref() && (!live || view.read(cx).live));
        if !reusable {
            self.log = wanted.map(|path| (path.clone(), cx.new(|cx| LogView::new(path, live, cx))));
        }
        if let Some((_, view)) = &self.log {
            view.update(cx, |view, _| view.live = live);
        }
        let open = self.log_open;
        let setup_log_tab = current.as_ref().filter(|ws| ws.phase == Phase::Ready && (open || self.has_log)).map(|_| {
            let close = div()
                .id("close-log")
                .test_support()
                .aria_label("Close the setup log")
                .absolute()
                .top(px(3.))
                .right(px(3.))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(crate::theme::raised())
                .invisible()
                .group_hover("setup-log", |style| style.visible())
                .cursor_pointer()
                .tooltip(hint("Close the setup log", ToggleSetupLog))
                .child(Icon::new(IconName::Close).size(crate::theme::icon_size()).text_color(cx.theme().foreground))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.log_open = false;
                    cx.notify();
                }));
            tab("setup-log".into(), "Setup log".into(), open, cx)
                .group("setup-log")
                .tooltip(hint("Setup log", ToggleSetupLog))
                .when(!open, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = true;
                        cx.notify();
                    }))
                })
                .child(Icon::new(IconName::FileText).size(crate::theme::icon_size()))
                .child("Setup log")
                .when(open, |el| el.child(close))
        });
        let reset = self.model.read(cx).current_chat().map(|chat| chat.workspace).map(|workspace| {
            let model = self.model.clone();
            crate::theme::icon_button("reset-chat", Icon::new(LucideIcon::RotateCcw).text_color(muted)).tooltip("Reset conversation").on_click(move |_, window, cx| crate::actions::reset_chat(workspace, model.clone(), window, cx))
        });
        let status = shows_log.filter(|ws| ws.phase != Phase::Ready || starting.is_some()).map(|ws| setup_log::status(ws, starting.clone(), cx));
        let covered = shows_log.map(|ws| ws.id);
        let uncovered = covered.is_none() && self.chat_covered.is_some() && self.chat_covered == current.as_ref().map(|ws| ws.id);
        let unclaimed = self.focus.is_focused(window) || window.focused(cx).is_none();
        if uncovered && composes && self.layout.panel != Panel::Expanded && unclaimed {
            let chat = self.chat.clone();
            window.defer(cx, move |window, cx| chat.update(cx, |chat, cx| chat.focus_composer(window, cx)));
        }
        // After a reconnect or an upgrade the chat can arrive after its workspace is ready: wait for it.
        if !uncovered || composes {
            self.chat_covered = covered;
        }
        let chat = match &self.log {
            Some((_, view)) => view.clone().into_any_element(),
            None if shows_log.is_some() => div().into_any_element(),
            None => self.chat.clone().into_any_element(),
        };
        let m = self.model.read(cx);
        let title = h_flex()
            .gap_1p5()
            .text_size(crate::theme::text())
            .when_some(m.current(), |el, ws| {
                let name = m.title(ws);
                let several = name != ws.label;
                el.child(
                    h_flex()
                        .id("title")
                        .test_support()
                        .aria_label(name)
                        .gap_1p5()
                        .when(several, |el| el.child(div().text_color(muted).child(repo_name(&ws.repo))).child(div().text_color(muted).child("/")))
                        .child(ws.label.clone()),
                )
                .when_some(self.branch.clone(), |el, branch| {
                    el.child(
                        h_flex()
                            .id("branch")
                            .test_support()
                            .aria_label(branch.clone())
                            .ml_2()
                            .h(px(22.))
                            .px_1p5()
                            .gap_1()
                            .rounded(px(6.))
                            .bg(cx.theme().accent)
                            .text_color(muted)
                            .child(Icon::new(LucideIcon::GitBranch).size(crate::theme::icon_size()))
                            .child(branch),
                    )
                })
                .when_some(m.pull(ws.id), |el, pull| {
                    let (url, tip, open) = (pull.url.clone(), SharedString::from(format!("Open pull request #{}", pull.number)), matches!(pull.state, PullState::Open | PullState::Draft));
                    let review = pull.review.map(|review| match review {
                        Review::Approved => "Approved",
                        Review::ChangesRequested => "Changes requested",
                    });
                    let checks = match pull.checks {
                        Some(Checks::Failing) => Some("Checks failing"),
                        Some(Checks::Pending) => Some("Checks pending"),
                        _ => None,
                    };
                    let parts: Vec<String> = review.into_iter().chain(checks).map(String::from).chain((pull.unresolved > 0).then(|| format!("{} unresolved", pull.unresolved))).collect();
                    let status = (!parts.is_empty()).then(|| parts.join(" \u{b7} "));
                    el.child(
                        h_flex()
                            .id("pull-request")
                            .test_support()
                            .aria_label(format!("#{}", pull.number))
                            .h(px(22.))
                            .px_1p5()
                            .gap_1()
                            .rounded(px(6.))
                            .bg(cx.theme().accent)
                            .text_color(muted)
                            .cursor_pointer()
                            .tooltip(move |window, cx| {
                                let tooltip = Tooltip::new(tip.clone());
                                if open { tooltip.action(&OpenPullRequest, None) } else { tooltip }.build(window, cx)
                            })
                            .on_click(move |_, _, cx| cx.open_url(&url))
                            .child(sidebar::pull_icon(pull, cx))
                            .child(format!("#{}", pull.number)),
                    )
                    .when_some(status, |el, status| el.child(div().id("pull-request-status").test_support().aria_label(status.clone()).text_color(muted).child(status)))
                })
            })
            .when(!m.connected, |el| el.child(div().text_color(muted).child("Connecting\u{2026}")));
        let hidden = self.layout.panel == Panel::Hidden;
        let show_panel = hidden.then(|| {
            crate::theme::icon_button("show-panel", Icon::new(IconName::PanelRightOpen).text_color(muted)).tooltip_with_action("Show panel", &TogglePanel, None).on_click(cx.listener(|this, _, _, cx| this.set_panel(Panel::Shown, cx)))
        });
        let hide_sidebar = self.layout.hide_sidebar;
        let show_sidebar = hide_sidebar.then(|| {
            crate::theme::icon_button("show-sidebar", Icon::new(LucideIcon::PanelLeftOpen).text_color(muted)).tooltip_with_action("Show sidebar", &ToggleSidebar, None).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
        });
        let main_row = TitleBar::new().pl(if hide_sidebar { TRAFFIC_LIGHTS_INSET } else { px(12.) }).pr_2().bg(cx.theme().background).child(h_flex().gap_2().children(show_sidebar).child(title)).child(h_flex().gap_2().children(status).children(reset).children(setup_log_tab).children(show_panel));
        let body = if let Some(form) = self.form.clone() {
            let page_row = TitleBar::new().pl_3().bg(cx.theme().background).child(div().text_size(crate::theme::text()).child("New workspace"));
            let sidebar = v_flex().size_full().child(top("sidebar-header", TitleBar::new().bg(cx.theme().sidebar).border_b_0())).child(div().flex_1().min_h_0().child(sidebar::render(&self.model, &self.layout.collapsed, self.files.clone(), cx)));
            let width = self.layout.divider.first().copied().filter(|_| self.layout.divider.len() == 3).map_or(px(220.), px);
            h_flex()
                .size_full()
                .child(div().w(width).h_full().flex_shrink_0().border_r_1().border_color(cx.theme().border).child(sidebar))
                .child(v_flex().flex_1().h_full().child(top("main-header", page_row)).child(div().flex_1().min_h_0().child(form)))
                .into_any_element()
        } else {
            let theme = cx.theme();
            let selected = selected_terminal(m);
            let mark = |t: &TermInfo| {
                let mark = if t.working {
                    Some(("Working", div().rounded_full().bg(theme.background).child(Spin::new(SharedString::from(format!("terminal-spin-{}", t.id)), Size::Size(px(10.)), muted)).into_any_element()))
                } else if t.unread {
                    Some(("Unread", div().size(px(10.)).rounded_full().border_2().border_color(theme.background).bg(crate::theme::attention()).into_any_element()))
                } else {
                    None
                };
                // Over the icon's corner, so nothing moves when it comes and goes.
                mark.map(|(label, mark)| div().id(SharedString::from(format!("terminal-activity-{}", t.id))).test_support().aria_label(label).absolute().top(px(-4.)).right(px(-5.)).child(mark))
            };
            let fixed = TABS[..TERMINAL].iter().enumerate().map(|(ix, (label, icon, _))| {
                tab(format!("tab-{}", label.to_lowercase()).into(), (*label).into(), ix == open_tab, cx)
                    .map(|el| match ix {
                        0 => el.tooltip(hint("Changes", ShowChanges)),
                        1 => el.tooltip(hint("Files", ShowFiles)),
                        _ => el.tooltip(hint("Notes", ShowNotes)),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_tab(ix, cx);
                        this.sync(cx);
                        cx.notify();
                    }))
                    // The notebook's pen reaches the corners, so it looks bigger than its neighbours at the same size.
                    .child(Icon::new(*icon).size(if ix == NOTES { px(14.) } else { crate::theme::icon_size() }))
                    .child(*label)
                    .when(ix == 0 && changed > 0, |el| el.child(div().id("changes-count").test_support().aria_label(SharedString::from(changed.to_string())).text_color(muted).child(changed.to_string())))
                    .into_any_element()
            });
            if open_tab == TERMINAL && selected != self.scrolled_to {
                if let Some(ix) = workspace_terminals(m).position(|t| Some(t.id) == selected) {
                    self.tab_scroll.scroll_to_item(TERMINAL + ix);
                }
                self.scrolled_to = selected;
            }
            let terminal_icon = || Icon::new(TABS[TERMINAL].1).size(crate::theme::icon_size());
            let listed: Vec<&TermInfo> = workspace_terminals(m).collect();
            let terminal_tabs: Vec<AnyElement> = if listed.is_empty() {
                vec![tab("tab-terminal".into(), "Terminal".into(), open_tab == TERMINAL, cx).tooltip(hint("Terminal", ShowTerminal)).on_click(cx.listener(|this, _, window, cx| this.show_terminal(None, window, cx))).child(terminal_icon()).child("Terminal").into_any_element()]
            } else {
                listed
                    .iter()
                    .enumerate()
                    .map(|(ix, t)| {
                        let id = t.id;
                        let active = open_tab == TERMINAL && selected == Some(id);
                        let name: SharedString = if ix == 0 { "tab-terminal".into() } else { format!("tab-terminal-{id}").into() };
                        let close = (ix > 0).then(|| {
                            let model = self.model.clone();
                            div()
                                .id(SharedString::from(format!("close-{id}")))
                                .test_support()
                                .aria_label("Close terminal")
                                .absolute()
                                .top(px(3.))
                                .right(px(3.))
                                .size(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .bg(crate::theme::raised())
                                .invisible()
                                .group_hover(name.clone(), |style| style.visible())
                                .cursor_pointer()
                                .tooltip(hint("Close terminal", CloseTerminal))
                                .child(Icon::new(IconName::Close).size(crate::theme::icon_size()).text_color(theme.foreground))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    model.read(cx).send(&ToServer::Close { id });
                                })
                        });
                        tab(name.clone().into(), terminals::label(ix), active, cx)
                            .group(name)
                            .when(ix == 0, |el| el.tooltip(hint("Terminal", ShowTerminal)))
                            .on_click(cx.listener(move |this, _, window, cx| this.show_terminal(Some(id), window, cx)))
                            .child(div().relative().child(terminal_icon()).children(mark(t).filter(|_| !active)))
                            .child(terminals::label(ix))
                            .children(close)
                            .into_any_element()
                    })
                    .collect()
            };
            let expanded = self.layout.panel == Panel::Expanded;
            let pull_request = self.pull_request(cx);
            let panel_row = TitleBar::new().pl(if expanded { TRAFFIC_LIGHTS_INSET } else { px(8.) }).pr_2().bg(theme.background).child(
                // Positioned, so many tabs scroll instead of widening the bar: the kit sizes its row to the content.
                div()
                    .relative()
                    .size_full()
                    .child(
                        h_flex()
                            .absolute()
                            .inset_0()
                            .right(PANEL_BUTTONS + PANEL_BUTTON * ((open_tab == 0 && !expanded) as u8 + pull_request.is_some() as u8) as f32)
                            .gap_0p5()
                            .child(h_flex().id("panel-tabs").test_support().min_w_0().overflow_x_scroll().track_scroll(&self.tab_scroll).gap_0p5().children(fixed).children(terminal_tabs))
                            .child(crate::theme::icon_button("new-terminal", Icon::new(IconName::Plus).text_color(muted)).flex_shrink_0().tooltip_with_action("New terminal", &NewTerminal, None).on_click(cx.listener(|this, _, _, cx| this.new_terminal(cx)))),
                    )
                    .child(
                        h_flex()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .gap_0p5()
                            .when_some(pull_request, |row, (number, url)| {
                                row.child(
                                    crate::theme::icon_button("open-pull-request", Icon::new(LucideIcon::Github).text_color(muted))
                                        .tooltip_with_action(SharedString::from(format!("Open pull request #{number}")), &OpenPullRequest, None)
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                )
                            })
                            .when(open_tab == 0 && !expanded, |row| {
                                row.child(
                                    crate::theme::icon_button("toggle-tree", Icon::new(LucideIcon::ListTree).text_color(muted))
                                        .tooltip_with_action(if self.layout.tree { "Hide changed files" } else { "Show changed files" }, &ToggleChangedFiles, None)
                                        .on_click(cx.listener(|this, _, _, cx| this.toggle_tree(cx))),
                                )
                            })
                            .child(
                                crate::theme::icon_button("expand-panel", Icon::new(if expanded { LucideIcon::Minimize } else { LucideIcon::Maximize }).text_color(muted))
                                    .tooltip_with_action(if expanded { "Restore" } else { "Expand" }, &ExpandPanel, None)
                                    .on_click(cx.listener(|this, _, window, cx| this.toggle_expanded(window, cx))),
                            )
                            .child(crate::theme::icon_button("hide-panel", Icon::new(IconName::PanelRightClose).text_color(muted)).tooltip_with_action("Hide panel", &TogglePanel, None).on_click(cx.listener(|this, _, _, cx| this.set_panel(Panel::Hidden, cx)))),
                    ),
            );
            let content = match selected.filter(|_| open_tab == TERMINAL) {
                Some(id) => terminals::pane(id, &self.model, cx),
                None if open_tab == 0 => changes.cached(StyleRefinement::default().size_full()).into_any_element(),
                None if open_tab == 1 => files.cached(StyleRefinement::default().size_full()).into_any_element(),
                None if open_tab == NOTES => notes.cached(StyleRefinement::default().size_full()).into_any_element(),
                None => placeholder(TABS[open_tab].2, cx).into_any_element(),
            };
            let panel = v_flex().size_full().bg(theme.background).child(top("panel-header", panel_row)).child(div().flex_1().min_h_0().child(content));
            let hide = crate::theme::icon_button("hide-sidebar", Icon::new(LucideIcon::PanelLeftClose).text_color(muted)).tooltip_with_action("Hide sidebar", &ToggleSidebar, None).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)));
            let sidebar = v_flex().size_full().child(top("sidebar-header", TitleBar::new().bg(theme.sidebar).border_b_0().child(hide))).child(div().flex_1().min_h_0().child(sidebar::render(&self.model, &self.layout.collapsed, self.files.clone(), cx)));
            let chat = v_flex().size_full().child(top("main-header", main_row)).child(div().flex_1().min_h_0().child(chat));
            let size = |ix: usize| self.layout.divider.get(ix).copied().filter(|_| self.layout.divider.len() == 3).map(px);
            let shell = cx.entity();
            if expanded {
                panel.into_any_element()
            } else {
                h_resizable("main")
                    .on_resize(move |state, _, cx| {
                        let divider = state.read(cx).sizes().iter().map(|size| size.as_f32()).collect();
                        shell.update(cx, |this, _| {
                            if this.layout.panel == Panel::Shown && !this.layout.hide_sidebar {
                                this.layout.divider = divider;
                                layout::save(&this.layout);
                            }
                        });
                    })
                    .child(resizable_panel().visible(!hide_sidebar).size(size(0).unwrap_or(px(220.))).fixed().child(sidebar))
                    .child(resizable_panel().when_some(size(1), |panel, size| panel.size(size)).child(chat))
                    .child(resizable_panel().visible(self.layout.panel == Panel::Shown).when_some(size(2), |panel, size| panel.size(size)).child(panel))
                    .into_any_element()
            }
        };
        v_flex()
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewWorkspace, _, cx| new_workspace::open(&this.model, cx)))
            .on_action(cx.listener(|this, _: &NextWorkspace, _, cx| this.change(cx, |m| m.step(1))))
            .on_action(cx.listener(|this, _: &PreviousWorkspace, _, cx| this.change(cx, |m| m.step(-1))))
            .on_action(cx.listener(|this, action: &SelectWorkspace, _, cx| this.change(cx, |m| m.select_nth(action.0))))
            .on_action(cx.listener(|this, _: &NewTerminal, _, cx| this.new_terminal(cx)))
            .on_action(cx.listener(|this, _: &CloseTerminal, window, cx| this.close_focused_terminal(window, cx)))
            .on_action(cx.listener(|this, _: &ShowChanges, window, cx| {
                this.show_tab(0, cx);
                if let Some(changes) = this.changes.clone().filter(|_| this.form.is_none()) {
                    changes.update(cx, |changes, cx| changes.focus_first(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.show_tab(1, cx);
                if let Some(files) = this.files.clone().filter(|_| this.form.is_none()) {
                    files.update(cx, |files, cx| files.focus_tree(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &ShowNotes, window, cx| {
                this.show_tab(NOTES, cx);
                if let Some(notes) = this.notes.clone().filter(|_| this.form.is_none()) {
                    notes.update(cx, |notes, cx| notes.focus_input(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &FindFile, window, cx| {
                this.show_tab(1, cx);
                if let Some(files) = this.files.clone().filter(|_| this.form.is_none()) {
                    files.update(cx, |files, cx| files.focus_filter(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &ShowTerminal, window, cx| {
                this.show_tab(TERMINAL, cx);
                this.show_terminal(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePanel, _, cx| this.set_panel(if this.layout.panel == Panel::Hidden { Panel::Shown } else { Panel::Hidden }, cx)))
            .on_action(cx.listener(|this, _: &ExpandPanel, window, cx| this.toggle_expanded(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSetupLog, _, cx| this.toggle_setup_log(cx)))
            .on_action(cx.listener(|this, _: &ToggleChangedFiles, _, cx| this.toggle_tree(cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &OpenPullRequest, _, cx| {
                if let Some((_, url)) = this.pull_request(cx) {
                    cx.open_url(&url);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusComposer, window, cx| {
                if this.log.is_none() && this.form.is_none() {
                    if this.layout.panel == Panel::Expanded {
                        this.set_panel(Panel::Shown, cx);
                    }
                    this.chat.update(cx, |chat, cx| chat.focus_composer(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CommandPalette, window, cx| crate::keys::palette(this.focus.clone(), window, cx)))
            .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::time::Duration;

    use super::*;
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt};
    use pulpo_server::workspaces::{Kind, Workspace};
    use gpui_kit::{Bounds, Point, TestAppContext, VisualTestContext, WindowBounds, WindowOptions, px, size};

    #[gpui_kit::test]
    fn without_workspaces_shows_the_new_workspace_page(cx: &mut TestAppContext) {
        pulpo_server::paths::use_test_root(&layout::scratch("shell"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let (handle, _) = cx.update(|cx| {
            let model = cx.new(|_| Model { workspaces: vec![], current: None, link: None, connected: true, upgraded: false, pending: None, ..Default::default() });
            let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
            let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model, cx))).unwrap()
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("new-workspace-page").is_some() && window.try_find("sidebar-new-workspace").is_some());
        })
        .unwrap();
    }

    fn open(cx: &mut TestAppContext, phase: impl FnOnce(PathBuf) -> Phase, log: Option<&str>) -> (gpui_kit::AnyWindowHandle, Entity<Shell>) {
        let root = layout::scratch("shell-log");
        pulpo_server::paths::use_test_root(&root);
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let setup_log = pulpo_server::scripts::log_path("setup", "shop-fix");
        let worktree = pulpo_server::worktree::Worktree { project: "shop-fix".into(), ..Default::default() };
        let ws = Workspace { id: 1, label: "fix".into(), repo: "/code/shop".into(), root: "/code/shop".into(), kind: Kind::Isolated, phase: phase(setup_log.clone()), worktree: Some(worktree) };
        if let Some(text) = log {
            std::fs::create_dir_all(setup_log.parent().unwrap()).unwrap();
            std::fs::write(&setup_log, text).unwrap();
        }
        let opened = cx.update(|cx| {
            let model = cx.new(|_| Model { workspaces: vec![ws], current: Some(1), link: None, connected: true, upgraded: false, pending: None, ..Default::default() });
            let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
            let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model, cx))).unwrap()
        });
        cx.update_window(opened.0, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        opened
    }

    /// The phase header, and whether the Setup log tab is selected when it shows.
    fn shown(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> (Option<String>, Option<bool>) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (window.try_find("log-header").and_then(|h| h.label().map(String::from)), window.try_find("setup-log").and_then(|t| t.selected()))
        })
        .unwrap()
    }

    fn lines(cx: &mut TestAppContext, shell: &Entity<Shell>) -> Vec<String> {
        shell.read_with(cx, |shell, cx| shell.log.as_ref().map(|(_, view)| view.read(cx).lines.iter().cloned().collect()).unwrap_or_default())
    }

    #[gpui_kit::test]
    fn the_columns_share_one_top_row(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        let (sidebar, main, panel, status) = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (window.find("sidebar-header").bounds(), window.find("main-header").bounds(), window.find("panel-header").bounds(), window.find("log-header").bounds())
            })
            .unwrap();
        assert_eq!((main.top(), main.bottom()), (panel.top(), panel.bottom()));
        assert_eq!((sidebar.top(), sidebar.bottom()), (panel.top(), panel.bottom()));
        assert_eq!(main.top(), px(0.));
        assert!(main.contains(&status.center()));
    }

    #[gpui_kit::test]
    fn the_main_area_shows_what_the_phase_needs(cx: &mut TestAppContext) {
        let phases: [(fn(PathBuf) -> Phase, &str); 5] = [
            (|log| Phase::SettingUp { pid: 1, log }, "Setting up"),
            (|log| Phase::Removing { pid: 1, log }, "Removing"),
            (|log| Phase::SetupFailed { log }, "Setup failed"),
            (|log| Phase::RemoveFailed { log }, "Removal failed"),
            (|_| Phase::Creating { pid: 1 }, "Creating the worktree"),
        ];
        for (phase, header) in phases {
            let (handle, _) = open(cx, phase, None);
            assert_eq!(shown(cx, handle), (Some(header.into()), None));
        }
    }

    #[gpui_kit::test]
    fn the_log_is_tailed_live_while_setting_up_and_gives_way_when_ready(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("\x1b[32mgit\x1b[0m\nnpm install\n"));
        shown(cx, handle);
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["git", "npm install"]);
        let path = pulpo_server::scripts::log_path("setup", "shop-fix");
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"done\n").unwrap();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["git", "npm install", "done"]);

        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let view = shell.read_with(cx, |shell, _| shell.log.as_ref().unwrap().1.downgrade());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0].phase = Phase::Ready;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(shown(cx, handle), (None, Some(false)));
        assert!(lines(cx, &shell).is_empty());
        cx.run_until_parked();
        assert!(view.upgrade().is_none());
    }

    #[gpui_kit::test]
    fn a_retry_on_the_same_log_polls_again_and_starts_from_the_new_content(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::RemoveFailed { log }, Some("old failure\n"));
        shown(cx, handle);
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["old failure"]);
        let path = pulpo_server::scripts::log_path("setup", "shop-fix");
        std::fs::write(&path, "retrying\n").unwrap();
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0].phase = Phase::Removing { pid: 1, log: path.clone() };
                cx.notify();
            })
        });
        shown(cx, handle);
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["retrying"]);
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"still going\n").unwrap();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["retrying", "still going"]);
    }

    #[gpui_kit::test]
    fn a_set_up_workspace_keeps_its_log_until_its_agent_is_ready(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        assert_eq!(shown(cx, handle).0.as_deref(), Some("Setting up"));
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let mut set = |status: ChatStatus| {
            let chats = Some(pulpo_server::proto::ChatInfo { workspace: 1, agent: "Claude".into(), status, session: None, read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] });
            cx.update(|cx| {
                model.update(cx, |m, cx| {
                    (m.workspaces[0].phase, m.chats) = (Phase::Ready, chats.into_iter().collect());
                    cx.notify();
                })
            });
            shown(cx, handle).0
        };
        assert_eq!(set(ChatStatus::Starting).as_deref(), Some("Starting Claude"));
        assert_eq!(set(ChatStatus::Quiet), None);
        assert_eq!(set(ChatStatus::Starting), None, "a later restart shows the chat");
        let (link, sent) = pulpo_server::client::recorder();
        model.update(cx, |m, _| m.link = Some(link));
        act(cx, handle, |window, cx| {
            window.input("go", cx);
            window.press("enter", cx);
        });
        assert!(sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::Prompt { text, .. } if text == "go")), "the composer takes the keys once set up");
    }

    #[gpui_kit::test]
    fn the_composer_takes_the_keys_when_the_chat_shows_after_setup(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        shown(cx, handle);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let (link, sent) = pulpo_server::client::recorder();
        model.update(cx, |m, cx| {
            (m.workspaces[0].phase, m.link) = (Phase::Ready, Some(link));
            cx.notify();
        });
        act(cx, handle, |_, _| ());
        let chat = pulpo_server::proto::ChatInfo { workspace: 1, agent: "Claude".into(), status: ChatStatus::Starting, session: None, read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] };
        model.update(cx, |m, cx| {
            m.chats = vec![chat];
            cx.notify();
        });
        cx.run_until_parked();
        act(cx, handle, |window, cx| {
            window.input("go", cx);
            window.press("enter", cx);
        });
        assert!(sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::Prompt { text, .. } if text == "go")), "the composer takes the keys once its chat shows");
    }

    #[gpui_kit::test]
    fn the_end_of_setup_leaves_the_keys_where_they_are(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        shown(cx, handle);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| new_workspace::open(&model, cx));
        act(cx, handle, |_, _| ());
        let before = act(cx, handle, |window, cx| window.focused(cx));
        assert!(before.is_some());
        let chat = pulpo_server::proto::ChatInfo { workspace: 1, agent: "Claude".into(), status: ChatStatus::Quiet, session: None, read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] };
        model.update(cx, |m, cx| {
            (m.workspaces[0].phase, m.chats) = (Phase::Ready, vec![chat]);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(act(cx, handle, |window, cx| window.focused(cx)), before, "the New workspace page keeps the keys");
    }

    #[gpui_kit::test]
    fn a_finished_phase_stops_the_tail(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        shown(cx, handle);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let live = |cx: &mut TestAppContext| shell.read_with(cx, |shell, cx| shell.log.as_ref().unwrap().1.read(cx).live);
        assert!(live(cx));
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0].phase = Phase::SetupFailed { log: pulpo_server::scripts::log_path("setup", "shop-fix") };
                cx.notify();
            })
        });
        shown(cx, handle);
        assert!(!live(cx));
    }

    #[gpui_kit::test]
    fn the_setup_log_button_reopens_the_log_and_closes_again(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, Some("npm install\n"));
        assert_eq!(shown(cx, handle), (None, Some(false)));
        cx.update_window(handle, |_, window, cx| window.click("setup-log", cx)).unwrap();
        assert_eq!(shown(cx, handle), (None, Some(true)));
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["npm install"]);
        cx.update_window(handle, |_, window, cx| {
            window.hover("setup-log", cx);
            window.click("close-log", cx);
        })
        .unwrap();
        assert_eq!(shown(cx, handle), (None, Some(false)));
    }

    #[gpui_kit::test]
    fn cmd_shift_l_opens_and_closes_the_setup_log(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, |_| Phase::Ready, Some("npm install\n"));
        cx.update(crate::keys::bind);
        shown(cx, handle);
        cx.update_window(handle, |_, window, cx| window.press("cmd-shift-l", cx)).unwrap();
        assert_eq!(shown(cx, handle), (None, Some(true)));
        cx.update_window(handle, |_, window, cx| window.press("cmd-shift-l", cx)).unwrap();
        assert_eq!(shown(cx, handle), (None, Some(false)));
    }

    #[gpui_kit::test]
    fn a_tab_click_shows_that_tab(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("tab-changes").selected(), Some(true));
            window.click("tab-terminal", cx);
            window.render_frame(cx);
            assert_eq!(window.find("tab-terminal").selected(), Some(true));
            assert_eq!(window.find("tab-changes").selected(), Some(false));
        })
        .unwrap();
        assert_eq!(shell.read_with(cx, |shell, cx| shell.model.read(cx).tab()), TERMINAL);
    }

    #[gpui_kit::test]
    fn each_workspace_keeps_its_tab(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let select = |cx: &mut TestAppContext, id| model.update(cx, |m, cx| {
            m.current = Some(id);
            cx.notify();
        });
        model.update(cx, |m, _| m.workspaces.push(Workspace { id: 2, ..m.workspaces[0].clone() }));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("tab-notes", cx);
        })
        .unwrap();
        select(cx, 2);
        let selected = |cx: &mut TestAppContext| cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (window.find("tab-changes").selected(), window.find("tab-notes").selected())
        })
        .unwrap();
        assert_eq!(selected(cx), (Some(true), Some(false)));
        select(cx, 1);
        assert_eq!(selected(cx), (Some(false), Some(true)));
    }

    #[gpui_kit::test]
    fn the_panel_hides_and_expands_and_stays_so_across_restarts(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let seen = |cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (window.try_find("panel-header").is_some(), window.try_find("sidebar-new-workspace").is_some(), window.try_find("show-panel").is_some())
            })
            .unwrap()
        };
        let click = |cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, id: &'static str| cx.update_window(handle, |_, window, cx| window.click(id, cx)).unwrap();
        assert_eq!(seen(cx, handle), (true, true, false));
        click(cx, handle, "hide-panel");
        assert_eq!(seen(cx, handle), (false, true, true));
        assert_eq!(layout::load().panel, Panel::Hidden);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) })), ..Default::default() };
        let restarted = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model, cx))).unwrap()).0;
        assert_eq!(seen(cx, restarted), (false, true, true));
        click(cx, handle, "show-panel");
        assert_eq!(seen(cx, handle), (true, true, false));
        click(cx, handle, "expand-panel");
        assert_eq!(seen(cx, handle), (true, false, false));
        let first_tab = cx.update_window(handle, |_, window, _| window.find("tab-changes").bounds()).unwrap();
        assert!(first_tab.left() >= TRAFFIC_LIGHTS_INSET, "the traffic lights keep their room: {first_tab:?}");
        assert_eq!(layout::load().panel, Panel::Expanded);
        click(cx, handle, "expand-panel");
        assert_eq!(seen(cx, handle), (true, true, false));
        assert_eq!(layout::load().panel, Panel::Shown);
    }

    #[gpui_kit::test]
    fn the_sidebar_hides_and_stays_so(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let seen = |cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (window.try_find("sidebar-new-workspace").is_some(), window.try_find("show-sidebar").map(|b| b.bounds().left()))
            })
            .unwrap()
        };
        assert_eq!(seen(cx, handle), (true, None));
        cx.update_window(handle, |_, window, cx| window.click("hide-sidebar", cx)).unwrap();
        let (sidebar, button) = seen(cx, handle);
        assert!(!sidebar && button.is_some_and(|left| left >= TRAFFIC_LIGHTS_INSET), "the show button clears the traffic lights: {button:?}");
        assert!(layout::load().hide_sidebar);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) })), ..Default::default() };
        let restarted = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model, cx))).unwrap()).0;
        assert!(!seen(cx, restarted).0);
        cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ToggleSidebar), cx)).unwrap();
        assert_eq!(seen(cx, handle), (true, None));
        assert!(!layout::load().hide_sidebar);
    }

    #[gpui_kit::test]
    fn the_changed_files_tree_toggles_and_stays_so(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let click = |cx: &mut TestAppContext, id: &'static str| cx.update_window(handle, |_, window, cx| window.click(id, cx)).unwrap();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        click(cx, "toggle-tree");
        assert!(layout::load().tree);
        assert!(shell.read_with(cx, |shell, cx| shell.changes.as_ref().unwrap().read(cx).tree));
        click(cx, "toggle-tree");
        assert!(!layout::load().tree);
        cx.update(crate::keys::bind);
        let shows = |cx: &mut TestAppContext| shell.read_with(cx, |shell, cx| shell.changes.as_ref().unwrap().read(cx).tree);
        cx.update_window(handle, |_, window, cx| window.press("cmd-shift-b", cx)).unwrap();
        assert!(shows(cx), "the shortcut toggles it too");
        cx.update_window(handle, |_, window, cx| window.press("cmd-shift-b", cx)).unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.press("cmd-shift-e", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(shows(cx), "the expanded panel always shows the tree");
        assert!(cx.update_window(handle, |_, window, _| window.try_find("toggle-tree").is_none()).unwrap());
        cx.update_window(handle, |_, window, cx| window.press("cmd-shift-e", cx)).unwrap();
        assert!(!shows(cx), "and gives it back to the toggle once restored");
    }

    #[gpui_kit::test]
    fn the_title_names_the_project_only_when_there_are_several(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let title = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("title").label().map(String::from)
            })
            .unwrap()
        };
        assert_eq!(title(cx).as_deref(), Some("fix"));
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                let other = Workspace { id: 2, repo: "/code/blog".into(), ..m.workspaces[0].clone() };
                m.workspaces.push(other);
                cx.notify();
            })
        });
        assert_eq!(title(cx).as_deref(), Some("shop / fix"));
    }

    #[gpui_kit::test]
    fn the_title_shows_the_checkout_branch_and_follows_it(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let branch = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("branch").and_then(|b| b.label().map(String::from))
            })
            .unwrap()
        };
        assert_eq!(branch(cx), None);
        let repo = layout::scratch("branch-repo");
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(&repo).output().unwrap().status.success());
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(branch(cx).as_deref(), Some("main"));
        git(&["checkout", "-q", "-b", "feature"]);
        cx.executor().advance_clock(BRANCH_POLL);
        cx.run_until_parked();
        assert_eq!(branch(cx).as_deref(), Some("feature"));
    }

    #[gpui_kit::test]
    fn the_branch_is_asked_only_while_the_window_is_active(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let branch = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("branch").and_then(|b| b.label().map(String::from))
            })
            .unwrap()
        };
        let repo = layout::scratch("branch-paused");
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(&repo).output().unwrap().status.success());
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(branch(cx).as_deref(), Some("main"));
        VisualTestContext::from_window(handle, cx).deactivate_window();
        assert_eq!(branch(cx).as_deref(), Some("main"));
        git(&["checkout", "-q", "-b", "feature"]);
        for _ in 0..3 {
            cx.executor().advance_clock(BRANCH_POLL);
            cx.run_until_parked();
        }
        assert_eq!(branch(cx).as_deref(), Some("main"));
        cx.update_window(handle, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(branch(cx).as_deref(), Some("feature"));
    }

    #[gpui_kit::test]
    fn the_changes_tab_counts_the_changed_files_and_gives_back_its_focus(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let count = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("changes-count").and_then(|c| c.label().map(String::from))
            })
            .unwrap()
        };
        assert_eq!(count(cx), None);
        let repo = crate::changes_view::tests::repo(true);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(count(cx).as_deref(), Some("2"));
        cx.update_window(handle, |_, window, cx| {
            let changes = shell.read(cx).changes.clone().unwrap();
            window.focus(&changes.focus_handle(cx), cx);
            window.click("tab-files", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.update_window(handle, |_, window, cx| shell.focus_handle(cx).is_focused(window)).unwrap(), "a hidden diff gives its focus back");
        cx.update_window(handle, |_, window, cx| {
            window.click("tab-changes", cx);
            window.render_frame(cx);
            window.within(("diff-file", 0usize)).within(("new", 1usize)).click("source", cx);
            window.render_frame(cx);
            window.click("tab-files", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.update_window(handle, |_, window, cx| shell.focus_handle(cx).is_focused(window)).unwrap(), "a hidden comment draft gives its focus back");
    }

    #[gpui_kit::test]
    fn cmd_shift_e_keeps_a_comment_draft_focused(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update(crate::keys::bind);
        let repo = crate::changes_view::tests::repo(true);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within(("diff-file", 0usize)).within(("new", 1usize)).click("source", cx);
            window.render_frame(cx);
            window.press("cmd-shift-e", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(shell.read_with(cx, |shell, _| shell.layout.panel), Panel::Expanded);
        assert!(cx.update_window(handle, |_, window, cx| shell.read(cx).changes.clone().unwrap().focus_handle(cx).contains_focused(window, cx)).unwrap());
    }

    #[gpui_kit::test]
    fn a_saved_comment_hands_the_keys_to_the_composer(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update(crate::keys::bind);
        let repo = crate::changes_view::tests::repo(true);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let (link, sent) = pulpo_server::client::recorder();
        let chat = pulpo_server::proto::ChatInfo { workspace: 1, agent: "Claude".into(), status: pulpo_server::proto::ChatStatus::Quiet, session: Some("s1".into()), read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] };
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                (m.link, m.chats) = (Some(link), vec![chat]);
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within(("diff-file", 0usize)).within(("new", 1usize)).hover("source", cx);
            window.render_frame(cx);
            window.click("add-comment", cx);
            window.input("Rename", cx);
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.input("go", cx);
            window.press("enter", cx);
        })
        .unwrap();
        let prompts: Vec<_> = sent.lock().unwrap().iter().filter_map(|m| if let ToServer::Prompt { text, .. } = m { Some(text.clone()) } else { None }).collect();
        assert_eq!(prompts, ["go"], "what's typed next lands in the composer");
    }

    #[gpui_kit::test]
    fn switching_away_from_a_comment_draft_keeps_the_keys_working(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update(crate::keys::bind);
        let repo = crate::changes_view::tests::repo(true);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                let first = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                m.workspaces = vec![first.clone(), Workspace { id: 2, label: "other".into(), ..first }];
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within(("diff-file", 0usize)).within(("new", 1usize)).click("source", cx);
            window.render_frame(cx);
            window.press("cmd-shift-down", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(2));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("cmd-shift-up", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1), "the window's shortcuts still reach the shell");
    }

    #[gpui_kit::test]
    fn the_pull_request_opens_from_its_button_and_cmd_shift_g(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update(crate::keys::bind);
        assert!(cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("open-pull-request").is_none()
        })
        .unwrap(), "no pull request, no button");
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let set = |cx: &mut TestAppContext, pull: pulpo_server::proto::PullInfo| {
            cx.update(|cx| model.update(cx, |m, cx| {
                m.pulls = vec![pull];
                cx.notify();
            }));
        };
        set(cx, crate::model::tests::pull(1, 88));
        cx.update_window(handle, |_, window, cx| window.press("cmd-shift-g", cx)).unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some("https://github.com/o/r/pull/88"));
        set(cx, crate::model::tests::pull(1, 89));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("open-pull-request", cx);
        })
        .unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some("https://github.com/o/r/pull/89"));
        set(cx, pulpo_server::proto::PullInfo { state: PullState::Merged, ..crate::model::tests::pull(1, 90) });
        assert!(cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("open-pull-request").is_none()
        })
        .unwrap(), "a merged one has no button");
    }

    #[gpui_kit::test]
    fn the_title_bar_shows_the_pull_request(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let pull = pulpo_server::proto::PullInfo { review: Some(Review::Approved), checks: Some(Checks::Failing), unresolved: 2, ..crate::model::tests::pull(1, 12) };
        cx.update(|cx| model.update(cx, |m, cx| {
            m.pulls = vec![pull];
            cx.notify();
        }));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("pull-request").label(), Some("#12"));
            assert_eq!(window.find("pull-request-status").label(), Some("Approved \u{b7} Checks failing \u{b7} 2 unresolved"));
            window.click("pull-request", cx);
        })
        .unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some("https://github.com/o/r/pull/12"));
    }

    fn files_root(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, shell: &Entity<Shell>) {
        let root = layout::scratch("shell-files");
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("b.txt"), "two\n").unwrap();
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root, kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
    }

    fn act<R>(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = cx.update_window(handle, |_, window, cx| f(window, cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        result
    }

    #[gpui_kit::test]
    fn the_files_tab_shows_the_workspace_files(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        files_root(cx, handle, &shell);
        act(cx, handle, |window, cx| window.click("tab-files", cx));
        assert!(act(cx, handle, |window, _| window.try_find("files-filter").is_some() && window.try_find_by_label("a.txt").is_some()));
    }

    #[gpui_kit::test]
    fn the_cached_changes_view_shows_a_comment_the_model_gets(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let repo = crate::changes_view::tests::repo(true);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: repo.clone(), kind: Kind::Folder, worktree: None, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
        let comment = pulpo_server::changes::Comment { id: 7, path: "a.txt".into(), deleted: false, first: 2, last: 2, text: "a cached note".into(), code: vec!["2".into()], outdated: false, commit: None };
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.comments.insert(1, vec![comment]);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.update_window(handle, |_, window, _| window.try_find("edit-comment-7").is_some()).unwrap());
    }

    #[gpui_kit::test]
    fn the_cached_files_view_follows_the_workspace_folder(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        files_root(cx, handle, &shell);
        act(cx, handle, |window, cx| window.click("tab-files", cx));
        let other = layout::scratch("shell-files-other");
        std::fs::write(other.join("c.txt"), "three\n").unwrap();
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0] = Workspace { root: other, ..m.workspaces[0].clone() };
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.update_window(handle, |_, window, _| window.try_find_by_label("c.txt").is_some()).unwrap());
    }

    #[gpui_kit::test]
    fn cmd_p_opens_the_files_tab_and_focuses_the_filter(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update(crate::keys::bind);
        files_root(cx, handle, &shell);
        act(cx, handle, |window, cx| window.click("hide-panel", cx));
        act(cx, handle, |window, cx| window.press("cmd-p", cx));
        assert_eq!(shell.read_with(cx, |shell, _| shell.layout.panel), Panel::Shown);
        assert_eq!(act(cx, handle, |window, _| (window.find("tab-files").selected(), window.find("files-filter").focused())), (Some(true), Some(true)));
    }

    #[gpui_kit::test]
    fn cmd_shift_f_puts_the_keys_on_the_files_tree(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        files_root(cx, handle, &shell);
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(ShowFiles), cx));
        let in_tree = act(cx, handle, |window, cx| {
            window.render_frame(cx);
            window.context_stack().iter().any(|context| context.contains("FilesTree"))
        });
        assert!(in_tree);
    }

    #[gpui_kit::test]
    fn a_hidden_files_view_gives_back_its_focus(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        files_root(cx, handle, &shell);
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::FindFile), cx));
        assert_eq!(act(cx, handle, |window, _| window.find("files-filter").focused()), Some(true));
        act(cx, handle, |window, cx| window.click("tab-changes", cx));
        cx.run_until_parked();
        assert!(cx.update_window(handle, |_, window, cx| shell.focus_handle(cx).is_focused(window)).unwrap());
    }

    #[gpui_kit::test]
    fn notes_are_added_edited_deleted_and_handed_to_the_prompt(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let saved = || pulpo_server::chats::notes(1).unwrap().into_iter().map(|note| note.text).collect::<Vec<_>>();
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(ShowNotes), cx));
        assert_eq!(act(cx, handle, |window, _| window.find("tab-notes").selected()), Some(true));
        for text in ["first", "second"] {
            act(cx, handle, |window, cx| window.input(text, cx));
            act(cx, handle, |window, cx| window.press("enter", cx));
        }
        assert_eq!(saved(), ["second", "first"], "the newest note comes first");
        let height = |cx: &mut TestAppContext| act(cx, handle, |window, _| window.find("note-1").bounds().size.height);
        let saved_height = height(cx);
        act(cx, handle, |window, cx| window.click("note-1", cx));
        let editing_height = height(cx);
        // The editor rounds its line height to whole pixels.
        assert!((editing_height - saved_height).abs() < px(1.), "a card keeps its size while edited: {editing_height:?} {saved_height:?}");
        act(cx, handle, |window, cx| window.input(" again", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert_eq!(saved(), ["second", "first again"]);
        act(cx, handle, |window, cx| window.click("note-2", cx));
        act(cx, handle, |window, cx| window.input(" too", cx));
        act(cx, handle, |window, cx| window.click("notes-input", cx));
        assert_eq!(saved(), ["second too", "first again"], "clicking away saves");
        act(cx, handle, |window, cx| {
            window.hover("note-2", cx);
            window.click("delete-note-2", cx);
        });
        assert_eq!(saved(), ["second too", "first again"], "deleting asks first");
        act(cx, handle, |window, cx| window.click("confirm-delete-note", cx));
        assert_eq!(saved(), ["first again"]);
        act(cx, handle, |window, cx| window.click("note-1", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        let (model, sent) = chatting(cx, &shell);
        act(cx, handle, |window, cx| {
            window.hover("note-1", cx);
            window.click("prompt-note-1", cx);
        });
        assert!(model.read_with(cx, |m, _| m.notes[&1][0].in_prompt));
        act(cx, handle, |window, cx| window.input("go", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        let prompts: Vec<_> = sent.lock().unwrap().iter().filter_map(|m| if let ToServer::Prompt { text, .. } = m { Some(text.clone()) } else { None }).collect();
        assert_eq!(prompts, ["first again\n\ngo"], "after an edit, what's typed next lands in the composer");
    }

    fn chatting(cx: &mut TestAppContext, shell: &Entity<Shell>) -> (Entity<Model>, std::sync::Arc<std::sync::Mutex<Vec<ToServer>>>) {
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let (link, sent) = pulpo_server::client::recorder();
        let chat = pulpo_server::proto::ChatInfo { workspace: 1, agent: "Claude".into(), status: pulpo_server::proto::ChatStatus::Quiet, session: Some("s1".into()), read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] };
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                (m.link, m.chats) = (Some(link), vec![chat]);
                cx.notify();
            })
        });
        (model, sent)
    }

    #[gpui_kit::test]
    fn a_note_takes_pasted_images_to_the_prompt(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        let (_, sent) = chatting(cx, &shell);
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(ShowNotes), cx));
        cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, b"png".to_vec()))));
        act(cx, handle, |window, cx| window.press("cmd-v", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        let image = pulpo_server::transcript::Image { mime: "image/png".into(), data: pulpo_server::transcript::base64(b"png") };
        let saved = pulpo_server::chats::notes(1).unwrap();
        assert_eq!((saved[0].text.as_str(), &saved[0].images[..]), ("", std::slice::from_ref(&image)), "an image alone makes a note");
        act(cx, handle, |window, cx| window.click("note-1", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert_eq!(pulpo_server::chats::notes(1).unwrap().len(), 1, "saving its empty text keeps an image note");
        assert_eq!(act(cx, handle, |window, _| window.find("note-1").label().map(str::to_string)), Some("1 image".into()));
        act(cx, handle, |window, cx| window.click("note-1", cx));
        act(cx, handle, |window, cx| window.press("cmd-v", cx));
        act(cx, handle, |window, cx| window.press("escape", cx));
        assert_eq!(pulpo_server::chats::notes(1).unwrap()[0].images.len(), 1, "escape takes back the images pasted while editing");
        act(cx, handle, |window, cx| window.click("note-1", cx));
        act(cx, handle, |window, cx| window.press("cmd-v", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        assert_eq!(pulpo_server::chats::notes(1).unwrap()[0].images.len(), 2, "an edited note takes pasted images");
        let remove_image = |image: &'static str, cx: &mut TestAppContext| {
            act(cx, handle, |window, cx| {
                let at = window.find((gpui_kit::ElementId::from(image), "remove")).bounds().center();
                window.drag(at, at, cx);
            })
        };
        remove_image("note-1-image-1", cx);
        assert_eq!(pulpo_server::chats::notes(1).unwrap()[0].images.len(), 1, "a note's image can be removed");
        let dropped = crate::layout::scratch("note-drop").join("shot.png");
        std::fs::write(&dropped, b"png").unwrap();
        act(cx, handle, |window, cx| {
            let position = window.find("note-1").bounds().center();
            let paths = gpui_kit::ExternalPaths([dropped].into_iter().collect());
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(gpui_kit::FileDropEvent::Entered { position, paths }), cx);
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(gpui_kit::FileDropEvent::Submit { position }), cx);
        });
        assert_eq!(pulpo_server::chats::notes(1).unwrap()[0].images.len(), 2, "a note takes a dropped image without being edited");
        act(cx, handle, |window, cx| {
            window.hover("note-1", cx);
            window.click("prompt-note-1", cx);
        });
        act(cx, handle, |window, cx| window.input("look", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        let prompts: Vec<_> = sent.lock().unwrap().iter().filter_map(|m| if let ToServer::Prompt { text, images, .. } = m { Some((text.clone(), images.clone())) } else { None }).collect();
        assert_eq!(prompts, [("look".to_string(), vec![image.clone(), image])]);
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(ShowNotes), cx));
        act(cx, handle, |window, cx| window.press("cmd-v", cx));
        act(cx, handle, |window, cx| window.press("enter", cx));
        remove_image("note-1-image-0", cx);
        assert!(pulpo_server::chats::notes(1).unwrap().is_empty(), "removing the last image of a note without text deletes it");
    }

    fn edit_a_file(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<Shell>) {
        let (handle, shell) = open(cx, |_| Phase::Ready, None);
        cx.update(|cx| ask_before_quitting(handle, shell.clone(), cx));
        files_root(cx, handle, &shell);
        act(cx, handle, |window, cx| window.click("tab-files", cx));
        act(cx, handle, |window, cx| {
            let at = window.find_by_label("a.txt").bounds().center();
            window.drag(at, at, cx);
        });
        act(cx, handle, |window, cx| window.input("x", cx));
        (handle, shell)
    }

    fn quit_dialogs(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> Vec<String> {
        act(cx, handle, |window, _| window.find_all("quit-body").iter().map(|body| body.label().unwrap_or_default().to_string()).collect())
    }

    #[gpui_kit::test]
    fn quit_asks_while_a_file_has_unsaved_changes(cx: &mut TestAppContext) {
        let (handle, shell) = edit_a_file(cx);
        let quit = |cx: &mut TestAppContext| act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::Quit), cx));
        quit(cx);
        assert_eq!(quit_dialogs(cx, handle), ["1 file has unsaved changes."]);
        quit(cx);
        assert_eq!(quit_dialogs(cx, handle).len(), 1, "a second Quit stacks nothing");
        act(cx, handle, |window, cx| window.click("quit-cancel", cx));
        quit(cx);
        assert_eq!(quit_dialogs(cx, handle).len(), 1, "asks again once dismissed");
        act(cx, handle, |window, cx| window.click("quit-cancel", cx));
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::SaveFile), cx));
        quit(cx);
        assert!(quit_dialogs(cx, handle).is_empty());
        assert!(!cx.update_window(handle, |_, window, cx| shell.update(cx, |shell, cx| shell.asks_before_quit(window, cx))).unwrap(), "nothing unsaved, nothing asked");
    }

    #[gpui_kit::test]
    fn quit_asks_from_inside_another_dialog(cx: &mut TestAppContext) {
        let (handle, _) = edit_a_file(cx);
        act(cx, handle, |window, cx| {
            let at = window.find_by_label("b.txt").bounds().center();
            window.drag(at, at, cx);
        });
        assert!(act(cx, handle, |window, _| window.try_find("files-unsaved-cancel").is_some()));
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::Quit), cx));
        assert_eq!(quit_dialogs(cx, handle).len(), 1);
    }

    #[gpui_kit::test]
    fn closing_the_window_asks_while_a_file_has_unsaved_changes(cx: &mut TestAppContext) {
        let (handle, _) = edit_a_file(cx);
        let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
        assert!(!window.simulate_close());
        assert_eq!(quit_dialogs(cx, handle).len(), 1);
        act(cx, handle, |window, cx| window.click("quit-cancel", cx));
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::SaveFile), cx));
        assert!(window.simulate_close());
    }

    #[gpui_kit::test]
    fn deleting_a_workspace_names_its_unsaved_file(cx: &mut TestAppContext) {
        let (handle, _) = edit_a_file(cx);
        let body = |cx: &mut TestAppContext| {
            act(cx, handle, |window, cx| {
                let at = window.find("workspace-1").bounds().center();
                window.pointer_down(at, gpui_kit::MouseButton::Right, cx);
                window.pointer_up(at, gpui_kit::MouseButton::Right, cx);
            });
            act(cx, handle, |window, cx| {
                let at = window.find_by_label("Delete").bounds().center();
                window.drag(at, at, cx);
            });
            let body = act(cx, handle, |window, _| window.find("delete-body").label().unwrap_or_default().to_string());
            act(cx, handle, |window, cx| window.click("cancel-delete", cx));
            body
        };
        assert_eq!(body(cx), "a.txt has unsaved changes.\nIts folder stays.");
        act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::SaveFile), cx));
        assert_eq!(body(cx), "Its folder stays.");
    }

    #[gpui_kit::test]
    fn the_setup_log_button_needs_a_setup_log(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, |_| Phase::Ready, None);
        assert_eq!(shown(cx, handle), (None, None));
    }
}
