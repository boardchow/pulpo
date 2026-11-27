use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::Collapsible;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::sidebar::{Sidebar, SidebarItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, ClickEvent, Context, Div, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, px, svg};
use pulpo_server::proto::{ChatStatus, Checks, PullInfo, PullState, Review, ToServer};
use pulpo_server::workspaces::{Kind, Phase, Workspace};

use crate::files_view::FilesView;
use crate::model::Model;
use crate::shell::Shell;
use crate::spin::{Blink, Spin};
use crate::{actions, new_workspace, theme};

pub fn repo_name(repo: &Path) -> SharedString {
    repo.file_name().map_or_else(|| repo.display().to_string(), |n| n.to_string_lossy().into_owned()).into()
}

#[derive(Clone, Copy)]
enum Status {
    Busy(&'static str),
    Failed(&'static str),
    Chat(ChatStatus),
}

pub fn select(model: &Entity<Model>, id: u64, cx: &mut App) {
    model.update(cx, |m, cx| {
        (m.current, m.new_workspace) = (Some(id), false);
        cx.notify();
    })
}

fn badge(id: String, tooltip: impl Into<SharedString>, icon: impl IntoElement, select_on_click: Option<(u64, Entity<Model>)>) -> impl IntoElement {
    let tooltip = tooltip.into();
    div()
        .id(id)
        .test_support()
        .aria_label(tooltip.clone())
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .when_some(select_on_click, |el, (id, model)| el.cursor_pointer().on_click(move |_, _, cx| select(&model, id, cx)))
        .child(icon)
}

pub fn pull_icon(pull: &PullInfo, cx: &App) -> Icon {
    let glyph = match pull.state {
        PullState::Open => LucideIcon::GitPullRequest,
        PullState::Draft => LucideIcon::GitPullRequestDraft,
        PullState::Merged => LucideIcon::GitMerge,
        PullState::Closed => LucideIcon::GitPullRequestClosed,
    };
    let color = match (pull.state, pull.checks, pull.review) {
        (PullState::Merged, ..) => theme::pull_merged(),
        (PullState::Closed, ..) => cx.theme().muted_foreground,
        (_, _, Some(Review::ChangesRequested)) => cx.theme().danger,
        (_, Some(Checks::Failing), _) => theme::checks_failing(),
        (_, Some(Checks::Passing) | None, Some(Review::Approved)) => cx.theme().success,
        (PullState::Open, ..) => theme::pull_open(),
        _ => cx.theme().muted_foreground,
    };
    Icon::new(glyph).size(theme::icon_size()).text_color(color)
}

fn pull_tooltip(pull: &PullInfo) -> String {
    let state = match pull.state {
        PullState::Open => "open",
        PullState::Draft => "draft",
        PullState::Merged => "merged",
        PullState::Closed => "closed",
    };
    let review = pull.review.map(|review| match review {
        Review::Approved => "approved",
        Review::ChangesRequested => "changes requested",
    });
    let checks = pull.checks.map(|checks| match checks {
        Checks::Pending => "checks pending",
        Checks::Passing => "checks passing",
        Checks::Failing => "checks failing",
    });
    let unresolved = match pull.unresolved {
        0 => None,
        1 => Some("1 unresolved comment".to_string()),
        n => Some(format!("{n} unresolved comments")),
    };
    let parts: Vec<String> = std::iter::once(format!("#{} {state}", pull.number)).chain(review.into_iter().chain(checks).map(String::from)).chain(unresolved).collect();
    parts.join(", ")
}

fn row(id: impl Into<ElementId>, active: bool, cx: &App) -> Stateful<Div> {
    let hover = cx.theme().sidebar_accent;
    h_flex().id(id).w_full().h(px(28.)).px_2().gap_2().rounded(px(6.)).text_size(theme::text()).cursor_pointer().map(|el| if active { el.bg(hover) } else { el.hover(move |el| el.bg(hover)) })
}

fn menu(ws: &Workspace, model: &Entity<Model>, files: &Option<Entity<FilesView>>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let (ws, model, files) = (ws.clone(), model.clone(), files.clone());
    move |menu, _, cx| {
        let (id, toggle, watching) = (ws.id, model.clone(), model.read(cx).pull(ws.id).map(|pull| pull.watching));
        let item = |label: &'static str, run: fn(&Workspace, Entity<Model>, &mut Window, &mut App)| {
            let (ws, model) = (ws.clone(), model.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| run(&ws, model.clone(), window, cx))
        };
        let (ws, model, files) = (ws.clone(), model.clone(), files.clone());
        let delete = PopupMenuItem::new("Delete").on_click(move |_, window, cx| {
            let unsaved = files.as_ref().and_then(|files| files.read(cx).unsaved(ws.id));
            actions::delete(&ws, model.clone(), unsaved, window, cx);
        });
        let menu = menu.item(item("Rename", actions::rename)).item(item("Open in Finder", |ws, _, _, _| actions::open_in_finder(ws)));
        let menu = match watching {
            Some(on) => menu.item(PopupMenuItem::new("Send pull request feedback to the agent").checked(on).on_click(move |_, _, cx| toggle.read(cx).send(&ToServer::WatchPull { workspace: id, on: !on }))),
            None => menu,
        };
        menu.separator().item(delete)
    }
}

fn workspace_row(ws: &Workspace, active: bool, model: &Entity<Model>, files: &Option<Entity<FilesView>>, window: &mut Window, cx: &mut App) -> impl IntoElement {
    let id = ws.id;
    let (kind, kind_text, kind_icon) = match ws.kind {
        Kind::Isolated => ("worktree", "Isolated workspace", "worktree.svg"),
        Kind::Folder => ("folder", "In the repo folder", "folder.svg"),
    };
    let status = match &ws.phase {
        Phase::Ready => model.read(cx).chats.iter().find(|c| c.workspace == id).map(|c| c.status).filter(|s| !matches!(s, ChatStatus::Starting | ChatStatus::Quiet)).map(Status::Chat),
        Phase::Creating { .. } => Some(Status::Busy("Creating")),
        Phase::SettingUp { .. } => Some(Status::Busy("Setting up")),
        Phase::SetupFailed { .. } => Some(Status::Failed("Setup failed: click for the log")),
        Phase::Removing { .. } => Some(Status::Busy("Removing")),
        Phase::RemoveFailed { .. } => Some(Status::Failed("Removal failed: click for the log")),
    };
    let muted = cx.theme().muted_foreground;
    let row_model = model.clone();
    let group: SharedString = format!("workspace-{id}").into();
    let digit = model.read(cx).order().iter().position(|w| *w == id).filter(|n| *n < 9).map(|n| n + 1);
    let held = window.modifiers().platform;
    row(group.clone(), active, cx)
        .group(group.clone())
        .test_support()
        .role(Role::TreeItem)
        .aria_label(ws.label.clone())
        .aria_selected(active)
        .on_click(move |_, _, cx| select(&row_model, id, cx))
        .child(badge(format!("{kind}-{id}"), kind_text, svg().path(kind_icon).size(theme::icon_size()).text_color(muted), None))
        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(ws.label.clone()))
        .when_some(digit, |el, digit| {
            el.child(
                div()
                    .id(format!("workspace-shortcut-{id}"))
                    .test_support()
                    .aria_label(format!("\u{2318}{digit}"))
                    .text_color(muted)
                    .when(!held, |el| el.invisible().group_hover(group, |style| style.visible()))
                    .child(format!("\u{2318}{digit}")),
            )
        })
        .when_some(model.read(cx).pull(id), |el, pull| el.child(badge(format!("pull-{id}"), pull_tooltip(pull), pull_icon(pull, cx).size(px(14.)), None)))
        .when_some(status, |el, status| {
            el.child(match status {
                Status::Busy(text) => badge(format!("status-{id}"), text, Spin::new(format!("spin-{id}"), Size::Size(theme::icon_size()), muted), None).into_any_element(),
                Status::Failed(text) => badge(format!("status-{id}"), text, Icon::new(IconName::TriangleAlert).size(theme::icon_size()).text_color(cx.theme().danger), Some((id, model.clone()))).into_any_element(),
                Status::Chat(status) => {
                    let (text, color) = match status {
                        ChatStatus::Working => ("Working", cx.theme().primary),
                        ChatStatus::Waiting => ("Waiting for you", theme::attention()),
                        ChatStatus::ToRead => ("To read", theme::attention()),
                        ChatStatus::Starting | ChatStatus::Quiet => ("Quiet", theme::quiet()),
                        ChatStatus::Failed => ("The agent failed", cx.theme().danger),
                    };
                    let dot = if status == ChatStatus::Working { Blink::new(format!("blink-{id}"), color).into_any_element() } else { div().size(px(8.)).rounded_full().bg(color).into_any_element() };
                    badge(format!("status-{id}"), text, div().size(theme::icon_size()).flex().items_center().justify_center().child(dot), None).into_any_element()
                }
            })
        })
        .context_menu(menu(ws, model, files))
}

#[derive(Clone)]
pub struct Group {
    repo: PathBuf,
    workspaces: Vec<Workspace>,
    current: Option<u64>,
    model: Entity<Model>,
    files: Option<Entity<FilesView>>,
    first: bool,
    collapsed: bool,
    toggle: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
}

// The sidebar never shrinks to icons.
impl Collapsible for Group {
    fn is_collapsed(&self) -> bool {
        false
    }

    fn collapsed(self, _: bool) -> Self {
        self
    }
}

impl SidebarItem for Group {
    fn render(self, _: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let name = repo_name(&self.repo);
        let toggle = self.toggle.clone();
        let header = h_flex()
            .id(format!("project-{name}"))
            .test_support()
            .aria_label(name.clone())
            .aria_expanded(!self.collapsed)
            .h(px(28.))
            .px_2()
            .gap_1()
            .text_size(theme::text())
            .text_color(cx.theme().muted_foreground)
            .cursor_pointer()
            .on_click(move |event, window, cx| toggle(event, window, cx))
            .child(name)
            .child(Icon::new(if self.collapsed { IconName::ChevronRight } else { IconName::ChevronDown }).size(theme::icon_size()));
        let rows: Vec<_> = if self.collapsed { vec![] } else { self.workspaces.iter().map(|ws| workspace_row(ws, self.current == Some(ws.id), &self.model, &self.files, window, cx).into_any_element()).collect() };
        v_flex().gap_px().when(!self.first, |el| el.pt_4()).child(header).children(rows)
    }
}

pub fn render(model: &Entity<Model>, collapsed: &[PathBuf], files: Option<Entity<FilesView>>, cx: &Context<Shell>) -> Sidebar<Group> {
    let m = model.read(cx);
    let new = model.clone();
    let new_row = row("sidebar-new-workspace", m.new_workspace, cx)
        .test_support()
        .aria_label("New workspace")
        .aria_selected(m.new_workspace)
        .on_click(move |_, _, cx| new_workspace::open(&new, cx))
        .group("new-workspace")
        .child(Icon::new(IconName::Plus).size(theme::icon_size()).text_color(cx.theme().muted_foreground))
        .child(div().flex_1().child("New workspace"))
        .child(
            div()
                .id("new-workspace-shortcut")
                .test_support()
                .aria_label("\u{2318}N")
                .invisible()
                .group_hover("new-workspace", |style| style.visible())
                .text_color(cx.theme().muted_foreground)
                .child("\u{2318}N"),
        );
    Sidebar::new("sidebar").w_full().border_0().header(new_row).children(m.groups().into_iter().enumerate().map(|(ix, (repo, list))| {
        let toggled = repo.clone();
        Group {
            collapsed: collapsed.contains(&repo),
            toggle: Rc::new(cx.listener(move |shell: &mut Shell, _: &ClickEvent, _, cx| shell.toggle_group(toggled.clone(), cx))),
            repo,
            workspaces: list.into_iter().cloned().collect(),
            current: m.current.filter(|_| !m.new_workspace),
            model: model.clone(),
            files: files.clone(),
            first: ix == 0,
        }
    }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::workspaces::{Kind, Phase, Workspace};

    use crate::model::Model;

    fn open(cx: &mut TestAppContext, kind: Kind, phase: Phase) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<Model>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("sidebar"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let ws = Workspace { id: 1, label: "fix".into(), repo: "/a".into(), root: "/a".into(), kind, phase, worktree: None };
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws.clone(), Workspace { id: 2, label: "other".into(), ..ws }], current: Some(1), link: None, connected: true, upgraded: false, pending: None, ..Default::default() }));
        (window(cx, &model), model)
    }

    fn window(cx: &mut TestAppContext, model: &gpui_kit::Entity<Model>) -> gpui_kit::AnyWindowHandle {
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap()).0
    }

    #[gpui_kit::test]
    fn new_workspace_shows_its_shortcut_on_hover(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, Kind::Isolated, Phase::Ready);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.find("new-workspace-shortcut").visible());
            window.hover("sidebar-new-workspace", cx);
            assert!(window.find("new-workspace-shortcut").visible());
            assert_eq!(window.find("new-workspace-shortcut").label(), Some("\u{2318}N"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn workspace_rows_show_their_shortcut_on_hover_and_while_cmd_is_held(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, Kind::Isolated, Phase::Ready);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.hover("workspace-1", cx);
            assert_eq!((window.find("workspace-shortcut-1").visible(), window.find("workspace-shortcut-2").visible()), (true, false));
            let mut labels = [window.find("workspace-shortcut-1").label().map(String::from), window.find("workspace-shortcut-2").label().map(String::from)];
            labels.sort();
            assert_eq!(labels, [Some("\u{2318}1".to_string()), Some("\u{2318}2".to_string())]);
            window.dispatch_event(gpui_kit::PlatformInput::ModifiersChanged(gpui_kit::ModifiersChangedEvent { modifiers: gpui_kit::Modifiers::command(), capslock: Default::default() }), cx);
            window.render_frame(cx);
            assert!(window.find("workspace-shortcut-2").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_project_folds_and_unfolds_and_stays_so_across_restarts(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, Kind::Isolated, Phase::Ready);
        let rows = |cx: &mut TestAppContext, handle| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("workspace-1").is_some()
            })
            .unwrap()
        };
        assert!(rows(cx, handle));
        cx.update_window(handle, |_, window, cx| window.click("project-a", cx)).unwrap();
        assert!(!rows(cx, handle));
        assert_eq!(crate::layout::load().collapsed, [std::path::PathBuf::from("/a")]);
        let restarted = window(cx, &model);
        assert!(!rows(cx, restarted));
        cx.update_window(handle, |_, window, cx| window.click("project-a", cx)).unwrap();
        assert!(rows(cx, handle));
        assert!(crate::layout::load().collapsed.is_empty());
    }

    #[gpui_kit::test]
    fn a_right_click_opens_a_rows_menu_and_its_status_comes_last(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, Kind::Isolated, Phase::Creating { pid: 1 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let (shortcut, status) = (window.find("workspace-shortcut-2").bounds(), window.find("status-2").bounds());
            assert!(shortcut.right() <= status.left(), "the shortcut sits left of the status: {shortcut:?} {status:?}");
            assert!(window.find_all_by_label("Rename").is_empty());
            let at = window.find("workspace-2").bounds().center();
            window.pointer_down(at, gpui_kit::MouseButton::Right, cx);
            window.pointer_up(at, gpui_kit::MouseButton::Right, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find_all_by_label("Rename").len(), 1);
        })
        .unwrap();
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1));
    }

    #[gpui_kit::test]
    fn a_pull_request_shows_a_badge_that_says_its_state(cx: &mut TestAppContext) {
        use pulpo_server::proto::{Checks, PullInfo, PullState, Review};
        let (handle, model) = open(cx, Kind::Isolated, Phase::Ready);
        let open_one = PullInfo { review: Some(Review::Approved), checks: Some(Checks::Passing), unresolved: 2, ..crate::model::tests::pull(1, 12) };
        let draft = PullInfo { state: PullState::Draft, unresolved: 1, ..crate::model::tests::pull(1, 13) };
        for (pull, tooltip) in [(open_one, "#12 open, approved, checks passing, 2 unresolved comments"), (draft, "#13 draft, 1 unresolved comment")] {
            cx.update(|cx| model.update(cx, |m, cx| {
                m.pulls = vec![pull];
                cx.notify();
            }));
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("pull-1").label(), Some(tooltip));
                assert!(window.try_find("pull-2").is_none());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn the_menu_toggles_sending_feedback(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, Kind::Isolated, Phase::Ready);
        let (link, sent) = pulpo_server::client::recorder();
        cx.update(|cx| model.update(cx, |m, _| (m.link, m.pulls) = (Some(link), vec![crate::model::tests::pull(1, 12)])));
        let toggle = |cx: &mut TestAppContext, row: &'static str| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let at = window.find(row).bounds().center();
                window.pointer_down(at, gpui_kit::MouseButton::Right, cx);
                window.pointer_up(at, gpui_kit::MouseButton::Right, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let item = window.try_find_by_label("Send pull request feedback to the agent")?;
                window.drag(item.bounds().center(), item.bounds().center(), cx);
                item.checked()
            })
            .unwrap()
        };
        assert_eq!(toggle(cx, "workspace-1"), Some(true));
        assert_eq!(*sent.lock().unwrap(), vec![pulpo_server::proto::ToServer::WatchPull { workspace: 1, on: false }]);
        cx.update_window(handle, |_, window, cx| window.press("escape", cx)).unwrap();
        assert_eq!(toggle(cx, "workspace-2"), None, "no pull request, no toggle");
    }

    #[gpui_kit::test]
    fn a_busy_workspace_shows_a_spinner_that_says_what_it_does(cx: &mut TestAppContext) {
        for (phase, tooltip) in [
            (Phase::Creating { pid: 1 }, "Creating"),
            (Phase::SettingUp { pid: 1, log: "/l".into() }, "Setting up"),
            (Phase::Removing { pid: 1, log: "/l".into() }, "Removing"),
        ] {
            let (handle, _) = open(cx, Kind::Isolated, phase);
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("status-1").label(), Some(tooltip));
                assert!(window.simulate_next_frame(cx) > 0);
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn only_a_working_or_waiting_agent_shows_a_dot(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, Kind::Folder, Phase::Ready);
        use pulpo_server::proto::{ChatInfo, ChatStatus};
        let chat = |workspace, status| ChatInfo { workspace, agent: "Claude".into(), status, session: None, read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None };
        for (status, dot) in [(ChatStatus::Quiet, None), (ChatStatus::Starting, None), (ChatStatus::Waiting, Some("Waiting for you")), (ChatStatus::Working, Some("Working"))] {
            cx.update(|cx| model.update(cx, |m, cx| {
                m.chats = vec![chat(1, status)];
                cx.notify();
            }));
            let shown = cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("status-1").and_then(|s| s.label().map(String::from))
            });
            assert_eq!(shown.unwrap().as_deref(), dot, "{status:?}");
        }
    }

    #[gpui_kit::test]
    fn a_workspace_shows_a_worktree_or_a_folder_icon_for_its_kind(cx: &mut TestAppContext) {
        for (kind, worktree) in [(Kind::Isolated, true), (Kind::Folder, false)] {
            let (handle, _) = open(cx, kind, Phase::Ready);
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.try_find("worktree-1").is_some(), worktree);
                assert_eq!(window.find(if worktree { "worktree-1" } else { "folder-1" }).label(), Some(if worktree { "Isolated workspace" } else { "In the repo folder" }));
                assert_eq!(window.try_find("folder-1").is_some(), !worktree);
                assert!(window.try_find("status-1").is_none());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn a_click_on_the_failure_icon_selects_the_workspace_to_show_its_log(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, Kind::Isolated, Phase::SetupFailed { log: "/l".into() });
        cx.update(|cx| model.update(cx, |m, _| m.current = None));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("status-1").label(), Some("Setup failed: click for the log"));
            window.click("status-1", cx);
        })
        .unwrap();
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("log-header").label(), Some("Setup failed"));
        })
        .unwrap();
    }
}
